//! CPU by program over time, for the stacked CPU view. It answers which program made a peak, also when that
//! program has ended. Pure: no I/O, so tests can build any history.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};

use super::boxes;
use crate::sample::{Process, Series, HISTORY};

/// Programs kept for each sample. The rest of the CPU of that sample falls into "other".
const KEEP: usize = 12;
/// Programs that get a band of their own.
pub const BANDS: usize = 5;
/// Samples between two sweeps that free the names no sample uses.
const SWEEP: usize = 64;

type Id = u32;

/// A program is not derived again while its process keeps the same pid, start time and command.
#[derive(Debug, Clone, Copy)]
struct Known {
    start: u64,
    fingerprint: u64,
    id: Id,
}

#[derive(Debug, Clone, Default)]
pub struct Programs {
    ids: HashMap<String, Id>,
    /// By id. `None` is a free slot.
    names: Vec<Option<String>>,
    free: Vec<Id>,
    /// The program of each live process, by pid.
    known: HashMap<u32, Known>,
    /// One entry for each sample otop took, oldest first: the biggest programs and their share of the machine.
    history: VecDeque<Box<[(Id, f32)]>>,
    /// Program of each colour. Kept between frames, so a program keeps its colour while it is in the top few.
    slots: RefCell<[Option<String>; BANDS]>,
    since_sweep: usize,
    sums: Vec<f32>,
}

/// One program in the stack.
#[derive(Debug, Clone, PartialEq)]
pub struct Band {
    /// Colour slot, 0..BANDS. The order of the bands, bottom first, follows it.
    pub slot: usize,
    pub name: String,
    /// Share of the machine in each shown sample, oldest first.
    pub values: Vec<f32>,
}

/// What the stacked view draws, for the newest samples. All vectors have one value for each shown sample,
/// oldest first, and the sum of the layers of a sample is its total.
#[derive(Debug, Clone, PartialEq)]
pub struct Stack {
    /// Total CPU, 0..=100. NaN is a time with no data.
    pub total: Vec<f32>,
    pub bands: Vec<Band>,
    /// The total minus the bands, which includes processes too short to sample.
    pub other: Vec<f32>,
    /// The total of samples from before otop started. They have no programs.
    pub unknown: Vec<f32>,
}

fn fingerprint(p: &Process) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in p.command.bytes().chain([0xff]).chain(p.name.bytes()) {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    h
}

impl Programs {
    /// Samples recorded.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.history.len()
    }

    /// Program names alive, for tests of the memory bound.
    #[cfg(test)]
    pub fn names_alive(&self) -> usize {
        self.ids.len()
    }

    fn intern(&mut self, name: String) -> Id {
        if let Some(id) = self.ids.get(&name) {
            return *id;
        }
        let id = match self.free.pop() {
            Some(id) => {
                self.names[id as usize] = Some(name.clone());
                id
            }
            None => {
                self.names.push(Some(name.clone()));
                self.sums.push(0.0);
                (self.names.len() - 1) as Id
            }
        };
        self.ids.insert(name, id);
        id
    }

    /// Adds one sample. Call it once for each new sample, in the same order as the total CPU series.
    pub fn record(&mut self, procs: &[Process]) {
        let mut old = std::mem::take(&mut self.known);
        self.known.reserve(procs.len());
        let mut touched: Vec<Id> = Vec::new();
        for p in procs {
            let fp = fingerprint(p);
            let id = match old.remove(&p.pid) {
                Some(k) if k.start == p.start && k.fingerprint == fp => k.id,
                _ => self.intern(boxes::program(p)),
            };
            self.known.insert(p.pid, Known { start: p.start, fingerprint: fp, id });
            if p.cpu.is_finite() && p.cpu > 0.0 {
                let sum = &mut self.sums[id as usize];
                if *sum == 0.0 {
                    touched.push(id);
                }
                *sum += p.cpu;
            }
        }
        let mut row: Vec<(Id, f32)> = touched.iter().map(|id| (*id, std::mem::take(&mut self.sums[*id as usize]))).collect();
        if row.len() > KEEP {
            row.select_nth_unstable_by(KEEP, |a, b| b.1.total_cmp(&a.1));
            row.truncate(KEEP);
        }
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(row.into_boxed_slice());
        self.since_sweep += 1;
        if self.since_sweep >= SWEEP {
            self.since_sweep = 0;
            self.sweep();
        }
    }

    /// Frees the names that no sample and no live process uses.
    fn sweep(&mut self) {
        let mut used = vec![false; self.names.len()];
        for (id, _) in self.history.iter().flat_map(|row| row.iter()) {
            used[*id as usize] = true;
        }
        for k in self.known.values() {
            used[k.id as usize] = true;
        }
        for (id, used) in used.into_iter().enumerate() {
            if let (false, Some(name)) = (used, self.names[id].as_ref()) {
                self.ids.remove(name);
                self.names[id] = None;
                self.free.push(id as Id);
            }
        }
    }

    /// The stack for the newest `cells` samples of `total`. The graph shows the same span, so the bands
    /// are the programs with the most CPU in what the user sees.
    pub fn stack(&self, total: &Series, cells: usize) -> Stack {
        let mut tot: Vec<f32> = total.values().rev().take(cells).collect();
        tot.reverse();
        let n = tot.len();
        let row_of = |i: usize| self.history.len().checked_sub(n - i).and_then(|at| self.history.get(at));

        let mut sums: HashMap<Id, f32> = HashMap::new();
        for i in 0..n {
            for (id, v) in row_of(i).into_iter().flat_map(|r| r.iter()) {
                *sums.entry(*id).or_default() += v;
            }
        }
        let name = |id: Id| self.names[id as usize].as_deref().unwrap_or("");
        let mut ranked: Vec<(Id, f32)> = sums.into_iter().collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| name(a.0).cmp(name(b.0))));
        ranked.truncate(BANDS);

        let picked: Vec<(usize, Id)> = {
            let mut slots = self.slots.borrow_mut();
            for slot in slots.iter_mut() {
                if slot.as_deref().is_some_and(|s| !ranked.iter().any(|(id, _)| name(*id) == s)) {
                    *slot = None;
                }
            }
            for (id, _) in &ranked {
                if slots.iter().flatten().any(|s| s == name(*id)) {
                    continue;
                }
                if let Some(free) = slots.iter_mut().find(|s| s.is_none()) {
                    *free = Some(name(*id).to_owned());
                }
            }
            let mut picked: Vec<(usize, Id)> = ranked
                .iter()
                .filter_map(|(id, _)| Some((slots.iter().position(|s| s.as_deref() == Some(name(*id)))?, *id)))
                .collect();
            picked.sort_by_key(|(slot, _)| *slot);
            picked
        };

        let mut bands: Vec<Band> = picked.iter().map(|(slot, id)| Band { slot: *slot, name: name(*id).to_owned(), values: vec![0.0; n] }).collect();
        let (mut other, mut unknown) = (vec![0.0; n], vec![0.0; n]);
        for (i, t) in tot.iter_mut().enumerate() {
            if !t.is_finite() {
                *t = f32::NAN;
                continue;
            }
            *t = t.clamp(0.0, 100.0);
            // No process has a CPU value at the first sample, and after recorded history its total is replaced.
            let Some(row) = row_of(i).filter(|r| !r.is_empty()) else {
                unknown[i] = *t;
                continue;
            };
            let raw: Vec<f32> = picked.iter().map(|(_, id)| row.iter().find(|(r, _)| r == id).map_or(0.0, |(_, v)| *v)).collect();
            let shown: f32 = raw.iter().sum();
            let scale = if shown > *t { *t / shown } else { 1.0 };
            let mut left = *t;
            for (band, v) in bands.iter_mut().zip(&raw) {
                let v = (v * scale).min(left);
                band.values[i] = v;
                left -= v;
            }
            other[i] = left.max(0.0);
        }
        Stack { total: tot, bands, other, unknown }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(pid: u32, start: u64, command: &str, cpu: f32) -> Process {
        Process { pid, start, name: command.to_owned(), command: command.to_owned(), cpu, ..Process::default() }
    }

    fn series(values: &[f32]) -> Series {
        let mut s = Series::default();
        values.iter().for_each(|v| s.push(*v));
        s
    }

    fn band<'a>(s: &'a Stack, name: &str) -> &'a Band {
        s.bands.iter().find(|b| b.name == name).unwrap_or_else(|| panic!("no band {name}: {:?}", s.bands.iter().map(|b| &b.name).collect::<Vec<_>>()))
    }

    /// Every sample of every stack sums to its total, and no layer is negative.
    fn assert_sums(s: &Stack) {
        for i in 0..s.total.len() {
            if s.total[i].is_nan() {
                continue;
            }
            let sum: f32 = s.bands.iter().map(|b| b.values[i]).sum::<f32>() + s.other[i] + s.unknown[i];
            assert!((sum - s.total[i]).abs() < 1e-3, "sample {i}: {sum} vs {}", s.total[i]);
            assert!(s.bands.iter().all(|b| b.values[i] >= 0.0) && s.other[i] >= 0.0 && s.unknown[i] >= 0.0);
        }
    }

    #[test]
    fn a_program_is_the_sum_of_its_processes_and_the_rest_is_other() {
        let mut p = Programs::default();
        p.record(&[proc(1, 1, "/usr/lib/firefox/firefox --a", 10.0), proc(2, 1, "/usr/lib/firefox/firefox --b", 5.0), proc(3, 1, "/bin/make", 20.0)]);
        let s = p.stack(&series(&[50.0]), 10);
        assert_eq!(band(&s, "firefox").values, [15.0]);
        assert_eq!(band(&s, "make").values, [20.0]);
        assert_eq!(s.other, [15.0], "50 minus 35, which holds processes too short to sample");
        assert_eq!(s.unknown, [0.0]);
        assert_sums(&s);
    }

    #[test]
    fn the_top_of_the_stack_never_passes_the_total() {
        let mut p = Programs::default();
        p.record(&[proc(1, 1, "/bin/a", 60.0), proc(2, 1, "/bin/b", 60.0)]);
        let s = p.stack(&series(&[60.0]), 10);
        assert_eq!(band(&s, "a").values, [30.0]);
        assert_eq!(band(&s, "b").values, [30.0]);
        assert_eq!(s.other, [0.0]);
        assert_sums(&s);
    }

    #[test]
    fn only_the_top_five_programs_of_the_shown_span_get_a_band() {
        let mut p = Programs::default();
        let all: Vec<Process> = (0..8).map(|i| proc(i + 1, 1, &format!("/bin/p{i}"), 1.0 + i as f32)).collect();
        p.record(&all);
        let s = p.stack(&series(&[90.0]), 10);
        let mut names: Vec<&str> = s.bands.iter().map(|b| b.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["p3", "p4", "p5", "p6", "p7"]);
        assert_eq!(s.other, [90.0 - (4.0 + 5.0 + 6.0 + 7.0 + 8.0)]);
        assert_sums(&s);
    }

    #[test]
    fn a_program_that_peaked_and_ended_still_shows_in_its_time() {
        let mut p = Programs::default();
        let mut totals = Vec::new();
        for i in 0..30 {
            let mut procs = vec![proc(1, 1, "/bin/quiet", 2.0)];
            if (10..20).contains(&i) {
                procs.push(proc(2, 5, "/usr/bin/ffmpeg -i x", 70.0));
            }
            totals.push(75.0 - if (10..20).contains(&i) { 0.0 } else { 70.0 });
            p.record(&procs);
        }
        let s = p.stack(&series(&totals), 30);
        let f = band(&s, "ffmpeg");
        assert!(f.values[..10].iter().chain(&f.values[20..]).all(|v| *v == 0.0));
        assert!(f.values[10..20].iter().all(|v| *v == 70.0));
        assert_sums(&s);
    }

    #[test]
    fn the_span_decides_the_bands() {
        let mut p = Programs::default();
        for i in 0..20 {
            p.record(&[proc(1, 1, "/bin/old", if i < 10 { 50.0 } else { 0.0 }), proc(2, 1, "/bin/new", if i < 10 { 0.0 } else { 5.0 })]);
        }
        let total = series(&[50.0; 10].iter().chain(&[5.0; 10]).copied().collect::<Vec<_>>());
        assert!(p.stack(&total, 20).bands.iter().any(|b| b.name == "old"));
        let recent = p.stack(&total, 10);
        assert!(recent.bands.iter().all(|b| b.name != "old"), "the old program is not in what the graph shows");
    }

    #[test]
    fn samples_from_before_otop_started_are_one_unknown_layer_aligned_to_the_right() {
        let mut p = Programs::default();
        p.record(&[proc(1, 1, "/bin/a", 10.0)]);
        p.record(&[proc(1, 1, "/bin/a", 20.0)]);
        let s = p.stack(&series(&[5.0, 6.0, 7.0, 30.0, 40.0]), 10);
        assert_eq!(s.unknown, [5.0, 6.0, 7.0, 0.0, 0.0]);
        assert_eq!(band(&s, "a").values, [0.0, 0.0, 0.0, 10.0, 20.0]);
        assert_eq!(s.other, [0.0, 0.0, 0.0, 20.0, 20.0]);
        assert_sums(&s);
    }

    #[test]
    fn the_first_sample_with_no_process_cpu_is_not_other() {
        let mut p = Programs::default();
        p.record(&[proc(1, 1, "/bin/a", 0.0)]);
        p.record(&[proc(1, 1, "/bin/a", 20.0)]);
        // The collector drops its first total after recorded history, so that place holds a recorded one.
        let s = p.stack(&series(&[50.0, 60.0, 40.0]), 10);
        assert_eq!(s.unknown, [50.0, 60.0, 0.0]);
        assert_eq!(s.other, [0.0, 0.0, 20.0]);
        assert_sums(&s);
    }

    #[test]
    fn a_missing_total_leaves_a_gap_and_no_layers() {
        let mut p = Programs::default();
        p.record(&[proc(1, 1, "/bin/a", 10.0)]);
        p.record(&[proc(1, 1, "/bin/a", 10.0)]);
        let s = p.stack(&series(&[f32::NAN, 50.0, f32::NAN, 40.0]), 10);
        assert!(s.total[0].is_nan() && s.total[2].is_nan());
        assert_eq!((s.unknown[0], s.other[2], band(&s, "a").values[2]), (0.0, 0.0, 0.0));
        assert_eq!(s.unknown[1], 50.0);
        assert_sums(&s);
    }

    #[test]
    fn a_recorded_sample_with_no_total_keeps_its_place() {
        let mut p = Programs::default();
        p.record(&[proc(1, 1, "/bin/a", 10.0)]);
        p.record(&[proc(1, 1, "/bin/a", 12.0)]);
        let s = p.stack(&series(&[40.0, f32::NAN]), 10);
        assert_eq!(band(&s, "a").values[0], 10.0);
        assert!(s.total[1].is_nan());
    }

    #[test]
    fn bad_numbers_and_an_empty_history_do_not_panic() {
        let mut p = Programs::default();
        let s = p.stack(&Series::default(), 10);
        assert!(s.total.is_empty() && s.bands.is_empty());
        let s = p.stack(&series(&[10.0, 20.0]), 0);
        assert!(s.total.is_empty());
        let s = p.stack(&series(&[10.0, 20.0]), 5);
        assert_eq!(s.unknown, [10.0, 20.0], "no programs recorded yet");
        p.record(&[proc(1, 1, "/bin/a", f32::NAN), proc(2, 1, "/bin/b", -4.0), proc(3, 1, "/bin/c", f32::INFINITY)]);
        let s = p.stack(&series(&[150.0, -3.0, 10.0]), 5);
        assert!(s.total.iter().all(|t| (0.0..=100.0).contains(t)));
        assert_sums(&s);
    }

    #[test]
    fn history_has_the_length_of_the_series_and_no_more() {
        let mut p = Programs::default();
        for _ in 0..HISTORY + 50 {
            p.record(&[proc(1, 1, "/bin/a", 1.0)]);
        }
        assert_eq!(p.len(), HISTORY);
    }

    #[test]
    fn a_sample_keeps_only_the_biggest_programs() {
        let mut p = Programs::default();
        let all: Vec<Process> = (0..200).map(|i| proc(i + 1, 1, &format!("/bin/p{i}"), 0.1 + i as f32 * 0.01)).collect();
        p.record(&all);
        assert_eq!(p.history[0].len(), KEEP);
        let kept: f32 = p.history[0].iter().map(|(_, v)| v).sum();
        let best: f32 = (188..200).map(|i| 0.1 + i as f32 * 0.01).sum();
        assert!((kept - best).abs() < 1e-3, "the 12 biggest: {kept} vs {best}");
    }

    #[test]
    fn a_name_no_sample_uses_is_freed() {
        let mut p = Programs::default();
        p.record(&[proc(1, 1, "/bin/gone", 40.0), proc(2, 1, "/bin/stays", 1.0)]);
        for _ in 0..HISTORY + SWEEP {
            p.record(&[proc(2, 1, "/bin/stays", 1.0)]);
        }
        assert_eq!(p.names_alive(), 1);
        let s = p.stack(&series(&vec![10.0; HISTORY]), HISTORY);
        assert!(s.bands.iter().all(|b| b.name != "gone"));
        p.record(&[proc(9, 1, "/bin/fresh", 3.0), proc(2, 1, "/bin/stays", 1.0)]);
        assert_eq!(p.names.len(), 2, "the freed id is used again");
    }

    #[test]
    fn names_stay_bounded_when_programs_keep_coming_and_going() {
        let mut p = Programs::default();
        for i in 0..3000u32 {
            p.record(&[proc(i + 10, 1, &format!("/tmp/job{i}"), 5.0), proc(1, 1, "/bin/init", 1.0)]);
        }
        assert!(p.names_alive() <= HISTORY + SWEEP + 2, "{}", p.names_alive());
        assert!(p.names.len() <= HISTORY + SWEEP + 3);
    }

    #[test]
    fn a_reused_pid_and_an_exec_get_their_own_program() {
        let mut p = Programs::default();
        p.record(&[proc(7, 100, "/bin/first", 10.0)]);
        p.record(&[proc(7, 200, "/bin/second", 10.0)]);
        p.record(&[proc(7, 200, "/bin/third", 10.0)]);
        let s = p.stack(&series(&[20.0, 20.0, 20.0]), 3);
        assert_eq!(band(&s, "first").values, [10.0, 0.0, 0.0]);
        assert_eq!(band(&s, "second").values, [0.0, 10.0, 0.0]);
        assert_eq!(band(&s, "third").values, [0.0, 0.0, 10.0]);
    }

    #[test]
    fn a_program_keeps_its_colour_when_its_rank_changes() {
        let mut p = Programs::default();
        let slot_of = |p: &Programs, totals: &[f32], n: usize, name: &str| band(&p.stack(&series(totals), n), name).slot;
        for _ in 0..10 {
            p.record(&[proc(1, 1, "/bin/a", 30.0), proc(2, 1, "/bin/b", 20.0), proc(3, 1, "/bin/c", 10.0)]);
        }
        let mut totals = vec![90.0; 10];
        let before = ["a", "b", "c"].map(|n| slot_of(&p, &totals, 10, n));
        assert_eq!(before.len(), before.iter().collect::<std::collections::HashSet<_>>().len(), "one colour each");
        for _ in 0..20 {
            p.record(&[proc(1, 1, "/bin/a", 1.0), proc(2, 1, "/bin/b", 20.0), proc(3, 1, "/bin/c", 40.0)]);
        }
        totals.extend([90.0; 20]);
        let after = ["a", "b", "c"].map(|n| slot_of(&p, &totals, 30, n));
        assert_eq!(before, after, "c passed a, and no colour moved");
    }

    #[test]
    fn a_colour_goes_to_a_new_program_only_when_its_owner_leaves_the_top() {
        let mut p = Programs::default();
        for _ in 0..5 {
            let ps: Vec<Process> = (0..5).map(|i| proc(i + 1, 1, &format!("/bin/p{i}"), 10.0 + i as f32)).collect();
            p.record(&ps);
        }
        let mut totals = vec![95.0; 5];
        let s = p.stack(&series(&totals), 5);
        let slots: Vec<(String, usize)> = s.bands.iter().map(|b| (b.name.clone(), b.slot)).collect();
        assert_eq!(s.bands.len(), 5);
        // A new program bigger than p0 pushes p0 out of the top five.
        for _ in 0..20 {
            let mut ps: Vec<Process> = (1..5).map(|i| proc(i + 1, 1, &format!("/bin/p{i}"), 10.0 + i as f32)).collect();
            ps.push(proc(50, 1, "/bin/new", 30.0));
            p.record(&ps);
        }
        totals.extend([95.0; 20]);
        let s = p.stack(&series(&totals), 20);
        for b in &s.bands {
            if let Some((_, slot)) = slots.iter().find(|(n, _)| *n == b.name) {
                assert_eq!(b.slot, *slot, "{} kept its colour", b.name);
            }
        }
        assert_eq!(band(&s, "new").slot, slots.iter().find(|(n, _)| n == "p0").map(|s| s.1).unwrap_or(0), "the colour of p0 went to the new program");
        assert!(s.bands.windows(2).all(|w| w[0].slot < w[1].slot), "the order follows the colour, so it is stable");
    }

    /// Run with `cargo test --release programs_timing -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn programs_timing() {
        let procs: Vec<Process> = (0..1000u32)
            .map(|i| {
                let mut p = proc(100 + i, u64::from(i), &format!("/opt/app{}/bin/app{} --worker={i}", i % 120, i % 120), (i % 13) as f32 * 0.05);
                p.name = format!("w{i}");
                p
            })
            .collect();
        let mut p = Programs::default();
        for _ in 0..HISTORY {
            p.record(&procs);
        }
        let n = 2000;
        let start = std::time::Instant::now();
        for _ in 0..n {
            p.record(&procs);
        }
        println!("1000 procs, 120 programs: record {:?} per sample", start.elapsed() / n);
        let cold: Vec<Process> = (0..1000u32).map(|i| proc(5000 + i, u64::from(i), &format!("/opt/app{}/bin/app --{i}", i % 120), 0.1)).collect();
        let start = std::time::Instant::now();
        for k in 0..200 {
            let mut fresh = cold.clone();
            fresh.iter_mut().for_each(|p| p.start += k * 1000);
            p.record(&fresh);
        }
        println!("1000 procs, all new (worst case, with the clone): record {:?} per sample", start.elapsed() / 200);
        let mut total = Series::default();
        (0..HISTORY).for_each(|_| total.push(50.0));
        let start = std::time::Instant::now();
        for _ in 0..200 {
            std::hint::black_box(p.stack(&total, 400));
        }
        println!("stack(400 cells): {:?} per frame", start.elapsed() / 200);
        let bytes: usize = p.history.iter().map(|r| r.len() * std::mem::size_of::<(Id, f32)>() + std::mem::size_of::<Box<[(Id, f32)]>>()).sum();
        let names: usize = p.names.iter().flatten().map(|n| n.len() + 24).sum();
        println!("history {} KiB, names {} KiB, known {} entries", bytes / 1024, names / 1024, p.known.len());
    }
}
