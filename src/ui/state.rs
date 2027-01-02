//! Input state: sort, filter, selection, scroll and modal prompts. Pure, so it needs no terminal.

use std::collections::HashMap;
use std::time::Instant;

use super::{programs, tree};
use crate::sample::{Details, Process, Series, Snapshot};

pub const INTERVALS_MS: [u32; 7] = [250, 500, 1000, 1500, 2000, 3000, 5000];
const FILTER_MAX: usize = 64;
const WHEEL_LINES: i32 = 3;
/// Time constant of the lazy CPU average.
const CPU_SMOOTHING_SECS: f32 = 10.0;
/// Samples of CPU history per process: the row graph is 8 cells wide, two samples per cell.
pub const CPU_TRAIL: usize = 16;

/// The CPU card shows one of these. `h` and `s` each switch to their view, or back to the graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CpuView {
    #[default]
    Graph,
    Heatmap,
    Stacked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
    Pid,
    Name,
    Command,
    User,
    Threads,
    Cpu,
    Mem,
}

impl SortKey {
    /// Numbers read best largest first, text smallest first.
    pub fn default_desc(self) -> bool {
        matches!(self, Self::Cpu | Self::Mem | Self::Threads)
    }
}

/// Sort keys in on-screen column order.
pub const SORT_ORDER: [SortKey; 7] =
    [SortKey::Pid, SortKey::Name, SortKey::Command, SortKey::User, SortKey::Threads, SortKey::Cpu, SortKey::Mem];

/// The open detail pane. It belongs to one pid, not to the selection.
#[derive(Debug, Clone, Default)]
pub struct Pane {
    pub pid: u32,
    pub data: Option<Details>,
    pub exited: bool,
    /// CPU share since the pane opened.
    pub cpu: Series,
}

/// What a mouse position hits, as found by the renderer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    Header(SortKey),
    Row(u32),
    /// Index in `Snapshot::disks` at the time of drawing.
    Disk(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    Char(char),
    Ctrl(char),
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Home,
    End,
    Enter,
    Esc,
    Backspace,
    /// Positive scrolls down.
    Wheel(i32),
    Click(Hit),
    /// The pointer is over this, or over nothing (or left the window) when `None`.
    Hover(Option<Hit>),
    /// A new sample arrived: reconcile selection and scroll.
    Tick,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    None,
    Quit,
    Kill { pid: u32, start: u64, name: String, force: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Filter,
    /// Holds the pid and name from the moment the prompt opened.
    Confirm { pid: u32, start: u64, name: String, force: bool },
    Help,
}

#[derive(Debug, Clone)]
pub struct Notice {
    pub text: String,
    pub ok: bool,
    pub until: Instant,
}

#[derive(Debug, Clone)]
pub struct State {
    pub sort: SortKey,
    pub desc: bool,
    pub filter: String,
    pub mode: Mode,
    pub selected: Option<u32>,
    pub scroll: usize,
    pub paused: bool,
    pub interval_ms: u32,
    pub notice: Option<Notice>,
    /// Table rows on screen at the last render.
    pub page: usize,
    /// Sort keys whose columns show at the current width, in on-screen order.
    pub columns: Vec<SortKey>,
    pub pane: Option<Pane>,
    /// Show processes as a parent and child tree.
    pub tree: bool,
    /// Show the processes as a treemap, one box per program.
    pub boxes: bool,
    /// The card is big enough for boxes. Set from the same size check the drawing uses.
    boxes_room: bool,
    /// Mount of the hovered disk. A name, not an index, so a changed disk list cannot move it to another disk.
    pub hover: Option<String>,
    /// Rank CPU by a smoothed value, so rows do not jump at every sample.
    pub cpu_lazy: bool,
    /// Smoothed CPU by pid, with the start time that says which process it belongs to.
    smooth: HashMap<u32, (u64, f32)>,
    /// Recent CPU readings by pid, oldest first, with the start time that says which process they belong to.
    trail: HashMap<u32, (u64, Vec<f32>)>,
    /// Show process CPU as a share of one core, so it can pass 100.
    pub per_core: bool,
    /// What the CPU card draws under its title.
    pub cpu_view: CpuView,
    /// CPU by program over time, recorded at every sample, also while the stacked view is not shown.
    pub programs: programs::Programs,
    /// Folded branches, by pid and start time so a reused pid does not inherit the fold.
    collapsed: HashMap<u32, u64>,
    refresh: bool,
    /// Last known row of the selection, used when its process disappears.
    anchor: usize,
}

impl State {
    pub fn new(interval_ms: u32) -> Self {
        Self {
            sort: SortKey::Mem,
            desc: true,
            filter: String::new(),
            mode: Mode::Normal,
            selected: None,
            scroll: 0,
            paused: false,
            interval_ms: nearest_interval(interval_ms),
            notice: None,
            page: 10,
            columns: SORT_ORDER.to_vec(),
            pane: None,
            tree: false,
            boxes: false,
            boxes_room: true,
            hover: None,
            cpu_lazy: true,
            smooth: HashMap::new(),
            trail: HashMap::new(),
            per_core: false,
            cpu_view: CpuView::Graph,
            programs: programs::Programs::default(),
            collapsed: HashMap::new(),
            refresh: false,
            anchor: 0,
        }
    }

    fn compare(&self, a: &Process, b: &Process) -> std::cmp::Ordering {
        let ord = match self.sort {
            SortKey::Pid => a.pid.cmp(&b.pid),
            SortKey::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            SortKey::Command => a.command.to_lowercase().cmp(&b.command.to_lowercase()),
            SortKey::User => a.user.cmp(&b.user),
            SortKey::Threads => a.threads.cmp(&b.threads),
            SortKey::Cpu if self.cpu_lazy => self.lazy_cpu(a).total_cmp(&self.lazy_cpu(b)),
            SortKey::Cpu => a.cpu.total_cmp(&b.cpu),
            SortKey::Mem => a.memory.cmp(&b.memory),
        };
        let ord = if self.desc { ord.reverse() } else { ord };
        ord.then(a.pid.cmp(&b.pid))
    }

    /// The value lazy CPU sort ranks by. Falls back to the current reading before the first sample.
    pub fn lazy_cpu(&self, p: &Process) -> f32 {
        self.smooth.get(&p.pid).filter(|(start, _)| *start == p.start).map_or(p.cpu, |(_, v)| *v)
    }

    /// Recent CPU readings of the process, oldest first. Empty when it has no history yet.
    pub fn cpu_trail(&self, p: &Process) -> &[f32] {
        self.trail.get(&p.pid).filter(|(start, _)| *start == p.start).map_or(&[], |(_, v)| v)
    }

    #[cfg(test)]
    fn trail_len(&self) -> usize {
        self.trail.len()
    }

    #[cfg(test)]
    fn smooth_len(&self) -> usize {
        self.smooth.len()
    }

    /// Adds the processes of one new sample to the CPU-by-program history. Call it with every `smooth_cpu`.
    pub fn record_programs(&mut self, snap: &Snapshot) {
        self.programs.record(&snap.processes);
    }

    /// Folds one sample into the averages. `dt` is the real time since the last one, in seconds.
    pub fn smooth_cpu(&mut self, snap: &Snapshot, dt: f32) {
        let alpha = 1.0 - (-dt.max(0.0) / CPU_SMOOTHING_SECS).exp();
        let old = std::mem::take(&mut self.smooth);
        self.smooth = snap
            .processes
            .iter()
            .map(|p| {
                let value = match old.get(&p.pid) {
                    Some((start, v)) if *start == p.start => v + alpha * (p.cpu - v),
                    _ => p.cpu,
                };
                (p.pid, (p.start, value))
            })
            .collect();

        let mut old = std::mem::take(&mut self.trail);
        self.trail = snap
            .processes
            .iter()
            .map(|p| {
                let mut values = match old.remove(&p.pid) {
                    Some((start, v)) if start == p.start => v,
                    _ => Vec::with_capacity(CPU_TRAIL),
                };
                if values.len() == CPU_TRAIL {
                    values.remove(0);
                }
                values.push(p.cpu);
                (p.pid, (p.start, values))
            })
            .collect();
    }

    /// The rows on screen, in order: a sorted list, or a tree whose siblings follow the sort.
    pub fn rows<'a>(&self, snap: &'a Snapshot) -> Vec<tree::Row<'a>> {
        let needle = self.filter.to_lowercase();
        let mut all: Vec<&Process> = snap.processes.iter().collect();
        if !self.tree {
            all.retain(|p| needle.is_empty() || matches_filter(p, &needle));
            all.sort_by(|a, b| self.compare(a, b));
            return all.into_iter().map(tree::Row::flat).collect();
        }
        all.sort_by(|a, b| self.compare(a, b));
        let is_match = |p: &Process| matches_filter(p, &needle);
        tree::build(&all, (!needle.is_empty()).then_some(&is_match as &dyn Fn(&Process) -> bool), &self.collapsed)
    }

    /// True when the card draws boxes. Keys and drawing both ask this, so they cannot disagree.
    pub fn boxes_shown(&self) -> bool {
        self.boxes && self.boxes_room
    }

    pub fn set_boxes_room(&mut self, room: bool) {
        self.boxes_room = room;
    }

    /// The processes that match the filter, in sample order.
    pub fn matching<'a>(&self, snap: &'a Snapshot) -> Vec<&'a Process> {
        let needle = self.filter.to_lowercase();
        snap.processes.iter().filter(|p| needle.is_empty() || matches_filter(p, &needle)).collect()
    }

    /// Filtered and sorted processes, in the order of `rows`.
    pub fn view<'a>(&self, snap: &'a Snapshot) -> Vec<&'a Process> {
        self.rows(snap).into_iter().map(|r| r.p).collect()
    }

    /// Index of the selection in `view`, falling back to the last known row.
    pub fn selected_index(&self, view: &[&Process]) -> usize {
        self.selected
            .and_then(|pid| view.iter().position(|p| p.pid == pid))
            .unwrap_or(self.anchor)
            .min(view.len().saturating_sub(1))
    }

    /// First visible row, clamped so the page stays full.
    pub fn scroll_for(&self, len: usize, rows: usize) -> usize {
        self.scroll.min(len.saturating_sub(rows))
    }

    pub fn set_page(&mut self, rows: usize) {
        self.page = rows.max(1);
    }

    /// Call after the page size changed, so the selection stays on screen.
    pub fn refit(&mut self, snap: &Snapshot) {
        if self.selected.is_some() {
            self.ensure_visible(snap);
        }
        self.reconcile(snap);
    }

    pub fn set_columns(&mut self, columns: Vec<SortKey>) {
        self.columns = columns;
    }

    /// The pid and start time to read details for, once per request.
    pub fn take_refresh(&mut self) -> Option<(u32, Option<u64>)> {
        if !std::mem::take(&mut self.refresh) {
            return None;
        }
        self.pane.as_ref().filter(|p| !p.exited && !self.boxes_shown()).map(|p| (p.pid, p.data.as_ref().map(|d| d.start)))
    }

    /// `None` means the process is gone, so the pane keeps its last values.
    pub fn set_details(&mut self, pid: u32, details: Option<Details>) {
        let Some(pane) = self.pane.as_mut().filter(|p| p.pid == pid) else { return };
        match details {
            Some(d) => pane.data = Some(d),
            None => pane.exited = true,
        }
    }

    pub fn set_notice(&mut self, text: String, ok: bool, until: Instant) {
        self.notice = Some(Notice { text, ok, until });
    }

    /// Returns true when a notice vanished.
    pub fn expire(&mut self, now: Instant) -> bool {
        if self.notice.as_ref().is_some_and(|n| n.until <= now) {
            self.notice = None;
            return true;
        }
        false
    }

    pub fn update(&mut self, input: Input, snap: &Snapshot) -> Action {
        if let Input::Hover(over) = input {
            self.hover = match (over, &self.mode) {
                (Some(Hit::Disk(i)), Mode::Normal | Mode::Filter) => snap.disks.get(i).map(|d| d.mount.clone()),
                _ => None,
            };
            return Action::None;
        }
        let tick = input == Input::Tick;
        let action = match self.mode.clone() {
            Mode::Normal => self.normal(input, snap),
            Mode::Filter => self.filtering(input, snap),
            Mode::Confirm { pid, start, name, force } => self.confirm(input, pid, start, name, force),
            Mode::Help => match input {
                Input::Ctrl('c') => Action::Quit,
                Input::Tick | Input::Wheel(_) | Input::Click(_) => Action::None,
                _ => {
                    self.mode = Mode::Normal;
                    Action::None
                }
            },
        };
        self.reconcile(snap);
        if tick {
            self.track_pane(snap);
        }
        action
    }

    fn track_pane(&mut self, snap: &Snapshot) {
        let Some(pane) = self.pane.as_mut().filter(|p| !p.exited) else { return };
        match snap.processes.iter().find(|p| p.pid == pane.pid) {
            Some(p) => {
                pane.cpu.push(p.cpu);
                self.refresh = true;
            }
            None => pane.exited = true,
        }
    }

    fn toggle_pane(&mut self, snap: &Snapshot) {
        let view = self.view(snap);
        if view.is_empty() {
            return;
        }
        let at = if self.selected.is_some() {
            self.selected_index(&view)
        } else {
            self.scroll_for(view.len(), self.page)
        };
        let target = view[at];
        self.selected = Some(target.pid);
        self.anchor = at;
        if self.pane.as_ref().is_some_and(|p| p.pid == target.pid) {
            self.pane = None;
            return;
        }
        let mut cpu = Series::default();
        cpu.push(target.cpu);
        self.pane = Some(Pane { pid: target.pid, data: None, exited: false, cpu });
        self.refresh = true;
    }

    fn toggle_tree(&mut self, snap: &Snapshot) {
        self.tree = !self.tree;
        self.reconcile(snap);
        if self.selected.is_some() {
            self.ensure_visible(snap);
        }
    }

    /// Folds or unfolds the selected branch. Folding a row with no children folds its parent.
    fn fold(&mut self, snap: &Snapshot, fold: bool) {
        if !self.tree || !self.filter.is_empty() {
            return;
        }
        let rows = self.rows(snap);
        let Some(row) = rows.get(self.selected_row(&rows)) else { return };
        if !fold {
            self.collapsed.remove(&row.p.pid);
            return;
        }
        let target = if row.descendants > 0 && !row.collapsed {
            Some(row.p)
        } else {
            row.up.and_then(|up| rows.iter().find(|r| r.p.pid == up)).map(|r| r.p)
        };
        if let Some(p) = target {
            self.collapsed.insert(p.pid, p.start);
            self.selected = Some(p.pid);
        }
    }

    pub fn selected_row(&self, rows: &[tree::Row]) -> usize {
        self.selected
            .and_then(|pid| rows.iter().position(|r| r.p.pid == pid))
            .unwrap_or(self.anchor)
            .min(rows.len().saturating_sub(1))
    }

    /// Moves the sort to the next or previous visible column, wrapping round.
    fn cycle_sort(&mut self, dir: isize) {
        let n = SORT_ORDER.len() as isize;
        let at = SORT_ORDER.iter().position(|k| *k == self.sort).unwrap_or(0) as isize;
        for step in 1..=n {
            let key = SORT_ORDER[(at + dir * step).rem_euclid(n) as usize];
            if self.columns.contains(&key) {
                self.sort_by_key(key);
                return;
            }
        }
    }

    fn toggle_boxes(&mut self) {
        self.boxes = !self.boxes;
        // The pane was not read while hidden.
        self.refresh = self.pane.is_some();
    }

    /// Keys that act on a process or the list do nothing while boxes show, because no row is on screen.
    /// The sort keys `c`, `C`, `m` and the left and right arrows still work: the sort picks what the boxes show.
    fn acts_on_rows(input: &Input) -> bool {
        matches!(
            input,
            Input::Enter
                | Input::Up
                | Input::Down
                | Input::PageUp
                | Input::PageDown
                | Input::Home
                | Input::End
                | Input::Wheel(_)
                | Input::Click(_)
                | Input::Char('j' | 'k' | 'p' | 'n' | 'x' | 'X' | '[' | ']')
        )
    }

    fn normal(&mut self, input: Input, snap: &Snapshot) -> Action {
        if self.boxes_shown() && Self::acts_on_rows(&input) {
            return Action::None;
        }
        match input {
            Input::Esc if self.pane.is_some() && !self.boxes_shown() => self.pane = None,
            Input::Ctrl('c') | Input::Esc | Input::Char('q') => return Action::Quit,
            Input::Enter => self.toggle_pane(snap),
            Input::Left | Input::Right if self.boxes_shown() => {
                self.sort_by_key(if self.sort == SortKey::Cpu { SortKey::Mem } else { SortKey::Cpu });
            }
            Input::Left => self.cycle_sort(-1),
            Input::Right => self.cycle_sort(1),
            Input::Char('j') | Input::Down => self.move_by(snap, 1),
            Input::Char('k') | Input::Up => self.move_by(snap, -1),
            Input::PageDown => self.move_by(snap, self.page as isize),
            Input::PageUp => self.move_by(snap, -(self.page as isize)),
            Input::Home => self.move_by(snap, isize::MIN / 2),
            Input::End => self.move_by(snap, isize::MAX / 2),
            Input::Wheel(lines) => {
                let len = self.view(snap).len();
                let max = len.saturating_sub(self.page);
                let step = lines.saturating_mul(WHEEL_LINES);
                self.scroll = self.scroll.min(max).saturating_add_signed(step as isize).min(max);
            }
            Input::Click(Hit::Row(pid)) => {
                self.selected = Some(pid);
                self.anchor = self.selected_index(&self.view(snap));
                self.ensure_visible(snap);
            }
            Input::Click(Hit::Header(key)) => self.sort_by(key),
            Input::Click(Hit::Disk(_)) => {}
            Input::Char('c') => self.sort_by_key(SortKey::Cpu),
            Input::Char('C') => {
                self.cpu_lazy = !self.cpu_lazy;
                self.sort_by_key(SortKey::Cpu);
            }
            Input::Char('m') => self.sort_by_key(SortKey::Mem),
            Input::Char('p') => self.sort_by_key(SortKey::Pid),
            Input::Char('n') => self.sort_by_key(SortKey::Name),
            Input::Char('t') => {
                if self.boxes_shown() {
                    self.toggle_boxes();
                    self.tree = false;
                }
                self.toggle_tree(snap);
            }
            Input::Char('b') => self.toggle_boxes(),
            Input::Char('i') => self.per_core = !self.per_core,
            Input::Char('h') => self.cpu_view = if self.cpu_view == CpuView::Heatmap { CpuView::Graph } else { CpuView::Heatmap },
            Input::Char('s') => self.cpu_view = if self.cpu_view == CpuView::Stacked { CpuView::Graph } else { CpuView::Stacked },
            Input::Char('[') => self.fold(snap, true),
            Input::Char(']') => self.fold(snap, false),
            Input::Char('/') => self.mode = Mode::Filter,
            Input::Char('x') => self.ask_kill(snap, false),
            Input::Char('X') => self.ask_kill(snap, true),
            Input::Char(' ') => self.paused = !self.paused,
            Input::Char('+' | '=') => self.step_interval(1),
            Input::Char('-' | '_') => self.step_interval(-1),
            Input::Char('?') => self.mode = Mode::Help,
            _ => {}
        }
        Action::None
    }

    fn filtering(&mut self, input: Input, snap: &Snapshot) -> Action {
        match input {
            Input::Ctrl('c') => return Action::Quit,
            Input::Esc => {
                self.filter.clear();
                self.mode = Mode::Normal;
            }
            Input::Enter => self.mode = Mode::Normal,
            Input::Backspace => {
                self.filter.pop();
            }
            Input::Char(c) if !c.is_control() && self.filter.chars().count() < FILTER_MAX => {
                self.filter.push(c);
            }
            Input::Down if !self.boxes_shown() => self.move_by(snap, 1),
            Input::Up if !self.boxes_shown() => self.move_by(snap, -1),
            Input::PageDown if !self.boxes_shown() => self.move_by(snap, self.page as isize),
            Input::PageUp if !self.boxes_shown() => self.move_by(snap, -(self.page as isize)),
            _ => {}
        }
        Action::None
    }

    fn confirm(&mut self, input: Input, pid: u32, start: u64, name: String, force: bool) -> Action {
        match input {
            Input::Ctrl('c') => Action::Quit,
            Input::Char('y' | 'Y') | Input::Enter => {
                self.mode = Mode::Normal;
                Action::Kill { pid, start, name, force }
            }
            Input::Tick | Input::Wheel(_) | Input::Click(_) => Action::None,
            _ => {
                self.mode = Mode::Normal;
                Action::None
            }
        }
    }

    fn ask_kill(&mut self, snap: &Snapshot, force: bool) {
        let view = self.view(snap);
        if let Some(p) = view.get(self.selected_index(&view)) {
            self.mode = Mode::Confirm { pid: p.pid, start: p.start, name: p.name.clone(), force };
        }
    }

    fn sort_by_key(&mut self, key: SortKey) {
        self.sort = key;
        self.desc = key.default_desc();
        self.scroll = 0;
    }

    fn sort_by(&mut self, key: SortKey) {
        if self.sort == key {
            self.desc = !self.desc;
        } else {
            self.sort = key;
            self.desc = key.default_desc();
        }
        self.scroll = 0;
    }

    fn step_interval(&mut self, dir: isize) {
        let at = INTERVALS_MS.iter().position(|&m| m == self.interval_ms).unwrap_or(2);
        let next = at.saturating_add_signed(dir).min(INTERVALS_MS.len() - 1);
        self.interval_ms = INTERVALS_MS[next];
    }

    fn move_by(&mut self, snap: &Snapshot, delta: isize) {
        let view = self.view(snap);
        if view.is_empty() {
            self.selected = None;
            return;
        }
        let at = self.selected_index(&view);
        let to = at.saturating_add_signed(delta).min(view.len() - 1);
        self.selected = Some(view[to].pid);
        self.anchor = to;
        self.ensure_visible(snap);
    }

    fn ensure_visible(&mut self, snap: &Snapshot) {
        let view = self.view(snap);
        let at = self.selected_index(&view);
        if at < self.scroll {
            self.scroll = at;
        } else if at >= self.scroll + self.page {
            self.scroll = at + 1 - self.page;
        }
    }

    /// A selection hidden inside a folded branch moves to the folded ancestor that shows.
    fn select_visible_ancestor(&mut self, snap: &Snapshot, view: &[&Process]) {
        let Some(pid) = self.selected.filter(|_| self.tree && !self.collapsed.is_empty()) else { return };
        if view.iter().any(|p| p.pid == pid) {
            return;
        }
        let parents: HashMap<u32, Option<u32>> = snap.processes.iter().map(|p| (p.pid, p.parent)).collect();
        let (mut cur, mut steps) = (pid, 0);
        while let Some(Some(up)) = parents.get(&cur).copied() {
            if steps > parents.len() {
                break;
            }
            if view.iter().any(|p| p.pid == up) {
                self.selected = Some(up);
                return;
            }
            cur = up;
            steps += 1;
        }
    }

    /// Keeps the selection on a real row and the scroll inside the list.
    fn reconcile(&mut self, snap: &Snapshot) {
        if !self.collapsed.is_empty() {
            let live: HashMap<u32, u64> = snap.processes.iter().map(|p| (p.pid, p.start)).collect();
            self.collapsed.retain(|pid, start| live.get(pid) == Some(start));
        }
        let view = self.view(snap);
        self.select_visible_ancestor(snap, &view);
        match view.is_empty() {
            true => {
                self.selected = None;
                self.anchor = 0;
            }
            false => {
                let at = self.selected_index(&view);
                self.selected = Some(view[at].pid);
                self.anchor = at;
            }
        }
        self.scroll = self.scroll_for(view.len(), self.page);
    }
}

fn nearest_interval(ms: u32) -> u32 {
    INTERVALS_MS
        .iter()
        .copied()
        .min_by_key(|m| m.abs_diff(ms))
        .unwrap_or(1000)
}

fn matches_filter(p: &Process, needle: &str) -> bool {
    p.name.to_lowercase().contains(needle)
        || p.command.to_lowercase().contains(needle)
        || p.user.to_lowercase().contains(needle)
        || p.pid.to_string().contains(needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(pid: u32, name: &str, cpu: f32, memory: u64) -> Process {
        Process {
            pid,
            name: name.into(),
            command: format!("/usr/bin/{name} --flag"),
            user: "root".into(),
            cpu,
            memory,
            ..Process::default()
        }
    }

    fn snap(list: Vec<Process>) -> Snapshot {
        Snapshot { processes: list, ..Snapshot::default() }
    }

    fn five() -> Snapshot {
        snap(vec![
            proc(10, "alpha", 5.0, 500),
            proc(20, "Bravo", 50.0, 100),
            proc(30, "charlie", 20.0, 900),
            proc(40, "delta", 1.0, 300),
            proc(50, "echo", 20.0, 200),
        ])
    }

    fn by_cpu() -> State {
        let mut st = State::new(1000);
        st.sort = SortKey::Cpu;
        st
    }

    fn pids(state: &State, s: &Snapshot) -> Vec<u32> {
        state.view(s).iter().map(|p| p.pid).collect()
    }

    #[test]
    fn default_sort_is_memory_descending_with_pid_tiebreak() {
        let st = State::new(1000);
        assert_eq!(pids(&st, &five()), [30, 10, 40, 50, 20]);
        let mut s = five();
        s.processes[3].memory = 500;
        assert_eq!(pids(&st, &s), [30, 10, 40, 50, 20]);
    }

    #[test]
    fn sort_keys_and_direction() {
        let s = five();
        let mut st = State::new(1000);
        st.update(Input::Char('c'), &s);
        assert_eq!(pids(&st, &s), [20, 30, 50, 10, 40]);
        st.update(Input::Char('m'), &s);
        assert_eq!(pids(&st, &s), [30, 10, 40, 50, 20]);
        st.update(Input::Char('p'), &s);
        assert_eq!(pids(&st, &s), [10, 20, 30, 40, 50]);
        st.update(Input::Char('n'), &s);
        assert_eq!(pids(&st, &s), [10, 20, 30, 40, 50]);
        st.update(Input::Click(Hit::Header(SortKey::Name)), &s);
        assert_eq!(pids(&st, &s), [50, 40, 30, 20, 10]);
        st.update(Input::Click(Hit::Header(SortKey::Mem)), &s);
        assert!(st.desc);
        st.update(Input::Click(Hit::Header(SortKey::Mem)), &s);
        assert!(!st.desc);
    }

    #[test]
    fn filter_matches_name_command_user_and_pid() {
        let s = five();
        let mut st = State::new(1000);
        st.update(Input::Char('/'), &s);
        for c in "RAVO".chars() {
            st.update(Input::Char(c), &s);
        }
        assert_eq!(pids(&st, &s), [20]);
        st.update(Input::Enter, &s);
        assert_eq!(st.mode, Mode::Normal);
        assert_eq!(st.filter, "RAVO");
        st.update(Input::Char('/'), &s);
        st.update(Input::Esc, &s);
        assert!(st.filter.is_empty());
        assert_eq!(pids(&st, &s).len(), 5);
        st.update(Input::Char('/'), &s);
        for c in "30".chars() {
            st.update(Input::Char(c), &s);
        }
        assert_eq!(pids(&st, &s), [30]);
    }

    #[test]
    fn keys_in_filter_mode_do_not_trigger_commands() {
        let s = five();
        let mut st = State::new(1000);
        st.update(Input::Char('/'), &s);
        assert_eq!(st.update(Input::Char('q'), &s), Action::None);
        assert_eq!(st.update(Input::Char('x'), &s), Action::None);
        assert_eq!(st.filter, "qx");
        assert_eq!(st.update(Input::Ctrl('c'), &s), Action::Quit);
    }

    #[test]
    fn selection_follows_pid_when_order_changes() {
        let mut s = five();
        let mut st = by_cpu();
        st.update(Input::Down, &s);
        assert_eq!(st.selected, Some(30));
        s.processes[0].cpu = 99.0;
        st.update(Input::Tick, &s);
        assert_eq!(st.selected, Some(30));
        let view = st.view(&s);
        assert_eq!(st.selected_index(&view), 2);
    }

    #[test]
    fn selection_moves_to_neighbour_when_process_exits() {
        let mut s = five();
        let mut st = by_cpu();
        st.update(Input::Down, &s);
        st.update(Input::Down, &s);
        assert_eq!(st.selected, Some(50));
        s.processes.retain(|p| p.pid != 50);
        st.update(Input::Tick, &s);
        assert_eq!(st.selected, Some(10));
        s.processes.clear();
        st.update(Input::Tick, &s);
        assert_eq!(st.selected, None);
    }

    #[test]
    fn movement_clamps_and_scroll_follows() {
        let s = snap((1..=30).map(|i| proc(i, "p", 30.0 - i as f32, 1)).collect());
        let mut st = State::new(1000);
        st.set_page(10);
        st.update(Input::Up, &s);
        assert_eq!(st.selected, Some(1));
        st.update(Input::End, &s);
        assert_eq!(st.selected, Some(30));
        assert_eq!(st.scroll, 20);
        st.update(Input::Home, &s);
        assert_eq!((st.selected, st.scroll), (Some(1), 0));
        st.update(Input::PageDown, &s);
        assert_eq!(st.selected, Some(11));
        assert_eq!(st.scroll, 1);
        for _ in 0..50 {
            st.update(Input::Wheel(5), &s);
        }
        assert_eq!(st.scroll, 20);
        st.update(Input::Wheel(-100), &s);
        assert_eq!(st.scroll, 0);
    }

    #[test]
    fn scroll_clamps_when_list_shrinks() {
        let mut s = snap((1..=30).map(|i| proc(i, "p", 1.0, 1)).collect());
        let mut st = State::new(1000);
        st.set_page(10);
        st.update(Input::End, &s);
        s.processes.truncate(12);
        st.update(Input::Tick, &s);
        assert_eq!(st.scroll, 2);
        s.processes.truncate(3);
        st.update(Input::Tick, &s);
        assert_eq!(st.scroll, 0);
    }

    #[test]
    fn click_selects_row_by_pid() {
        let s = five();
        let mut st = State::new(1000);
        st.update(Input::Click(Hit::Row(40)), &s);
        assert_eq!(st.selected, Some(40));
    }

    #[test]
    fn kill_confirm_holds_pid_and_name_from_open() {
        let mut s = five();
        let mut st = by_cpu();
        st.update(Input::Down, &s);
        st.update(Input::Char('x'), &s);
        assert_eq!(st.mode, Mode::Confirm { pid: 30, start: 0, name: "charlie".into(), force: false });
        s.processes[2].name = "other".into();
        s.processes.retain(|p| p.pid != 30);
        st.update(Input::Tick, &s);
        let action = st.update(Input::Char('y'), &s);
        assert_eq!(action, Action::Kill { pid: 30, start: 0, name: "charlie".into(), force: false });
        assert_eq!(st.mode, Mode::Normal);
    }

    #[test]
    fn kill_confirm_cancels_on_anything_else() {
        let s = five();
        let mut st = State::new(1000);
        st.update(Input::Char('X'), &s);
        assert!(matches!(st.mode, Mode::Confirm { force: true, .. }));
        assert_eq!(st.update(Input::Char('n'), &s), Action::None);
        assert_eq!(st.mode, Mode::Normal);
        st.update(Input::Char('x'), &s);
        assert_eq!(st.update(Input::Esc, &s), Action::None);
        assert_eq!(st.mode, Mode::Normal);
    }

    #[test]
    fn kill_needs_a_process() {
        let s = snap(vec![]);
        let mut st = State::new(1000);
        st.update(Input::Char('x'), &s);
        assert_eq!(st.mode, Mode::Normal);
    }

    #[test]
    fn quit_keys() {
        let s = five();
        for input in [Input::Char('q'), Input::Esc, Input::Ctrl('c')] {
            assert_eq!(State::new(1000).update(input, &s), Action::Quit);
        }
    }

    #[test]
    fn help_closes_on_any_key() {
        let s = five();
        let mut st = State::new(1000);
        st.update(Input::Char('?'), &s);
        assert_eq!(st.mode, Mode::Help);
        assert_eq!(st.update(Input::Char('q'), &s), Action::None);
        assert_eq!(st.mode, Mode::Normal);
    }

    #[test]
    fn pause_and_interval_limits() {
        let s = five();
        let mut st = State::new(1000);
        st.update(Input::Char(' '), &s);
        assert!(st.paused);
        for _ in 0..20 {
            st.update(Input::Char('+'), &s);
        }
        assert_eq!(st.interval_ms, 5000);
        for _ in 0..20 {
            st.update(Input::Char('-'), &s);
        }
        assert_eq!(st.interval_ms, 250);
        assert_eq!(State::new(10).interval_ms, 250);
        assert_eq!(State::new(99_999).interval_ms, 5000);
    }

    #[test]
    fn notice_expires() {
        let mut st = State::new(1000);
        let now = Instant::now();
        st.set_notice("sent".into(), true, now + std::time::Duration::from_secs(3));
        assert!(!st.expire(now));
        assert!(st.expire(now + std::time::Duration::from_secs(4)));
        assert!(st.notice.is_none());
    }

    #[test]
    fn arrows_cycle_sort_in_column_order_and_wrap() {
        let s = five();
        let mut st = State::new(1000);
        assert_eq!(st.sort, SortKey::Mem);
        st.update(Input::Right, &s);
        assert_eq!((st.sort, st.desc), (SortKey::Pid, false));
        st.update(Input::Right, &s);
        assert_eq!((st.sort, st.desc), (SortKey::Name, false));
        st.update(Input::Right, &s);
        assert_eq!((st.sort, st.desc), (SortKey::Command, false));
        st.update(Input::Right, &s);
        assert_eq!(st.sort, SortKey::User);
        st.update(Input::Right, &s);
        assert_eq!((st.sort, st.desc), (SortKey::Threads, true));
        st.update(Input::Right, &s);
        assert_eq!((st.sort, st.desc), (SortKey::Cpu, true));
        for _ in 0..5 {
            st.update(Input::Left, &s);
        }
        assert_eq!(st.sort, SortKey::Pid);
        st.update(Input::Left, &s);
        assert_eq!((st.sort, st.desc), (SortKey::Mem, true));
    }

    #[test]
    fn arrows_skip_hidden_columns() {
        let s = five();
        let mut st = State::new(1000);
        st.set_columns(vec![SortKey::Pid, SortKey::Name, SortKey::Cpu, SortKey::Mem]);
        st.update(Input::Char('n'), &s);
        st.update(Input::Right, &s);
        assert_eq!(st.sort, SortKey::Cpu);
        st.update(Input::Left, &s);
        assert_eq!(st.sort, SortKey::Name);
        // A sort on a column that just vanished still moves somewhere visible.
        st.sort = SortKey::User;
        st.update(Input::Right, &s);
        assert_eq!(st.sort, SortKey::Cpu);
        st.sort = SortKey::User;
        st.update(Input::Left, &s);
        assert_eq!(st.sort, SortKey::Name);
    }

    #[test]
    fn user_sort_is_alphabetical() {
        let mut s = five();
        s.processes[1].user = "alice".into();
        let mut st = State::new(1000);
        st.update(Input::Click(Hit::Header(SortKey::User)), &s);
        assert_eq!(pids(&st, &s)[0], 20);
    }

    #[test]
    fn arrows_do_nothing_in_filter_help_and_confirm() {
        let s = five();
        for key in ['/', '?', 'x'] {
            let mut st = State::new(1000);
            st.update(Input::Char(key), &s);
            let mode = st.mode.clone();
            st.update(Input::Right, &s);
            assert_eq!(st.sort, SortKey::Mem);
            if key == '/' {
                assert_eq!(st.mode, mode);
                st.update(Input::Left, &s);
                assert_eq!(st.sort, SortKey::Mem);
            }
        }
    }

    #[test]
    fn sorting_keeps_selection_on_pid() {
        let s = five();
        let mut st = State::new(1000);
        st.update(Input::Down, &s);
        let pid = st.selected;
        st.update(Input::Right, &s);
        assert_eq!(st.selected, pid);
    }

    #[test]
    fn enter_opens_pane_for_selection_and_toggles() {
        let s = five();
        let mut st = State::new(1000);
        st.update(Input::Down, &s);
        assert_eq!(st.selected, Some(10));
        st.update(Input::Enter, &s);
        assert_eq!(st.pane.as_ref().map(|p| p.pid), Some(10));
        assert_eq!(st.take_refresh(), Some((10, None)));
        assert_eq!(st.take_refresh(), None);
        st.update(Input::Enter, &s);
        assert!(st.pane.is_none());
    }

    #[test]
    fn enter_on_another_process_switches() {
        let s = five();
        let mut st = State::new(1000);
        st.update(Input::Enter, &s);
        assert_eq!(st.pane.as_ref().map(|p| p.pid), Some(30));
        st.update(Input::Down, &s);
        st.update(Input::Enter, &s);
        assert_eq!(st.pane.as_ref().map(|p| p.pid), Some(10));
    }

    #[test]
    fn enter_with_nothing_selected_opens_first_visible_row() {
        let s = snap((1..=30).map(|i| proc(i, "p", 1.0, 1000 - u64::from(i))).collect());
        let mut st = State::new(1000);
        st.set_page(10);
        st.scroll = 5;
        assert_eq!(st.selected, None);
        st.update(Input::Enter, &s);
        assert_eq!(st.selected, Some(6));
        assert_eq!(st.pane.as_ref().map(|p| p.pid), Some(6));
    }

    #[test]
    fn pane_stays_on_its_pid_while_selection_moves() {
        let s = five();
        let mut st = State::new(1000);
        st.update(Input::Enter, &s);
        st.update(Input::Down, &s);
        st.update(Input::Down, &s);
        assert_eq!(st.pane.as_ref().map(|p| p.pid), Some(30));
        assert_ne!(st.selected, Some(30));
    }

    #[test]
    fn esc_order_is_pane_then_quit_and_filter_input_first() {
        let s = five();
        let mut st = State::new(1000);
        st.update(Input::Enter, &s);
        st.update(Input::Char('/'), &s);
        st.update(Input::Char('a'), &s);
        assert_eq!(st.update(Input::Esc, &s), Action::None);
        assert!(st.pane.is_some() && st.filter.is_empty());
        assert_eq!(st.update(Input::Esc, &s), Action::None);
        assert!(st.pane.is_none());
        assert_eq!(st.update(Input::Esc, &s), Action::Quit);
        st.update(Input::Enter, &s);
        st.update(Input::Char('?'), &s);
        st.update(Input::Esc, &s);
        assert!(st.pane.is_some());
    }

    #[test]
    fn enter_in_filter_input_still_confirms() {
        let s = five();
        let mut st = State::new(1000);
        st.update(Input::Char('/'), &s);
        st.update(Input::Enter, &s);
        assert_eq!(st.mode, Mode::Normal);
        assert!(st.pane.is_none());
    }

    #[test]
    fn tick_records_cpu_history_and_asks_for_details() {
        let mut s = five();
        let mut st = State::new(1000);
        st.update(Input::Enter, &s);
        st.take_refresh();
        s.processes[2].cpu = 42.0;
        st.update(Input::Tick, &s);
        assert_eq!(st.pane.as_ref().map(|p| p.cpu.last()), Some(42.0));
        assert_eq!(st.take_refresh(), Some((30, None)));
    }

    #[test]
    fn pane_marks_exit_and_keeps_last_values() {
        let mut s = five();
        let mut st = State::new(1000);
        st.update(Input::Enter, &s);
        st.take_refresh();
        st.set_details(30, Some(Details { pid: 30, start: 77, name: "charlie".into(), ..Details::default() }));
        st.update(Input::Tick, &s);
        assert_eq!(st.take_refresh(), Some((30, Some(77))));
        st.set_details(30, None);
        let pane = st.pane.as_ref().expect("pane");
        assert!(pane.exited);
        assert_eq!(pane.data.as_ref().map(|d| d.start), Some(77));
        s.processes.retain(|p| p.pid != 30);
        st.update(Input::Tick, &s);
        assert_eq!(st.take_refresh(), None);
        assert!(st.pane.as_ref().is_some_and(|p| p.exited));
    }

    #[test]
    fn pane_marks_exit_when_process_leaves_the_list() {
        let mut s = five();
        let mut st = State::new(1000);
        st.update(Input::Enter, &s);
        s.processes.retain(|p| p.pid != 30);
        st.update(Input::Tick, &s);
        assert!(st.pane.as_ref().is_some_and(|p| p.exited));
    }

    #[test]
    fn late_details_for_a_closed_pane_are_ignored() {
        let s = five();
        let mut st = State::new(1000);
        st.update(Input::Enter, &s);
        st.update(Input::Enter, &s);
        st.set_details(30, None);
        assert!(st.pane.is_none());
    }

    fn boxed() -> State {
        let mut st = State::new(1000);
        st.boxes = true;
        st
    }

    #[test]
    fn b_toggles_boxes_and_keeps_the_selection_and_the_tree() {
        let s = five();
        let mut st = treed();
        st.update(Input::Char('j'), &s);
        let (sel, rows) = (st.selected, st.view(&s).len());
        st.update(Input::Char('b'), &s);
        assert!(st.boxes_shown());
        st.update(Input::Char('b'), &s);
        assert!(!st.boxes && st.tree);
        assert_eq!((st.selected, st.view(&s).len()), (sel, rows));
    }

    #[test]
    fn t_leaves_boxes_for_the_tree() {
        let s = five();
        let mut st = boxed();
        st.update(Input::Char('t'), &s);
        assert!(!st.boxes && st.tree);
    }

    #[test]
    fn process_keys_do_nothing_while_boxes_show() {
        let s = five();
        let mut st = boxed();
        st.selected = Some(30);
        let (sort, desc, sel) = (st.sort, st.desc, st.selected);
        for input in [
            Input::Char('x'),
            Input::Char('X'),
            Input::Enter,
            Input::Down,
            Input::Up,
            Input::Char('j'),
            Input::Char('k'),
            Input::PageDown,
            Input::End,
            Input::Char('p'),
            Input::Char('n'),
            Input::Char('['),
            Input::Wheel(3),
            Input::Click(Hit::Row(10)),
            Input::Click(Hit::Header(SortKey::Pid)),
        ] {
            assert_eq!(st.update(input.clone(), &s), Action::None);
            assert_eq!(st.mode, Mode::Normal, "{input:?} opened a prompt");
        }
        assert_eq!((st.sort, st.desc, st.selected, st.pane.is_none()), (sort, desc, sel, true));
        assert!(st.boxes_shown());
    }

    #[test]
    fn arrows_switch_the_size_of_the_boxes() {
        let s = five();
        for key in [Input::Left, Input::Right] {
            let mut st = boxed();
            st.update(key.clone(), &s);
            assert!(st.boxes_shown() && st.sort == SortKey::Cpu && st.desc, "{key:?}");
            st.update(key.clone(), &s);
            assert!(st.boxes_shown() && st.sort == SortKey::Mem && st.desc, "{key:?}");
            // Every sort but CPU shows memory, so the first press must show CPU.
            st.sort = SortKey::Name;
            st.update(key.clone(), &s);
            assert_eq!(st.sort, SortKey::Cpu, "{key:?}");
        }
    }

    #[test]
    fn c_and_m_pick_the_size_of_the_boxes() {
        let s = five();
        let mut st = boxed();
        assert_eq!(st.sort, SortKey::Mem);
        st.update(Input::Char('c'), &s);
        assert!(st.boxes_shown() && st.sort == SortKey::Cpu && st.cpu_lazy);
        st.update(Input::Char('C'), &s);
        assert!(st.boxes_shown() && st.sort == SortKey::Cpu && !st.cpu_lazy);
        st.update(Input::Char('m'), &s);
        assert!(st.boxes_shown() && st.sort == SortKey::Mem);
    }

    #[test]
    fn global_keys_still_work_while_boxes_show() {
        let s = five();
        let mut st = boxed();
        st.update(Input::Char('/'), &s);
        assert_eq!(st.mode, Mode::Filter);
        st.update(Input::Down, &s);
        st.update(Input::Esc, &s);
        st.update(Input::Char(' '), &s);
        assert!(st.paused);
        st.update(Input::Char('+'), &s);
        st.update(Input::Char('?'), &s);
        assert_eq!(st.mode, Mode::Help);
        st.update(Input::Char('x'), &s);
        assert_eq!(st.update(Input::Char('q'), &s), Action::Quit);
    }

    #[test]
    fn too_small_a_card_keeps_the_list_and_its_keys() {
        let s = five();
        let mut st = boxed();
        st.set_boxes_room(false);
        assert!(!st.boxes_shown());
        st.update(Input::Char('j'), &s);
        st.update(Input::Char('x'), &s);
        assert!(matches!(st.mode, Mode::Confirm { .. }));
    }

    #[test]
    fn the_pane_hides_and_is_not_read_while_boxes_show() {
        let s = five();
        let mut st = State::new(1000);
        st.update(Input::Enter, &s);
        st.take_refresh();
        st.update(Input::Char('b'), &s);
        st.update(Input::Tick, &s);
        assert_eq!(st.take_refresh(), None);
        assert!(st.pane.is_some());
        st.update(Input::Char('b'), &s);
        assert_eq!(st.take_refresh().map(|r| r.0), Some(30));
    }

    #[test]
    fn matching_applies_the_filter_before_grouping() {
        let s = five();
        let mut st = State::new(1000);
        st.filter = "char".into();
        assert_eq!(st.matching(&s).len(), 1);
        st.filter.clear();
        assert_eq!(st.matching(&s).len(), 5);
    }

    fn family() -> Snapshot {
        let mut list = vec![
            proc(1, "init", 1.0, 100),
            proc(2, "shell", 5.0, 200),
            proc(3, "editor", 2.0, 900),
            proc(4, "build", 9.0, 300),
            proc(5, "other", 3.0, 50),
        ];
        for (p, parent) in list.iter_mut().zip([None, Some(1), Some(2), Some(2), None]) {
            p.parent = parent;
            p.start = u64::from(p.pid) * 10;
        }
        snap(list)
    }

    fn treed() -> State {
        let mut st = State::new(1000);
        st.tree = true;
        st
    }

    #[test]
    fn t_toggles_tree_and_keeps_the_selection() {
        let s = family();
        let mut st = State::new(1000);
        st.update(Input::Char('3'), &s);
        st.update(Input::Click(Hit::Row(4)), &s);
        st.update(Input::Char('t'), &s);
        assert!(st.tree);
        assert_eq!(pids(&st, &s), [1, 2, 3, 4, 5]);
        assert_eq!(st.selected, Some(4));
        st.update(Input::Char('t'), &s);
        assert!(!st.tree);
        assert_eq!(st.selected, Some(4));
    }

    #[test]
    fn tree_siblings_follow_the_sort_and_arrows_re_sort() {
        let s = family();
        let mut st = treed();
        st.update(Input::Char('c'), &s);
        assert_eq!(pids(&st, &s), [5, 1, 2, 4, 3], "cpu desc: roots 5 (3.0) then 1 (1.0); under 2 build before editor");
        st.update(Input::Char('p'), &s);
        assert_eq!(pids(&st, &s), [1, 2, 3, 4, 5]);
        st.update(Input::Right, &s);
        assert_eq!(st.sort, SortKey::Name);
        assert_eq!(pids(&st, &s), [1, 2, 4, 3, 5], "by name: build before editor");
    }

    #[test]
    fn brackets_fold_and_unfold_the_selected_branch() {
        let s = family();
        let mut st = treed();
        st.update(Input::Char('p'), &s);
        st.update(Input::Click(Hit::Row(2)), &s);
        st.update(Input::Char('['), &s);
        assert_eq!(pids(&st, &s), [1, 2, 5]);
        assert_eq!(st.selected, Some(2));
        st.update(Input::Char(']'), &s);
        assert_eq!(pids(&st, &s), [1, 2, 3, 4, 5]);
    }

    #[test]
    fn folding_a_leaf_folds_its_parent_and_selects_it() {
        let s = family();
        let mut st = treed();
        st.update(Input::Char('p'), &s);
        st.update(Input::Click(Hit::Row(4)), &s);
        st.update(Input::Char('['), &s);
        assert_eq!(pids(&st, &s), [1, 2, 5]);
        assert_eq!(st.selected, Some(2));
    }

    #[test]
    fn selection_hidden_by_a_fold_moves_to_the_folded_ancestor() {
        let s = family();
        let mut st = treed();
        st.update(Input::Char('p'), &s);
        st.update(Input::Click(Hit::Row(1)), &s);
        st.update(Input::Char('['), &s);
        st.update(Input::Char(']'), &s);
        st.update(Input::Click(Hit::Row(3)), &s);
        st.update(Input::Click(Hit::Row(1)), &s);
        st.update(Input::Char('['), &s);
        assert_eq!(pids(&st, &s), [1, 5]);
        st.selected = Some(3);
        st.update(Input::Tick, &s);
        assert_eq!(st.selected, Some(1));
    }

    #[test]
    fn folds_drop_when_the_process_exits_or_the_pid_is_reused() {
        let mut s = family();
        let mut st = treed();
        st.update(Input::Char('p'), &s);
        st.update(Input::Click(Hit::Row(2)), &s);
        st.update(Input::Char('['), &s);
        s.processes[1].start += 1;
        st.update(Input::Tick, &s);
        assert_eq!(pids(&st, &s), [1, 2, 3, 4, 5], "a new process on the pid starts unfolded");
        s.processes[1].start -= 1;
        assert_eq!(pids(&st, &s), [1, 2, 3, 4, 5], "and the old fold is gone for good");
    }

    #[test]
    fn filter_shows_matches_inside_folded_branches() {
        let s = family();
        let mut st = treed();
        st.update(Input::Char('p'), &s);
        st.update(Input::Click(Hit::Row(2)), &s);
        st.update(Input::Char('['), &s);
        st.update(Input::Char('/'), &s);
        for c in "editor".chars() {
            st.update(Input::Char(c), &s);
        }
        assert_eq!(pids(&st, &s), [1, 2, 3]);
        let rows = st.rows(&s);
        assert!(rows[0].dim && rows[1].dim && !rows[2].dim);
    }

    #[test]
    fn enter_and_kill_act_on_the_tree_row() {
        let s = family();
        let mut st = treed();
        st.update(Input::Char('p'), &s);
        st.update(Input::Click(Hit::Row(2)), &s);
        st.update(Input::Down, &s);
        assert_eq!(st.selected, Some(3));
        st.update(Input::Enter, &s);
        assert_eq!(st.pane.as_ref().map(|p| p.pid), Some(3));
        st.update(Input::Esc, &s);
        st.update(Input::Char('X'), &s);
        assert!(matches!(st.mode, Mode::Confirm { pid: 3, .. }));
        assert_eq!(st.update(Input::Char('y'), &s), Action::Kill { pid: 3, start: 30, name: "editor".into(), force: true });
    }

    #[test]
    fn h_toggles_the_heatmap_and_does_nothing_in_the_filter() {
        let s = family();
        let mut st = State::new(1000);
        assert_eq!(st.cpu_view, CpuView::Graph);
        st.update(Input::Char('h'), &s);
        assert_eq!(st.cpu_view, CpuView::Heatmap);
        st.update(Input::Char('h'), &s);
        assert_eq!(st.cpu_view, CpuView::Graph);
        st.update(Input::Char('/'), &s);
        st.update(Input::Char('h'), &s);
        assert_eq!(st.cpu_view, CpuView::Graph);
        assert_eq!(st.filter, "h");
    }

    #[test]
    fn s_toggles_the_stacked_view_and_does_nothing_in_the_filter() {
        let s = family();
        let mut st = State::new(1000);
        st.update(Input::Char('s'), &s);
        assert_eq!(st.cpu_view, CpuView::Stacked);
        st.update(Input::Char('s'), &s);
        assert_eq!(st.cpu_view, CpuView::Graph);
        st.update(Input::Char('/'), &s);
        st.update(Input::Char('s'), &s);
        assert_eq!(st.cpu_view, CpuView::Graph);
        assert_eq!(st.filter, "s");
    }

    #[test]
    fn only_one_cpu_view_is_active_and_each_key_goes_to_its_own_view() {
        let s = family();
        let mut st = State::new(1000);
        st.update(Input::Char('h'), &s);
        st.update(Input::Char('s'), &s);
        assert_eq!(st.cpu_view, CpuView::Stacked);
        st.update(Input::Char('h'), &s);
        assert_eq!(st.cpu_view, CpuView::Heatmap);
        st.update(Input::Char('s'), &s);
        assert_eq!(st.cpu_view, CpuView::Stacked);
    }

    #[test]
    fn every_sample_adds_one_entry_to_the_program_history_even_when_the_view_is_off() {
        let s = family();
        let mut st = State::new(1000);
        st.record_programs(&s);
        st.record_programs(&s);
        assert_eq!(st.programs.len(), 2);
    }

    #[test]
    fn i_toggles_per_core_and_keys_do_nothing_in_the_filter() {
        let s = family();
        let mut st = State::new(1000);
        st.update(Input::Char('i'), &s);
        assert!(st.per_core);
        st.update(Input::Char('/'), &s);
        st.update(Input::Char('t'), &s);
        st.update(Input::Char('i'), &s);
        assert!(st.per_core && !st.tree);
        assert_eq!(st.filter, "ti");
    }

    #[test]
    fn brackets_do_nothing_in_list_mode() {
        let s = family();
        let mut st = State::new(1000);
        st.update(Input::Click(Hit::Row(2)), &s);
        st.update(Input::Char('['), &s);
        assert_eq!(pids(&st, &s).len(), 5);
    }

    fn rank(st: &State, s: &Snapshot) -> Vec<u32> {
        st.view(s).iter().map(|p| p.pid).collect()
    }

    fn with_cpu(pairs: &[(u32, f32)]) -> Snapshot {
        snap(pairs.iter().map(|&(pid, cpu)| proc(pid, "p", cpu, 1)).collect())
    }

    fn threaded() -> Snapshot {
        let mut s = five();
        for (p, t) in s.processes.iter_mut().zip([4, 90, 4, 1, 12]) {
            p.threads = t;
        }
        s
    }

    #[test]
    fn threads_sort_largest_first_with_pid_tiebreak_and_header_click_reverses() {
        let s = threaded();
        let mut st = State::new(1000);
        st.update(Input::Click(Hit::Header(SortKey::Threads)), &s);
        assert_eq!(st.sort, SortKey::Threads);
        assert_eq!(rank(&st, &s), [20, 50, 10, 30, 40]);
        st.update(Input::Click(Hit::Header(SortKey::Threads)), &s);
        assert_eq!(rank(&st, &s), [40, 10, 30, 50, 20]);
    }

    #[test]
    fn command_sorts_a_to_z_ignoring_case_with_pid_tiebreak_and_click_reverses() {
        let mut s = five();
        for (p, c) in s.processes.iter_mut().zip(["zsh -l", "Apple", "apple", "bash", "bash"]) {
            p.command = c.to_owned();
        }
        let mut st = State::new(1000);
        st.update(Input::Click(Hit::Header(SortKey::Command)), &s);
        assert_eq!((st.sort, st.desc), (SortKey::Command, false));
        assert_eq!(rank(&st, &s), [20, 30, 40, 50, 10]);
        st.update(Input::Click(Hit::Header(SortKey::Command)), &s);
        assert_eq!(rank(&st, &s), [10, 40, 50, 20, 30], "ties keep pid order");
    }

    #[test]
    fn arrows_visit_command_between_name_and_user_and_skip_it_when_hidden() {
        let s = five();
        let mut st = State::new(1000);
        st.sort = SortKey::Name;
        st.update(Input::Right, &s);
        assert_eq!(st.sort, SortKey::Command);
        st.update(Input::Right, &s);
        assert_eq!(st.sort, SortKey::User);
        st.set_columns(vec![SortKey::Pid, SortKey::Name, SortKey::Cpu, SortKey::Mem]);
        st.sort = SortKey::Command;
        st.update(Input::Right, &s);
        assert_eq!(st.sort, SortKey::Cpu, "a hidden command sort moves on");
        st.sort = SortKey::Name;
        st.update(Input::Right, &s);
        assert_eq!(st.sort, SortKey::Cpu);
    }

    #[test]
    fn command_sort_works_among_tree_siblings() {
        let mut s = family();
        for (p, c) in s.processes.iter_mut().zip(["r", "k", "z", "a", "q"]) {
            p.command = c.to_owned();
        }
        let mut st = treed();
        st.sort = SortKey::Command;
        st.desc = false;
        let order: Vec<u32> = st.view(&s).iter().map(|p| p.pid).collect();
        assert_eq!(order, [5, 1, 2, 4, 3]);
    }

    #[test]
    fn arrows_visit_threads_between_user_and_cpu() {
        let s = five();
        let mut st = State::new(1000);
        st.sort = SortKey::User;
        st.update(Input::Right, &s);
        assert_eq!(st.sort, SortKey::Threads);
        st.update(Input::Right, &s);
        assert_eq!(st.sort, SortKey::Cpu);
    }

    #[test]
    fn arrows_skip_a_hidden_threads_column_and_leave_a_hidden_sort() {
        let s = five();
        let mut st = State::new(1000);
        st.set_columns(vec![SortKey::Pid, SortKey::Name, SortKey::Cpu, SortKey::Mem]);
        st.sort = SortKey::User;
        st.update(Input::Right, &s);
        assert_eq!(st.sort, SortKey::Cpu, "from a hidden sort, go to the next visible one");
        st.sort = SortKey::Threads;
        st.update(Input::Left, &s);
        assert_eq!(st.sort, SortKey::Name);
        st.sort = SortKey::Threads;
        st.update(Input::Right, &s);
        assert_eq!(st.sort, SortKey::Cpu);
    }

    #[test]
    fn a_hidden_threads_sort_still_sorts_and_works_in_the_tree() {
        let mut s = family();
        for (p, t) in s.processes.iter_mut().zip([1, 2, 3, 40, 5]) {
            p.threads = t;
        }
        let mut st = treed();
        st.set_columns(vec![SortKey::Pid, SortKey::Name, SortKey::Cpu, SortKey::Mem]);
        st.sort = SortKey::Threads;
        st.desc = true;
        let order: Vec<u32> = st.view(&s).iter().map(|p| p.pid).collect();
        assert_eq!(order, [5, 1, 2, 4, 3, ], "siblings by threads: roots 5 then 1; 2 is the only child of 1; 4 before 3");
    }

    #[test]
    fn lazy_cpu_is_the_default_and_direct_follows_the_current_value() {
        let mut st = State::new(1000);
        assert!(st.cpu_lazy);
        st.update(Input::Char('c'), &five());
        assert!(st.cpu_lazy && st.sort == SortKey::Cpu && st.desc);
        st.update(Input::Char('c'), &five());
        assert!(st.cpu_lazy && st.desc, "a repeated c changes nothing");
    }

    #[test]
    fn capital_c_switches_between_lazy_and_direct_and_sorts_by_cpu() {
        let mut st = State::new(1000);
        st.update(Input::Char('C'), &five());
        assert!(!st.cpu_lazy && st.sort == SortKey::Cpu);
        st.update(Input::Char('C'), &five());
        assert!(st.cpu_lazy && st.sort == SortKey::Cpu);
    }

    #[test]
    fn lazy_rank_lags_a_spike_and_direct_does_not() {
        let mut lazy = by_cpu();
        let mut direct = by_cpu();
        direct.cpu_lazy = false;
        let calm = with_cpu(&[(1, 50.0), (2, 10.0)]);
        lazy.smooth_cpu(&calm, 1.0);
        assert_eq!(rank(&lazy, &calm), [1, 2]);
        let spike = with_cpu(&[(1, 50.0), (2, 90.0)]);
        lazy.smooth_cpu(&spike, 1.0);
        assert_eq!(rank(&lazy, &spike), [1, 2], "one spike does not move the row");
        assert_eq!(rank(&direct, &spike), [2, 1]);
        for _ in 0..30 {
            lazy.smooth_cpu(&spike, 1.0);
        }
        assert_eq!(rank(&lazy, &spike), [2, 1], "a lasting change moves it");
    }

    #[test]
    fn smoothing_depends_on_elapsed_time_not_sample_count() {
        let (a, b) = (with_cpu(&[(1, 0.0)]), with_cpu(&[(1, 100.0)]));
        let mut fast = by_cpu();
        let mut slow = by_cpu();
        fast.smooth_cpu(&a, 0.0);
        slow.smooth_cpu(&a, 0.0);
        for _ in 0..10 {
            fast.smooth_cpu(&b, 0.5);
        }
        slow.smooth_cpu(&b, 5.0);
        let (f, s) = (fast.lazy_cpu(&b.processes[0]), slow.lazy_cpu(&b.processes[0]));
        assert!((f - s).abs() < 0.01, "{f} vs {s}");
        let expect = 100.0 * (1.0 - (-0.5f32).exp());
        assert!((s - expect).abs() < 0.1, "time constant is 10 s: {s}");
    }

    #[test]
    fn a_new_process_starts_at_its_first_reading_and_exits_are_dropped() {
        let mut st = by_cpu();
        st.smooth_cpu(&with_cpu(&[(1, 80.0)]), 1.0);
        assert_eq!(st.lazy_cpu(&with_cpu(&[(1, 80.0)]).processes[0]), 80.0);
        st.smooth_cpu(&with_cpu(&[(2, 5.0)]), 1.0);
        assert_eq!(st.smooth_len(), 1);
    }

    #[test]
    fn a_reused_pid_does_not_inherit_the_old_average() {
        let mut st = by_cpu();
        let mut old = with_cpu(&[(1, 90.0)]);
        old.processes[0].start = 1;
        st.smooth_cpu(&old, 1.0);
        let mut new = with_cpu(&[(1, 2.0)]);
        new.processes[0].start = 2;
        st.smooth_cpu(&new, 1.0);
        assert_eq!(st.lazy_cpu(&new.processes[0]), 2.0);
    }

    #[test]
    fn tree_siblings_use_the_lazy_cpu_too() {
        let mut st = treed();
        st.update(Input::Char('c'), &family());
        let mut s = family();
        st.smooth_cpu(&s, 1.0);
        s.processes[2].cpu = 40.0;
        st.smooth_cpu(&s, 1.0);
        let order: Vec<u32> = st.view(&s).iter().map(|p| p.pid).collect();
        let (editor, build) = (order.iter().position(|p| *p == 3), order.iter().position(|p| *p == 4));
        assert!(build < editor, "lazy keeps build first: {order:?}");
        st.cpu_lazy = false;
        let order: Vec<u32> = st.view(&s).iter().map(|p| p.pid).collect();
        assert!(order.iter().position(|p| *p == 3) < order.iter().position(|p| *p == 4), "{order:?}");
    }

    #[test]
    fn arrows_keep_the_cpu_mode() {
        let mut st = State::new(1000);
        st.update(Input::Char('C'), &five());
        st.update(Input::Right, &five());
        st.update(Input::Left, &five());
        assert_eq!(st.sort, SortKey::Cpu);
        assert!(!st.cpu_lazy);
    }

    fn trail_of(st: &State, s: &Snapshot, pid: u32) -> Vec<f32> {
        st.cpu_trail(s.processes.iter().find(|p| p.pid == pid).expect("process")).to_vec()
    }

    #[test]
    fn cpu_trail_keeps_the_newest_samples_oldest_first_and_is_capped() {
        let mut st = by_cpu();
        let mut last = with_cpu(&[(1, 0.0)]);
        for i in 0..CPU_TRAIL + 5 {
            last = with_cpu(&[(1, i as f32)]);
            st.smooth_cpu(&last, 1.0);
        }
        let trail = trail_of(&st, &last, 1);
        assert_eq!(trail.len(), CPU_TRAIL);
        assert_eq!(trail.last().copied(), Some((CPU_TRAIL + 4) as f32), "newest at the end");
        assert_eq!(trail[0], 5.0, "the oldest five are gone");
        assert!(trail.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn cpu_trail_is_empty_before_any_sample_and_for_an_unknown_process() {
        let st = by_cpu();
        let s = with_cpu(&[(1, 50.0)]);
        assert!(st.cpu_trail(&s.processes[0]).is_empty());
    }

    #[test]
    fn a_reused_pid_starts_an_empty_trail_and_gone_processes_are_dropped() {
        let mut st = by_cpu();
        let mut old = with_cpu(&[(1, 90.0), (2, 5.0)]);
        old.processes[0].start = 1;
        st.smooth_cpu(&old, 1.0);
        st.smooth_cpu(&old, 1.0);
        assert_eq!(trail_of(&st, &old, 1), [90.0, 90.0]);
        let mut new = with_cpu(&[(1, 2.0)]);
        new.processes[0].start = 2;
        assert!(st.cpu_trail(&new.processes[0]).is_empty(), "the old trail does not belong to the new process");
        st.smooth_cpu(&new, 1.0);
        assert_eq!(trail_of(&st, &new, 1), [2.0]);
        assert_eq!(st.trail_len(), 1, "pid 2 is gone");
    }

    #[test]
    fn hover_names_the_disk_and_clears() {
        let s = crate::ui::demo::snapshot();
        let mut st = State::new(1000);
        st.update(Input::Hover(Some(Hit::Disk(1))), &s);
        assert_eq!(st.hover.as_deref(), Some(&*s.disks[1].mount));
        st.update(Input::Hover(Some(Hit::Row(1))), &s);
        assert_eq!(st.hover, None, "a row is not a disk");
        st.update(Input::Hover(Some(Hit::Disk(0))), &s);
        st.update(Input::Hover(None), &s);
        assert_eq!(st.hover, None);
        st.update(Input::Hover(Some(Hit::Disk(999))), &s);
        assert_eq!(st.hover, None, "a stale index shows nothing");
    }

    #[test]
    fn hover_is_off_under_a_prompt_and_does_not_close_help() {
        let s = crate::ui::demo::snapshot();
        let mut st = State::new(1000);
        st.update(Input::Char('?'), &s);
        st.update(Input::Hover(Some(Hit::Disk(0))), &s);
        assert_eq!(st.hover, None);
        assert_eq!(st.mode, Mode::Help, "a mouse move does not close help");
    }

    #[test]
    fn a_click_on_a_disk_does_nothing() {
        let s = crate::ui::demo::snapshot();
        let mut st = State::new(1000);
        st.update(Input::Tick, &s);
        let (sel, sort) = (st.selected, st.sort);
        assert_eq!(st.update(Input::Click(Hit::Disk(0)), &s), Action::None);
        assert_eq!((st.selected, st.sort), (sel, sort));
    }
}
