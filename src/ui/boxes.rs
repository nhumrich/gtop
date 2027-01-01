//! Memory treemap: one box per program, area by summed memory. Pure grouping and layout on a cell grid,
//! then drawing.

use std::collections::HashMap;

use super::draw::{Canvas, Rect};
use super::format;
use super::theme::{Rgb, Theme};
use crate::sample::Process;

/// The card content needs this much room for boxes; below it the list shows.
const MIN_COLS: u16 = 20;
const MIN_ROWS: u16 = 4;
/// A box smaller than this merges into "N more": it could not hold a name and a size.
const MIN_BOX: (u16, u16) = (7, 2);
/// Groups laid out before the rest merge at once, to bound the work on huge process tables.
const MAX_GROUPS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub name: String,
    pub memory: u64,
    pub procs: usize,
    /// Programs in the box: 1, or more in the merged box.
    pub programs: usize,
    /// The last box, made of the groups too small to show.
    pub merged: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tile {
    pub group: Group,
    pub rect: Rect,
}

/// `content` is the card content, with its title row.
pub fn fits(content: Rect) -> bool {
    content.cols >= MIN_COLS && content.rows >= MIN_ROWS
}

/// The program a process belongs to: the base name of the first word of its command. `name` alone would
/// split Firefox into "Isolated Web Co", "WebExtensions" and more, all run from one binary.
pub fn program(p: &Process) -> String {
    let first = p.command.split_whitespace().next().unwrap_or("");
    let base = first.rsplit(['/', '\\']).next().unwrap_or("");
    let base = format::clean(base.trim_start_matches('-').trim_end_matches(':'));
    if base.chars().any(char::is_alphanumeric) {
        return base;
    }
    // Kernel threads have no command; "kworker/3:1" and "kworker/u8:2" are one program.
    format::clean(p.name.split('/').next().unwrap_or(""))
}

/// Groups by program, largest memory first, ties by name. Groups with no memory drop out.
pub fn group(procs: &[&Process]) -> Vec<Group> {
    let mut by: HashMap<String, Group> = HashMap::new();
    for p in procs {
        let name = program(p);
        let g = by.entry(name.clone()).or_insert(Group { name, memory: 0, procs: 0, programs: 1, merged: false });
        g.memory = g.memory.saturating_add(p.memory);
        g.procs += 1;
    }
    let mut out: Vec<Group> = by.into_values().filter(|g| g.memory > 0).collect();
    out.sort_by(|a, b| b.memory.cmp(&a.memory).then_with(|| a.name.cmp(&b.name)));
    out
}

fn merge(tail: &[Group]) -> Group {
    let count: usize = tail.iter().map(|g| g.programs).sum();
    Group {
        name: format!("{count} more"),
        memory: tail.iter().map(|g| g.memory).sum(),
        procs: tail.iter().map(|g| g.procs).sum(),
        programs: count,
        merged: true,
    }
}

/// Lays the groups out in `area`, merging the smallest into one "N more" box until every box can hold text.
/// `aspect` is cell height over cell width.
pub fn tiles(groups: Vec<Group>, area: Rect, aspect: f32) -> Vec<Tile> {
    let mut groups = groups;
    if groups.len() > MAX_GROUPS {
        let tail = merge(&groups.split_off(MAX_GROUPS - 1));
        groups.push(tail);
    }
    loop {
        let weights: Vec<u64> = groups.iter().map(|g| g.memory).collect();
        let rects = place(&weights, area, aspect);
        let small = rects.iter().any(|r| r.cols < MIN_BOX.0 || r.rows < MIN_BOX.1);
        if !small || groups.len() <= 1 {
            return groups.into_iter().zip(rects).map(|(group, rect)| Tile { group, rect }).collect();
        }
        // The last two are the smallest, or the "more" box and the smallest of the rest.
        let tail = merge(&groups.split_off(groups.len() - 2));
        groups.push(tail);
    }
}

/// Squarified layout on whole cells. Every edge is an integer, so boxes share edges exactly.
fn place(weights: &[u64], area: Rect, aspect: f32) -> Vec<Rect> {
    let mut out = Vec::with_capacity(weights.len());
    let mut rem = area;
    let mut rest: f64 = weights.iter().map(|w| *w as f64).sum();
    let aspect = f64::from(aspect.max(0.1));
    let mut i = 0;
    while i < weights.len() {
        let left = weights.len() - i;
        let wide = f64::from(rem.cols) >= f64::from(rem.rows) * aspect;
        let (side, depth) = if wide { (rem.rows, rem.cols) } else { (rem.cols, rem.rows) };
        let (side_u, depth_u) = if wide {
            (f64::from(rem.rows) * aspect, f64::from(rem.cols))
        } else {
            (f64::from(rem.cols), f64::from(rem.rows) * aspect)
        };
        let total_u = side_u * depth_u;
        let worst = |k: usize| {
            let ws = &weights[i..i + k];
            let sw: f64 = ws.iter().map(|w| *w as f64).sum();
            let thick = sw / rest * total_u / side_u.max(1e-9);
            ws.iter()
                .map(|w| {
                    let len = side_u * *w as f64 / sw;
                    (len / thick).max(thick / len)
                })
                .fold(0.0, f64::max)
        };
        let cap = left.min(usize::from(side).max(1));
        let (mut k, mut best) = (1, worst(1));
        while k < cap {
            let next = worst(k + 1);
            if next > best {
                break;
            }
            (k, best) = (k + 1, next);
        }
        let strip = &weights[i..i + k];
        let sw: f64 = strip.iter().map(|w| *w as f64).sum();
        let t = if i + k == weights.len() {
            depth
        } else {
            let want = (sw / rest * f64::from(depth)).round() as u16;
            want.clamp(1, depth.saturating_sub(1).max(1)).min(depth)
        };
        let mut at = 0u16;
        let mut cum = 0.0;
        for (j, w) in strip.iter().enumerate() {
            cum += *w as f64;
            let end = if j + 1 == k {
                side
            } else {
                let room = side.saturating_sub((k - 1 - j) as u16);
                ((f64::from(side) * cum / sw).round() as u16).max(at + 1).min(room)
            };
            let len = end.saturating_sub(at);
            out.push(if wide {
                Rect::new(rem.col, rem.row + at, t, len)
            } else {
                Rect::new(rem.col + at, rem.row, len, t)
            });
            at = end;
        }
        rem = if wide {
            Rect::new(rem.col + t, rem.row, rem.cols - t, rem.rows)
        } else {
            Rect::new(rem.col, rem.row + t, rem.cols, rem.rows - t)
        };
        rest -= sw;
        i += k;
    }
    out
}

/// Tint of a box: stronger for a bigger share of the biggest box, and never so strong that text fails contrast.
pub fn tint(theme: &Theme, share: f32) -> Rgb {
    theme.card.mix(theme.mem, 0.14 + 0.24 * share.clamp(0.0, 1.0).sqrt())
}

/// Memory and count, dropping the count, then the precision, before the text needs an ellipsis.
fn size_text(g: &Group, width: u16) -> String {
    let count = if g.procs > 1 && !g.merged { format!(" \u{d7}{}", g.procs) } else { String::new() };
    for text in [format!("{}{count}", format::bytes(g.memory)), format::bytes(g.memory), format::bytes_short(g.memory)] {
        if tgk::TextLayer::width_of(&text) <= width {
            return text;
        }
    }
    format::bytes_short(g.memory)
}

/// Rows above the text.
fn text_top(rows: u16) -> u16 {
    u16::from(rows >= 5)
}

fn share_text(memory: u64, total: u64) -> String {
    let pct = memory as f32 / total as f32 * 100.0;
    if pct < 1.0 { "<1%".into() } else { format::percent(pct) }
}

pub fn draw(cv: &mut Canvas, area: Rect, groups: Vec<Group>, total: u64) {
    if area.is_empty() {
        return;
    }
    cv.clip = area;
    let t = cv.theme.clone();
    let (name_style, text_style) = (cv.bold(t.fg), cv.style(t.fg));
    let top = groups.first().map_or(1, |g| g.memory.max(1));
    let (gap, radius) = (1.5 * cv.s, 5.0 * cv.s);
    let aspect = cv.ch / cv.cw;
    for tile in tiles(groups, area, aspect) {
        let (r, g) = (tile.rect, &tile.group);
        let (x, y) = cv.px(r.col, r.row);
        // The merged box is not one program, so its size must not make it stand out.
        let fill = if g.merged { t.card.mix(t.fg, 0.08) } else { tint(&t, g.memory as f32 / top as f32) };
        cv.fill_rrect(
            x + gap,
            y + gap,
            f32::from(r.cols) * cv.cw - 2.0 * gap,
            f32::from(r.rows) * cv.ch - 2.0 * gap,
            radius,
            fill,
            1.0,
        );
        let pad = text_top(r.rows);
        let inner = Rect::new(r.col + 1, r.row + pad, r.cols.saturating_sub(2), r.rows - pad);
        if inner.cols < 3 || inner.rows == 0 {
            continue;
        }
        cv.put_fit(inner.col, inner.row, inner.cols, &g.name, name_style);
        let size = size_text(g, inner.cols);
        if inner.rows >= 2 {
            cv.put_fit(inner.col, inner.row + 1, inner.cols, &size, text_style);
        }
        if inner.rows >= 3 && total > 0 {
            let pct = share_text(g.memory, total);
            cv.put_fit(inner.col, inner.row + 2, inner.cols, &pct, text_style);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(pid: u32, name: &str, command: &str, memory: u64) -> Process {
        Process {
            pid,
            parent: None,
            start: 0,
            name: name.into(),
            command: command.into(),
            user: "u".into(),
            cpu: 0.0,
            memory,
            threads: 1,
        }
    }

    fn prog(name: &str, command: &str) -> String {
        program(&proc(1, name, command, 1))
    }

    #[test]
    fn program_names_come_from_the_command() {
        assert_eq!(prog("Isolated Web Co", "/usr/lib/firefox/firefox -contentproc -isForBrowser"), "firefox");
        assert_eq!(prog("WebExtensions", "/usr/lib/firefox/firefox -contentproc"), "firefox");
        assert_eq!(prog("slack", "/usr/lib/slack/slack --type=renderer"), "slack");
        assert_eq!(prog("electron", "/usr/lib/electron39/electron --type=zygote"), "electron");
        assert_eq!(prog("claude", "/opt/claude-code/bin/claude --thinking adaptive"), "claude");
        assert_eq!(prog("Game.exe", "S:\\steam\\common\\Game.exe -window"), "Game.exe");
        assert_eq!(prog("postgres", "postgres: checkpointer"), "postgres");
        assert_eq!(prog("bash", "-bash"), "bash");
        assert_eq!(prog("python", "/home/u/.venv/bin/python -m x.y"), "python");
    }

    #[test]
    fn program_falls_back_to_the_name() {
        assert_eq!(prog("kworker/u16:3-events", ""), "kworker");
        assert_eq!(prog("ksoftirqd/3", ""), "ksoftirqd");
        assert_eq!(prog("systemd", ""), "systemd");
        assert_eq!(prog("(sd-pam)", "(sd-pam)"), "(sd-pam)");
        assert_eq!(prog("x", "--"), "x");
    }

    #[test]
    fn program_names_lose_control_characters() {
        assert_eq!(prog("a", "/bin/ev\u{1b}[31mil"), "ev[31mil");
        assert_eq!(prog("a\u{7}b", ""), "ab");
    }

    #[test]
    fn groups_sum_by_program_and_sort_by_memory_then_name() {
        let ps = [
            proc(1, "Isolated Web Co", "/usr/lib/firefox/firefox -contentproc", 300),
            proc(2, "firefox", "/usr/lib/firefox/firefox", 200),
            proc(3, "b", "/bin/b", 500),
            proc(4, "a", "/bin/a", 500),
            proc(5, "z", "/bin/z", 0),
        ];
        let refs: Vec<&Process> = ps.iter().collect();
        let g = group(&refs);
        let names: Vec<&str> = g.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["a", "b", "firefox"]);
        assert_eq!((g[2].memory, g[2].procs), (500, 2));
    }

    fn area_of(r: &Rect) -> u32 {
        u32::from(r.cols) * u32::from(r.rows)
    }

    fn lay(weights: &[u64], area: Rect) -> Vec<Rect> {
        place(weights, area, 2.0)
    }

    fn assert_tiling(rects: &[Rect], area: Rect) {
        let mut seen = vec![0u8; usize::from(area.cols) * usize::from(area.rows)];
        for r in rects {
            assert!(r.col >= area.col && r.row >= area.row && r.right() <= area.right() && r.bottom() <= area.bottom(), "{r:?} outside {area:?}");
            for row in r.row..r.bottom() {
                for col in r.col..r.right() {
                    seen[usize::from(row - area.row) * usize::from(area.cols) + usize::from(col - area.col)] += 1;
                }
            }
        }
        assert!(seen.iter().all(|n| *n == 1), "cells overlap or stay empty in {area:?}");
    }

    #[test]
    fn layout_covers_the_area_without_overlap() {
        for (w, h) in [(20, 3), (40, 10), (100, 36), (7, 30), (150, 3)] {
            let area = Rect::new(3, 5, w, h);
            for weights in [vec![100u64], vec![50, 30, 10, 5, 3, 2], vec![1; 9], vec![1000, 1, 1, 1]] {
                let rects = lay(&weights, area);
                assert_eq!(rects.len(), weights.len());
                if weights.len() <= usize::from(w) * usize::from(h) && w >= 4 {
                    assert_tiling(&rects, area);
                }
            }
        }
    }

    #[test]
    fn layout_areas_follow_the_weights() {
        let weights = [50u64, 30, 10, 5, 3, 2];
        let area = Rect::new(0, 0, 120, 40);
        let rects = lay(&weights, area);
        let total = f64::from(area_of(&area));
        for (w, r) in weights.iter().zip(&rects) {
            let want = *w as f64 / 100.0 * total;
            let slack = 2.0 * f64::from(r.cols + r.rows);
            assert!((f64::from(area_of(r)) - want).abs() <= slack, "{w}: {r:?} has {} wanted {want}", area_of(r));
        }
    }

    #[test]
    fn layout_keeps_boxes_roughly_square() {
        let rects = lay(&[40, 30, 20, 10], Rect::new(0, 0, 100, 30));
        for r in rects {
            let ratio = f64::from(r.cols) / (f64::from(r.rows) * 2.0);
            assert!((0.2..=5.0).contains(&ratio), "{r:?} is a sliver");
        }
    }

    fn groups(weights: &[u64]) -> Vec<Group> {
        weights
            .iter()
            .enumerate()
            .map(|(i, w)| Group { name: format!("g{i}"), memory: *w, procs: 1, programs: 1, merged: false })
            .collect()
    }

    #[test]
    fn tiny_groups_merge_into_one_more_box() {
        let mut w = vec![1000u64, 800, 600];
        w.extend([1; 30]);
        let area = Rect::new(0, 0, 60, 12);
        let t = tiles(groups(&w), area, 2.0);
        let last = t.last().unwrap();
        assert!(last.group.merged && last.group.name.ends_with(" more"), "{:?}", last.group);
        let rects: Vec<Rect> = t.iter().map(|x| x.rect).collect();
        assert_tiling(&rects, area);
        assert!(t.iter().all(|x| x.rect.cols >= MIN_BOX.0 && x.rect.rows >= MIN_BOX.1));
        assert_eq!(t.iter().map(|x| x.group.memory).sum::<u64>(), w.iter().sum::<u64>());
    }

    #[test]
    fn more_box_counts_the_merged_groups() {
        let w = vec![10u64; 40];
        let t = tiles(groups(&w), Rect::new(0, 0, 40, 6), 2.0);
        let merged = t.iter().find(|x| x.group.merged).unwrap();
        let shown = t.iter().filter(|x| !x.group.merged).count();
        assert_eq!(merged.group.name, format!("{} more", 40 - shown));
    }

    #[test]
    fn more_box_counts_programs_not_processes() {
        let many: Vec<Group> = groups(&[10u64; 40]).into_iter().map(|g| Group { procs: 7, ..g }).collect();
        let t = tiles(many, Rect::new(0, 0, 40, 6), 2.0);
        let (more, shown) = (t.last().unwrap(), t.len() - 1);
        assert_eq!(more.group.name, format!("{} more", 40 - shown));
        assert!(!size_text(&more.group, 30).contains('\u{d7}'), "a process count next to a program count misleads");
    }

    #[test]
    fn text_keeps_off_the_top_edge_when_there_is_room() {
        assert_eq!([1, 2, 3, 4, 5, 20].map(text_top), [0, 0, 0, 0, 1, 1]);
    }

    #[test]
    fn a_share_under_one_percent_does_not_read_as_zero() {
        assert_eq!(share_text(4, 1000), "<1%");
        assert_eq!(share_text(230, 1000), "23%");
    }

    #[test]
    fn a_single_group_fills_the_area() {
        let area = Rect::new(2, 2, 20, 3);
        let t = tiles(groups(&[5]), area, 2.0);
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].rect, area);
    }

    #[test]
    fn many_groups_stay_bounded() {
        let w: Vec<u64> = (1..=5000).rev().collect();
        let t = tiles(groups(&w), Rect::new(0, 0, 100, 30), 2.0);
        assert!(t.len() <= MAX_GROUPS);
    }

    fn contrast(a: Rgb, b: Rgb) -> f32 {
        let lin = |c: u8| {
            let v = f32::from(c) / 255.0;
            if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        let lum = |c: Rgb| 0.2126 * lin(c.0) + 0.7152 * lin(c.1) + 0.0722 * lin(c.2);
        let (x, y) = (lum(a), lum(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    #[test]
    fn box_text_is_readable_on_every_tint() {
        let themes = [
            Theme::new(None, None),
            Theme::new(Some(Rgb(0xff, 0xff, 0xff)), Some(Rgb(0x1f, 0x23, 0x28))),
            Theme::new(Some(Rgb(0, 0, 0)), Some(Rgb(255, 255, 255))),
        ];
        for t in themes {
            for step in 0..=20 {
                let c = contrast(t.fg, tint(&t, step as f32 / 20.0));
                assert!(c >= 4.5, "dark={} share {step}/20: {c}", t.dark);
            }
        }
    }

    #[test]
    fn size_text_drops_detail_before_cutting() {
        let g = Group { name: "a".into(), memory: 411 << 20, procs: 12, programs: 1, merged: false };
        assert_eq!(size_text(&g, 30), "411 MiB \u{d7}12");
        assert_eq!(size_text(&g, 9), "411 MiB");
        assert!(tgk::TextLayer::width_of(&size_text(&g, 5)) <= 5);
    }

    #[test]
    fn fits_needs_room() {
        assert!(fits(Rect::new(0, 0, 20, 4)));
        assert!(!fits(Rect::new(0, 0, 19, 4)));
        assert!(!fits(Rect::new(0, 0, 20, 3)));
    }
}
