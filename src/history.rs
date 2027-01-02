//! The recorder (`otop --record`) and the file it shares with otop.
//!
//! The file is a fixed header and then `SLOTS` slots of equal size, used as a ring. A slot holds the
//! time, one f32 for each recorded series, and a checksum. The checksum makes a half-written slot
//! invalid, so a reader needs no lock and the recorder can die at any point.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions, Permissions, TryLockError};
use std::io::{ErrorKind, Read};
use std::os::unix::fs::{DirBuilderExt, FileExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rustix::fs::OFlags;

use crate::{collect, sample};

const STEP: Duration = Duration::from_secs(1);
const STEP_MS: i64 = STEP.as_millis() as i64;
const SLOTS: usize = 600;
const SPAN_MS: i64 = SLOTS as i64 * STEP_MS;
/// Change it with every change of the layout or of the order in `Snapshot::readings`.
const VERSION: u32 = 1;
const MAGIC: &[u8; 8] = b"otophist";
const HEADER: usize = 48;
/// 8 Tbit/s. A damaged rate above it would only flatten the graph.
const MAX_RATE: f32 = 1e12;

/// Recorded values are valid only for the same boot and hardware.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Machine {
    pub boot: u64,
    pub cores: u32,
    pub gpus: u32,
    /// Hash of which GPUs, in order.
    pub cards: u64,
}

impl Machine {
    /// Values in one sample: total CPU, cores, memory, GPUs, download, upload.
    pub fn values(&self) -> usize {
        self.cores as usize + self.gpus as usize + 4
    }

    fn slot_size(&self) -> usize {
        self.values() * 4 + 16
    }

    fn file_size(&self) -> usize {
        HEADER + SLOTS * self.slot_size()
    }

    fn header(&self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        for v in [VERSION, self.cores, self.gpus, SLOTS as u32, STEP_MS as u32, self.slot_size() as u32] {
            out.extend(v.to_le_bytes());
        }
        out.extend(self.boot.to_le_bytes());
        out.extend(self.cards.to_le_bytes());
        debug_assert_eq!(out.len(), HEADER);
        out
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Sample {
    /// Milliseconds since boot, with the time in suspend.
    at: i64,
    values: Vec<f32>,
}

/// FNV-1a. It finds damage, not forgery.
pub fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

/// Milliseconds since boot. This clock counts suspend, and a change of the wall clock does not move it.
pub fn now_ms() -> i64 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
    t.tv_sec * 1000 + t.tv_nsec / 1_000_000
}

fn encode(at: i64, values: &[f32]) -> Vec<u8> {
    let mut out = at.to_le_bytes().to_vec();
    for v in values {
        out.extend(v.to_le_bytes());
    }
    out.extend(hash(&out).to_le_bytes());
    out
}

/// `None` for an empty, half-written or damaged slot.
fn decode(slot: &[u8]) -> Option<Sample> {
    let (body, sum) = slot.split_last_chunk::<8>()?;
    if hash(body) != u64::from_le_bytes(*sum) {
        return None;
    }
    let (at, values) = body.split_first_chunk::<8>()?;
    let mut values: Vec<f32> = values.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
    let rates = values.len().checked_sub(2)?;
    for (i, v) in values.iter_mut().enumerate() {
        // NaN passes through `clamp` and means "no data".
        *v = v.clamp(0.0, if i < rates { 100.0 } else { MAX_RATE });
    }
    Some(Sample { at: i64::from_le_bytes(*at), values })
}

/// The valid slots with their place in the ring. Empty when the file is not exactly what this version
/// writes on this machine, so no length comes from the file.
fn parse(bytes: &[u8], machine: &Machine, now: i64) -> Vec<(usize, Sample)> {
    if bytes.len() != machine.file_size() || !bytes.starts_with(&machine.header()) {
        return Vec::new();
    }
    bytes[HEADER..]
        .chunks_exact(machine.slot_size())
        .enumerate()
        .filter_map(|(i, slot)| Some((i, decode(slot)?)))
        .filter(|(_, s)| (0..=now).contains(&s.at))
        .collect()
}

fn read_all(file: &File, machine: &Machine) -> Vec<u8> {
    let mut bytes = Vec::new();
    // One byte more than valid is enough to see that a file is too long.
    match file.take(machine.file_size() as u64 + 1).read_to_end(&mut bytes) {
        Ok(_) => bytes,
        Err(_) => Vec::new(),
    }
}

/// Spreads samples over steps of `interval` ms, so that recorded and live history have the same time
/// axis. Row `k` from the end covers the `interval` that ends `k` steps before `anchor`, the time of the
/// next live sample. Returns rows oldest first, NaN where less than half of a step has data.
fn resample(mut samples: Vec<Sample>, anchor: i64, interval: i64, rows: usize) -> Vec<Vec<f32>> {
    let interval = interval.max(1);
    samples.retain(|s| s.at > anchor - SPAN_MS);
    samples.sort_by_key(|s| s.at);
    let Some(width) = samples.first().map(|s| s.values.len()) else { return Vec::new() };
    // A sample is the mean since the sample before it. One lost slot must not open a gap. After a longer
    // stop, the sample counts for one step.
    let mut spans: Vec<(i64, i64, &[f32])> = Vec::with_capacity(samples.len());
    for s in &samples {
        let start = match spans.last() {
            Some((_, end, _)) if s.at - end <= STEP_MS * 5 / 2 => *end,
            _ => s.at - STEP_MS,
        };
        spans.push((start, s.at, &s.values));
    }
    // The recorder writes the next sample up to one step later, and that is not a gap.
    if let Some(last) = spans.last_mut() {
        last.1 += STEP_MS;
    }

    let oldest = spans[0].0;
    let mut out = Vec::new();
    for k in 1..=rows as i64 {
        let end = anchor - k * interval;
        let start = end - interval;
        if end <= oldest {
            break;
        }
        let mut sums = vec![(0.0_f64, 0_i64); width];
        let first = spans.partition_point(|(_, e, _)| *e <= start);
        for (s, e, values) in spans[first..].iter().take_while(|(s, _, _)| *s < end) {
            let shared = ((*e).min(end) - (*s).max(start)).max(0);
            for (sum, v) in sums.iter_mut().zip(*values).filter(|(_, v)| v.is_finite()) {
                sum.0 += f64::from(*v) * shared as f64;
                sum.1 += shared;
            }
        }
        let mean = |(sum, ms): &(f64, i64)| if ms * 2 >= interval && *ms > 0 { (sum / *ms as f64) as f32 } else { f32::NAN };
        out.push(sums.iter().map(mean).collect::<Vec<f32>>());
    }
    while out.last().is_some_and(|row| row.iter().all(|v| v.is_nan())) {
        out.pop();
    }
    out.reverse();
    out
}

fn folder(runtime: Option<&OsStr>) -> Option<PathBuf> {
    runtime.map(Path::new).filter(|p| p.is_absolute()).map(|p| p.join("otop"))
}

/// Recorded rows for the time before `anchor`, oldest first. Every problem gives an empty list,
/// because otop works without a recorder.
pub fn load(runtime: Option<&OsStr>, machine: &Machine, anchor: i64, interval_ms: u32) -> Vec<Vec<f32>> {
    let Some(path) = folder(runtime).map(|d| d.join("history")) else { return Vec::new() };
    // NONBLOCK: an open of a pipe would wait for ever.
    let flags = (OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32;
    let Ok(file) = OpenOptions::new().read(true).custom_flags(flags).open(path) else { return Vec::new() };
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Vec::new();
    }
    let samples = parse(&read_all(&file, machine), machine, now_ms()).into_iter().map(|(_, s)| s).collect();
    // The live samples need one place.
    resample(samples, anchor, i64::from(interval_ms), sample::HISTORY - 1)
}

/// The recorder's side of the file. It holds the lock while it lives, and the kernel drops the lock when
/// the process ends, also after a crash.
struct Store {
    file: File,
    path: PathBuf,
    machine: Option<Machine>,
    next: usize,
}

impl Store {
    fn open(runtime: Option<&OsStr>) -> Result<Self, String> {
        let dir = folder(runtime).ok_or("XDG_RUNTIME_DIR is not set to an absolute path, so there is no private folder for the history")?;
        let fail = |what: &Path, e: std::io::Error| format!("cannot open {}: {e}", what.display());
        match fs::DirBuilder::new().mode(0o700).create(&dir) {
            Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(fail(&dir, e)),
            _ => {}
        }
        fs::set_permissions(&dir, Permissions::from_mode(0o700)).map_err(|e| fail(&dir, e))?;
        let path = dir.join("history");
        let flags = (OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(flags)
            .open(&path)
            .map_err(|e| fail(&path, e))?;
        if !file.metadata().map_err(|e| fail(&path, e))?.is_file() {
            return Err(format!("{} is not a normal file", path.display()));
        }
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err("another recorder is already running".to_owned()),
            Err(TryLockError::Error(e)) => return Err(fail(&path, e)),
        }
        file.set_permissions(Permissions::from_mode(0o600)).map_err(|e| fail(&path, e))?;
        Ok(Self { file, path, machine: None, next: 0 })
    }

    /// Continues a file of this boot and machine, so a restart keeps the history. Replaces any other file.
    fn prepare(&mut self, machine: &Machine, now: i64) -> std::io::Result<()> {
        let bytes = read_all(&self.file, machine);
        let newest = parse(&bytes, machine, now).into_iter().max_by_key(|(_, s)| s.at);
        self.next = newest.map_or(0, |(i, _)| (i + 1) % SLOTS);
        if bytes.len() != machine.file_size() || !bytes.starts_with(&machine.header()) {
            let mut blank = machine.header();
            blank.resize(machine.file_size(), 0);
            self.file.set_len(0)?;
            self.file.write_all_at(&blank, 0)?;
        }
        self.machine = Some(*machine);
        Ok(())
    }

    fn append(&mut self, machine: &Machine, at: i64, values: &[f32]) -> Result<(), String> {
        let fail = |path: &Path, e| format!("cannot write {}: {e}", path.display());
        if self.file.metadata().map_err(|e| fail(&self.path, e))?.nlink() == 0 {
            // Without this check the recorder would write to a deleted file, and a second one could start.
            return Err(format!("{} was deleted", self.path.display()));
        }
        // The number of cores can change while the recorder runs.
        if self.machine.as_ref() != Some(machine) {
            self.prepare(machine, at).map_err(|e| fail(&self.path, e))?;
        }
        let offset = HEADER + self.next * machine.slot_size();
        self.file.write_all_at(&encode(at, values), offset as u64).map_err(|e| fail(&self.path, e))?;
        self.next = (self.next + 1) % SLOTS;
        Ok(())
    }
}

/// The next due time on the same one-second grid. Steps that are already over are skipped, not made up.
fn next_due(due: Instant, now: Instant) -> Instant {
    let missed = now.saturating_duration_since(due).as_secs() / STEP.as_secs();
    due + STEP * (missed as u32 + 1)
}

/// Runs until a signal ends the process or the file fails. It needs no signal handler: the file is valid
/// after every write, and the kernel releases the lock.
pub fn record(runtime: Option<&OsStr>) -> Result<(), String> {
    let mut store = Store::open(runtime)?;
    let mut collector = collect::Collector::resources_only();
    // CPU use and rates need a sample to start from.
    collector.sample_resources();
    let mut due = Instant::now() + STEP;
    loop {
        std::thread::sleep(due.saturating_duration_since(Instant::now()));
        let values = collector.sample_resources();
        store.append(&collector.machine(), now_ms(), &values)?;
        due = next_due(due, Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const M: Machine = Machine { boot: 7, cores: 2, gpus: 1, cards: 9 };

    /// A private runtime folder that goes away with the test.
    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("otop-test-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("temp dir");
            Self(dir)
        }

        fn runtime(&self) -> Option<&OsStr> {
            Some(self.0.as_os_str())
        }

        fn file(&self) -> PathBuf {
            self.0.join("otop/history")
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn row(v: f32) -> Vec<f32> {
        vec![v; M.values()]
    }

    fn samples(list: &[(i64, f32)]) -> Vec<Sample> {
        list.iter().map(|(at, v)| Sample { at: *at, values: row(*v) }).collect()
    }

    fn first_column(rows: &[Vec<f32>]) -> Vec<Option<f32>> {
        rows.iter().map(|r| Some(r[0]).filter(|v| v.is_finite())).collect()
    }

    /// A file with `count` samples, one each second, the last one at `end`. The value is the age in steps.
    fn filled(temp: &Temp, count: i64, end: i64) {
        let mut store = Store::open(temp.runtime()).expect("open");
        for k in (0..count).rev() {
            store.append(&M, end - k * 1000, &row(k as f32 % 100.0)).expect("append");
        }
    }

    #[test]
    fn a_written_history_reads_back() {
        let temp = Temp::new("roundtrip");
        let now = now_ms();
        filled(&temp, 5, now);
        let rows = load(temp.runtime(), &M, now + 1000, 1000);
        assert_eq!(first_column(&rows), [Some(4.0), Some(3.0), Some(2.0), Some(1.0), Some(0.0)]);
        assert!(rows.iter().all(|r| r.len() == M.values()));
    }

    #[test]
    fn the_file_is_private_and_has_a_fixed_size() {
        let temp = Temp::new("modes");
        filled(&temp, 3, now_ms());
        let size = fs::metadata(temp.file()).expect("file").len();
        assert_eq!(size, M.file_size() as u64);
        assert_eq!(fs::metadata(temp.file()).expect("file").mode() & 0o777, 0o600);
        assert_eq!(fs::metadata(temp.0.join("otop")).expect("dir").mode() & 0o777, 0o700);
        filled(&temp, 700, now_ms());
        assert_eq!(fs::metadata(temp.file()).expect("file").len(), size);
    }

    #[test]
    fn the_ring_keeps_the_newest_slots_and_a_restart_continues_it() {
        let temp = Temp::new("ring");
        // Not the real clock: a machine that started less than 700 s ago would give times before its boot.
        let now = 1_000_000;
        filled(&temp, 300, now - 400_000);
        filled(&temp, 400, now);
        let got = parse(&fs::read(temp.file()).expect("read"), &M, now);
        assert_eq!(got.len(), SLOTS);
        let oldest = got.iter().map(|(_, s)| s.at).min();
        assert_eq!(oldest, Some(now - 599_000), "the 100 oldest samples are overwritten");
    }

    #[test]
    fn a_half_written_or_damaged_slot_is_not_data() {
        let old = encode(1000, &row(10.0));
        let new = encode(2000, &row(90.0));
        assert_eq!(decode(&new).map(|s| s.at), Some(2000));
        for cut in 1..new.len() {
            let torn = [&new[..cut], &old[cut..]].concat();
            if torn != new && torn != old {
                assert_eq!(decode(&torn), None, "cut at {cut}");
            }
            let fresh = [&new[..cut], &vec![0; new.len() - cut][..]].concat();
            if fresh != new {
                assert_eq!(decode(&fresh), None, "cut at {cut} over an empty slot");
            }
        }
        assert_eq!(decode(&vec![0; new.len()]), None, "empty slot");
        assert_eq!(decode(&[]), None);
    }

    #[test]
    fn a_wrong_file_gives_no_history() {
        let temp = Temp::new("wrong");
        let now = now_ms();
        let get = |m: &Machine| load(temp.runtime(), m, now + 1000, 1000).len();
        assert_eq!(get(&M), 0, "missing");
        filled(&temp, 5, now);
        assert_eq!(get(&M), 5);
        for other in [Machine { boot: 8, ..M }, Machine { cores: 3, ..M }, Machine { gpus: 0, ..M }, Machine { cards: 1, ..M }] {
            assert_eq!(get(&other), 0, "{other:?}");
        }
        // Same slot size, other meaning.
        assert_eq!(get(&Machine { cores: 1, gpus: 2, ..M }), 0);

        let good = fs::read(temp.file()).expect("read");
        let mut version = good.clone();
        version[8] += 1;
        for bad in [&good[..good.len() - 1], &good[..HEADER], &[][..], &version, &[&good[..], &[0]].concat()] {
            fs::write(temp.file(), bad).expect("write");
            assert_eq!(get(&M), 0);
        }
        fs::remove_file(temp.file()).expect("remove");
        fs::create_dir(temp.file()).expect("dir");
        assert_eq!(get(&M), 0, "a folder");
        fs::remove_dir(temp.file()).expect("remove");
        fs::write(temp.0.join("real"), &good).expect("write");
        std::os::unix::fs::symlink(temp.0.join("real"), temp.file()).expect("link");
        assert_eq!(get(&M), 0, "a link");
        assert!(load(None, &M, now, 1000).is_empty());
        assert!(load(Some(OsStr::new("relative")), &M, now, 1000).is_empty());
    }

    #[test]
    fn hostile_content_never_panics_and_stays_in_range() {
        let now = 1_000_000;
        let mut bytes = M.header();
        let odd = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX, f32::MIN, -0.0, 1e-40];
        let times = [i64::MIN, -1, 0, now, now - 1, now - 1, now + 1, i64::MAX];
        for i in 0..SLOTS {
            let values: Vec<f32> = (0..M.values()).map(|k| odd[(i + k) % odd.len()]).collect();
            bytes.extend(encode(times[i % times.len()].saturating_sub((i / 8) as i64 * 700), &values));
        }
        // A small generator, so that a failure repeats.
        let mut seed = 1_u64;
        for round in 0..200 {
            let got = parse(&bytes, &M, now).into_iter().map(|(_, s)| s).collect();
            for interval in [250, 1000, 5000] {
                let rows = resample(Vec::clone(&got), now, interval, 599);
                assert!(rows.len() <= 599);
                for v in rows.iter().flatten().filter(|v| !v.is_nan()) {
                    assert!((0.0..=MAX_RATE).contains(v), "round {round}: {v}");
                }
            }
            for _ in 0..20 {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                let at = HEADER + (seed >> 33) as usize % (bytes.len() - HEADER);
                bytes[at] ^= (seed >> 25) as u8;
            }
        }
    }

    #[test]
    fn a_stop_of_the_recorder_is_a_gap() {
        // Samples at 1..=3 s, a stop, samples at 7 and 8 s. The next live sample is due at 9 s.
        let list = samples(&[(1000, 1.0), (2000, 2.0), (3000, 3.0), (7000, 7.0), (8000, 8.0)]);
        let rows = resample(list, 9000, 1000, 599);
        assert_eq!(first_column(&rows), [Some(1.0), Some(2.0), Some(3.0), None, None, None, Some(7.0), Some(8.0)]);
    }

    #[test]
    fn the_time_since_the_last_sample_is_a_gap() {
        let rows = resample(samples(&[(1000, 1.0), (2000, 2.0)]), 7000, 1000, 599);
        // The last sample holds for the one step in which the next one was due.
        assert_eq!(first_column(&rows), [Some(1.0), Some(2.0), Some(2.0), None, None, None]);
    }

    #[test]
    fn one_lost_slot_or_a_late_sample_is_not_a_gap() {
        let rows = resample(samples(&[(1000, 1.0), (3000, 3.0), (4050, 4.0), (5000, 5.0)]), 6000, 1000, 599);
        assert!(first_column(&rows).iter().all(Option::is_some), "{rows:?}");
        assert_eq!(rows.len(), 5);
    }

    #[test]
    fn rows_follow_the_interval_of_otop() {
        let list = samples(&(1..=20).map(|s| (s * 1000, s as f32)).collect::<Vec<_>>());
        let fast = first_column(&resample(list.clone(), 20_250, 250, 599));
        assert_eq!(fast.len(), 80, "20 s at 250 ms");
        assert_eq!(fast[76..], [Some(20.0); 4]);
        let slow = first_column(&resample(list.clone(), 25_000, 5000, 599));
        assert_eq!(slow, [Some(3.0), Some(8.0), Some(13.0), Some(18.0)], "means of 5 s");
        assert_eq!(resample(list, 20_250, 250, 10).len(), 10, "no more rows than asked");
    }

    #[test]
    fn samples_older_than_the_span_do_not_show() {
        let list = samples(&[(1000, 1.0), (SPAN_MS + 5000, 5.0)]);
        assert_eq!(first_column(&resample(list, SPAN_MS + 6000, 1000, 599)), [Some(5.0)]);
        assert!(resample(samples(&[(1000, 1.0)]), SPAN_MS + 2000, 1000, 599).is_empty());
        assert!(resample(Vec::new(), 1000, 1000, 599).is_empty());
    }

    #[test]
    fn the_timer_does_not_drift_and_skips_lost_steps() {
        let t = Instant::now();
        let ms = Duration::from_millis;
        assert_eq!(next_due(t, t + ms(40)), t + STEP);
        assert_eq!(next_due(t, t), t + STEP);
        assert_eq!(next_due(t, t + ms(3400)), t + STEP * 4);
    }

    #[test]
    fn a_change_of_hardware_starts_a_new_file() {
        let temp = Temp::new("hardware");
        let now = now_ms();
        let more = Machine { cores: 4, ..M };
        let mut store = Store::open(temp.runtime()).expect("open");
        store.append(&M, now - 1000, &row(1.0)).expect("append");
        store.append(&more, now, &vec![2.0; more.values()]).expect("append");
        assert!(load(temp.runtime(), &M, now, 1000).is_empty());
        assert_eq!(load(temp.runtime(), &more, now + 1000, 1000).len(), 1);
    }

    #[test]
    fn a_deleted_file_stops_the_recorder() {
        let temp = Temp::new("deleted");
        let mut store = Store::open(temp.runtime()).expect("open");
        store.append(&M, now_ms(), &row(1.0)).expect("append");
        fs::remove_file(temp.file()).expect("remove");
        assert!(store.append(&M, now_ms(), &row(1.0)).is_err());
    }

    /// Run with `cargo test --release -- --ignored --nocapture load_timing`.
    #[test]
    #[ignore]
    fn load_timing() {
        let temp = Temp::new("timing");
        let big = Machine { cores: 24, gpus: 2, ..M };
        let now = now_ms();
        let mut store = Store::open(temp.runtime()).expect("open");
        for k in (0..SLOTS as i64).rev() {
            store.append(&big, now - k * 1000, &vec![k as f32 % 100.0; big.values()]).expect("append");
        }
        for interval in [250, 1000, 5000] {
            let mut times: Vec<f64> = (0..50)
                .map(|_| {
                    let start = Instant::now();
                    std::hint::black_box(load(temp.runtime(), &big, now + 250, interval));
                    start.elapsed().as_secs_f64() * 1000.0
                })
                .collect();
            times.sort_by(f64::total_cmp);
            println!("load() at {interval} ms: median {:.3} ms, max {:.3} ms", times[25], times[49]);
        }
    }
}
