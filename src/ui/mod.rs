//! The screen: `render` turns a snapshot and the input state into pixels plus text runs.

pub mod boxes;
pub mod demo;
pub mod detail;
pub mod draw;
pub mod format;
pub mod layout;
pub mod panels;
pub mod programs;
pub mod state;
pub mod tree;
pub mod svg;
pub mod theme;

use crate::sample::Snapshot;
use draw::{Canvas, Rect, Run};
use layout::Kind;
use state::{Hit, Mode, State};
use theme::Theme;

pub struct Scene {
    pub pixmap: tiny_skia::Pixmap,
    pub text: Vec<Run>,
    pub hits: Vec<(Rect, Hit)>,
    pub cols: u16,
    pub rows: u16,
    pub cell: (u32, u32),
    /// Process rows that fit on screen.
    #[allow(dead_code)]
    pub table_rows: usize,
}

impl Scene {
    pub fn hit_at(&self, col: u16, row: u16) -> Option<Hit> {
        self.hits.iter().rev().find(|(r, _)| r.contains(col, row)).map(|(_, h)| *h)
    }
}

/// What the table shows at this size: list rows, and the sortable columns that fit.
pub struct TableFit {
    /// The card has room for the treemap.
    pub boxes: bool,
    pub page: usize,
    pub sorts: Vec<state::SortKey>,
}

pub fn table_fit(cols: u16, rows: u16, snap: &Snapshot, pane_open: bool) -> TableFit {
    let Some(card) = layout::plan(cols, rows, snap).table() else {
        return TableFit { boxes: false, page: 1, sorts: Vec::new() };
    };
    let c = panels::content(card);
    let pane = if pane_open { detail::fit(c).rows } else { 0 };
    TableFit { boxes: boxes::fits(c), page: usize::from(c.rows.saturating_sub(2 + pane)).max(1), sorts: panels::sortable(c.cols) }
}

pub fn render(snap: &Snapshot, state: &State, size: (u16, u16), cell: (u32, u32), theme: &Theme) -> Scene {
    let (cols, rows) = size;
    let cell = (cell.0.max(1), cell.1.max(1));
    let mut cv = Canvas::new(cols, rows, cell, theme);
    let plan = layout::plan(cols, rows, snap);
    for (_, r) in &plan.cards {
        cv.card(*r);
    }
    if let Some(r) = plan.header {
        panels::header(&mut cv, r, snap, state);
    }
    let mut table_rows = 0;
    for (kind, r) in &plan.cards {
        match kind {
            Kind::Cpu => panels::cpu(&mut cv, *r, snap, state),
            Kind::Mem => panels::memory(&mut cv, *r, snap),
            Kind::Gpu => panels::gpu(&mut cv, *r, snap),
            Kind::Net => panels::network(&mut cv, *r, snap),
            Kind::Disk => panels::disks(&mut cv, *r, snap),
            Kind::Table => table_rows = panels::table(&mut cv, *r, snap, state),
        }
    }
    if let Some(r) = plan.footer {
        panels::footer(&mut cv, r, state);
    }
    let screen = Rect::new(0, 0, cols, rows);
    match &state.mode {
        Mode::Help => panels::help(&mut cv, screen),
        Mode::Confirm { pid, name, force, .. } => panels::confirm(&mut cv, screen, *pid, name, *force),
        _ => {}
    }
    if let (Some(mount), Mode::Normal | Mode::Filter) = (&state.hover, &state.mode) {
        let shown = snap.disks.iter().position(|d| &d.mount == mount).and_then(|i| {
            let (area, _) = cv.hits.iter().rev().find(|(_, h)| *h == Hit::Disk(i))?;
            Some((i, *area))
        });
        // The box never covers the hovered disk, so its hit stays and the same cell still resolves to it.
        if let Some((i, area)) = shown {
            let others: Vec<Rect> = cv.hits.iter().filter(|(r, h)| matches!(h, Hit::Disk(_)) && *r != area).map(|(r, _)| *r).collect();
            panels::disk_tip(&mut cv, screen, area, &others, &snap.disks[i]);
        }
    }
    Scene { pixmap: cv.pm, text: cv.runs, hits: cv.hits, cols, rows, cell, table_rows }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene(cols: u16, rows: u16, state: &State) -> Scene {
        render(&demo::snapshot(), state, (cols, rows), (10, 20), &Theme::new(None, None))
    }

    fn check_text(s: &Scene) {
        let screen = Rect::new(0, 0, s.cols, s.rows);
        for (i, a) in s.text.iter().enumerate() {
            let ra = Rect::new(a.col, a.row, a.width(), 1);
            assert!(ra.right() <= screen.right() && ra.row < s.rows, "{}x{}: {a:?} out of bounds", s.cols, s.rows);
            assert!(!a.text.chars().any(char::is_control), "control char in {a:?}");
            for b in &s.text[i + 1..] {
                assert!(!ra.intersects(Rect::new(b.col, b.row, b.width(), 1)), "{}x{}: {a:?} overlaps {b:?}", s.cols, s.rows);
            }
        }
    }

    /// A snapshot and a state that has seen `CPU_TRAIL` samples of it, so rows have a CPU history.
    fn with_history() -> (Snapshot, State) {
        let mut demo = demo::Demo::hostile();
        let mut state = State::new(1000);
        let mut snap = demo.snap.clone();
        for _ in 0..state::CPU_TRAIL {
            snap = demo.sample().clone();
            state.smooth_cpu(&snap, 1.0);
        }
        (snap, state)
    }

    #[test]
    fn row_graphs_replace_the_bars_without_moving_any_text() {
        let (snap, hist) = with_history();
        let theme = Theme::new(None, None);
        let fresh = State::new(1000);
        for size in [(160, 45), (200, 60), (80, 24)] {
            let (a, b) = (render(&snap, &hist, size, (10, 20), &theme), render(&snap, &fresh, size, (10, 20), &theme));
            let texts = |s: &Scene| s.text.iter().map(|r| (r.col, r.row, r.text.clone())).collect::<Vec<_>>();
            assert_eq!(texts(&a), texts(&b), "{size:?}: same text and columns");
            assert!(a.pixmap.data() != b.pixmap.data(), "{size:?}: history changes the pixels");
            assert_eq!(a.hits.len(), b.hits.len());
        }
        let narrow = render(&snap, &hist, (57, 30), (10, 20), &theme);
        let plain = render(&snap, &fresh, (57, 30), (10, 20), &theme);
        assert_eq!(narrow.pixmap.data(), plain.pixmap.data(), "no CPU graph column below the bar width");
    }

    #[test]
    fn a_selected_row_keeps_its_graph_and_it_follows_the_tree() {
        let (snap, mut state) = with_history();
        let theme = Theme::new(None, None);
        let base = render(&snap, &state, (160, 45), (10, 20), &theme);
        state.update(state::Input::Down, &snap);
        let picked = render(&snap, &state, (160, 45), (10, 20), &theme);
        assert!(base.pixmap.data() != picked.pixmap.data());
        state.update(state::Input::Char('t'), &snap);
        let tree = render(&snap, &state, (160, 45), (10, 20), &theme);
        assert!(tree.table_rows > 0 && tree.pixmap.data() != base.pixmap.data());
    }

    /// A state with the first row open in the pane, and a snapshot that has it.
    fn with_pane(exited: bool) -> (Snapshot, State) {
        let demo = demo::Demo::hostile();
        let snap = demo.snap.clone();
        let mut state = State::new(1000);
        state.update(state::Input::Enter, &snap);
        let pid = state.pane.as_ref().map(|p| p.pid).expect("pane");
        state.set_details(pid, demo.details(pid));
        if exited {
            state.set_details(pid, None);
        }
        (snap, state)
    }

    #[test]
    fn every_size_renders_without_panic_and_text_stays_clean() {
        let plain = State::new(1000);
        let (snap, open) = with_pane(false);
        let (_, gone) = with_pane(true);
        let mut tree = with_pane(false).1;
        let mut tree_core = State::new(1000);
        let mut boxed = with_pane(false).1;
        boxed.boxes = true;
        let mut boxed_filter = State::new(1000);
        boxed_filter.boxes = true;
        boxed_filter.filter = "a".into();
        let (mut cpu_boxes, mut cpu_filter, mut cpu_core) = (State::new(1000), State::new(1000), State::new(1000));
        for state in [&mut cpu_boxes, &mut cpu_filter, &mut cpu_core] {
            state.boxes = true;
            state.sort = state::SortKey::Cpu;
        }
        cpu_filter.filter = "a".into();
        cpu_core.per_core = true;
        let mut idle = snap.clone();
        for p in &mut idle.processes {
            p.cpu = 0.0;
        }
        for state in [&mut tree, &mut tree_core] {
            for key in ['t', 'i', '['] {
                state.update(state::Input::Char(key), &snap);
            }
        }
        let mut heat = State::new(1000);
        heat.update(state::Input::Char('h'), &snap);
        let (hsnap, hist) = with_history();
        let mut hist_tree = hist.clone();
        let mut hist_core = hist.clone();
        hist_tree.update(state::Input::Char('t'), &hsnap);
        hist_core.update(state::Input::Char('['), &hsnap);
        hist_core.update(state::Input::Char('c'), &hsnap);
        let mut few = snap.clone();
        few.cpu.push_cores(vec![1.0; 200]);
        let (stacked_snap, stacked) = demo::stacked_state();
        let mut unrecorded = State::new(1000);
        unrecorded.update(state::Input::Char('s'), &snap);
        let theme = Theme::new(None, None);
        let light = Theme::new(Some(theme::Rgb(255, 255, 255)), Some(theme::Rgb(0x1f, 0x23, 0x28)));
        for cols in 0..=200u16 {
            for rows in [0u16, 1, 2, 3, 5, 7, 8, 9, 12, 16, 24, 35, 45, 60] {
                if cols % 7 != 0 && cols > 40 && cols != 80 && cols != 120 && cols != 160 && cols != 200 {
                    continue;
                }
                check_text(&scene(cols, rows, &plain));
                for state in [&open, &gone, &tree, &tree_core, &boxed, &boxed_filter, &cpu_boxes, &cpu_filter, &cpu_core] {
                    check_text(&render(&snap, state, (cols, rows), (10, 20), &theme));
                }
                for state in [&hist, &hist_tree, &hist_core] {
                    check_text(&render(&hsnap, state, (cols, rows), (10, 20), &theme));
                }
                check_text(&render(&idle, &cpu_boxes, (cols, rows), (10, 20), &theme));
                check_text(&render(&few, &cpu_core, (cols, rows), (10, 20), &theme));
                check_text(&render(&snap, &heat, (cols, rows), (10, 20), &theme));
                check_text(&render(&few, &heat, (cols, rows), (10, 20), &theme));
                check_text(&render(&Snapshot::default(), &heat, (cols, rows), (10, 20), &theme));
                check_text(&render(&stacked_snap, &stacked, (cols, rows), (10, 20), &theme));
                check_text(&render(&stacked_snap, &stacked, (cols, rows), (10, 20), &light));
                check_text(&render(&snap, &unrecorded, (cols, rows), (10, 20), &theme));
                check_text(&render(&Snapshot::default(), &stacked, (cols, rows), (10, 20), &theme));
            }
        }
    }

    /// The text runs on the foot row of the network card, left to right.
    fn net_foot(snap: &Snapshot, cols: u16, rows: u16) -> Option<Vec<String>> {
        let s = render(snap, &State::new(1000), (cols, rows), (10, 20), &Theme::new(None, None));
        let card = layout::plan(cols, rows, snap).cards.iter().find(|(k, _)| *k == Kind::Net).map(|(_, r)| *r)?;
        let c = panels::content(card);
        if c.rows < 4 {
            return None;
        }
        let mut runs: Vec<&Run> = s.text.iter().filter(|r| r.row == c.bottom() - 1 && r.col >= c.col && r.col < c.right()).collect();
        runs.sort_by_key(|r| r.col);
        Some(runs.iter().map(|r| r.text.clone()).collect())
    }

    #[test]
    fn network_foot_shows_the_peak_rates_after_the_totals() {
        let snap = demo::snapshot();
        let foot = net_foot(&snap, 200, 45).expect("foot row").join("");
        let want = format!(
            "Peak \u{25bc} {}  \u{25b2} {}",
            format::rate(f64::from(snap.network.peak_down)),
            format::rate(f64::from(snap.network.peak_up))
        );
        assert!(snap.network.peak_down > 0.0);
        assert!(foot.contains(&want), "{foot}");
        assert!(foot.find("Total").expect("total") < foot.find("Peak").expect("peak"));
    }

    #[test]
    fn network_peak_drops_whole_and_the_scale_label_keeps_priority() {
        let snap = demo::snapshot();
        let (mut seen_peak, mut seen_cut) = (false, false);
        for cols in 20..=200u16 {
            let Some(foot) = net_foot(&snap, cols, 45) else { continue };
            let text = foot.join("");
            let label = text.contains('\u{b1}');
            let peak = text.contains("Peak");
            if peak {
                assert!(label, "{cols}: the peak must not push out the scale label: {text}");
                assert_eq!(text.matches('\u{25bc}').count(), 2, "{cols}: {text}");
                assert_eq!(text.matches('\u{25b2}').count(), 2, "{cols}: {text}");
                seen_peak = true;
            } else {
                assert!(!text.contains("Pea"), "{cols}: cut peak: {text}");
                seen_cut |= label;
            }
        }
        assert!(seen_peak && seen_cut, "some width shows the peak and some shows only the label");
    }

    fn boxes_scene(cols: u16, rows: u16) -> (Scene, State) {
        let snap = demo::snapshot();
        let mut state = State::new(1000);
        state.boxes = true;
        let fit = table_fit(cols, rows, &snap, false);
        state.set_boxes_room(fit.boxes);
        (render(&snap, &state, (cols, rows), (10, 20), &Theme::new(None, None)), state)
    }

    #[test]
    fn boxes_view_draws_boxes_not_rows_and_names_itself() {
        let (s, state) = boxes_scene(160, 45);
        assert!(state.boxes_shown());
        assert!(s.text.iter().any(|r| r.text.contains("boxes")));
        assert!(!s.text.iter().any(|r| r.text.starts_with("PID")), "no list header");
        assert!(!s.hits.iter().any(|(_, h)| matches!(h, Hit::Row(_) | Hit::Header(_))));
        assert!(s.text.iter().any(|r| r.style.bold && r.text.chars().any(char::is_alphabetic)), "box names");
    }

    fn cpu_boxes_scene(snap: &Snapshot, per_core: bool) -> Scene {
        let mut state = State::new(1000);
        state.boxes = true;
        state.sort = state::SortKey::Cpu;
        state.per_core = per_core;
        state.set_boxes_room(table_fit(160, 45, snap, false).boxes);
        render(snap, &state, (160, 45), (10, 20), &Theme::new(None, None))
    }

    #[test]
    fn the_title_names_the_size_of_the_boxes() {
        let (s, _) = boxes_scene(160, 45);
        assert!(s.text.iter().any(|r| r.text.contains("boxes   memory")));
        let s = cpu_boxes_scene(&demo::snapshot(), false);
        assert!(s.text.iter().any(|r| r.text.contains("boxes   cpu")));
        assert!(!s.text.iter().any(|r| r.text.contains("cpu lazy") || r.text.contains("cpu direct")));
    }

    #[test]
    fn cpu_boxes_print_percents_and_all_idle_gives_one_more_box() {
        let snap = demo::snapshot();
        let s = cpu_boxes_scene(&snap, false);
        assert!(s.text.iter().any(|r| r.text.ends_with('%') || r.text.contains("% \u{d7}")), "cpu percent in a box");
        let mut idle = snap.clone();
        for p in &mut idle.processes {
            p.cpu = 0.0;
        }
        let s = cpu_boxes_scene(&idle, false);
        assert!(s.text.iter().any(|r| r.text.ends_with(" more")));
        let card = layout::plan(160, 45, &idle).table().expect("table");
        let c = panels::content(card);
        let area = Rect::new(c.col, c.row + 1, c.cols, c.rows - 1);
        let names = s.text.iter().filter(|r| r.style.bold && r.row >= area.row && r.row < area.bottom() && r.col >= area.col);
        assert_eq!(names.filter(|r| !r.text.ends_with(" more")).count(), 0, "only the more box");
    }

    #[test]
    fn sort_keys_switch_the_boxes_while_they_show() {
        let snap = demo::snapshot();
        let (_, mut state) = boxes_scene(160, 45);
        assert!(state.boxes_shown() && state.sort == state::SortKey::Mem);
        state.update(state::Input::Char('c'), &snap);
        assert!(state.boxes_shown() && state.sort == state::SortKey::Cpu);
        state.update(state::Input::Char('m'), &snap);
        assert!(state.boxes_shown() && state.sort == state::SortKey::Mem);
    }

    #[test]
    fn boxes_text_stays_inside_the_card_content() {
        let snap = demo::snapshot();
        let (s, _) = boxes_scene(160, 45);
        let card = layout::plan(160, 45, &snap).table().expect("table");
        let c = panels::content(card);
        let area = Rect::new(c.col, c.row + 1, c.cols, c.rows - 1);
        let named: Vec<_> = s.text.iter().filter(|r| r.row >= area.row && r.row < area.bottom() && r.col >= area.col).collect();
        assert!(named.len() > 3);
        for r in named {
            assert!(r.col + r.width() <= area.right(), "{r:?} leaves {area:?}");
        }
    }

    #[test]
    fn a_small_card_shows_the_list_and_list_keys() {
        let snap = demo::snapshot();
        let small = (8..120u16)
            .flat_map(|cols| (6..30u16).map(move |rows| (cols, rows)))
            .find(|(cols, rows)| layout::plan(*cols, *rows, &snap).table().is_some() && !table_fit(*cols, *rows, &snap, false).boxes)
            .expect("a size with a table card too small for boxes");
        let (s, mut state) = boxes_scene(small.0, small.1);
        assert!(state.boxes && !state.boxes_shown(), "{small:?}");
        assert!(!s.text.iter().any(|r| r.text.contains("boxes")), "{small:?}: title must not claim boxes");
        state.update(state::Input::Char('x'), &snap);
        assert!(matches!(state.mode, Mode::Confirm { .. }));
    }

    #[test]
    fn footer_lists_only_working_keys_while_boxes_show() {
        let (s, _) = boxes_scene(200, 45);
        let text: Vec<&str> = s.text.iter().map(|r| r.text.as_str()).collect();
        assert!(text.contains(&"b") && text.contains(&"t"));
        assert!(!text.contains(&"x") && !text.contains(&"X") && !text.contains(&"Enter") && !text.contains(&"j/k"));
    }

    #[test]
    fn footer_shows_the_size_keys_only_in_the_boxes() {
        let snap = demo::snapshot();
        let keys = |state: &State| -> Vec<String> {
            let s = render(&snap, state, (200, 45), (10, 20), &Theme::new(None, None));
            s.text.iter().filter(|r| r.row == 44).map(|r| r.text.trim().to_owned()).collect()
        };
        let has = |v: &[String], k: &str| v.iter().any(|t| t == k);
        let mut state = State::new(1000);
        let list = keys(&state);
        assert!(!has(&list, "c") && !has(&list, "m") && has(&list, "i"));
        state.update(state::Input::Char('b'), &snap);
        let memory = keys(&state);
        assert!(has(&memory, "c") && has(&memory, "m") && !has(&memory, "i"));
        state.update(state::Input::Char('c'), &snap);
        let cpu = keys(&state);
        assert!(has(&cpu, "c") && has(&cpu, "m") && has(&cpu, "i"), "{cpu:?}");
    }

    #[test]
    fn tree_mode_draws_guides_and_fold_counts() {
        let snap = demo::snapshot();
        let mut state = State::new(1000);
        state.update(state::Input::Char('t'), &snap);
        let s = render(&snap, &state, (160, 45), (10, 20), &Theme::new(None, None));
        assert!(s.text.iter().any(|r| r.text.contains('\u{251c}') || r.text.contains('\u{2514}')), "guide lines");
        assert!(s.text.iter().any(|r| r.text == "tree" || r.text.contains("tree")));
        let fold = state.rows(&snap).iter().find(|r| r.descendants > 0).map(|r| r.p.pid).expect("a parent");
        state.update(state::Input::Click(Hit::Row(fold)), &snap);
        state.update(state::Input::Char('['), &snap);
        let s = render(&snap, &state, (160, 45), (10, 20), &Theme::new(None, None));
        assert!(s.text.iter().any(|r| r.text.contains(" +")), "fold count");
        assert!(s.table_rows > 0);
    }

    #[test]
    fn command_header_is_clickable_and_sortable_when_shown() {
        let snap = demo::snapshot();
        let scene = render(&snap, &State::new(1000), (160, 40), (10, 20), &Theme::new(None, None));
        assert!(scene.hits.iter().any(|(_, h)| *h == state::Hit::Header(state::SortKey::Command)));
        assert!(panels::sortable(114).contains(&state::SortKey::Command));
        assert!(!panels::sortable(60).contains(&state::SortKey::Command));
    }

    #[test]
    fn thr_column_shows_only_when_the_table_is_wide_enough() {
        let snap = demo::snapshot();
        let shows = |cols: u16| {
            let scene = render(&snap, &State::new(1000), (cols, 40), (10, 20), &Theme::new(None, None));
            let has = scene.text.iter().any(|r| r.text.starts_with("THR"));
            let hit = scene.hits.iter().any(|(_, h)| *h == state::Hit::Header(state::SortKey::Threads));
            assert_eq!(has, hit, "label and click target agree at {cols}");
            has
        };
        assert!(shows(120) && shows(200));
        assert!(!shows(119) && !shows(80));
        assert!(panels::sortable(114).contains(&state::SortKey::Threads));
        assert!(!panels::sortable(113).contains(&state::SortKey::Threads));
    }

    #[test]
    fn title_names_the_cpu_sort_mode_only_while_sorting_by_cpu() {
        let snap = demo::snapshot();
        let mut state = State::new(1000);
        let shows = |state: &State, word: &str| {
            render(&snap, state, (80, 24), (10, 20), &Theme::new(None, None)).text.iter().any(|r| r.text.contains(word))
        };
        assert!(!shows(&state, "cpu lazy") && !shows(&state, "cpu direct"));
        state.update(state::Input::Char('c'), &snap);
        assert!(shows(&state, "cpu lazy"));
        state.update(state::Input::Char('C'), &snap);
        assert!(shows(&state, "cpu direct"));
    }

    fn cpu_card(snap: &Snapshot, heat: bool, size: (u16, u16), cell: (u32, u32), theme: &Theme) -> (Scene, Rect) {
        let mut state = State::new(1000);
        state.cpu_view = if heat { state::CpuView::Heatmap } else { state::CpuView::Graph };
        let s = render(snap, &state, size, cell, theme);
        let card = layout::plan(size.0, size.1, snap).cards.iter().find(|(k, _)| *k == layout::Kind::Cpu).map(|(_, r)| *r).expect("cpu card");
        (s, card)
    }

    #[test]
    fn heatmap_draws_core_labels_in_the_gutter_and_keeps_the_title() {
        let snap = demo::snapshot();
        let theme = Theme::new(None, None);
        let (s, card) = cpu_card(&snap, true, (160, 45), (10, 20), &theme);
        let c = panels::content(card);
        assert!(s.text.iter().any(|r| r.row == c.row && r.text.starts_with("CPU")));
        let labels: Vec<&Run> = s.text.iter().filter(|r| r.col == c.col && r.row > c.row && r.row < c.bottom()).collect();
        assert!(labels.len() >= 3, "{labels:?}");
        let mut rows: Vec<u16> = labels.iter().map(|r| r.row).collect();
        rows.dedup();
        assert_eq!(rows.len(), labels.len(), "one label per text row");
        let nums: Vec<usize> = labels.iter().map(|r| r.text.trim().parse().expect("core number")).collect();
        assert!(nums.windows(2).all(|w| w[0] < w[1]), "top to bottom, core 0 first: {nums:?}");
        assert!(s.text.iter().all(|r| !(r.row > c.row && r.row < c.bottom() && r.col >= c.col + 3 && r.col < c.right() && r.text.contains("core"))));
    }

    #[test]
    fn heatmap_shows_a_pinned_core_hot_and_the_default_view_is_unchanged() {
        let snap = demo::snapshot();
        let theme = Theme::new(None, None);
        let (heat, card) = cpu_card(&snap, true, (160, 45), (10, 20), &theme);
        let (line, _) = cpu_card(&snap, false, (160, 45), (10, 20), &theme);
        assert!(heat.pixmap.data() != line.pixmap.data());
        let c = panels::content(card);
        let x = (u32::from(c.right()) - 1) * 10;
        let hot = (u32::from(c.row) + 1) * 20..(u32::from(c.bottom())) * 20;
        let crit = hot.filter(|y| {
            let p = heat.pixmap.pixel(x, *y).expect("pixel");
            (p.red(), p.green(), p.blue()) == (theme.crit.0, theme.crit.1, theme.crit.2)
        });
        assert!(crit.count() >= 3, "the pinned core is a red band at the newest edge");
        let off = render(&snap, &State::new(1000), (160, 45), (10, 20), &theme);
        assert_eq!(off.pixmap.data(), line.pixmap.data());
    }

    #[test]
    fn heatmap_falls_back_to_the_normal_view_when_too_small_or_without_cores() {
        let theme = Theme::new(None, None);
        let snap = demo::snapshot();
        let mut none = snap.clone();
        none.cpu.core_history.clear();
        let (heat, _) = cpu_card(&none, true, (160, 45), (10, 20), &theme);
        let (line, _) = cpu_card(&none, false, (160, 45), (10, 20), &theme);
        assert_eq!(heat.pixmap.data(), line.pixmap.data(), "no cores");
        let mut small = 0;
        for rows in 6..30u16 {
            let plan = layout::plan(80, rows, &snap);
            let Some((_, card)) = plan.cards.iter().find(|(k, _)| *k == Kind::Cpu) else { continue };
            if panels::content(*card).rows < 4 {
                small += 1;
                let (heat, _) = cpu_card(&snap, true, (80, rows), (10, 20), &theme);
                let (line, _) = cpu_card(&snap, false, (80, rows), (10, 20), &theme);
                assert_eq!(heat.pixmap.data(), line.pixmap.data(), "80x{rows}");
            }
        }
        assert!(small > 0, "a size with a tiny CPU card exists");
    }

    fn cpu_runs(s: &Scene, card: Rect) -> Vec<&Run> {
        let c = panels::content(card);
        s.text.iter().filter(|r| r.row > c.row && r.row < c.bottom() && r.col >= c.col && r.col < c.right()).collect()
    }

    #[test]
    fn stacked_view_has_a_legend_with_a_percent_for_each_program_and_keeps_the_title() {
        let (snap, state) = demo::stacked_state();
        let theme = Theme::new(None, None);
        let s = render(&snap, &state, (160, 45), (10, 20), &theme);
        let card = layout::plan(160, 45, &snap).cards.iter().find(|(k, _)| *k == Kind::Cpu).map(|(_, r)| *r).expect("cpu card");
        let c = panels::content(card);
        assert!(s.text.iter().any(|r| r.row == c.row && r.text.starts_with("CPU")));
        let runs = cpu_runs(&s, card);
        let names: Vec<&str> = runs.iter().filter(|r| !r.text.ends_with('%')).map(|r| r.text.as_str()).collect();
        for want in ["ffmpeg", "other"] {
            assert!(names.contains(&want), "{want} in {names:?}");
        }
        let pcts = runs.iter().filter(|r| r.text.ends_with('%')).count();
        assert!(pcts >= 6, "a percent for each of 5 programs and other: {pcts}");
        assert!(runs.iter().all(|r| !r.text.contains("not recorded")), "every sample has programs");
    }

    #[test]
    fn stacked_legend_puts_each_percent_next_to_its_name() {
        let (snap, state) = demo::stacked_state();
        let scene = render(&snap, &state, (192, 54), (10, 20), &Theme::new(None, None));
        let other = scene.text.iter().find(|r| r.text == "other").expect("other");
        let row: Vec<_> = scene.text.iter().filter(|r| r.row == other.row).collect();
        let pct = row.iter().find(|r| r.col == other.col + other.width() + 1).expect("text after the name");
        assert!(pct.text.ends_with('%'), "{:?}", pct.text);
    }

    #[test]
    fn stacked_view_replaces_the_core_bars_and_the_default_view_is_unchanged() {
        let (snap, state) = demo::stacked_state();
        let theme = Theme::new(None, None);
        let stacked = render(&snap, &state, (160, 45), (10, 20), &theme);
        let normal = render(&snap, &State::new(1000), (160, 45), (10, 20), &theme);
        assert!(stacked.pixmap.data() != normal.pixmap.data());
        let card = layout::plan(160, 45, &snap).cards.iter().find(|(k, _)| *k == Kind::Cpu).map(|(_, r)| *r).expect("cpu card");
        let core_runs = |s: &Scene| cpu_runs(s, card).iter().filter(|r| r.text.trim().len() == 2 && r.text.trim().chars().all(|c| c.is_ascii_digit())).count();
        assert!(core_runs(&normal) > 3, "the normal view prints core numbers");
        assert_eq!(core_runs(&stacked), 0);
        let mut back = state.clone();
        back.update(state::Input::Char('s'), &snap);
        let mut plain = State::new(1000);
        plain.update(state::Input::Char('s'), &snap);
        plain.update(state::Input::Char('s'), &snap);
        assert_eq!(render(&snap, &back, (160, 45), (10, 20), &theme).pixmap.data(), render(&snap, &plain, (160, 45), (10, 20), &theme).pixmap.data());
    }

    #[test]
    fn stacked_view_without_history_shows_the_total_as_not_recorded() {
        let snap = demo::snapshot();
        let mut state = State::new(1000);
        state.update(state::Input::Char('s'), &snap);
        let theme = Theme::new(None, None);
        let s = render(&snap, &state, (160, 45), (10, 20), &theme);
        let card = layout::plan(160, 45, &snap).cards.iter().find(|(k, _)| *k == Kind::Cpu).map(|(_, r)| *r).expect("cpu card");
        let runs = cpu_runs(&s, card);
        assert!(runs.iter().any(|r| r.text == "not recorded"));
        assert!(runs.iter().all(|r| r.text != "ffmpeg"), "no program is named for samples without programs");
    }

    #[test]
    fn stacked_view_falls_back_to_the_normal_view_when_too_small_and_drops_whole_legend_entries() {
        let theme = Theme::new(None, None);
        let (snap, state) = demo::stacked_state();
        let normal = State::new(1000);
        let mut small = 0;
        let mut counts = Vec::new();
        for rows in 6..40u16 {
            let plan = layout::plan(80, rows, &snap);
            let Some((_, card)) = plan.cards.iter().find(|(k, _)| *k == Kind::Cpu) else { continue };
            let s = render(&snap, &state, (80, rows), (10, 20), &theme);
            if panels::content(*card).rows < 5 {
                small += 1;
                assert_eq!(s.pixmap.data(), render(&snap, &normal, (80, rows), (10, 20), &theme).pixmap.data(), "80x{rows}");
            } else {
                let entries = cpu_runs(&s, *card).iter().filter(|r| r.text.ends_with('%')).count();
                counts.push((panels::content(*card).rows, entries));
            }
        }
        assert!(small > 0);
        assert!(counts.windows(2).all(|w| w[0].0 > w[1].0 || w[0].1 <= w[1].1), "a taller card never shows fewer entries: {counts:?}");
        assert!(counts.iter().any(|(_, n)| *n > 0 && *n < 6), "a short card drops entries from the end: {counts:?}");
    }

    #[test]
    fn stacked_bands_keep_their_colours_from_one_frame_to_the_next() {
        let (snap, mut state) = demo::stacked_state();
        let theme = Theme::new(None, None);
        let card = layout::plan(160, 45, &snap).cards.iter().find(|(k, _)| *k == Kind::Cpu).map(|(_, r)| *r).expect("cpu card");
        let marks = |st: &State| -> Vec<(String, Vec<u8>)> {
            let s = render(&snap, st, (160, 45), (10, 20), &theme);
            cpu_runs(&s, card).iter().filter(|r| !r.text.ends_with('%')).map(|r| {
                let x = u32::from(r.col) * 10 - 6;
                let y = u32::from(r.row) * 20 + 10;
                let p = s.pixmap.pixel(x, y).expect("pixel");
                (r.text.clone(), vec![p.red(), p.green(), p.blue()])
            }).collect()
        };
        let before = marks(&state);
        let mut more = snap.clone();
        more.processes.iter_mut().for_each(|p| p.cpu = if p.name == "slack" { 30.0 } else { p.cpu });
        state.record_programs(&more);
        let after = marks(&state);
        for (name, colour) in &before {
            if let Some((_, c2)) = after.iter().find(|(n, _)| n == name) {
                assert_eq!(colour, c2, "{name} keeps its colour");
            }
        }
    }

    #[test]
    fn per_core_cpu_fits_its_column_and_bars_clamp() {
        let mut snap = demo::snapshot();
        snap.processes[0].cpu = 100.0;
        snap.cpu.cores = vec![0.0; 24];
        let mut state = State::new(1000);
        state.sort = state::SortKey::Cpu;
        state.update(state::Input::Char('i'), &snap);
        let s = render(&snap, &state, (160, 45), (10, 20), &Theme::new(None, None));
        assert!(s.text.iter().any(|r| r.text.contains("2400.0")), "2400.0 shows whole");
        assert!(s.text.iter().any(|r| r.text.contains("CORE%")));
        let off = render(&snap, &State::new(1000), (160, 45), (10, 20), &Theme::new(None, None));
        assert!(off.text.iter().any(|r| r.text.contains("CPU%")) && !off.text.iter().any(|r| r.text.contains("2400")));
    }

    #[test]
    fn pane_leaves_three_list_rows_and_hit_tests_match() {
        let (snap, mut state) = with_pane(false);
        let theme = Theme::new(None, None);
        for (cols, rows) in [(80, 24), (70, 50), (120, 35), (160, 45), (200, 60), (100, 30), (90, 20)] {
            let fit = table_fit(cols, rows, &snap, true);
            state.set_page(fit.page);
            let s = render(&snap, &state, (cols, rows), (10, 20), &theme);
            let card = layout::plan(cols, rows, &snap).table().expect("table");
            let c = panels::content(card);
            let pane = detail::fit(c);
            if pane.form != detail::Form::TooSmall {
                assert!(fit.page >= 3, "{cols}x{rows}: {} rows", fit.page);
            }
            assert_eq!(s.table_rows, fit.page, "{cols}x{rows}");
            let header = s.hits.iter().find_map(|(r, h)| matches!(h, Hit::Header(_)).then_some(r.row)).expect("header");
            assert_eq!(header, c.row + 1 + pane.rows, "{cols}x{rows}: header sits below the pane");
            let rows_hit: Vec<u16> = s.hits.iter().filter(|(_, h)| matches!(h, Hit::Row(_))).map(|(r, _)| r.row).collect();
            assert!(rows_hit.iter().all(|r| *r > header), "{cols}x{rows}");
            assert_eq!(rows_hit.len(), fit.page.min(snap.processes.len()), "{cols}x{rows}");
        }
    }

    #[test]
    fn selected_row_highlight_stays_inside_the_card() {
        let (snap, mut state) = with_pane(false);
        let theme = Theme::new(None, None);
        state.update(state::Input::Enter, &snap);
        state.update(state::Input::Down, &snap);
        let s = render(&snap, &state, (120, 35), (10, 20), &theme);
        let card = layout::plan(120, 35, &snap).table().expect("table");
        let hit = s.hits.iter().find_map(|(r, h)| matches!(h, Hit::Row(p) if Some(*p) == state.selected).then_some(*r)).expect("selected row");
        let y = u32::from(hit.row) * 20 + 10;
        let at = |col: u16, dx: u32| s.pixmap.pixel(u32::from(col) * 10 + dx, y).map(|p| (p.red(), p.green(), p.blue()));
        let hi = (theme.card_hi.0, theme.card_hi.1, theme.card_hi.2);
        assert_eq!(at(card.col + 5, 0), Some(hi), "highlight shows in the card");
        assert_ne!(at(card.col, 2), Some(hi), "not past the left edge");
        assert_ne!(at(card.right() - 1, 8), Some(hi), "not past the right edge");
    }

    #[test]
    fn selected_row_uses_the_stronger_dim_and_track_colours() {
        let snap = demo::snapshot();
        let theme = Theme::new(None, None);
        let mut state = State::new(1000);
        state.update(state::Input::Click(Hit::Row(snap.processes[1].pid)), &snap);
        let s = render(&snap, &state, (160, 45), (10, 20), &theme);
        let row_of = |pid: u32| s.hits.iter().find_map(|(r, h)| matches!(h, Hit::Row(p) if *p == pid).then_some(r.row)).expect("row");
        let (sel, other) = (snap.processes[1].pid, snap.processes[2].pid);
        let pid_fg = |pid: u32| {
            let row = row_of(pid);
            s.text.iter().find(|r| r.row == row && r.text == pid.to_string()).expect("pid cell").style.fg
        };
        assert_eq!(pid_fg(sel), theme.dim_hi);
        assert_eq!(pid_fg(other), theme.dim);
        let has = |pid: u32, c: theme::Rgb| {
            let top = u32::from(row_of(pid)) * 20;
            // The row graph keeps its base line low in the cell, so look at every pixel line of the row.
            (top..top + 20).any(|y| {
                (0..u32::from(s.cols - 6) * 10).any(|x| s.pixmap.pixel(x, y).is_some_and(|p| (p.red(), p.green(), p.blue()) == (c.0, c.1, c.2)))
            })
        };
        assert!(has(sel, theme.track_hi) && !has(sel, theme.track));
        assert!(has(other, theme.track) && !has(other, theme.track_hi));
    }

    #[test]
    fn mid_pane_has_padding_and_one_decimal_cpu() {
        let (snap, state) = with_pane(false);
        let s = render(&snap, &state, (120, 35), (10, 20), &Theme::new(None, None));
        let card = layout::plan(120, 35, &snap).table().expect("table");
        let c = panels::content(card);
        let pane = detail::fit(c);
        assert_eq!(pane.form, detail::Form::Mid);
        let inside = || s.text.iter().filter(|r| r.row > c.row && r.row < c.row + 1 + pane.rows).map(|r| r.row);
        assert_eq!(inside().min(), Some(c.row + 2), "one blank row above the title");
        assert_eq!(inside().max(), Some(c.row + pane.rows - 1), "one blank row below the text");
        assert!(s.text.iter().any(|r| r.text.ends_with('%') && r.text.contains('.') && r.text.chars().next().is_some_and(|c| c.is_ascii_digit())));
    }

    #[test]
    fn pane_shows_facts_and_dashes_for_hidden_values() {
        let (snap, state) = with_pane(false);
        let s = render(&snap, &state, (160, 45), (10, 20), &Theme::new(None, None));
        let all: Vec<&str> = s.text.iter().map(|r| r.text.as_str()).collect();
        for word in ["pid", "user", "parent", "threads", "READ", "WRITE", "cwd", "cmd"] {
            assert!(all.iter().any(|t| t.contains(word)), "{word} missing");
        }
        // A root-owned process hides its io and cwd.
        let demo = demo::Demo::hostile();
        let hidden = demo.snap.processes.iter().find(|p| p.user == "root").expect("root process").pid;
        let mut state = State::new(1000);
        state.update(state::Input::Click(Hit::Row(hidden)), &snap);
        state.update(state::Input::Enter, &snap);
        state.set_details(hidden, demo.details(hidden));
        let s = render(&snap, &state, (160, 45), (10, 20), &Theme::new(None, None));
        assert!(s.text.iter().any(|r| r.text == "-"), "a hidden value shows a dash");
    }

    #[test]
    fn exited_pane_says_so_and_small_windows_get_a_notice() {
        let (snap, gone) = with_pane(true);
        let s = render(&snap, &gone, (160, 45), (10, 20), &Theme::new(None, None));
        assert!(s.text.iter().any(|r| r.text.contains("exited")));
        let (snap, open) = with_pane(false);
        let s = render(&snap, &open, (80, 10), (10, 20), &Theme::new(None, None));
        assert!(s.text.iter().any(|r| r.text.contains("too small")));
    }

    fn hovering(i: usize, mode: Mode) -> State {
        let snap = demo::snapshot();
        let mut state = State::new(1000);
        state.update(state::Input::Hover(Some(Hit::Disk(i))), &snap);
        state.mode = mode;
        state
    }

    fn busy() -> Snapshot {
        let mut snap = demo::snapshot();
        for d in &mut snap.disks {
            d.read = 1_500_000.0;
            d.write = 250_000.0;
        }
        snap
    }

    fn tip_rows(s: &Scene) -> Vec<&Run> {
        s.text.iter().filter(|r| r.text.starts_with("Used ") || r.text.starts_with("Avail ") || r.text.starts_with("Read ")).collect()
    }

    fn disk_area(s: &Scene, i: usize) -> Option<Rect> {
        s.hits.iter().rev().find(|(_, h)| *h == Hit::Disk(i)).map(|(r, _)| *r)
    }

    #[test]
    fn hovered_disk_shows_size_free_percent_and_rates() {
        let snap = busy();
        let theme = Theme::new(None, None);
        let state = hovering(0, Mode::Normal);
        let s = render(&snap, &state, (160, 45), (10, 20), &theme);
        let text: Vec<&str> = s.text.iter().map(|r| r.text.as_str()).collect();
        for want in ["Used   ", "412 GiB / 931 GiB", "44%", "Avail  ", "519 GiB", "Read ", "1.43 MiB/s", "  Write ", "244 KiB/s"] {
            assert!(text.contains(&want), "{want:?} in {text:?}");
        }
        let plain = render(&snap, &State::new(1000), (160, 45), (10, 20), &theme);
        assert!(tip_rows(&plain).is_empty(), "no hover, no box");
    }

    #[test]
    fn the_box_never_covers_the_hovered_disk_and_the_same_cell_resolves_to_it() {
        let snap = busy();
        let theme = Theme::new(None, None);
        for size in [(160, 45), (200, 60), (120, 35), (80, 24)] {
            let plain = render(&snap, &State::new(1000), size, (10, 20), &theme);
            for i in 0..snap.disks.len() {
                let Some(area) = disk_area(&plain, i) else { continue };
                let s = render(&snap, &hovering(i, Mode::Normal), size, (10, 20), &theme);
                for col in area.col..area.right() {
                    for row in area.row..area.bottom() {
                        assert_eq!(s.hit_at(col, row), plain.hit_at(col, row), "{size:?} disk {i} at {col},{row}");
                    }
                }
                let rows = tip_rows(&s);
                for r in rows {
                    assert!(!Rect::new(r.col, r.row, r.width(), 1).intersects(area), "{size:?} disk {i}: box text over the disk");
                }
            }
        }
    }

    #[test]
    fn a_wide_screen_shows_a_box_for_every_shown_disk() {
        let snap = busy();
        let theme = Theme::new(None, None);
        let plain = render(&snap, &State::new(1000), (160, 45), (10, 20), &theme);
        for i in 0..snap.disks.len() {
            assert!(disk_area(&plain, i).is_some(), "disk {i} has a hit area");
            let s = render(&snap, &hovering(i, Mode::Normal), (160, 45), (10, 20), &theme);
            assert!(!tip_rows(&s).is_empty(), "disk {i} box");
        }
    }

    #[test]
    fn no_box_over_help_or_the_kill_prompt_or_for_a_gone_disk() {
        let snap = busy();
        let theme = Theme::new(None, None);
        for mode in [Mode::Help, Mode::Confirm { pid: 1, start: 0, name: "x".into(), force: false }] {
            let s = render(&snap, &hovering(0, mode), (160, 45), (10, 20), &theme);
            assert!(tip_rows(&s).iter().all(|r| !r.text.starts_with("Avail")), "no box under a prompt");
        }
        let mut state = State::new(1000);
        state.hover = Some("/gone".into());
        let s = render(&snap, &state, (160, 45), (10, 20), &theme);
        assert!(tip_rows(&s).is_empty());
        let mut few = snap.clone();
        few.disks.truncate(1);
        let s = render(&few, &hovering(0, Mode::Normal), (160, 45), (10, 20), &theme);
        assert!(!tip_rows(&s).is_empty());
    }

    #[test]
    fn hovered_disks_render_clean_at_many_sizes_and_in_both_themes() {
        let snap = busy();
        let themes = [Theme::new(None, None), Theme::new(Some(theme::Rgb(255, 255, 255)), Some(theme::Rgb(20, 20, 20)))];
        for theme in &themes {
            for i in 0..snap.disks.len() {
                for (cols, rows) in [(1, 1), (5, 3), (20, 8), (30, 10), (57, 30), (80, 24), (120, 35), (160, 45), (200, 60)] {
                    let s = render(&snap, &hovering(i, Mode::Normal), (cols, rows), (10, 20), theme);
                    check_text(&s);
                    if let Some(area) = disk_area(&s, i) {
                        assert!(area.right() <= cols && area.bottom() <= rows);
                    }
                }
            }
        }
    }

    #[test]
    fn a_hostile_mount_name_stays_clean_in_the_box() {
        let mut snap = busy();
        snap.disks[0].mount = "/mnt/evil\x1b[31m\nname".into();
        let mut state = State::new(1000);
        state.update(state::Input::Hover(Some(Hit::Disk(0))), &snap);
        check_text(&render(&snap, &state, (160, 45), (10, 20), &Theme::new(None, None)));
    }

    #[test]
    fn overlays_render_at_all_small_sizes() {
        let snap = demo::snapshot();
        let theme = Theme::new(None, None);
        for mode in [
            Mode::Help,
            Mode::Filter,
            Mode::Confirm { pid: 42, start: 0, name: "evil\x1bname".into(), force: true },
        ] {
            for (cols, rows) in [(1, 1), (5, 3), (20, 8), (30, 10), (80, 24), (70, 50), (200, 60)] {
                let mut state = State::new(1000);
                state.mode = mode.clone();
                state.filter = "abc".into();
                check_text(&render(&snap, &state, (cols, rows), (10, 20), &theme));
            }
        }
    }

    #[test]
    fn overlay_hides_text_underneath() {
        let mut state = State::new(1000);
        state.mode = Mode::Help;
        let s = scene(120, 35, &state);
        let help = s.text.iter().find(|r| r.text == "Keys").expect("help title");
        let area = Rect::new(help.col, help.row, 20, 10);
        let under = s.text.iter().filter(|r| r.row > help.row && r.row < help.row + 10 && r.col < area.right() && r.col + r.width() > area.col);
        for r in under {
            assert!(r.col >= help.col, "{r:?}");
        }
    }

    #[test]
    fn table_reports_its_rows_and_hits() {
        let state = State::new(1000);
        let s = scene(120, 35, &state);
        assert!(s.table_rows >= 5);
        assert_eq!(table_fit(120, 35, &demo::snapshot(), false).page, s.table_rows);
        let first = s.hits.iter().find_map(|(r, h)| matches!(h, Hit::Row(_)).then_some(*r)).expect("rows");
        assert!(matches!(s.hit_at(first.col + 3, first.row), Some(Hit::Row(_))));
        assert!(s.hits.iter().any(|(_, h)| matches!(h, Hit::Header(state::SortKey::Cpu))));
    }

    #[test]
    fn hostile_names_never_reach_the_text_layer() {
        let mut state = State::new(1000);
        state.sort = state::SortKey::Pid;
        state.desc = false;
        let s = scene(160, 45, &state);
        assert!(s.text.iter().any(|r| r.text.contains("evilname") || r.text.contains("evil[31mname")));
    }

    #[test]
    fn pixmap_matches_cell_grid() {
        let s = scene(37, 11, &State::new(1000));
        assert_eq!((s.pixmap.width(), s.pixmap.height()), (370, 220));
    }

    /// Writes the README scenes as SVG into the folder named by `OTOP_SHOTS`.
    /// Run with `OTOP_SHOTS=/some/dir cargo test --release readme_screenshots -- --ignored`.
    #[test]
    #[ignore]
    fn readme_screenshots() {
        let dir = std::env::var("OTOP_SHOTS").expect("set OTOP_SHOTS to the folder for the SVG files");
        let dark = Theme::new(None, None);
        let light = Theme::new(Some(theme::Rgb(250, 250, 247)), Some(theme::Rgb(36, 40, 46)));
        let mut hist = State::new(1000);
        let mut demo = demo::Demo::observed(false, &mut |s| hist.record_programs(s));
        let mut snap = demo.snap.clone();
        // The pane starts its CPU graph when it opens, so it opens before the samples.
        let mut details = State::new(1000);
        details.selected = Some(2155);
        details.update(state::Input::Enter, &snap);
        for _ in 0..120 {
            snap = demo.sample().clone();
            hist.smooth_cpu(&snap, 1.0);
            hist.record_programs(&snap);
            details.smooth_cpu(&snap, 1.0);
            details.update(state::Input::Tick, &snap);
        }
        // The narrowest size that shows the network peak.
        let size = (192u16, 54u16);
        let keys = |keys: &str| {
            let mut s = hist.clone();
            for k in keys.chars() {
                s.update(state::Input::Char(k), &snap);
            }
            s
        };
        // Fold the system daemons, so the tree reaches the terminal, cargo and rustc.
        let mut tree = keys("t");
        for pid in [830, 790, 801, 880, 3090, 2100, 2405, 2600] {
            tree.selected = Some(pid);
            tree.update(state::Input::Char('['), &snap);
        }
        tree.selected = Some(2155);
        tree.scroll = 10;
        let pid = details.pane.as_ref().map(|p| p.pid).expect("pane");
        details.set_details(pid, demo.details(pid));
        let mut hover = hist.clone();
        hover.update(state::Input::Hover(Some(Hit::Disk(1))), &snap);
        let mut busy = snap.clone();
        for d in &mut busy.disks {
            d.read = 1_500_000.0;
            d.write = 250_000.0;
        }
        let scenes = [
            ("list", &dark, hist.clone()),
            ("details", &dark, details),
            ("tree", &dark, tree),
            ("boxes-cpu", &dark, keys("bc")),
            ("boxes-memory", &dark, keys("b")),
            ("heatmap", &dark, keys("h")),
            ("stacked", &dark, keys("s")),
            ("hover", &dark, hover),
            ("light", &light, hist.clone()),
        ];
        for (name, theme, mut state) in scenes {
            let snap = if name == "hover" { &busy } else { &snap };
            let fit = table_fit(size.0, size.1, snap, state.pane.is_some());
            state.set_boxes_room(fit.boxes);
            state.set_page(fit.page);
            state.set_columns(fit.sorts);
            let scene = render(snap, &state, size, (20, 40), theme);
            let svg = svg::to_svg(&scene, theme).expect("svg");
            std::fs::write(format!("{dir}/{name}.svg"), svg).expect("write svg");
        }
    }

    /// Run with `cargo test --release -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn render_200x60_timing() {
        let snap = demo::snapshot();
        let (state, theme) = (State::new(1000), Theme::new(None, None));
        let n = 50;
        let start = std::time::Instant::now();
        for _ in 0..n {
            std::hint::black_box(render(&snap, &state, (200, 60), (20, 40), &theme));
        }
        println!("render 200x60 @20x40: {:?} per frame", start.elapsed() / n);
        let start = std::time::Instant::now();
        for _ in 0..n {
            std::hint::black_box(render(&snap, &state, (200, 60), (10, 20), &theme));
        }
        println!("render 200x60 @10x20: {:?} per frame", start.elapsed() / n);
    }

    /// Run with `cargo test --release -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn render_1000_processes_timing() {
        let mut snap = demo::snapshot();
        let template = snap.processes[0].clone();
        snap.processes = (0..1000u32)
            .map(|i| {
                let mut p = template.clone();
                p.pid = 100 + i;
                p.start = u64::from(i);
                p.parent = if i < 10 { None } else { Some(100 + (i - 10) / 3) };
                p.name = format!("proc-{i}");
                p.cpu = (i % 97) as f32;
                p.memory = u64::from(i) * 1_000_003;
                p
            })
            .collect();
        let theme = Theme::new(None, None);
        let n = 50;
        for (label, tree, per_core) in [("list", false, false), ("tree", true, false), ("tree+per-core", true, true)] {
            let mut state = State::new(1000);
            state.tree = tree;
            state.per_core = per_core;
            let start = std::time::Instant::now();
            for _ in 0..state::CPU_TRAIL {
                state.smooth_cpu(&snap, 1.0);
            }
            println!("1000 procs, {label}: smooth_cpu {:?}", start.elapsed() / state::CPU_TRAIL as u32);
            let start = std::time::Instant::now();
            for _ in 0..n {
                std::hint::black_box(render(&snap, &state, (160, 45), (10, 20), &theme));
            }
            println!("1000 procs, {label}: render {:?}", start.elapsed() / n);
            let start = std::time::Instant::now();
            for _ in 0..n {
                std::hint::black_box(state.rows(&snap));
            }
            println!("1000 procs, {label}: rows() {:?}", start.elapsed() / n);
        }
    }
}
