//! Deterministic fake data for `--demo`, screenshots and tests.

use crate::sample::{Cpu, Details, Disk, Gpu, Host, Memory, Network, Process, Series, Snapshot};

const GIB: u64 = 1 << 30;

/// Small linear congruential generator so the same seed gives the same machine.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 40) as f32) / (1u64 << 24) as f32
    }
}

const PINNED: usize = 5;

fn wave(t: f32, period: f32, phase: f32) -> f32 {
    ((t / period + phase).sin() * 0.5 + 0.5).clamp(0.0, 1.0)
}

/// A program that runs for a while and ends, so the history shows a program that is no longer there.
const ENDING_PID: u32 = 2900;
const ENDING_FROM: u32 = 270;
const ENDING_TO: u32 = 325;
const ENDS_AT: u32 = 330;

/// A smooth bump of `width` samples that repeats every `period` samples, centred on `center`. 0..=1.
fn pulse(t: f32, period: f32, center: f32, width: f32) -> f32 {
    let d = (t - center).rem_euclid(period);
    let d = if d > period / 2.0 { d - period } else { d };
    if d.abs() >= width / 2.0 {
        return 0.0;
    }
    0.5 + 0.5 * (std::f32::consts::PI * d / (width / 2.0)).cos()
}

/// Scripted peaks on top of the random drift, so the stacked view has shapes to read: a build that comes
/// in waves, the language server that follows it, a model run, and a browser that bumps now and then.
fn script(pid: u32, t: f32) -> f32 {
    match pid {
        2155 => 38.0 * pulse(t, 140.0, 75.0, 26.0),
        2156 => 24.0 * pulse(t, 140.0, 78.0, 30.0),
        2157 => 6.0 * pulse(t, 140.0, 64.0, 8.0),
        2310 => 14.0 * pulse(t, 140.0, 100.0, 30.0),
        4120 => 30.0 * pulse(t, 95.0, 40.0, 16.0),
        2180 => 14.0 * pulse(t, 53.0, 20.0, 10.0),
        2190 => 10.0 * pulse(t, 71.0, 50.0, 12.0),
        2195 => 6.0 * pulse(t, 37.0, 10.0, 8.0),
        ENDING_PID if (ENDING_FROM as f32..=ENDING_TO as f32).contains(&t) => 42.0 + 6.0 * wave(t, 5.0, 0.0),
        _ => 0.0,
    }
}

pub struct Demo {
    pub snap: Snapshot,
    t: u32,
    rng: Rng,
    /// Quiet level of each process, in the order of `snap.processes`.
    bases: Vec<f32>,
}

impl Demo {
    #[cfg(test)]
    pub fn new() -> Self {
        Self::with(false)
    }

    /// The same machine plus names that try to break the drawing.
    #[cfg(test)]
    pub fn hostile() -> Self {
        Self::with(true)
    }

    #[cfg(test)]
    fn with(hostile: bool) -> Self {
        Self::observed(hostile, &mut |_| {})
    }

    /// Like `new`, but tells `observe` about each of the samples that fill the history before the first one.
    pub fn observed(hostile: bool, observe: &mut dyn FnMut(&Snapshot)) -> Self {
        let (snap, bases) = build(hostile);
        let mut demo = Self { snap, t: 0, rng: Rng::new(7), bases };
        for _ in 0..360 {
            demo.step();
            observe(&demo.snap);
        }
        demo
    }

    pub fn sample(&mut self) -> &Snapshot {
        self.step();
        &self.snap
    }

    /// Fake `/proc` facts. Other users' processes hide io and cwd, as the real kernel does.
    pub fn details(&self, pid: u32) -> Option<Details> {
        let p = self.snap.processes.iter().find(|p| p.pid == pid)?;
        let mine = p.user == "ada";
        let building = matches!(p.name.as_str(), "cargo" | "rustc" | "cc");
        let t = f64::from(self.t);
        let wobble = 0.5 + 0.5 * (t / 5.0 + f64::from(pid)).sin();
        Some(Details {
            pid,
            start: u64::from(pid) * 1000,
            name: p.name.clone(),
            state: if p.cpu > 1.0 { "running" } else { "sleeping" }.into(),
            user: p.user.clone(),
            parent: p.parent.and_then(|id| self.snap.processes.iter().find(|q| q.pid == id)).map(|q| (q.pid, q.name.clone())),
            elapsed_secs: Some(if building { u64::from(pid) % 60 + 40 } else { u64::from(pid) * 37 % 250_000 + 90 }),
            threads: Some(p.threads),
            memory: p.memory,
            read_rate: mine.then_some(2.4e6 * wobble),
            write_rate: mine.then_some(3.1e5 * wobble),
            read_total: mine.then_some(u64::from(pid) * 400_000),
            write_total: mine.then_some(u64::from(pid) * 90_000),
            cwd: mine.then(|| "/home/ada/projects/otop".to_owned()),
            command: p.command.clone(),
        })
    }

    fn step(&mut self) {
        self.t += 1;
        let t = self.t as f32;
        let s = &mut self.snap;
        let noise = |r: &mut Rng, a: f32| (r.next() - 0.5) * a;

        if let (ENDS_AT, Some(i)) = (self.t, s.processes.iter().position(|p| p.pid == ENDING_PID)) {
            s.processes.remove(i);
            self.bases.remove(i);
        }
        for (i, p) in s.processes.iter_mut().enumerate() {
            let w = wave(t, 7.0 + i as f32, i as f32 * 1.7);
            let base = self.bases[i];
            // A fast burst on top of the slow drift, so the row graphs show shapes within 16 samples.
            let burst = wave(t, 0.9 + (i % 5) as f32 * 0.5, i as f32 * 2.1).powi(3);
            p.cpu = (base * (0.5 + w) + base * 1.6 * burst + script(p.pid, t) + noise(&mut self.rng, 0.4)).clamp(0.0, 100.0);
        }
        // CPU the samples miss: processes that start and end between two samples.
        let unsampled = 1.0 + 2.0 * wave(t, 13.0, 1.0) + 0.5 * self.rng.next();
        let sum: f32 = s.processes.iter().map(|p| p.cpu).sum();
        if sum + unsampled > 100.0 {
            let k = (100.0 - unsampled) / sum;
            s.processes.iter_mut().for_each(|p| p.cpu *= k);
        }
        let cpu = (s.processes.iter().map(|p| p.cpu).sum::<f32>() + unsampled).min(100.0);
        s.cpu.usage.push(cpu);
        // One core pinned, one busy core that hops every few samples, the rest quiet.
        let n = s.cpu.cores.len();
        let mover = (self.t as usize / 12 * 7) % n;
        let cores = (0..n)
            .map(|i| {
                let quiet = 4.0 + cpu * 0.3 * wave(t, 17.0 + i as f32, i as f32) + noise(&mut self.rng, 6.0);
                let load = if i == PINNED {
                    96.0 + noise(&mut self.rng, 6.0)
                } else if i == mover {
                    78.0 + noise(&mut self.rng, 20.0)
                } else if i == (mover + n - 7) % n && self.t % 12 < 3 {
                    45.0 + noise(&mut self.rng, 20.0)
                } else {
                    quiet
                };
                load.clamp(0.0, 100.0)
            })
            .collect();
        s.cpu.push_cores(cores);
        s.cpu.frequency_mhz = 3200 + (1900.0 * wave(t, 23.0, 1.0)) as u64;
        s.cpu.temperature_c = Some(44.0 + cpu * 0.35);

        let used = 15.0 + 8.0 * wave(t, 90.0, 0.5) + 1.5 * wave(t, 23.0, 1.0);
        s.memory.used = (used * GIB as f32) as u64;
        s.memory.available = s.memory.total - s.memory.used - 2 * GIB;
        s.memory.usage.push(used / 32.0 * 100.0);

        let g = &mut s.gpus[0];
        let load = 12.0 + 70.0 * wave(t, 55.0, 3.0) + noise(&mut self.rng, 6.0);
        g.usage.push(load.clamp(0.0, 100.0));
        g.vram_used = ((6.0 + 10.0 * wave(t, 120.0, 1.0)) * GIB as f32) as u64;
        g.temperature_c = Some(41.0 + load * 0.3);
        g.power_w = Some(35.0 + load * 2.8);
        let g2 = &mut s.gpus[1];
        g2.usage.push((4.0 + 6.0 * wave(t, 30.0, 0.0)).clamp(0.0, 100.0));

        let down = 2.4e6 * wave(t, 31.0, 0.0).powi(3) + 1.5e5 * (self.rng.next()) + if t as u32 % 70 < 6 { 9.0e6 } else { 0.0 };
        let up = 3.0e5 * wave(t, 17.0, 2.0).powi(2) + 4.0e4 * self.rng.next();
        s.network.push_rates(down, up);
        s.network.total_down += down as u64;
        s.network.total_up += up as u64;

        s.disks[0].read = f64::from(4.0e6 * wave(t, 13.0, 0.0).powi(4));
        s.disks[0].write = f64::from(1.2e6 * wave(t, 19.0, 1.0).powi(3));
        s.disks[1].read = 0.0;
        s.disks[1].write = f64::from(2.0e3 * self.rng.next());

        s.host.uptime_secs += 1;
        s.host.load = [f64::from(cpu / 100.0 * 14.0), f64::from(cpu / 100.0 * 12.0), 7.9];
    }
}

fn series_of(len: usize, f: impl Fn(usize) -> f32) -> Series {
    let mut s = Series::default();
    for i in 0..len {
        s.push(f(i));
    }
    s
}

/// One row of the fake machine: pid, parent pid (0 for none), name, command, user, MiB, threads, CPU share of the machine.
type Row = (u32, u32, &'static str, &'static str, &'static str, u32, u32, f32);

#[rustfmt::skip]
const MACHINE: &[Row] = &[
    (1, 0, "systemd", "/sbin/init", "root", 14, 1, 0.0),
    (2, 0, "kthreadd", "kthreadd", "root", 0, 1, 0.0),
    (41, 2, "kworker/u48:2-events_unbound", "kworker/u48:2-events_unbound", "root", 0, 1, 0.3),
    (612, 1, "systemd-journald", "/usr/lib/systemd/systemd-journald", "root", 98, 1, 0.1),
    (640, 1, "systemd-udevd", "/usr/lib/systemd/systemd-udevd", "root", 24, 1, 0.0),
    (720, 1, "systemd-logind", "/usr/lib/systemd/systemd-logind", "root", 12, 1, 0.0),
    (731, 1, "dbus-daemon", "/usr/bin/dbus-daemon --system --address=systemd: --nofork", "dbus", 8, 1, 0.0),
    (745, 1, "NetworkManager", "/usr/bin/NetworkManager --no-daemon", "root", 38, 4, 0.1),
    (752, 1, "sshd", "sshd: /usr/bin/sshd -D [listener] 0 of 10-100 startups", "root", 9, 1, 0.0),
    (760, 1, "containerd", "/usr/bin/containerd", "root", 64, 18, 0.2),
    (790, 1, "dockerd", "/usr/bin/dockerd -H fd:// --containerd=/run/containerd/containerd.sock", "root", 182, 22, 0.4),
    (3001, 790, "docker-proxy", "/usr/bin/docker-proxy -proto tcp -host-port 5432 -container-port 5432", "root", 5, 6, 0.0),
    (3010, 790, "docker-proxy", "/usr/bin/docker-proxy -proto tcp -host-port 6379 -container-port 6379", "root", 5, 6, 0.0),
    (3090, 1, "containerd-shim", "/usr/bin/containerd-shim-runc-v2 -namespace moby -id 9f2c1a", "root", 14, 10, 0.0),
    (3100, 3090, "node", "node /app/server.js --port 8080", "ada", 210, 11, 0.6),
    (801, 1, "postgres", "/usr/bin/postgres -D /var/lib/postgres/data", "postgres", 72, 1, 0.1),
    (812, 801, "postgres", "postgres: checkpointer", "postgres", 58, 1, 0.1),
    (813, 801, "postgres", "postgres: background writer", "postgres", 12, 1, 0.0),
    (814, 801, "postgres", "postgres: walwriter", "postgres", 11, 1, 0.0),
    (815, 801, "postgres", "postgres: autovacuum launcher", "postgres", 14, 1, 0.0),
    (830, 1, "ollama", "/usr/local/bin/ollama serve", "ollama", 640, 24, 0.5),
    (4120, 830, "ollama", "/usr/local/bin/ollama runner --model /var/lib/ollama/blobs/sha256-6a0746a1 --port 41327", "ollama", 5800, 16, 1.2),
    (845, 1, "cupsd", "/usr/bin/cupsd -l", "root", 11, 2, 0.0),
    (851, 1, "bluetoothd", "/usr/lib/bluetooth/bluetoothd", "root", 7, 1, 0.0),
    (870, 1, "redis-server", "/usr/bin/redis-server 127.0.0.1:6379", "redis", 18, 5, 0.1),
    (880, 1, "nginx", "nginx: master process /usr/bin/nginx", "root", 6, 1, 0.0),
    (881, 880, "nginx", "nginx: worker process", "http", 9, 1, 0.0),
    (882, 880, "nginx", "nginx: worker process", "http", 9, 1, 0.0),
    (905, 1, "systemd-resolved", "/usr/lib/systemd/systemd-resolved", "systemd-resolve", 22, 1, 0.0),
    (1402, 1, "systemd", "/usr/lib/systemd/systemd --user", "ada", 16, 1, 0.0),
    (1430, 1402, "pipewire", "/usr/bin/pipewire", "ada", 14, 3, 0.2),
    (1431, 1402, "wireplumber", "/usr/bin/wireplumber", "ada", 34, 5, 0.1),
    (1433, 1402, "pipewire-pulse", "/usr/bin/pipewire-pulse", "ada", 12, 3, 0.1),
    (1455, 1402, "sway", "sway", "ada", 96, 4, 0.8),
    (1460, 1455, "Xwayland", "Xwayland :0 -rootless -terminate 10 -core", "ada", 88, 5, 0.4),
    (2001, 1455, "ghostty", "ghostty", "ada", 210, 6, 0.7),
    (2010, 2001, "zsh", "-zsh", "ada", 9, 1, 0.0),
    (2011, 2001, "zsh", "-zsh", "ada", 9, 1, 0.0),
    (2140, 2010, "cargo", "cargo build --release --workspace", "ada", 96, 3, 0.4),
    (2155, 2140, "rustc", "rustc --crate-name otop --edition=2024 src/main.rs --crate-type bin -C opt-level=3", "ada", 1400, 14, 0.6),
    (2156, 2140, "rustc", "rustc --crate-name tgk --edition=2024 src/lib.rs --crate-type lib", "ada", 820, 9, 0.4),
    (2157, 2140, "cc", "cc -m64 -Wl,--as-needed -o target/release/build/ring-9c1d", "ada", 24, 1, 0.0),
    (2900, 2011, "ffmpeg", "ffmpeg -i in.mkv -c:v libx265 out.mkv", "ada", 620, 18, 0.0),
    (2300, 2011, "nvim", "nvim src/ui/panels.rs", "ada", 180, 3, 0.1),
    (2310, 2300, "rust-analyzer", "/home/ada/.rustup/toolchains/stable/bin/rust-analyzer", "ada", 1900, 22, 0.6),
    (2320, 2011, "otop", "otop", "ada", 24, 4, 1.0),
    (2100, 1455, "firefox", "/usr/lib/firefox/firefox", "ada", 2600, 78, 1.6),
    (2180, 2100, "Isolated Web Co", "/usr/lib/firefox/firefox -contentproc -isForBrowser 1 tab", "ada", 880, 24, 0.8),
    (2190, 2100, "Isolated Web Co", "/usr/lib/firefox/firefox -contentproc -isForBrowser 2 tab", "ada", 640, 20, 0.6),
    (2195, 2100, "Web Content", "/usr/lib/firefox/firefox -contentproc -isForBrowser 3 tab", "ada", 420, 18, 0.4),
    (2200, 2100, "RDD Process", "/usr/lib/firefox/firefox -contentproc rdd", "ada", 60, 9, 0.1),
    (2205, 2100, "Socket Process", "/usr/lib/firefox/firefox -contentproc socket", "ada", 48, 7, 0.1),
    (2210, 2100, "Privileged Cont", "/usr/lib/firefox/firefox -contentproc -isForBrowser privileged", "ada", 260, 16, 0.3),
    (2215, 2100, "WebExtensions", "/usr/lib/firefox/firefox -contentproc -isForBrowser extension", "ada", 190, 14, 0.1),
    (2405, 1455, "code", "/opt/visual-studio-code/code", "ada", 540, 32, 0.6),
    (2410, 2405, "code", "/opt/visual-studio-code/code --type=zygote", "ada", 90, 5, 0.0),
    (2420, 2405, "code", "/opt/visual-studio-code/code --type=gpu-process", "ada", 310, 14, 1.0),
    (2430, 2405, "code", "/opt/visual-studio-code/code --type=renderer", "ada", 780, 20, 1.5),
    (2440, 2405, "code", "/opt/visual-studio-code/code --type=utility --utility-sub-type=node.mojom.NodeService", "ada", 520, 14, 0.4),
    (2600, 1455, "slack", "/usr/lib/slack/slack", "ada", 420, 28, 0.5),
    (2610, 2600, "slack", "/usr/lib/slack/slack --type=gpu-process", "ada", 190, 12, 0.6),
    (2620, 2600, "slack", "/usr/lib/slack/slack --type=renderer", "ada", 460, 16, 1.0),
    (2800, 1455, "mpv", "mpv --vo=gpu-next ~/videos/talk.mkv", "ada", 140, 22, 2.5),
];

fn build(hostile: bool) -> (Snapshot, Vec<f32>) {
    let mut rows = MACHINE.to_vec();
    if hostile {
        // Low pids, so a sort by pid shows them on the first page.
        rows.push((5, 0, "evil\x1b[31mname\x07", "bad\x1b]0;title\x07 command", "ada", 6, 1, 0.1));
        rows.push((6, 0, "\u{65e5}\u{672c}\u{8a9e}-app", "/opt/app/\u{65e5}\u{672c}\u{8a9e}", "ada", 20, 2, 0.2));
    }
    let processes = rows
        .iter()
        .map(|&(pid, parent, name, command, user, mib, threads, _)| Process {
            pid,
            parent: (parent != 0).then_some(parent),
            start: u64::from(pid) * 1000,
            name: name.to_owned(),
            command: command.to_owned(),
            user: user.to_owned(),
            cpu: 0.0,
            threads,
            memory: u64::from(mib) << 20,
        })
        .collect();
    let bases = rows.iter().map(|r| r.7).collect();
    let mut snap = Snapshot {
        host: Host {
            name: "orbit".into(),
            kernel: "7.3.6-arch1-2".into(),
            uptime_secs: 3 * 86_400 + 4 * 3600 + 1234,
            load: [0.0; 3],
        },
        cpu: Cpu {
            model: "AMD Ryzen 9 7900X 12-Core Processor".into(),
            usage: Series::default(),
            cores: vec![0.0; 24],
            core_history: Vec::new(),
            frequency_mhz: 4200,
            temperature_c: Some(60.0),
        },
        memory: Memory {
            total: 32 * GIB,
            used: 20 * GIB,
            available: 40 * GIB,
            cached: 11 * GIB + GIB / 3,
            swap_total: 8 * GIB,
            swap_used: GIB / 4,
            usage: Series::default(),
        },
        gpus: vec![
            Gpu {
                name: "AMD Radeon RX 7900 XTX".into(),
                usage: Series::default(),
                vram_total: 24 * GIB,
                vram_used: 8 * GIB,
                temperature_c: Some(58.0),
                power_w: Some(180.0),
            },
            Gpu {
                name: "Radeon 610M".into(),
                usage: series_of(60, |i| (i % 9) as f32),
                vram_total: 512 << 20,
                vram_used: 190 << 20,
                temperature_c: None,
                power_w: None,
            },
        ],
        network: Network { interface: "enp5s0".into(), ..Network::default() },
        disks: vec![
            Disk { mount: "/".into(), total: 931 * GIB, used: 412 * GIB, read: 0.0, write: 0.0 },
            Disk { mount: "/home".into(), total: 1862 * GIB, used: 1790 * GIB, read: 0.0, write: 0.0 },
            Disk { mount: "/mnt/media".into(), total: 7450 * GIB, used: 5100 * GIB, read: 0.0, write: 0.0 },
        ],
        processes,
    };
    if hostile {
        snap.disks[2].mount = "/mnt/storage/archive-with-a-very-long-name".into();
    }
    (snap, bases)
}

/// A snapshot with history, ready to draw. It holds the hostile names the tests need.
#[cfg(test)]
pub fn snapshot() -> Snapshot {
    Demo::hostile().snap
}

/// The hostile demo with its program history, in the stacked view. Two hostile names use a lot of CPU, so
/// they get bands.
#[cfg(test)]
pub fn stacked_state() -> (Snapshot, super::state::State) {
    let mut state = super::state::State::new(1000);
    state.cpu_view = super::state::CpuView::Stacked;
    let demo = Demo::observed(true, &mut |snap| {
        let mut snap = snap.clone();
        for p in snap.processes.iter_mut().filter(|p| p.pid == 5 || p.pid == 6) {
            p.cpu = if p.pid == 5 { 12.0 } else { 9.0 };
        }
        state.record_programs(&snap);
    });
    (demo.snap, state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_is_deterministic() {
        let a = snapshot();
        let b = snapshot();
        assert_eq!(a.cpu.usage.last(), b.cpu.usage.last());
        assert_eq!(a.processes, b.processes);
        assert_eq!(a.cpu.cores.len(), 24);
        assert!(a.cpu.usage.values().len() > 100);
    }

    #[test]
    fn demo_core_history_is_prefilled_with_a_pinned_core_and_a_mover() {
        let s = snapshot();
        assert_eq!(s.cpu.core_history.len(), 24);
        assert!(s.cpu.core_history.iter().all(|h| h.values().len() == s.cpu.usage.values().len()));
        let mean = |i: usize| s.cpu.core_history[i].values().sum::<f32>() / s.cpu.core_history[i].values().len() as f32;
        assert!(mean(PINNED) > 90.0);
        let hot = |i: usize| s.cpu.core_history[i].values().filter(|v| *v > 70.0).count();
        assert!((0..24).filter(|i| *i != PINNED && hot(*i) > 0).count() >= 5, "the load visits several cores");
        assert!((0..24).filter(|i| *i != PINNED).any(|i| mean(i) < 20.0));
        assert_eq!(s.cpu.core_history[3].last(), s.cpu.cores[3]);
    }

    fn observe(hostile: bool) -> (Demo, Vec<Snapshot>) {
        let mut seen = Vec::new();
        let demo = Demo::observed(hostile, &mut |s| seen.push(s.clone()));
        (demo, seen)
    }

    #[test]
    fn the_total_is_the_sum_of_the_processes_plus_a_small_unsampled_part() {
        let (mut demo, mut seen) = observe(false);
        for _ in 0..40 {
            seen.push(demo.sample().clone());
        }
        assert_eq!(seen.len(), 400);
        for (i, s) in seen.iter().enumerate() {
            let sum: f32 = s.processes.iter().map(|p| p.cpu).sum();
            let total = s.cpu.usage.last();
            assert!(sum <= total + 1e-3 && total <= 100.0, "sample {i}: processes {sum}, total {total}");
            if total < 99.9 {
                assert!((0.9..=4.1).contains(&(total - sum)), "sample {i}: unsampled part {}", total - sum);
            }
        }
    }

    #[test]
    fn the_observer_sees_every_prefill_step_and_nothing_else_changes_the_count() {
        let (demo, seen) = observe(false);
        assert_eq!(seen.len(), 360);
        assert_eq!(seen.last().map(|s| s.cpu.usage.last()), Some(demo.snap.cpu.usage.last()));
    }

    #[test]
    fn a_program_has_ended_but_shows_in_the_history() {
        let (demo, seen) = observe(false);
        assert!(demo.snap.processes.iter().all(|p| p.name != "ffmpeg"), "gone at the end");
        let busy: Vec<usize> = seen.iter().enumerate().filter(|(_, s)| s.processes.iter().any(|p| p.name == "ffmpeg" && p.cpu > 20.0)).map(|(i, _)| i).collect();
        assert!(busy.len() > 30, "{busy:?}");
        assert!(*busy.last().unwrap() < 340);
    }

    #[test]
    fn programs_peak_at_different_times_in_the_history() {
        let (demo, seen) = observe(false);
        let mut programs = crate::ui::programs::Programs::default();
        seen.iter().for_each(|s| programs.record(&s.processes));
        let stack = programs.stack(&demo.snap.cpu.usage, 360);
        assert_eq!(stack.bands.len(), crate::ui::programs::BANDS);
        let peak = |b: &crate::ui::programs::Band| b.values.iter().enumerate().fold((0, 0.0f32), |m, (i, v)| if *v > m.1 { (i, *v) } else { m });
        let mut at: Vec<usize> = stack.bands.iter().map(|b| peak(b).0).collect();
        at.sort_unstable();
        at.dedup();
        assert!(at.len() >= 4, "bands peak at {at:?}");
        assert!(stack.bands.iter().all(|b| peak(b).1 > 8.0), "every band has a clear peak");
        assert!(stack.bands.iter().any(|b| b.name == "ffmpeg"));
        assert!(stack.unknown.iter().all(|v| *v == 0.0), "the demo recorded every sample");
        for i in 0..stack.total.len() {
            let sum: f32 = stack.bands.iter().map(|b| b.values[i]).sum::<f32>() + stack.other[i];
            assert!((sum - stack.total[i]).abs() < 1e-2);
        }
    }

    #[test]
    fn demo_has_a_hostile_process_name() {
        let s = snapshot();
        assert!(s.processes.iter().any(|p| p.name.contains('\x1b')));
    }
}
