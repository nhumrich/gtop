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

pub struct Demo {
    pub snap: Snapshot,
    t: u32,
    rng: Rng,
}

impl Demo {
    pub fn new() -> Self {
        let mut demo = Self { snap: base(), t: 0, rng: Rng::new(7) };
        for _ in 0..360 {
            demo.step();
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
        let mine = p.user == "nick";
        let t = f64::from(self.t);
        let wobble = 0.5 + 0.5 * (t / 5.0 + f64::from(pid)).sin();
        Some(Details {
            pid,
            start: u64::from(pid) * 1000,
            name: p.name.clone(),
            state: if p.cpu > 1.0 { "running" } else { "sleeping" }.into(),
            user: p.user.clone(),
            parent: Some((1, "systemd".into())),
            elapsed_secs: Some(u64::from(pid) * 37 % 400_000 + 90),
            threads: Some(1 + pid % 40),
            memory: p.memory,
            read_rate: mine.then_some(2.4e6 * wobble),
            write_rate: mine.then_some(3.1e5 * wobble),
            read_total: mine.then_some(u64::from(pid) * 9_000_000),
            write_total: mine.then_some(u64::from(pid) * 1_100_000),
            cwd: mine.then(|| "/home/nick/projects/otop".to_owned()),
            command: p.command.clone(),
        })
    }

    fn step(&mut self) {
        self.t += 1;
        let t = self.t as f32;
        let s = &mut self.snap;
        let noise = |r: &mut Rng, a: f32| (r.next() - 0.5) * a;

        let cpu = (18.0 + 55.0 * wave(t, 40.0, 0.0) + 15.0 * wave(t, 9.0, 2.0) + noise(&mut self.rng, 8.0)).clamp(2.0, 100.0);
        s.cpu.usage.push(cpu);
        // One core pinned, one busy core that hops every few samples, the rest quiet.
        let n = s.cpu.cores.len();
        let mover = (self.t as usize / 12 * 7) % n;
        let cores = (0..n)
            .map(|i| {
                let quiet = 3.0 + cpu * 0.08 * wave(t, 17.0 + i as f32, i as f32) + noise(&mut self.rng, 5.0);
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

        let used = 18.0 + 6.0 * wave(t, 90.0, 0.5);
        s.memory.used = (used * GIB as f32) as u64;
        s.memory.available = s.memory.total - s.memory.used - 2 * GIB;
        s.memory.usage.push(used / 62.0 * 100.0);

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
        for (i, p) in s.processes.iter_mut().enumerate() {
            let w = wave(t, 7.0 + i as f32, i as f32 * 1.7);
            let base = BASE_CPU[i % BASE_CPU.len()];
            // A fast burst on top of the slow drift, so the row graphs show shapes within 16 samples.
            let burst = wave(t, 0.9 + (i % 5) as f32 * 0.5, i as f32 * 2.1).powi(3);
            p.cpu = (base * (0.5 + w) + base * 1.6 * burst + noise(&mut self.rng, 0.4)).clamp(0.0, 100.0);
        }
    }
}

const BASE_CPU: [f32; 12] = [38.0, 21.0, 14.0, 9.0, 6.5, 4.2, 2.5, 1.4, 0.9, 0.4, 0.2, 0.0];

fn series_of(len: usize, f: impl Fn(usize) -> f32) -> Series {
    let mut s = Series::default();
    for i in 0..len {
        s.push(f(i));
    }
    s
}

fn base() -> Snapshot {
    let proc_list = [
        ("firefox", "/usr/lib/firefox/firefox -contentproc -isForBrowser", "nick", 3.1),
        ("cargo", "cargo build --release --workspace", "nick", 1.2),
        ("rustc", "rustc --crate-name otop --edition=2024 src/main.rs", "nick", 2.4),
        ("code", "/opt/visual-studio-code/code --type=renderer --enable-crash-reporter", "nick", 1.9),
        ("ghostty", "ghostty", "nick", 0.4),
        ("pipewire", "/usr/bin/pipewire", "nick", 0.1),
        ("Xwayland", "Xwayland :0 -rootless -terminate 10 -core", "nick", 0.3),
        ("systemd-journald", "/usr/lib/systemd/systemd-journald", "root", 0.1),
        ("dockerd", "/usr/bin/dockerd -H fd:// --containerd=/run/containerd/containerd.sock", "root", 0.6),
        ("postgres", "postgres: checkpointer", "postgres", 0.5),
        ("ollama", "/usr/local/bin/ollama serve", "ollama", 5.2),
        ("kworker/3:1-events", "kworker/3:1-events", "root", 0.0),
        ("\u{65e5}\u{672c}\u{8a9e}-app", "/opt/app/\u{65e5}\u{672c}\u{8a9e}", "nick", 0.2),
        ("evil\x1b[31mname\x07", "bad\x1b]0;title\x07 command", "nick", 0.1),
        ("sshd", "sshd: /usr/bin/sshd -D [listener] 0 of 10-100 startups", "root", 0.0),
        ("NetworkManager", "/usr/bin/NetworkManager --no-daemon", "root", 0.1),
        ("slack", "/usr/lib/slack/slack --type=gpu-process", "nick", 1.1),
        ("tgk-demo", "/home/nick/tgk-demo --fullscreen", "nick", 0.3),
        ("node", "node /home/nick/app/server.js --port 8080", "nick", 0.8),
        ("zsh", "-zsh", "nick", 0.0),
    ];
    let mut processes: Vec<Process> = (0..60u32)
        .map(|i| {
            let (name, command, user, mem) = proc_list[i as usize % proc_list.len()];
            let pid = 1000 + i * 137 % 9000 + i;
            Process {
                pid,
                parent: None,
                start: u64::from(pid) * 1000,
                name: if i < 20 { name.to_owned() } else { format!("{name}-{i}") },
                command: command.to_owned(),
                user: user.to_owned(),
                cpu: 0.0,
                threads: 1 + (i * 7 % 23) * (i % 4 + 1),
                memory: ((mem + f64::from(i % 5) * 0.2) * GIB as f64) as u64 / 2,
            }
        })
        .collect();
    // A three-way tree under the first five roots, so tree mode has something to show.
    let pids: Vec<u32> = processes.iter().map(|p| p.pid).collect();
    for (i, p) in processes.iter_mut().enumerate().skip(5) {
        p.parent = Some(pids[(i - 5) / 3]);
    }
    Snapshot {
        host: Host {
            name: "orbit".into(),
            kernel: "7.3.6-arch1-2".into(),
            uptime_secs: 3 * 86_400 + 4 * 3600 + 1234,
            load: [0.0; 3],
        },
        cpu: Cpu {
            model: "AMD Ryzen 9 7950X 16-Core Processor".into(),
            usage: Series::default(),
            cores: vec![0.0; 24],
            core_history: Vec::new(),
            frequency_mhz: 4200,
            temperature_c: Some(60.0),
        },
        memory: Memory {
            total: 62 * GIB,
            used: 20 * GIB,
            available: 40 * GIB,
            cached: 11 * GIB + GIB / 3,
            swap_total: 8 * GIB,
            swap_used: GIB / 4,
            usage: Series::default(),
        },
        gpus: vec![
            Gpu {
                name: "NVIDIA GeForce RTX 4090".into(),
                usage: Series::default(),
                vram_total: 24 * GIB,
                vram_used: 8 * GIB,
                temperature_c: Some(58.0),
                power_w: Some(180.0),
            },
            Gpu {
                name: "AMD Radeon Graphics (iGPU)".into(),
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
            Disk { mount: "/mnt/storage/archive-with-a-very-long-name".into(), total: 7450 * GIB, used: 5100 * GIB, read: 0.0, write: 0.0 },
        ],
        processes,
    }
}

/// A snapshot with history, ready to draw.
#[cfg(test)]
pub fn snapshot() -> Snapshot {
    Demo::new().snap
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

    #[test]
    fn demo_has_a_hostile_process_name() {
        let s = snapshot();
        assert!(s.processes.iter().any(|p| p.name.contains('\x1b')));
    }
}
