//! Plain data passed from the collector to the UI. No I/O here, so UI tests can build any state.

use std::collections::VecDeque;

/// Samples kept per series. The graph shows the newest ones that fit.
pub const HISTORY: usize = 600;

#[derive(Debug, Clone, Default)]
pub struct Series(VecDeque<f32>);

impl Series {
    pub fn push(&mut self, value: f32) {
        if self.0.len() == HISTORY {
            self.0.pop_front();
        }
        self.0.push_back(value);
    }

    /// Oldest first.
    pub fn values(&self) -> impl DoubleEndedIterator<Item = f32> + ExactSizeIterator + '_ {
        self.0.iter().copied()
    }

    pub fn last(&self) -> f32 {
        self.0.back().copied().unwrap_or(0.0)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub host: Host,
    pub cpu: Cpu,
    pub memory: Memory,
    /// Empty when the machine has no readable GPU.
    pub gpus: Vec<Gpu>,
    pub network: Network,
    pub disks: Vec<Disk>,
    pub processes: Vec<Process>,
}

#[derive(Debug, Clone, Default)]
pub struct Host {
    pub name: String,
    pub kernel: String,
    pub uptime_secs: u64,
    pub load: [f64; 3],
}

#[derive(Debug, Clone, Default)]
pub struct Cpu {
    pub model: String,
    /// Total use, 0..=100.
    pub usage: Series,
    /// Current use per logical core, 0..=100.
    pub cores: Vec<f32>,
    /// Per logical core, same order as `cores`, oldest first.
    pub core_history: Vec<Series>,
    pub frequency_mhz: u64,
    pub temperature_c: Option<f32>,
}

impl Cpu {
    /// Sets the current per-core use and extends every core's history by one sample.
    /// A changed core count keeps the history of the cores that remain.
    pub fn push_cores(&mut self, cores: Vec<f32>) {
        self.core_history.resize_with(cores.len(), Series::default);
        for (series, v) in self.core_history.iter_mut().zip(&cores) {
            series.push(*v);
        }
        self.cores = cores;
    }
}

/// All sizes are bytes.
#[derive(Debug, Clone, Default)]
pub struct Memory {
    pub total: u64,
    pub used: u64,
    pub available: u64,
    pub cached: u64,
    pub swap_total: u64,
    pub swap_used: u64,
    /// Used memory, 0..=100.
    pub usage: Series,
}

#[derive(Debug, Clone, Default)]
pub struct Gpu {
    pub name: String,
    /// 0..=100.
    pub usage: Series,
    pub vram_total: u64,
    pub vram_used: u64,
    pub temperature_c: Option<f32>,
    pub power_w: Option<f32>,
}

/// Rates are bytes per second, summed over physical interfaces.
#[derive(Debug, Clone, Default)]
pub struct Network {
    /// The interface with the most traffic.
    pub interface: String,
    pub down: Series,
    pub up: Series,
    pub total_down: u64,
    pub total_up: u64,
    /// Highest rate seen since the program started.
    pub peak_down: f32,
    pub peak_up: f32,
}

impl Network {
    /// Adds one sample to both series and raises the peaks.
    pub fn push_rates(&mut self, down: f32, up: f32) {
        self.down.push(down);
        self.up.push(up);
        self.peak_down = self.peak_down.max(down);
        self.peak_up = self.peak_up.max(up);
    }
}

#[derive(Debug, Clone, Default)]
pub struct Disk {
    pub mount: String,
    pub total: u64,
    pub used: u64,
    /// Bytes per second.
    pub read: f64,
    pub write: f64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Process {
    pub pid: u32,
    pub parent: Option<u32>,
    /// Start time. With the pid it names one process, because the kernel reuses pids.
    pub start: u64,
    pub name: String,
    pub command: String,
    pub user: String,
    /// Share of the whole machine, 0..=100.
    pub cpu: f32,
    pub memory: u64,
    /// Thread count. 0 when the kernel hid it.
    pub threads: u32,
}

/// Extra facts about one process. Read on demand, never in the normal sample.
/// `None` marks a value the kernel hid from us, for example another user's io counters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Details {
    pub pid: u32,
    /// Process start in clock ticks since boot. A new process with a reused pid has a new value.
    pub start: u64,
    pub name: String,
    /// Words such as "running" or "sleeping".
    pub state: String,
    pub user: String,
    pub parent: Option<(u32, String)>,
    pub elapsed_secs: Option<u64>,
    pub threads: Option<u32>,
    /// Resident memory in bytes.
    pub memory: u64,
    /// Bytes per second. `None` until two reads exist.
    pub read_rate: Option<f64>,
    pub write_rate: Option<f64>,
    pub read_total: Option<u64>,
    pub write_total: Option<u64>,
    pub cwd: Option<String>,
    pub command: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_cores_keeps_one_series_per_core_and_survives_a_changed_count() {
        let mut cpu = Cpu::default();
        cpu.push_cores(vec![10.0, 20.0, 30.0]);
        cpu.push_cores(vec![11.0, 21.0, 31.0]);
        assert_eq!(cpu.core_history.len(), 3);
        assert_eq!(cpu.core_history[1].values().collect::<Vec<_>>(), [20.0, 21.0]);
        cpu.push_cores(vec![1.0]);
        assert_eq!((cpu.core_history.len(), cpu.cores.len()), (1, 1));
        cpu.push_cores(vec![2.0, 3.0]);
        assert_eq!(cpu.core_history[0].values().collect::<Vec<_>>(), [10.0, 11.0, 1.0, 2.0]);
        assert_eq!(cpu.core_history[1].values().collect::<Vec<_>>(), [3.0]);
    }

    #[test]
    fn network_peaks_keep_the_highest_rate_even_after_it_leaves_the_history() {
        let mut n = Network::default();
        n.push_rates(5.0, 1.0);
        n.push_rates(9.0, 0.5);
        n.push_rates(2.0, 0.0);
        assert_eq!((n.peak_down, n.peak_up), (9.0, 1.0));
        for _ in 0..HISTORY + 1 {
            n.push_rates(0.0, 0.0);
        }
        assert_eq!((n.peak_down, n.peak_up), (9.0, 1.0));
        assert_eq!(n.down.last(), 0.0);
    }
}
