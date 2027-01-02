//! Reads the machine state and fills a [`Snapshot`]. Pure helpers hold the maths and parsing.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sysinfo::{
    CpuRefreshKind, DiskRefreshKind, Disks, MemoryRefreshKind, Pid, ProcessRefreshKind,
    ProcessesToUpdate, System, UpdateKind, Users,
};

use crate::history::{self, Machine};
use crate::sample::{Details, Disk, Gpu, Process, Snapshot};

const PCI_IDS: &str = "/usr/share/hwdata/pci.ids";
const AMD_VENDOR: u16 = 0x1002;

pub struct Collector {
    // Options: sysinfo constructors can fail, and a missing source must not stop the others.
    sys: Option<System>,
    // Process refresh dominates the cost, so each shard owns a slice of the pids and runs on its own thread.
    shards: Vec<System>,
    disks: Option<Disks>,
    users: HashMap<u32, String>,
    snap: Snapshot,
    cores: usize,
    last: Instant,
    iface_physical: HashMap<String, bool>,
    net_prev: HashMap<String, (u64, u64)>,
    disk_prev: HashMap<String, (u64, u64)>,
    gpu_sources: Vec<GpuSource>,
    cpu_temp_path: Option<PathBuf>,
    detail_prev: Option<DetailPrev>,
    /// False in the recorder, which reads only what it writes to its file.
    full: bool,
    /// The newest sample spans too short a time to stay in a history.
    provisional: bool,
    boot: u64,
}

/// The io counters of the last detail read, for rates.
struct DetailPrev {
    pid: u32,
    start: u64,
    at: Instant,
    read: u64,
    write: u64,
}

struct GpuSource {
    device: PathBuf,
    hwmon_temp: Option<PathBuf>,
    hwmon_power: Option<PathBuf>,
    rest: GpuRest,
}

/// Decides when the recorder leaves an idle card alone. Each read of `gpu_busy_percent` restarts the
/// autosuspend timer of the card, so one read each second would keep it awake for ever.
#[derive(Default)]
struct GpuRest {
    until: Option<Instant>,
}

impl GpuRest {
    fn may_read(&mut self, asleep: bool, now: Instant) -> bool {
        if asleep {
            // Something else wakes the card later, so there is load to see at once.
            self.until = None;
            return false;
        }
        self.until.is_none_or(|until| now >= until)
    }

    /// `pause` is the time to leave the card alone if it is idle, or `None` for a card that cannot sleep.
    fn after_read(&mut self, busy: u64, pause: Option<Duration>, now: Instant) {
        self.until = pause.filter(|_| busy == 0).and_then(|pause| now.checked_add(pause));
    }
}

impl GpuSource {
    fn light_usage(&mut self, now: Instant) -> f32 {
        let status = read_trimmed(&self.device.join("power/runtime_status"));
        if !self.rest.may_read(status.as_deref() == Some("suspended"), now) {
            return 0.0;
        }
        let busy = read_u64(&self.device.join("gpu_busy_percent")).unwrap_or(0).min(100);
        self.rest.after_read(busy, gpu_pause(&self.device), now);
        busy as f32
    }
}

fn process_refresh_kind() -> ProcessRefreshKind {
    ProcessRefreshKind::nothing()
        .without_tasks()
        .with_cpu()
        .with_memory()
        .with_cmd(UpdateKind::OnlyIfNotSet)
        .with_user(UpdateKind::OnlyIfNotSet)
}

fn disk_refresh_kind() -> DiskRefreshKind {
    DiskRefreshKind::nothing().with_storage().with_io_usage()
}

impl Collector {
    pub fn new() -> Self {
        Self::build(true)
    }

    /// Reads CPU, memory, GPU use and network rates only. Use `sample_resources`, not `sample`.
    pub fn resources_only() -> Self {
        Self::build(false)
    }

    fn build(full: bool) -> Self {
        let sys = System::new().ok().map(|mut sys| {
            sys.refresh_cpu_specifics(CpuRefreshKind::everything());
            sys.refresh_memory_specifics(MemoryRefreshKind::everything());
            sys
        });
        let shard_count = std::thread::available_parallelism().map_or(1, |n| n.get().clamp(1, 8));
        let shards: Vec<System> = (0..if full { shard_count } else { 0 })
            .filter_map(|_| System::new().ok())
            .collect();
        let disks = full.then(|| Disks::new().ok()).flatten().map(|mut disks| {
            disks.refresh_specifics(true, disk_refresh_kind());
            disks
        });

        let users = full
            .then(|| Users::new_with_refreshed_list().ok())
            .flatten()
            .map(|list| {
                list.iter()
                    .map(|user| (**user.id(), user.name().to_owned()))
                    .collect()
            })
            .unwrap_or_default();

        let cpus = sys.as_ref().map_or(&[][..], |sys| sys.cpus());
        let cores = cpus.len().max(1);
        let mut snap = Snapshot::default();
        snap.host.name = System::host_name().unwrap_or_default();
        snap.host.kernel = System::kernel_version().unwrap_or_default();
        snap.cpu.model = cpus
            .first()
            .map(|cpu| cpu.brand().trim().to_owned())
            .unwrap_or_default();

        let pci_ids = if full { fs::read_to_string(PCI_IDS).unwrap_or_default() } else { String::new() };
        let gpu_sources = gpu_discover(Path::new("/sys/class/drm"), &pci_ids, &mut snap);

        let mut collector = Self {
            sys,
            shards,
            disks,
            users,
            snap,
            cores,
            last: Instant::now(),
            iface_physical: HashMap::new(),
            net_prev: HashMap::new(),
            disk_prev: HashMap::new(),
            gpu_sources,
            cpu_temp_path: cpu_temp_discover(Path::new("/sys/class/hwmon")),
            detail_prev: None,
            full,
            provisional: false,
            boot: history::hash(&fs::read("/proc/sys/kernel/random/boot_id").unwrap_or_default()),
        };
        collector.net_prev = net_totals();
        collector.disk_prev = collector.disk_totals();
        if full {
            collector.refresh_shards();
        }
        collector
    }

    /// What the recorded values depend on. Needs one sample first, for the core count.
    pub fn machine(&self) -> Machine {
        let mut cards = Vec::new();
        for source in &self.gpu_sources {
            // The resolved path holds the PCI address, and the card number can change.
            let path = fs::canonicalize(&source.device).unwrap_or_else(|_| source.device.clone());
            cards.extend_from_slice(path.as_os_str().as_encoded_bytes());
            cards.push(0);
        }
        Machine {
            boot: self.boot,
            cores: self.snap.cpu.core_history.len() as u32,
            gpus: self.gpu_sources.len() as u32,
            cards: history::hash(&cards),
        }
    }

    /// Puts recorded rows before the first sample. The first sample spans only a few milliseconds, so
    /// its CPU use is not real. The next sample replaces it, or a false dip would follow the history.
    pub fn insert_history(&mut self, rows: &[Vec<f32>]) -> &Snapshot {
        if !rows.is_empty() {
            self.snap.insert_history(rows);
            self.provisional = true;
        }
        &self.snap
    }

    pub fn sample(&mut self) -> &Snapshot {
        let secs = self.sample_recorded();
        self.sample_disks(secs);
        self.sample_processes();
        &self.snap
    }

    /// One sample of the recorded series, in the order of `Snapshot::readings`.
    pub fn sample_resources(&mut self) -> Vec<f32> {
        self.sample_recorded();
        self.snap.readings()
    }

    /// Returns the seconds since the last sample.
    fn sample_recorded(&mut self) -> f64 {
        let now = Instant::now();
        let secs = now.duration_since(self.last).as_secs_f64().max(1e-3);
        self.last = now;
        if std::mem::take(&mut self.provisional) {
            self.snap.drop_newest();
        }
        self.sample_host_cpu_memory();
        self.sample_gpus();
        self.sample_network(secs);
        secs
    }

    fn sample_host_cpu_memory(&mut self) {
        let snap = &mut self.snap;
        if self.full {
            snap.host.uptime_secs = System::uptime().unwrap_or(snap.host.uptime_secs);
            if let Ok(load) = System::load_average() {
                snap.host.load = [load.one, load.five, load.fifteen];
            }
            snap.cpu.temperature_c = self
                .cpu_temp_path
                .as_deref()
                .and_then(read_trimmed)
                .and_then(|text| millidegrees_to_celsius(&text));
            snap.memory.cached = read_cached_memory();
        }

        if let Some(sys) = self.sys.as_mut() {
            let kind = CpuRefreshKind::nothing().with_usage();
            sys.refresh_cpu_specifics(if self.full { kind.with_frequency() } else { kind });
            sys.refresh_memory_specifics(MemoryRefreshKind::everything());
            let cpus = sys.cpus();
            snap.cpu
                .usage
                .push(sys.global_cpu_usage().clamp(0.0, 100.0));
            snap.cpu.push_cores(
                cpus.iter()
                    .map(|cpu| cpu.usage().clamp(0.0, 100.0))
                    .collect(),
            );
            snap.cpu.frequency_mhz =
                mean_u64(&cpus.iter().map(|cpu| cpu.frequency()).collect::<Vec<_>>());
            snap.memory.total = sys.total_memory();
            snap.memory.used = sys.used_memory();
            snap.memory.available = sys.available_memory();
            snap.memory.swap_total = sys.total_swap();
            snap.memory.swap_used = sys.used_swap();
        }
        let memory = &mut snap.memory;
        memory.usage.push(percent(memory.used, memory.total));
    }

    fn sample_gpus(&mut self) {
        for (source, gpu) in self.gpu_sources.iter_mut().zip(self.snap.gpus.iter_mut()) {
            if !self.full {
                gpu.usage.push(source.light_usage(self.last));
                continue;
            }
            if source.hwmon_temp.is_none() || source.hwmon_power.is_none() {
                let (temp, power) = hwmon_paths(&source.device);
                source.hwmon_temp = source.hwmon_temp.take().or(temp);
                source.hwmon_power = source.hwmon_power.take().or(power);
            }
            let busy = read_u64(&source.device.join("gpu_busy_percent"));
            gpu.usage
                .push(busy.map_or(0.0, |value| value.min(100) as f32));
            if let Some(total) = read_u64(&source.device.join("mem_info_vram_total")) {
                gpu.vram_total = total;
            }
            if let Some(used) = read_u64(&source.device.join("mem_info_vram_used")) {
                gpu.vram_used = used;
            }
            gpu.temperature_c = source
                .hwmon_temp
                .as_deref()
                .and_then(read_trimmed)
                .and_then(|text| millidegrees_to_celsius(&text));
            gpu.power_w = source
                .hwmon_power
                .as_deref()
                .and_then(read_trimmed)
                .and_then(|text| microwatts_to_watts(&text));
        }
    }

    fn sample_network(&mut self, secs: f64) {
        let totals = net_totals();
        let mut names: Vec<&String> = totals.keys().collect();
        names.sort();
        let flags: Vec<(&str, bool)> = names
            .iter()
            .map(|name| {
                let physical = *self
                    .iface_physical
                    .entry((*name).clone())
                    .or_insert_with(|| iface_is_physical(name));
                (name.as_str(), physical)
            })
            .collect();

        let mut down = 0.0;
        let mut up = 0.0;
        let mut total_down = 0;
        let mut total_up = 0;
        let mut busiest: Option<(&str, u64)> = None;
        for index in select_interfaces(&flags) {
            let name = names[index];
            let (rx, tx) = totals[name];
            let (prev_rx, prev_tx) = self.net_prev.get(name).copied().unwrap_or((rx, tx));
            down += rate(prev_rx, rx, secs);
            up += rate(prev_tx, tx, secs);
            total_down += rx;
            total_up += tx;
            let traffic = rx.saturating_add(tx);
            if busiest.is_none_or(|(_, best)| traffic > best) {
                busiest = Some((name, traffic));
            }
        }

        let network = &mut self.snap.network;
        network.interface = busiest.map(|(name, _)| name.to_owned()).unwrap_or_default();
        network.push_rates(down as f32, up as f32);
        network.total_down = total_down;
        network.total_up = total_up;
        self.net_prev = totals;
    }

    fn disk_totals(&mut self) -> HashMap<String, (u64, u64)> {
        let Some(disks) = self.disks.as_mut() else {
            return HashMap::new();
        };
        disks.refresh_specifics(true, disk_refresh_kind());
        disks
            .iter()
            .map(|disk| {
                let usage = disk.usage();
                (
                    disk.name().to_string_lossy().into_owned(),
                    (usage.total_read_bytes, usage.total_written_bytes),
                )
            })
            .collect()
    }

    fn sample_disks(&mut self, secs: f64) {
        let totals = self.disk_totals();
        let candidates: Vec<DiskCandidate> = self
            .disks
            .iter()
            .flat_map(|disks| disks.iter())
            .map(|disk| DiskCandidate {
                device: disk.name().to_string_lossy().into_owned(),
                mount: disk.mount_point().to_string_lossy().into_owned(),
                fs: disk.file_system().to_string_lossy().into_owned(),
                total: disk.total_space(),
                used: disk.total_space().saturating_sub(disk.available_space()),
            })
            .collect();

        self.snap.disks = dedupe_disks(candidates)
            .into_iter()
            .map(|candidate| {
                let (read, write) = match (
                    totals.get(&candidate.device),
                    self.disk_prev.get(&candidate.device),
                ) {
                    (Some(&(read, write)), Some(&(prev_read, prev_write))) => {
                        (rate(prev_read, read, secs), rate(prev_write, write, secs))
                    }
                    _ => (0.0, 0.0),
                };
                Disk {
                    mount: candidate.mount,
                    total: candidate.total,
                    used: candidate.used,
                    read,
                    write,
                }
            })
            .collect();
        self.disk_prev = totals;
    }

    /// Refreshes every shard in parallel. Returns the pids each shard owns now, and each process's
    /// thread count and current name read from `/proc/<pid>/stat`.
    fn refresh_shards(&mut self) -> (Vec<Vec<Pid>>, Stats) {
        let owned = shard_pids(&list_pids(), self.shards.len());
        let mut stats = Stats::new();
        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for (shard, pids) in self.shards.iter_mut().zip(&owned) {
                handles.push(scope.spawn(move || {
                    shard.refresh_cpu_specifics(CpuRefreshKind::nothing().with_usage());
                    // Dead pids are not in `pids`; listing them makes sysinfo drop them.
                    let mut update = pids.clone();
                    let live: HashSet<Pid> = pids.iter().copied().collect();
                    update.extend(shard.processes().keys().filter(|pid| !live.contains(pid)));
                    shard.refresh_processes_specifics(
                        ProcessesToUpdate::Some(&update),
                        true,
                        process_refresh_kind(),
                    );
                    // sysinfo keeps the thread count private unless it loads every task, which costs far
                    // more. It also keeps the name from the first time it saw the process.
                    pids.iter()
                        .filter_map(|pid| {
                            let bytes = fs::read(format!("/proc/{}/stat", pid.as_u32())).ok()?;
                            let text = String::from_utf8_lossy(&bytes);
                            let fields = parse_stat(&text)?;
                            Some((pid.as_u32(), (fields.threads, fields.comm.to_owned())))
                        })
                        .collect::<Vec<_>>()
                }));
            }
            for handle in handles {
                stats.extend(handle.join().unwrap_or_default());
            }
        });
        (owned, stats)
    }

    fn sample_processes(&mut self) {
        let (owned, stats) = self.refresh_shards();
        let mut processes: Vec<Process> = Vec::new();
        for (shard, pids) in self.shards.iter().zip(&owned) {
            for process in pids.iter().filter_map(|pid| shard.process(*pid)) {
                let stat = stats.get(&process.pid().as_u32());
                let name = stat.map_or_else(|| process.name().to_string_lossy().into_owned(), |s| s.1.clone());
                let command = process
                    .cmd()
                    .iter()
                    .map(|part| part.to_string_lossy())
                    .collect::<Vec<_>>()
                    .join(" ");
                let uid = process.user_id().map(|uid| **uid);
                processes.push(Process {
                    pid: process.pid().as_u32(),
                    parent: process.parent().map(Pid::as_u32),
                    start: process.start_time(),
                    command: if command.is_empty() {
                        name.clone()
                    } else {
                        command
                    },
                    name,
                    user: uid.map_or_else(String::new, |uid| {
                        self.users
                            .get(&uid)
                            .cloned()
                            .unwrap_or_else(|| uid.to_string())
                    }),
                    cpu: process_cpu_share(process.cpu_usage(), self.cores),
                    memory: process.memory(),
                    threads: stat.map_or(0, |s| s.0),
                });
            }
        }
        processes.sort_by(|a, b| b.cpu.total_cmp(&a.cpu).then(b.memory.cmp(&a.memory)));
        self.snap.processes = processes;
    }
}

impl Collector {
    /// Reads `/proc/<pid>` on demand. `None` means the process is gone, or `expect_start` shows the pid now belongs to another process.
    pub fn details(&mut self, pid: u32, expect_start: Option<u64>) -> Option<Details> {
        let root = PathBuf::from(format!("/proc/{pid}"));
        let status = parse_status(&fs::read_to_string(root.join("status")).ok()?);
        let start = parse_stat_start(&fs::read_to_string(root.join("stat")).ok()?)?;
        if expect_start.is_some_and(|expected| expected != start) {
            return None;
        }
        let now = Instant::now();
        let io = fs::read_to_string(root.join("io")).ok().as_deref().and_then(parse_io);
        let (read_rate, write_rate) = match (io, self.detail_prev.as_ref()) {
            (Some((read, write)), Some(prev)) if prev.pid == pid && prev.start == start => {
                let secs = now.duration_since(prev.at).as_secs_f64();
                (Some(rate(prev.read, read, secs)), Some(rate(prev.write, write, secs)))
            }
            _ => (None, None),
        };
        self.detail_prev = io.map(|(read, write)| DetailPrev { pid, start, at: now, read, write });

        let ticks = rustix::param::clock_ticks_per_second().max(1);
        let uptime = fs::read_to_string("/proc/uptime").ok().as_deref().and_then(parse_uptime);
        let parent = status.ppid.filter(|p| *p > 0).map(|ppid| {
            let comm = read_trimmed(Path::new(&format!("/proc/{ppid}/comm"))).unwrap_or_default();
            (ppid, strip_controls(&comm))
        });
        let name = strip_controls(&status.name);
        let command = fs::read(root.join("cmdline")).ok().map(|raw| parse_cmdline(&raw)).unwrap_or_default();
        Some(Details {
            pid,
            start,
            state: status.state,
            user: status.uid.map_or_else(String::new, |uid| {
                strip_controls(&self.users.get(&uid).cloned().unwrap_or_else(|| uid.to_string()))
            }),
            parent,
            elapsed_secs: uptime.map(|up| elapsed_since(up, start, ticks)),
            threads: status.threads,
            memory: status.rss_kib.saturating_mul(1024),
            read_rate,
            write_rate,
            read_total: io.map(|io| io.0),
            write_total: io.map(|io| io.1),
            cwd: fs::read_link(root.join("cwd")).ok().map(|p| strip_controls(&p.to_string_lossy())),
            command: if command.is_empty() { name.clone() } else { command },
            name,
        })
    }
}

impl Default for Collector {
    fn default() -> Self {
        Self::new()
    }
}

/// Sends TERM, or KILL when `force`. `start` (from the row) guards against a pid that the kernel gave to a
/// new process. The name is no guard: a process can change it.
pub fn kill(pid: u32, start: u64, force: bool) -> Result<(), String> {
    if pid <= 1 {
        return Err(format!("refusing to signal pid {pid}"));
    }
    let raw = i32::try_from(pid).map_err(|_| format!("invalid pid {pid}"))?;
    let target = rustix::process::Pid::from_raw(raw).ok_or_else(|| format!("invalid pid {pid}"))?;

    let stat = fs::read_to_string(format!("/proc/{pid}/stat"))
        .map_err(|err| format!("process {pid} is gone: {err}"))?;
    let boot = System::boot_time().map_err(|err| format!("cannot read the boot time: {err}"))?;
    let ticks = rustix::param::clock_ticks_per_second();
    if !same_process(&stat, start, ticks, boot) {
        return Err(format!("pid {pid} is no longer the process you chose"));
    }

    let signal = if force {
        rustix::process::Signal::KILL
    } else {
        rustix::process::Signal::TERM
    };
    rustix::process::kill_process(target, signal).map_err(|err| format!("signal failed: {err}"))
}

// ---- pure helpers ----

/// Control characters would move the cursor or set the title when printed.
fn strip_controls(text: &str) -> String {
    text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().trim().to_owned()
}

#[derive(Debug, Default, PartialEq)]
struct StatusInfo {
    name: String,
    state: String,
    uid: Option<u32>,
    ppid: Option<u32>,
    threads: Option<u32>,
    rss_kib: u64,
}

/// Thread count and current name by pid.
type Stats = HashMap<u32, (u32, String)>;

struct StatFields<'a> {
    comm: &'a str,
    threads: u32,
}

/// The name (field 2) and thread count (field 20) of `/proc/<pid>/stat`. The name can hold spaces and
/// parentheses, so it runs from the first `(` to the last `)` and the other fields follow it.
fn parse_stat(text: &str) -> Option<StatFields<'_>> {
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    let comm = text.get(open + 1..close)?;
    // After the name: state is field 3, so field 20 is the 18th token.
    let threads = text[close + 1..].split_ascii_whitespace().nth(17)?.parse().ok()?;
    Some(StatFields { comm, threads })
}

/// True when `stat` (from `/proc/<pid>/stat`) is the process that started at `start`, in the seconds
/// sysinfo reports: field 22 in ticks, divided by the tick rate, plus the boot time. The name is not part
/// of the identity, because a process can change it.
fn same_process(stat: &str, start: u64, ticks_per_sec: u64, boot_time: u64) -> bool {
    parse_stat_start(stat).is_some_and(|ticks| ticks / ticks_per_sec.max(1) + boot_time == start)
}

/// Reads `/proc/<pid>/status`. Missing lines leave the field empty.
fn parse_status(text: &str) -> StatusInfo {
    let mut info = StatusInfo::default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else { continue };
        let value = value.trim();
        match key {
            "Name" => info.name = value.to_owned(),
            "State" => {
                info.state = value
                    .split_once('(')
                    .map_or(value, |(_, rest)| rest.trim_end_matches(')'))
                    .to_lowercase();
            }
            "Uid" => info.uid = value.split_whitespace().next().and_then(|v| v.parse().ok()),
            "PPid" => info.ppid = value.parse().ok(),
            "Threads" => info.threads = value.parse().ok(),
            "VmRSS" => info.rss_kib = value.split_whitespace().next().and_then(|v| v.parse().ok()).unwrap_or(0),
            _ => {}
        }
    }
    info
}

/// Field 22 of `/proc/<pid>/stat`. The name in field 2 may hold spaces and brackets, so count from its last `)`.
fn parse_stat_start(text: &str) -> Option<u64> {
    let (_, rest) = text.rsplit_once(')')?;
    rest.split_whitespace().nth(19)?.parse().ok()
}

/// (read_bytes, write_bytes) from `/proc/<pid>/io`.
fn parse_io(text: &str) -> Option<(u64, u64)> {
    let field = |key: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix(':'))
            .and_then(|v| v.trim().parse::<u64>().ok())
    };
    Some((field("read_bytes")?, field("write_bytes")?))
}

fn parse_uptime(text: &str) -> Option<f64> {
    text.split_whitespace().next()?.parse().ok()
}

fn elapsed_since(uptime_secs: f64, start_ticks: u64, ticks_per_sec: u64) -> u64 {
    let started = start_ticks as f64 / ticks_per_sec.max(1) as f64;
    (uptime_secs - started).max(0.0) as u64
}

/// Arguments are split by NUL bytes.
fn parse_cmdline(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    let joined = text.split('\0').filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ");
    strip_controls(&joined)
}

fn list_pids() -> Vec<Pid> {
    fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
        .map(Pid::from_u32)
        .collect()
}

/// A pid always lands in the same shard, so a shard's cpu deltas stay valid between samples.
fn shard_pids(pids: &[Pid], shards: usize) -> Vec<Vec<Pid>> {
    let shards = shards.max(1);
    let mut result = vec![Vec::new(); shards];
    for pid in pids {
        result[pid.as_u32() as usize % shards].push(*pid);
    }
    result
}

/// Counters can reset (interface down, device swap), so a drop gives zero, not a wrap.
fn rate(prev: u64, cur: u64, secs: f64) -> f64 {
    if secs <= 0.0 {
        return 0.0;
    }
    cur.saturating_sub(prev) as f64 / secs
}

fn percent(part: u64, total: u64) -> f32 {
    if total == 0 {
        return 0.0;
    }
    (part as f64 / total as f64 * 100.0).clamp(0.0, 100.0) as f32
}

/// sysinfo reports 100 per fully used core, so divide to get a share of the machine.
fn process_cpu_share(raw: f32, cores: usize) -> f32 {
    if !raw.is_finite() {
        return 0.0;
    }
    (raw / cores.max(1) as f32).clamp(0.0, 100.0)
}

fn mean_u64(values: &[u64]) -> u64 {
    if values.is_empty() {
        return 0;
    }
    values.iter().sum::<u64>() / values.len() as u64
}

/// Bytes of Cached + SReclaimable.
fn parse_meminfo_cached(text: &str) -> u64 {
    let kib = |key: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix(':'))
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0)
    };
    (kib("Cached") + kib("SReclaimable")) * 1024
}

fn read_cached_memory() -> u64 {
    fs::read_to_string("/proc/meminfo")
        .map(|text| parse_meminfo_cached(&text))
        .unwrap_or(0)
}

/// Received and sent bytes of each interface, from `/proc/net/dev`.
fn parse_net_dev(text: &str) -> HashMap<String, (u64, u64)> {
    text.lines()
        .filter_map(|line| {
            // An alias such as `eth0:1` holds a colon too.
            let (name, counters) = line.rsplit_once(':')?;
            let mut fields = counters.split_whitespace().map(str::parse::<u64>);
            let received = fields.next()?.ok()?;
            let sent = fields.nth(7)?.ok()?;
            Some((name.trim().to_owned(), (received, sent)))
        })
        .collect()
}

/// One read for all interfaces. sysinfo opens ten files for each one, which was most of the recorder's CPU time.
fn net_totals() -> HashMap<String, (u64, u64)> {
    fs::read("/proc/net/dev")
        .map(|bytes| parse_net_dev(&String::from_utf8_lossy(&bytes)))
        .unwrap_or_default()
}

fn is_virtual_iface(name: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "lo",
        "docker",
        "veth",
        "br-",
        "br0",
        "virbr",
        "tun",
        "tap",
        "tailscale",
        "wg",
        "zt",
        "vmnet",
        "vboxnet",
        "vnet",
        "cni",
        "flannel",
        "cali",
        "podman",
        "dummy",
        "ifb",
        "bond",
        "lxc",
        "lxd",
        "kube",
        "utun",
    ];
    PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

/// Linux lists a `device` link only for interfaces backed by hardware.
fn iface_is_physical(name: &str) -> bool {
    Path::new("/sys/class/net")
        .join(name)
        .join("device")
        .exists()
}

/// Returns indexes into `ifaces` (name, has hardware device): physical ones, else all but `lo`.
fn select_interfaces(ifaces: &[(&str, bool)]) -> Vec<usize> {
    let physical: Vec<usize> = ifaces
        .iter()
        .enumerate()
        .filter(|(_, (name, has_device))| *has_device && !is_virtual_iface(name))
        .map(|(index, _)| index)
        .collect();
    if !physical.is_empty() {
        return physical;
    }
    ifaces
        .iter()
        .enumerate()
        .filter(|(_, (name, _))| *name != "lo")
        .map(|(index, _)| index)
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
struct DiskCandidate {
    device: String,
    mount: String,
    fs: String,
    total: u64,
    used: u64,
}

fn is_real_fs(fs: &str) -> bool {
    const PSEUDO: &[&str] = &[
        "tmpfs",
        "devtmpfs",
        "proc",
        "sysfs",
        "overlay",
        "squashfs",
        "cgroup",
        "cgroup2",
        "devpts",
        "securityfs",
        "efivarfs",
        "bpf",
        "configfs",
        "debugfs",
        "tracefs",
        "fusectl",
        "autofs",
        "mqueue",
        "hugetlbfs",
        "nsfs",
        "ramfs",
        "pstore",
        "binfmt_misc",
        "iso9660",
        "fuse.portal",
        "fuse.gvfsd-fuse",
    ];
    !fs.is_empty() && !PSEUDO.contains(&fs)
}

/// One entry per device (btrfs subvolumes and bind mounts share one), shortest mount path wins.
fn dedupe_disks(candidates: Vec<DiskCandidate>) -> Vec<DiskCandidate> {
    let mut by_device: HashMap<String, DiskCandidate> = HashMap::new();
    for candidate in candidates
        .into_iter()
        .filter(|candidate| is_real_fs(&candidate.fs) && candidate.total > 0)
    {
        match by_device.get(&candidate.device) {
            Some(best)
                if (best.mount.len(), &best.mount) <= (candidate.mount.len(), &candidate.mount) => {
            }
            _ => {
                by_device.insert(candidate.device.clone(), candidate);
            }
        }
    }
    let mut result: Vec<DiskCandidate> = by_device.into_values().collect();
    result.sort_by(|a, b| a.mount.cmp(&b.mount));
    result
}

fn millidegrees_to_celsius(text: &str) -> Option<f32> {
    let value: i64 = text.trim().parse().ok()?;
    Some(value as f32 / 1000.0)
}

fn microwatts_to_watts(text: &str) -> Option<f32> {
    let value: u64 = text.trim().parse().ok()?;
    Some(value as f32 / 1_000_000.0)
}

fn parse_hex_id(text: &str) -> Option<u16> {
    u16::from_str_radix(text.trim().trim_start_matches("0x"), 16).ok()
}

/// Looks up `device` under `vendor` in pci.ids text and keeps the bracketed marketing name.
fn parse_pci_name(text: &str, vendor: u16, device: u16) -> Option<String> {
    let vendor_key = format!("{vendor:04x}  ");
    let device_key = format!("{device:04x}  ");
    let mut in_vendor = false;
    for line in text.lines() {
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if !line.starts_with('\t') {
            in_vendor = line.starts_with(&vendor_key);
            continue;
        }
        if !in_vendor {
            continue;
        }
        if let Some(name) = line
            .strip_prefix('\t')
            .and_then(|rest| rest.strip_prefix(&device_key))
        {
            return Some(short_pci_name(name.trim()));
        }
    }
    None
}

fn short_pci_name(name: &str) -> String {
    match (name.find('['), name.rfind(']')) {
        (Some(start), Some(end)) if start < end => name[start + 1..end].trim().to_owned(),
        _ => name.to_owned(),
    }
}

fn is_cpu_sensor(chip: &str, label: &str) -> bool {
    (chip == "k10temp" && label == "Tctl") || (chip == "coretemp" && label.starts_with("Package"))
}

// ---- sysfs access ----

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_owned())
}

fn read_u64(path: &Path) -> Option<u64> {
    read_trimmed(path)?.parse().ok()
}

fn cpu_temp_discover(hwmon_root: &Path) -> Option<PathBuf> {
    for chip in fs::read_dir(hwmon_root).ok()?.flatten() {
        let dir = chip.path();
        let Some(chip_name) = read_trimmed(&dir.join("name")) else {
            continue;
        };
        for index in 1..=16 {
            let Some(label) = read_trimmed(&dir.join(format!("temp{index}_label"))) else {
                continue;
            };
            if is_cpu_sensor(&chip_name, &label) {
                return Some(dir.join(format!("temp{index}_input")));
            }
        }
    }
    None
}

/// Finds temp1_input and power1_average/power1_input; absent while a card sleeps, so callers retry.
fn hwmon_paths(device: &Path) -> (Option<PathBuf>, Option<PathBuf>) {
    let Ok(entries) = fs::read_dir(device.join("hwmon")) else {
        return (None, None);
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        let temp = Some(dir.join("temp1_input")).filter(|path| path.exists());
        let power = ["power1_average", "power1_input"]
            .iter()
            .map(|file| dir.join(file))
            .find(|path| path.exists());
        if temp.is_some() || power.is_some() {
            return (temp, power);
        }
    }
    (None, None)
}

/// How long to leave an idle card alone so that it can sleep. `None` if it cannot sleep: runtime power
/// management is off, or the card drives a display. `device` is `/sys/class/drm/cardN/device`.
fn gpu_pause(device: &Path) -> Option<Duration> {
    if read_trimmed(&device.join("power/control")).as_deref() != Some("auto") {
        return None;
    }
    let card = device.parent()?;
    let prefix = format!("{}-", card.file_name()?.to_string_lossy());
    let drives_display = fs::read_dir(card.parent()?).into_iter().flatten().flatten().any(|entry| {
        entry.file_name().to_string_lossy().starts_with(&prefix)
            && read_trimmed(&entry.path().join("enabled")).as_deref() == Some("enabled")
    });
    if drives_display {
        return None;
    }
    let delay = read_u64(&device.join("power/autosuspend_delay_ms")).unwrap_or(5000);
    // The kernel suspends the card some time after the delay, so the next read must come later still.
    Some(Duration::from_millis(delay.saturating_add(2000)))
}

/// Finds AMD cards, fills `snap.gpus` ordered by VRAM descending and returns matching sources.
fn gpu_discover(drm_root: &Path, pci_ids: &str, snap: &mut Snapshot) -> Vec<GpuSource> {
    let Ok(entries) = fs::read_dir(drm_root) else {
        return Vec::new();
    };
    let mut found: Vec<(u64, GpuSource, Gpu)> = Vec::new();
    for entry in entries.flatten() {
        let file_name = entry.file_name().to_string_lossy().into_owned();
        let is_card = file_name
            .strip_prefix("card")
            .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_digit()));
        if !is_card {
            continue;
        }
        let device = entry.path().join("device");
        let Some(vendor) =
            read_trimmed(&device.join("vendor")).and_then(|text| parse_hex_id(&text))
        else {
            continue;
        };
        if vendor != AMD_VENDOR {
            continue;
        }
        let vram = read_u64(&device.join("mem_info_vram_total")).unwrap_or(0);
        let name = read_trimmed(&device.join("device"))
            .and_then(|text| parse_hex_id(&text))
            .and_then(|id| parse_pci_name(pci_ids, vendor, id))
            .unwrap_or_else(|| "AMD GPU".to_owned());
        let (hwmon_temp, hwmon_power) = hwmon_paths(&device);
        found.push((
            vram,
            GpuSource {
                device,
                hwmon_temp,
                hwmon_power,
                rest: GpuRest::default(),
            },
            Gpu {
                name,
                vram_total: vram,
                ..Gpu::default()
            },
        ));
    }
    found.sort_by_key(|entry| std::cmp::Reverse(entry.0));

    let mut sources = Vec::new();
    for (_, source, gpu) in found {
        sources.push(source);
        snap.gpus.push(gpu);
    }
    sources
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(device: &str, mount: &str, fs: &str, total: u64) -> DiskCandidate {
        DiskCandidate {
            device: device.into(),
            mount: mount.into(),
            fs: fs.into(),
            total,
            used: 0,
        }
    }

    #[test]
    fn shards_are_stable_and_complete() {
        let pids: Vec<Pid> = (1..=10).map(Pid::from_u32).collect();
        let shards = shard_pids(&pids, 3);
        assert_eq!(shards.iter().map(Vec::len).sum::<usize>(), 10);
        assert!(shards[1].contains(&Pid::from_u32(4)));
        assert_eq!(shard_pids(&pids, 0).len(), 1);
    }

    #[test]
    fn rate_divides_by_elapsed() {
        assert_eq!(rate(1000, 3000, 2.0), 1000.0);
        assert_eq!(rate(0, 500, 0.5), 1000.0);
    }

    #[test]
    fn rate_survives_counter_reset_and_bad_time() {
        assert_eq!(rate(5000, 100, 1.0), 0.0);
        assert_eq!(rate(0, 100, 0.0), 0.0);
    }

    #[test]
    fn percent_handles_zero_total() {
        assert_eq!(percent(5, 0), 0.0);
        assert_eq!(percent(50, 200), 25.0);
        assert_eq!(percent(300, 200), 100.0);
    }

    #[test]
    fn process_cpu_is_share_of_machine() {
        assert_eq!(process_cpu_share(400.0, 8), 50.0);
        assert_eq!(process_cpu_share(900.0, 8), 100.0);
        assert_eq!(process_cpu_share(f32::NAN, 8), 0.0);
        assert_eq!(process_cpu_share(50.0, 0), 50.0);
    }

    #[test]
    fn meminfo_cached_adds_sreclaimable() {
        let text = "MemTotal:       100 kB\nCached:        2000 kB\nSwapCached:     999 kB\nSReclaimable:   500 kB\n";
        assert_eq!(parse_meminfo_cached(text), 2500 * 1024);
        assert_eq!(parse_meminfo_cached(""), 0);
    }

    /// A `/sys/class/drm` with one card. Removed on drop.
    struct FakeDrm(PathBuf);

    impl FakeDrm {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("otop-drm-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            let drm = Self(root);
            drm.set("card1/device/vendor", "0x1002");
            drm.set("card1/device/gpu_busy_percent", "0");
            drm.set("card1/device/power/control", "auto");
            drm.set("card1/device/power/runtime_status", "active");
            drm.set("card1/device/power/autosuspend_delay_ms", "3000");
            drm.set("card1-DP-1/enabled", "disabled");
            drm
        }

        fn set(&self, file: &str, text: &str) {
            let path = self.0.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, format!("{text}\n")).unwrap();
        }

        fn source(&self) -> GpuSource {
            gpu_discover(&self.0, "", &mut Snapshot::default()).remove(0)
        }

        fn pause(&self) -> Option<Duration> {
            gpu_pause(&self.0.join("card1/device"))
        }
    }

    impl Drop for FakeDrm {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn an_idle_card_that_can_sleep_is_left_alone_for_the_pause() {
        let (start, pause) = (Instant::now(), Some(Duration::from_secs(7)));
        let at = |secs| start + Duration::from_secs(secs);
        let mut rest = GpuRest::default();
        assert!(rest.may_read(false, at(0)));
        rest.after_read(30, pause, at(0));
        assert!(rest.may_read(false, at(1)), "a busy card is read each second");
        rest.after_read(0, pause, at(1));
        assert!((2..8).all(|secs| !rest.may_read(false, at(secs))));
        assert!(rest.may_read(false, at(8)));
        rest.after_read(0, None, at(8));
        assert!(rest.may_read(false, at(9)), "a card that cannot sleep is read each second");
    }

    #[test]
    fn a_sleeping_card_is_not_read_and_one_that_wakes_is_read_at_once() {
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        let mut rest = GpuRest::default();
        rest.after_read(0, Some(Duration::from_secs(60)), at(0));
        assert!(!rest.may_read(true, at(5)));
        assert!(rest.may_read(false, at(6)));
        assert!(!rest.may_read(true, at(90)), "asleep wins when the pause is over");
    }

    #[test]
    fn only_a_card_with_runtime_pm_and_no_display_can_sleep() {
        let drm = FakeDrm::new("pause");
        assert_eq!(drm.pause(), Some(Duration::from_secs(5)));
        drm.set("card10-DP-1/enabled", "enabled");
        assert_eq!(drm.pause(), Some(Duration::from_secs(5)), "the display of another card");
        for bad in ["-1", "junk", ""] {
            drm.set("card1/device/power/autosuspend_delay_ms", bad);
            assert_eq!(drm.pause(), Some(Duration::from_secs(7)), "{bad:?}");
        }
        drm.set("card1-HDMI-A-1/enabled", "enabled");
        assert_eq!(drm.pause(), None);
        drm.set("card1-HDMI-A-1/enabled", "disabled");
        drm.set("card1/device/power/control", "on");
        assert_eq!(drm.pause(), None);
    }

    #[test]
    fn the_recorder_lets_an_idle_card_sleep() {
        let drm = FakeDrm::new("light");
        let mut source = drm.source();
        let start = Instant::now();
        let mut usage = |secs| source.light_usage(start + Duration::from_secs(secs));
        assert_eq!(usage(0), 0.0);
        // The value shows whether the file was read.
        drm.set("card1/device/gpu_busy_percent", "40");
        assert_eq!((usage(1), usage(4)), (0.0, 0.0));
        assert_eq!((usage(5), usage(6)), (40.0, 40.0));
        drm.set("card1/device/power/runtime_status", "suspended");
        assert_eq!(usage(7), 0.0);
        drm.set("card1/device/power/runtime_status", "active");
        drm.set("card1/device/gpu_busy_percent", "0");
        drm.set("card1-DP-1/enabled", "enabled");
        assert_eq!(usage(8), 0.0);
        drm.set("card1/device/gpu_busy_percent", "55");
        assert_eq!(usage(9), 55.0, "a card with a display is read each second");
    }

    #[test]
    fn net_dev_gives_received_and_sent_bytes() {
        let text = "Inter-|   Receive                                                |  Transmit\n \
             face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n    \
             lo:     100       2    0    0    0     0          0         0      200       2    0    0    0     0       0          0\n\
            enp5s0:18446744073709551615 9 1 2 3 4 5 6 777 8 0 0 0 0 0 0\n\
            eth0:1: 5 0 0 0 0 0 0 0 6 0 0 0 0 0 0 0\nbad: 1 2\n";
        let got = parse_net_dev(text);
        assert_eq!(got.len(), 3, "{got:?}");
        assert_eq!(got["lo"], (100, 200));
        assert_eq!(got["enp5s0"], (u64::MAX, 777));
        assert_eq!(got["eth0:1"], (5, 6));
    }

    #[test]
    fn net_totals_know_the_interfaces_of_this_machine() {
        let live = net_totals();
        for entry in fs::read_dir("/sys/class/net").into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            // `bonding_masters` is a file, not an interface.
            if entry.path().join("statistics").exists() {
                assert!(live.contains_key(&name), "{name} is missing");
            }
        }
    }

    #[test]
    fn interfaces_prefer_physical() {
        let ifaces = [
            ("br-1234", false),
            ("docker0", false),
            ("enp10s0", true),
            ("lo", false),
            ("veth1", false),
            ("wlan0", true),
        ];
        assert_eq!(select_interfaces(&ifaces), vec![2, 5]);
    }

    #[test]
    fn interfaces_fall_back_to_all_but_loopback() {
        let ifaces = [("eth0", false), ("lo", false), ("tun0", false)];
        assert_eq!(select_interfaces(&ifaces), vec![0, 2]);
        assert!(select_interfaces(&[("lo", false)]).is_empty());
    }

    #[test]
    fn virtual_names_are_recognised() {
        for name in [
            "lo",
            "docker0",
            "veth2eed350",
            "br-044e438b1c13",
            "virbr0",
            "tun0",
            "tap1",
        ] {
            assert!(is_virtual_iface(name), "{name}");
        }
        for name in ["enp10s0", "wlan0", "eth0"] {
            assert!(!is_virtual_iface(name), "{name}");
        }
    }

    #[test]
    fn disks_dedupe_by_device_and_prefer_short_mount() {
        let list = vec![
            candidate("/dev/sda2", "/home", "btrfs", 100),
            candidate("/dev/sda2", "/", "btrfs", 100),
            candidate("/dev/sda2", "/var/log", "btrfs", 100),
            candidate("/dev/sdb1", "/mnt/games", "ext4", 50),
            candidate("tmpfs", "/run", "tmpfs", 10),
            candidate("overlay", "/var/lib/docker/x", "overlay", 10),
            candidate("/dev/sdc1", "/mnt/empty", "ext4", 0),
        ];
        let result = dedupe_disks(list);
        let mounts: Vec<&str> = result.iter().map(|d| d.mount.as_str()).collect();
        assert_eq!(mounts, vec!["/", "/mnt/games"]);
    }

    #[test]
    fn millidegrees_and_microwatts() {
        assert_eq!(millidegrees_to_celsius("45500\n"), Some(45.5));
        assert_eq!(millidegrees_to_celsius("junk"), None);
        assert_eq!(microwatts_to_watts("25000000"), Some(25.0));
        assert_eq!(microwatts_to_watts(""), None);
    }

    #[test]
    fn hex_ids_parse() {
        assert_eq!(parse_hex_id("0x1002\n"), Some(0x1002));
        assert_eq!(parse_hex_id("73bf"), Some(0x73bf));
        assert_eq!(parse_hex_id("zz"), None);
    }

    #[test]
    fn pci_name_comes_from_bracket() {
        let text = "# comment\n\
1002  Advanced Micro Devices, Inc. [AMD/ATI]\n\
\t164e  Raphael [Radeon 610M]\n\
\t\t1002 164e  Subsystem name\n\
\t73bf  Navi 21 [Radeon RX 6800/6800 XT / 6900 XT]\n\
\t7777  Plain Name\n\
1003  Other Vendor\n\
\t73bf  PCI-8517 FlexRay\n";
        assert_eq!(
            parse_pci_name(text, 0x1002, 0x164e).as_deref(),
            Some("Radeon 610M")
        );
        assert_eq!(
            parse_pci_name(text, 0x1002, 0x73bf).as_deref(),
            Some("Radeon RX 6800/6800 XT / 6900 XT")
        );
        assert_eq!(
            parse_pci_name(text, 0x1002, 0x7777).as_deref(),
            Some("Plain Name")
        );
        assert_eq!(parse_pci_name(text, 0x1002, 0x9999), None);
    }

    #[test]
    fn cpu_sensor_labels() {
        assert!(is_cpu_sensor("k10temp", "Tctl"));
        assert!(is_cpu_sensor("coretemp", "Package id 0"));
        assert!(!is_cpu_sensor("coretemp", "Core 0"));
        assert!(!is_cpu_sensor("nvme", "Composite"));
    }

    #[test]
    fn kill_refuses_pid_zero_and_one() {
        assert!(kill(0, 0, false).is_err());
        assert!(kill(1, 0, true).is_err());
    }

    #[test]
    fn identity_is_pid_plus_start_time_not_the_name() {
        let tail = "S 1 2 3 0 -1 4 5 6 7 8 9 10 11 12 13 14 15 500 5000 100";
        let stat = format!("7 (renamed (odd) name) {tail}");
        // 5000 ticks at 100 per second is 50 s after boot.
        assert!(same_process(&stat, 1_050, 100, 1_000));
        assert!(!same_process(&stat, 1_051 + 5, 100, 1_000));
        assert!(!same_process("7 (x", 1_050, 100, 1_000));
    }

    #[test]
    fn kill_refuses_a_wrong_start_time_without_signalling() {
        let err = kill(std::process::id(), 1, false).unwrap_err();
        assert!(err.contains("no longer"), "{err}");
    }

    #[test]
    fn a_renamed_process_shows_its_current_name() {
        let script = "import ctypes,sys\nl=ctypes.CDLL(None)\nl.prctl(15,b'oldname',0,0,0)\nprint('a',flush=True)\nsys.stdin.readline()\nl.prctl(15,b'newname',0,0,0)\nprint('b',flush=True)\nsys.stdin.readline()\n";
        let Ok(mut child) = std::process::Command::new("python3")
            .args(["-c", script])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
        else {
            return;
        };
        let pid = child.id();
        let mut stdin = child.stdin.take().expect("stdin");
        let mut out = std::io::BufReader::new(child.stdout.take().expect("stdout"));
        let mut line = String::new();
        let name_of = |c: &mut Collector| {
            c.sample().processes.iter().find(|p| p.pid == pid).map(|p| p.name.clone())
        };
        let mut c = Collector::new();
        std::io::BufRead::read_line(&mut out, &mut line).expect("ready");
        let before = name_of(&mut c);
        std::io::Write::write_all(&mut stdin, b"go\n").expect("go");
        line.clear();
        std::io::BufRead::read_line(&mut out, &mut line).expect("renamed");
        let after = name_of(&mut c);
        drop(stdin);
        let _ = child.wait();
        assert_eq!(before.as_deref(), Some("oldname"));
        assert_eq!(after.as_deref(), Some("newname"));
    }

    #[test]
    fn two_samples_are_sane() {
        let mut collector = Collector::new();
        std::thread::sleep(std::time::Duration::from_millis(400));
        collector.sample();
        std::thread::sleep(std::time::Duration::from_millis(400));
        let snap = collector.sample();

        assert!(snap.cpu.usage.last() >= 0.0 && snap.cpu.usage.last() <= 100.0);
        assert!(!snap.cpu.cores.is_empty());
        assert!(snap.memory.total > 0 && snap.memory.used <= snap.memory.total);
        assert_eq!(snap.memory.usage.values().len(), 2);
        assert!(snap.network.down.last() >= 0.0);
        assert!(!snap.processes.is_empty());
        assert!(
            snap.processes
                .iter()
                .all(|p| (0.0..=100.0).contains(&p.cpu))
        );
        assert!(
            snap.processes
                .iter()
                .any(|p| p.pid == std::process::id() && !p.user.is_empty())
        );
        assert!(snap.disks.iter().all(|d| d.used <= d.total));
    }

    #[test]
    fn the_recorder_reads_resources_but_no_processes_or_disks() {
        let mut full = Collector::new();
        full.sample();
        let mut light = Collector::resources_only();
        light.sample_resources();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let values = light.sample_resources();
        assert_eq!(light.machine(), full.machine(), "otop must accept the file of its own recorder");
        assert_eq!(values.len(), light.machine().values());
        assert!(values.iter().all(|v| v.is_finite()));
        assert!(light.snap.memory.usage.last() > 0.0);
        assert!(light.snap.processes.is_empty() && light.snap.disks.is_empty());
    }

    #[test]
    fn a_live_sample_replaces_the_provisional_one_after_recorded_history() {
        let mut c = Collector::new();
        c.sample();
        let width = c.machine().values();
        c.insert_history(&[vec![33.0; width], vec![44.0; width]]);
        assert_eq!(c.snap.cpu.usage.values().len(), 3);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let usage: Vec<f32> = c.sample().cpu.usage.values().collect();
        assert_eq!((usage.len(), usage[0], usage[1]), (3, 33.0, 44.0));
        assert_eq!(c.sample().cpu.usage.values().len(), 4);

        let mut plain = Collector::new();
        plain.sample();
        plain.insert_history(&[]);
        assert_eq!(plain.sample().cpu.usage.values().len(), 2, "no history changes nothing");
    }

    #[test]
    fn status_parses_fields() {
        let text = "Name:\tfire fox\nState:\tS (sleeping)\nPPid:\t42\nUid:\t1000\t1000\t1000\t1000\nThreads:\t17\nVmRSS:\t  2048 kB\n";
        let info = parse_status(text);
        assert_eq!(info.name, "fire fox");
        assert_eq!(info.state, "sleeping");
        assert_eq!((info.ppid, info.uid, info.threads, info.rss_kib), (Some(42), Some(1000), Some(17), 2048));
        assert_eq!(parse_status("State:\tD (disk sleep)\n").state, "disk sleep");
        assert_eq!(parse_status("garbage"), StatusInfo::default());
    }

    #[test]
    fn stat_start_survives_odd_names() {
        let tail = "S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 987654 20";
        assert_eq!(parse_stat_start(&format!("12 (a b) c) {tail}")), Some(987_654));
        assert_eq!(parse_stat_start("12 (short) S 1"), None);
        assert_eq!(parse_stat_start(""), None);
    }

    #[test]
    fn io_needs_both_counters() {
        let text = "rchar: 5\nread_bytes: 4096\nwrite_bytes: 8192\ncancelled_write_bytes: 0\n";
        assert_eq!(parse_io(text), Some((4096, 8192)));
        assert_eq!(parse_io("read_bytes: 1\n"), None);
    }

    #[test]
    fn elapsed_uses_uptime_and_ticks() {
        assert_eq!(elapsed_since(1000.0, 50_000, 100), 500);
        assert_eq!(elapsed_since(10.0, 50_000, 100), 0);
        assert_eq!(parse_uptime("1234.56 999.0\n"), Some(1234.56));
    }

    #[test]
    fn stat_fields_survive_odd_names() {
        let tail = "S 1 2 3 0 -1 4 5 6 7 8 9 10 11 12 13 14 15 42 0 100";
        let fields = |text: &str| parse_stat(text).map(|s| (s.comm.to_owned(), s.threads));
        assert_eq!(fields(&format!("7 (bash) {tail}")), Some(("bash".to_owned(), 15)));
        assert_eq!(fields(&format!("7 (a b) c) ) {tail}")), Some(("a b) c) ".to_owned(), 15)));
        assert_eq!(fields(&format!("7 (GameThread) {tail}")), Some(("GameThread".to_owned(), 15)));
        assert_eq!(fields("7 (x"), None);
        assert_eq!(fields("7 (x) S 1 2"), None);
        assert_eq!(fields(""), None);
    }

    #[test]
    fn sample_reports_threads_for_our_own_process() {
        let mut c = Collector::new();
        let snap = c.sample().clone();
        let me = snap.processes.iter().find(|p| p.pid == std::process::id()).expect("own process");
        assert!(me.threads >= 1);
    }

    #[test]
    fn cmdline_joins_and_cleans() {
        assert_eq!(parse_cmdline(b"/bin/sh\0-c\0echo \x1b[31mhi\0"), "/bin/sh -c echo  [31mhi");
        assert_eq!(parse_cmdline(b""), "");
        assert_eq!(strip_controls("a\x07b\n"), "a b");
    }

    #[test]
    fn details_read_our_own_process() {
        let mut c = Collector::new();
        let pid = std::process::id();
        let first = c.details(pid, None).expect("own process");
        assert_eq!(first.pid, pid);
        assert!(first.memory > 0 && first.threads.unwrap_or(0) >= 1);
        assert!(first.read_rate.is_none());
        assert!(first.cwd.is_some() && !first.command.is_empty());
        assert!(first.parent.is_some());
        let second = c.details(pid, Some(first.start)).expect("again");
        assert!(second.read_rate.is_some());
        assert!(c.details(pid, Some(first.start + 1)).is_none(), "start time mismatch means pid reuse");
        assert!(c.details(u32::MAX - 1, None).is_none());
    }

    /// Run with `cargo test --release -- --ignored --nocapture sample_timing`.
    #[test]
    #[ignore]
    fn sample_timing() {
        let mut c = Collector::new();
        c.sample();
        let mut times: Vec<f64> = (0..30)
            .map(|_| {
                std::thread::sleep(std::time::Duration::from_millis(50));
                let start = std::time::Instant::now();
                std::hint::black_box(c.sample());
                start.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        times.sort_by(f64::total_cmp);
        println!("sample(): {} procs, min {:.2} ms, median {:.2} ms, max {:.2} ms", c.sample().processes.len(), times[0], times[15], times[29]);
    }
}
