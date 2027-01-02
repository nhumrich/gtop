//! One function per card. Each draws inside its cell rectangle and degrades when it is short.

use super::draw::{self, Canvas, Grow, Rect, Style};
use super::detail;
use super::boxes;
use super::tree;
use super::format;
use super::layout;
use super::programs;
use super::state::{CpuView, Hit, Mode, SortKey, State};
use super::theme::Rgb;
use crate::sample::{Disk, Gpu, Series, Snapshot};

/// Text area of a card.
pub(super) fn content(card: Rect) -> Rect {
    let pad = if card.cols >= 24 { 2 } else { 1 };
    card.inset(pad, u16::from(card.rows >= 5))
}

pub(super) fn norm(series: &Series, max: f32) -> Vec<f32> {
    series.values().map(|v| v / max).collect()
}

fn gap(cv: &Canvas) -> f32 {
    2.0 * cv.s
}

pub fn header(cv: &mut Canvas, r: Rect, snap: &Snapshot, state: &State) {
    cv.clip = r;
    let t = cv.theme.clone();
    let (dim, val) = (cv.style(t.dim), cv.style(t.fg));
    let mut right = String::new();
    let mut right_style = dim;
    if state.paused {
        right = "paused".to_owned();
        right_style = cv.bold(t.warn);
    } else {
        right.push_str(&format::interval(state.interval_ms));
    }
    let right_w = tgk::TextLayer::width_of(&right);
    let pad = 2;
    let mut col = pad;
    let end = r.cols.saturating_sub(pad + right_w + 2);
    let pieces: Vec<Vec<(String, Style)>> = vec![
        vec![("otop".into(), cv.bold(t.fg))],
        vec![(snap.host.name.clone(), val)],
        vec![(snap.host.kernel.clone(), dim)],
        vec![("up ".into(), dim), (format::uptime(snap.host.uptime_secs), val)],
        vec![
            ("load ".into(), dim),
            (format!("{:.2} {:.2} {:.2}", snap.host.load[0], snap.host.load[1], snap.host.load[2]), val),
        ],
    ];
    for (i, piece) in pieces.iter().enumerate() {
        let segs: Vec<(&str, Style)> = piece.iter().map(|(s, st)| (s.as_str(), *st)).collect();
        let w = Canvas::segs_width(&segs) + if i > 0 { 3 } else { 0 };
        if piece[0].0.is_empty() || col + w > end {
            if i == 0 {
                continue;
            }
            break;
        }
        if i > 0 {
            col += 3;
        }
        col += cv.segs(col, r.row, &segs);
    }
    cv.segs_right(r.cols.saturating_sub(pad), r.row, &[(&right, right_style)]);
}

pub fn footer(cv: &mut Canvas, r: Rect, state: &State) {
    cv.clip = r;
    let t = cv.theme.clone();
    let (dim, key) = (cv.style(t.dim), cv.bold(t.fg));
    if let Some(n) = &state.notice {
        let c = if n.ok { t.gpu } else { t.crit };
        let mark = if n.ok { "\u{2713} " } else { "\u{2717} " };
        cv.put(2, r.row, mark, cv.bold(c));
        cv.put_fit(4, r.row, r.cols.saturating_sub(6), &n.text, cv.style(t.fg));
        return;
    }
    let hints: &[(&str, &str)] = match &state.mode {
        Mode::Filter => &[("type", "filter"), ("Enter", "keep"), ("Esc", "clear")],
        Mode::Confirm { .. } => &[("y", "confirm"), ("any key", "cancel")],
        Mode::Help => &[("any key", "close")],
        Mode::Normal => &[
            ("j/k", "move"),
            ("/", "filter"),
            ("\u{2190}/\u{2192}", "sort"),
            ("Enter", "details"),
            ("t", "tree"),
            ("b", "boxes"),
            ("c", "by cpu"),
            ("m", "by memory"),
            ("[ ]", "fold"),
            ("i", "per-core"),
            ("h", "heatmap"),
            ("s", "stacked"),
            ("x", "term"),
            ("X", "kill"),
            ("space", "pause"),
            ("+/-", "rate"),
            ("?", "help"),
            ("q", "quit"),
        ],
    };
    // Quit and help stay visible at any width; the rest drop from the right.
    let priority = |k: &str| match k {
        "q" => 0,
        "?" => 1,
        "j/k" => 2,
        "/" => 3,
        "\u{2190}/\u{2192}" => 4,
        "Enter" => 5,
        "t" => 6,
        "b" => 6,
        "c" | "m" => 7,
        "x" => 7,
        "X" => 8,
        "i" => 9,
        "h" | "s" => 9,
        "[ ]" => 10,
        "space" => 11,
        _ => 12,
    };
    let boxed = state.boxes_shown();
    let shown = |k: &str| match k {
        "[ ]" => state.tree && !boxed,
        "c" | "m" => boxed,
        "i" => !boxed || state.sort == SortKey::Cpu,
        "j/k" | "\u{2190}/\u{2192}" | "Enter" | "x" | "X" => !boxed,
        _ => true,
    };
    let mut order: Vec<usize> = (0..hints.len()).filter(|i| shown(hints[*i].0)).collect();
    order.sort_by_key(|i| priority(hints[*i].0));
    let limit = r.cols.saturating_sub(4);
    let (mut keep, mut used) = (vec![false; hints.len()], 0u16);
    for i in order {
        let (k, d) = hints[i];
        let w = tgk::TextLayer::width_of(k) + 1 + tgk::TextLayer::width_of(d) + 3;
        if used + w <= limit + 3 {
            keep[i] = true;
            used += w;
        }
    }
    let mut col = 2u16;
    for (i, (k, d)) in hints.iter().enumerate().filter(|(i, _)| keep[*i]) {
        let sep = if col > 2 { 3 } else { 0 };
        let _ = i;
        col += sep;
        col += cv.segs(col, r.row, &[(k, key), (" ", dim), (d, dim)]);
    }
}

pub fn cpu(cv: &mut Canvas, card: Rect, snap: &Snapshot, state: &State) {
    let c = content(card);
    cv.clip = c;
    if c.rows == 0 {
        return;
    }
    let t = cv.theme.clone();
    let cpu = &snap.cpu;
    let now = cpu.usage.last();
    let accent = t.level(now, t.cpu);
    let mut right: Vec<(String, Style)> = vec![
        (format!("{:.2}", cpu.frequency_mhz as f64 / 1000.0), cv.bold(t.fg)),
        (" GHz".into(), cv.style(t.dim)),
    ];
    if let Some(temp) = cpu.temperature_c {
        right.push(("   ".into(), cv.style(t.dim)));
        right.push((format!("{temp:.0}"), cv.bold(t.fg)));
        right.push(("\u{b0}C".into(), cv.style(t.dim)));
    }
    if cpu.frequency_mhz == 0 {
        right.drain(..2);
    }
    let right_segs: Vec<(&str, Style)> = right.iter().map(|(s, st)| (s.as_str(), *st)).collect();
    let right_w = Canvas::segs_width(&right_segs);
    let row = c.row;
    let used = cv.segs(c.col, row, &[("CPU  ", cv.bold(t.fg)), (&format::percent(now), cv.bold(accent))]);
    let model_room = c.cols.saturating_sub(used + right_w + 4);
    if model_room >= 10 {
        cv.put_fit(c.col + used + 3, row, model_room, &cpu.model, cv.style(t.dim));
    }
    cv.segs_right(c.right(), row, &right_segs);

    let drawn = match state.cpu_view {
        CpuView::Graph => false,
        CpuView::Heatmap => heat_view(cv, c, cpu),
        CpuView::Stacked => stacked_view(cv, c, cpu, &state.programs),
    };
    if drawn {
        return;
    }
    let n = cpu.cores.len();
    let want_core_rows = layout::core_rows(c.cols, n);
    let body = c.rows - 1;
    let show_cores = n > 0 && body >= want_core_rows + 3;
    let cores_rows = if show_cores { want_core_rows } else { 0 };
    let graph_rows = body - cores_rows;
    if graph_rows >= 2 {
        let (x, y) = cv.px(c.col, c.row + 1);
        let (w, h) = (f32::from(c.cols) * cv.cw, f32::from(graph_rows) * cv.ch - gap(cv));
        cv.grid(x, y, w, h);
        cv.graph(x, y, w, h, &norm(&cpu.usage, 100.0), accent, Grow::Up);
    }
    if show_cores {
        core_grid(cv, c, c.row + 1 + graph_rows, &cpu.cores);
    }
}

/// The text row next to a strip.
fn heat_row(s: &draw::Strip, y0: u32, ch: f32, rows: &std::ops::Range<u16>) -> u16 {
    (((y0 + (s.y0 + s.y1) / 2) as f32 / ch) as u16).clamp(rows.start, rows.end.saturating_sub(1))
}

/// Labels by text row, each naming the core at the middle of its row. Labels placed by core would round to
/// a row and could sit next to another core's strip.
fn heat_labels(strips: &[draw::Strip], y0: u32, ch: f32, rows: &std::ops::Range<u16>) -> Vec<(usize, u16)> {
    let at = |row: u16| {
        let mid = ((f32::from(row) + 0.5) * ch) as u32;
        strips.iter().find(|s| (y0 + s.y0..y0 + s.y1).contains(&mid))
    };
    let thin = strips.iter().any(|s| ((s.y1 - s.y0) as f32) < ch);
    if thin {
        return rows.clone().step_by(2).filter_map(|row| at(row).map(|s| (s.first, row))).collect();
    }
    strips.iter().map(|s| (s.first, heat_row(s, y0, ch, rows))).collect()
}

/// Width of one legend entry: mark, name, percent.
const LEGEND_ENTRY: u16 = 22;

/// CPU by program under the title row: a stacked graph, and a legend where the core bars would be.
/// False, drawing nothing, when the card is too small for it.
fn stacked_view(cv: &mut Canvas, c: Rect, cpu: &crate::sample::Cpu, programs: &programs::Programs) -> bool {
    let body = c.rows.saturating_sub(1);
    if body < 4 || c.cols < 16 {
        return false;
    }
    let t = cv.theme.clone();
    let w = f32::from(c.cols) * cv.cw;
    let stack = programs.stack(&cpu.usage, cv.graph_cells(w));
    let n = stack.total.len();
    if n == 0 {
        return false;
    }
    let newest = |v: &[f32]| v.last().copied().filter(|_| stack.total[n - 1].is_finite());

    struct Entry {
        color: Rgb,
        name: String,
        value: Option<f32>,
    }
    let mut entries: Vec<Entry> = stack.bands.iter().map(|b| Entry { color: t.bands[b.slot], name: b.name.clone(), value: newest(&b.values) }).collect();
    entries.push(Entry { color: t.other, name: "other".into(), value: newest(&stack.other) });
    if stack.unknown.iter().any(|v| *v > 0.0) {
        entries.push(Entry { color: t.unknown, name: "not recorded".into(), value: None });
    }
    let per_row = usize::from((c.cols / LEGEND_ENTRY).max(1)).min(entries.len());
    let max_legend = usize::from(body - 3);
    entries.truncate(per_row * max_legend);
    let legend_rows = entries.len().div_ceil(per_row) as u16;
    let graph_rows = body - legend_rows;

    let (x, y) = cv.px(c.col, c.row + 1);
    let h = f32::from(graph_rows) * cv.ch - gap(cv);
    cv.grid(x, y, w, h);
    let gapped = |v: &[f32]| -> Vec<f32> { v.iter().zip(&stack.total).map(|(v, t)| if t.is_finite() { v / 100.0 } else { f32::NAN }).collect() };
    let mut layers: Vec<(Rgb, Vec<f32>)> = vec![(t.unknown, gapped(&stack.unknown))];
    layers.extend(stack.bands.iter().map(|b| (t.bands[b.slot], gapped(&b.values))));
    layers.push((t.other, gapped(&stack.other)));
    let refs: Vec<(Rgb, &[f32])> = layers.iter().map(|(c, v)| (*c, v.as_slice())).collect();
    cv.stacked(x, y, w, h, &refs);

    let cell_w = c.cols / per_row as u16;
    for (i, e) in entries.iter().enumerate() {
        let col = c.col + (i % per_row) as u16 * cell_w;
        let row = c.row + 1 + graph_rows + (i / per_row) as u16;
        let (mx, my) = cv.px(col, row);
        cv.fill_rrect(mx + cv.cw * 0.1, my + cv.ch * 0.3, cv.cw * 0.8, cv.ch * 0.4, 2.0 * cv.s, e.color, 1.0);
        let pct = e.value.map(format::percent).unwrap_or_default();
        let pct_w = if pct.is_empty() { 0 } else { 4 };
        let name_room = cell_w.saturating_sub(2 + pct_w + 1);
        cv.put_fit(col + 2, row, name_room, &e.name, cv.style(t.fg));
        if !pct.is_empty() {
            cv.put_right(col + cell_w.saturating_sub(1), row, 4, &pct, cv.style(t.dim));
        }
    }
    true
}

/// Per-core heatmap under the title row. False, drawing nothing, when the card is too small for it.
fn heat_view(cv: &mut Canvas, c: Rect, cpu: &crate::sample::Cpu) -> bool {
    let n = cpu.core_history.len();
    let body = c.rows.saturating_sub(1);
    if n == 0 || body < 3 {
        return false;
    }
    let t = cv.theme.clone();
    let label_w = format!("{}", n - 1).len() as u16 + 1;
    let (x, y) = cv.px(c.col + label_w, c.row + 1);
    let h = f32::from(body) * cv.ch - gap(cv);
    let y0 = y.round() as u32;
    let h_px = ((y + h).round() as u32).saturating_sub(y0);
    let full_rows = h_px as f32 / n as f32 >= cv.ch;
    let right_w = if full_rows && c.cols >= label_w + 4 + 10 { 4 } else { 0 };
    let Some(plot_cols) = c.cols.checked_sub(label_w + right_w).filter(|w| *w >= 4) else {
        return false;
    };
    cv.heatmap(x, y, f32::from(plot_cols) * cv.cw, h, &cpu.core_history);
    let strips = draw::heat_strips(h_px, n);
    let rows = c.row + 1..c.row + 1 + body;
    for (core, row) in heat_labels(&strips, y0, cv.ch, &rows) {
        cv.put(c.col, row, &format::pad_left(&core.to_string(), usize::from(label_w) - 1), cv.style(t.dim));
    }
    if right_w > 0 {
        for s in &strips {
            let row = heat_row(s, y0, cv.ch, &rows);
            let pct = cpu.core_history[s.first].last().clamp(0.0, 100.0);
            cv.put(c.right() - 4, row, &format!("{pct:>3.0}%"), cv.style(t.dim));
        }
    }
    true
}

fn core_grid(cv: &mut Canvas, c: Rect, top: u16, cores: &[f32]) {
    let t = cv.theme.clone();
    let ncols = layout::core_columns(c.cols, cores.len());
    let spacing = 2u16;
    let cell_w = (c.cols - spacing * (ncols as u16 - 1)) / ncols as u16;
    let label_w = format!("{}", cores.len() - 1).len() as u16;
    for (i, pct) in cores.iter().enumerate() {
        let col = c.col + (i % ncols) as u16 * (cell_w + spacing);
        let row = top + (i / ncols) as u16;
        let bar_col = col + label_w + 1;
        let text_w = 3;
        let bar_w = cell_w.saturating_sub(label_w + 1 + text_w + 1);
        cv.put(col, row, &format::pad_left(&i.to_string(), label_w as usize), cv.style(t.dim));
        cv.bar(bar_col, row, bar_w, 0.34, pct / 100.0, t.level(*pct, t.cpu), 0.0);
        cv.put(
            bar_col + bar_w + 1,
            row,
            &format::pad_left(&format!("{:.0}", pct.clamp(0.0, 100.0)), text_w as usize),
            cv.style(t.fg),
        );
    }
}

pub fn memory(cv: &mut Canvas, card: Rect, snap: &Snapshot) {
    let c = content(card);
    cv.clip = c;
    if c.rows == 0 {
        return;
    }
    let t = cv.theme.clone();
    let m = &snap.memory;
    let pct = if m.total > 0 { m.used as f32 / m.total as f32 * 100.0 } else { 0.0 };
    let accent = t.level(pct, t.mem);
    let used = cv.segs(c.col, c.row, &[("Memory  ", cv.bold(t.fg)), (&format::percent(pct), cv.bold(accent))]);
    let right = [
        (&*format::bytes(m.used), cv.bold(t.fg)),
        (" / ", cv.style(t.dim)),
        (&*format::bytes(m.total), cv.style(t.dim)),
    ];
    if c.cols > used + Canvas::segs_width(&right) + 2 {
        cv.segs_right(c.right(), c.row, &right);
    }
    if c.rows < 2 {
        return;
    }
    let frac = if m.total > 0 { m.used as f32 / m.total as f32 } else { 0.0 };
    let ghost = if m.total > 0 { m.cached as f32 / m.total as f32 } else { 0.0 };
    cv.bar(c.col, c.row + 1, c.cols, 0.42, frac, accent, ghost);

    let extra = (c.rows - 2).min(2);
    let graph_rows = (c.rows - 2 - extra).checked_sub(0).filter(|g| *g >= 3).unwrap_or(0);
    if graph_rows > 0 {
        let (x, y) = cv.px(c.col, c.row + 2);
        let (w, h) = (f32::from(c.cols) * cv.cw, f32::from(graph_rows) * cv.ch - gap(cv));
        cv.grid(x, y + gap(cv), w, h - gap(cv));
        cv.graph(x, y + gap(cv), w, h - gap(cv), &norm(&m.usage, 100.0), accent, Grow::Up);
    }
    let text_row = c.row + 2 + graph_rows;
    if extra >= 1 {
        let (dim, val) = (cv.style(t.dim), cv.bold(t.fg));
        let cached = format::bytes(m.cached);
        let avail = format::bytes(m.available);
        let w = cv.segs(c.col, text_row, &[("Cached ", dim), (&cached, val)]);
        if c.cols > w + 22 {
            cv.segs_right(c.right(), text_row, &[("Available ", dim), (&avail, val)]);
        }
    }
    if extra >= 2 {
        let row = text_row + 1;
        let (dim, val) = (cv.style(t.dim), cv.bold(t.fg));
        if m.swap_total == 0 {
            cv.segs(c.col, row, &[("Swap ", dim), ("off", dim)]);
        } else {
            let sf = m.swap_used as f32 / m.swap_total as f32;
            let right_txt = format!("{} / {}", format::bytes(m.swap_used), format::bytes(m.swap_total));
            let right_w = tgk::TextLayer::width_of(&right_txt);
            cv.put(c.col, row, "Swap", dim);
            let bar_col = c.col + 6;
            if c.cols > 6 + right_w + 6 {
                cv.bar(bar_col, row, c.cols - 6 - right_w - 1, 0.3, sf, t.level(sf * 100.0, t.mem), 0.0);
                cv.put(c.right() - right_w, row, &right_txt, val);
            } else {
                cv.put_right(c.right(), row, c.cols.saturating_sub(5), &right_txt, val);
            }
        }
    }
}

pub fn gpu(cv: &mut Canvas, card: Rect, snap: &Snapshot) {
    let c = content(card);
    cv.clip = c;
    let Some(main) = snap.gpus.first() else { return };
    if c.rows == 0 {
        return;
    }
    let t = cv.theme.clone();
    let now = main.usage.last();
    let accent = t.level(now, t.gpu);
    let mut right: Vec<(String, Style)> = Vec::new();
    if let Some(w) = main.power_w {
        right.push((format!("{w:.0}"), cv.bold(t.fg)));
        right.push((" W".into(), cv.style(t.dim)));
    }
    if let Some(temp) = main.temperature_c {
        if !right.is_empty() {
            right.push(("   ".into(), cv.style(t.dim)));
        }
        right.push((format!("{temp:.0}"), cv.bold(t.fg)));
        right.push(("\u{b0}C".into(), cv.style(t.dim)));
    }
    let right_segs: Vec<(&str, Style)> = right.iter().map(|(s, st)| (s.as_str(), *st)).collect();
    let right_w = Canvas::segs_width(&right_segs);
    let used = cv.segs(c.col, c.row, &[("GPU  ", cv.bold(t.fg)), (&format::percent(now), cv.bold(accent))]);
    let room = c.cols.saturating_sub(used + right_w + 4);
    if room >= 8 {
        cv.put_fit(c.col + used + 3, c.row, room, &main.name, cv.style(t.dim));
    }
    cv.segs_right(c.right(), c.row, &right_segs);
    if c.rows < 2 {
        return;
    }

    let extras = snap.gpus.len().saturating_sub(1).min(3);
    let mut extra_rows = if c.rows >= 8 { extras as u16 } else { 0 };
    extra_rows = extra_rows.min(c.rows.saturating_sub(5));
    let vram_row = c.row + c.rows - 1 - extra_rows;
    let graph_rows = vram_row - c.row - 1;
    if graph_rows >= 2 {
        let (x, y) = cv.px(c.col, c.row + 1);
        let (w, h) = (f32::from(c.cols) * cv.cw, f32::from(graph_rows) * cv.ch - gap(cv));
        cv.grid(x, y, w, h);
        cv.graph(x, y, w, h, &norm(&main.usage, 100.0), accent, Grow::Up);
    }
    vram_line(cv, c, vram_row, "VRAM", main, t.gpu);
    for (i, g) in snap.gpus.iter().skip(1).take(usize::from(extra_rows)).enumerate() {
        compact_gpu(cv, c, vram_row + 1 + i as u16, g);
    }
}

fn vram_line(cv: &mut Canvas, c: Rect, row: u16, label: &str, g: &Gpu, accent: Rgb) {
    let t = cv.theme.clone();
    let frac = if g.vram_total > 0 { g.vram_used as f32 / g.vram_total as f32 } else { 0.0 };
    let text = format!("{} / {}", format::bytes(g.vram_used), format::bytes(g.vram_total));
    let text_w = tgk::TextLayer::width_of(&text);
    cv.put(c.col, row, label, cv.style(t.dim));
    let lw = tgk::TextLayer::width_of(label) + 1;
    if c.cols > lw + text_w + 6 {
        cv.bar(c.col + lw, row, c.cols - lw - text_w - 1, 0.3, frac, t.level(frac * 100.0, accent), 0.0);
        cv.put(c.right() - text_w, row, &text, cv.bold(t.fg));
    } else {
        cv.put_right(c.right(), row, c.cols.saturating_sub(lw), &text, cv.bold(t.fg));
    }
}

fn compact_gpu(cv: &mut Canvas, c: Rect, row: u16, g: &Gpu) {
    let t = cv.theme.clone();
    let name_w = (c.cols / 3).min(22);
    cv.put_fit(c.col, row, name_w, &g.name, cv.style(t.dim));
    let pct = format::pad_left(&format::percent(g.usage.last()), 4);
    let text = format!("{} / {}", format::bytes(g.vram_used), format::bytes(g.vram_total));
    let right_w = 4 + 1 + tgk::TextLayer::width_of(&text);
    let bar_col = c.col + name_w + 1;
    if c.cols > name_w + right_w + 6 {
        let bar_w = c.cols - name_w - right_w - 2;
        cv.bar(bar_col, row, bar_w, 0.3, g.usage.last() / 100.0, t.level(g.usage.last(), t.gpu), 0.0);
        cv.put(bar_col + bar_w + 1, row, &pct, cv.bold(t.fg));
        cv.put_right(c.right(), row, 20, &text, cv.style(t.dim));
    } else {
        cv.put_right(c.right(), row, c.cols.saturating_sub(name_w + 1), &pct, cv.bold(t.fg));
    }
}

pub fn network(cv: &mut Canvas, card: Rect, snap: &Snapshot) {
    let c = content(card);
    cv.clip = c;
    if c.rows == 0 {
        return;
    }
    let t = cv.theme.clone();
    let n = &snap.network;
    let (dim, val) = (cv.style(t.dim), cv.bold(t.fg));
    let down = format::rate(f64::from(n.down.last()));
    let up = format::rate(f64::from(n.up.last()));
    let right = [
        ("\u{25bc} ", cv.style(t.down)),
        (&*down, val),
        ("   ", dim),
        ("\u{25b2} ", cv.style(t.up)),
        (&*up, val),
    ];
    let used = cv.segs(c.col, c.row, &[("Network", cv.bold(t.fg))]);
    let right_w = Canvas::segs_width(&right);
    if c.cols > used + right_w + 2 {
        cv.segs_right(c.right(), c.row, &right);
        let room = c.cols.saturating_sub(used + right_w + 4);
        if room >= 4 {
            cv.put_fit(c.col + used + 2, c.row, room, &n.interface, dim);
        }
    }
    if c.rows < 3 {
        return;
    }
    let foot = c.rows >= 4;
    let graph_rows = c.rows - 1 - u16::from(foot);
    let half_px = f32::from(graph_rows) * cv.ch / 2.0;
    let window = (f32::from(c.cols) * cv.cw / (cv.cw / 2.0)) as usize + 1;
    let peak = n
        .down
        .values()
        .rev()
        .take(window)
        .chain(n.up.values().rev().take(window))
        .fold(0.0_f32, f32::max);
    let scale = format::nice_scale(f64::from(peak) * 1.1) as f32;
    let (x, y) = cv.px(c.col, c.row + 1);
    let w = f32::from(c.cols) * cv.cw;
    let centre = y + half_px;
    cv.hline(x, centre, w, cv.theme.track);
    cv.graph(x, y + gap(cv) / 2.0, w, half_px - gap(cv) / 2.0, &norm(&n.down, scale), t.down, Grow::Up);
    cv.graph(x, centre + cv.s, w, half_px - gap(cv) / 2.0, &norm(&n.up, scale), t.up, Grow::Down);
    if foot {
        let row = c.row + c.rows - 1;
        let (d, u) = (format::bytes(n.total_down), format::bytes(n.total_up));
        let left = [
            ("Total ", dim),
            ("\u{25bc} ", cv.style(t.down)),
            (&*d, val),
            ("  ", dim),
            ("\u{25b2} ", cv.style(t.up)),
            (&*u, val),
        ];
        let mut used = cv.segs(c.col, row, &left);
        let label = format!("\u{b1}{}", format::rate_label(f64::from(scale)));
        let label_w = tgk::TextLayer::width_of(&label);
        let (pd, pu) = (format::rate(f64::from(n.peak_down)), format::rate(f64::from(n.peak_up)));
        let peak = [
            ("Peak ", dim),
            ("\u{25bc} ", cv.style(t.down)),
            (&*pd, val),
            ("  ", dim),
            ("\u{25b2} ", cv.style(t.up)),
            (&*pu, val),
        ];
        // The scale label has priority, and the peak is drawn whole or not at all.
        if c.cols > used + 2 + Canvas::segs_width(&peak) + label_w + 2 {
            used += 2 + cv.segs(c.col + used + 2, row, &peak);
        }
        if c.cols > used + label_w + 2 {
            cv.put_right(c.right(), row, c.cols, &label, dim);
        }
    }
}

pub fn disks(cv: &mut Canvas, card: Rect, snap: &Snapshot) {
    let c = content(card);
    cv.clip = c;
    if c.rows == 0 {
        return;
    }
    let t = cv.theme.clone();
    cv.put(c.col, c.row, "Disks", cv.bold(t.fg));
    let list = &snap.disks;
    if let Some(plan) = donut_plan(c, list) {
        for (i, d) in list.iter().enumerate() {
            disk_donut(cv, c, &plan, i, d);
        }
        if !plan.rates {
            let (read, write) = list.iter().fold((0.0, 0.0), |(r, w), d| (r + d.read, w + d.write));
            let (dim, val) = (cv.style(t.dim), cv.bold(t.fg));
            let (read, write) = (format::pad_left(&format::rate(read), 9), format::pad_left(&format::rate(write), 9));
            let sum = [("R ", dim), (&*read, val), ("  W ", dim), (&*write, val)];
            if c.cols >= 7 + Canvas::segs_width(&sum) {
                cv.segs_right(c.right(), c.row, &sum);
            }
        }
        return;
    }
    let rows = c.rows - 1;
    let two_row = usize::from(rows) >= list.len() * 2;
    let per = if two_row { 2 } else { 1 };
    let mut shown = (usize::from(rows) / per).min(list.len());
    let hidden = list.len() - shown;
    if hidden > 0 && shown > 1 {
        shown -= 1;
    }
    for (i, d) in list.iter().take(shown).enumerate() {
        let row = c.row + 1 + (i * per) as u16;
        cv.hits.push((Rect::new(c.col, row, c.cols, per as u16), Hit::Disk(i)));
        if two_row {
            disk_two_rows(cv, c, row, d);
        } else {
            disk_one_row(cv, c, row, d);
        }
    }
    let hidden = list.len() - shown;
    if hidden > 0 {
        let row = c.row + 1 + (shown * per) as u16;
        cv.put(c.col, row, &format!("+{hidden} more"), cv.style(t.dim));
    }
}

/// A donut needs a column of this many cells; fewer cells leave no room for the mount text.
const DONUT_COL_MIN: u16 = 11;
/// Fewest text rows for the ring.
const DONUT_RING_MIN: u16 = 4;
/// Card text width from which the bar layout shows read/write rates.
const RATES_MIN_COLS: u16 = 49;
/// Fits the widest rates text. A fixed width keeps the rings still while the rates change.
const DONUT_RATES_COL_MIN: u16 = 26;
const STROKE: f32 = 0.23;

/// How the disks share the card as donuts.
#[derive(Debug, PartialEq)]
struct DonutPlan {
    col_w: u16,
    /// Left gap that centres the columns.
    left: u16,
    /// Rows for the ring; the ring shrinks to fit narrow columns.
    ring_rows: u16,
    rates: bool,
    /// All disks show their total, or none do.
    totals: bool,
}

struct Ring {
    cx: f32,
    cy: f32,
    r: f32,
    /// First row below the ring.
    mount_row: u16,
    text_row: u16,
}

fn rates_text(d: &Disk) -> String {
    format!("R {}  W {}", format::rate(d.read), format::rate(d.write))
}

fn size_text(d: &Disk) -> String {
    format!("{} / {}", format::bytes(d.used), format::bytes(d.total))
}

/// Donuts when the disks fit side by side with a ring of at least 4 rows. A card with room
/// for rates but no spare row keeps the bars, which show them.
fn donut_plan(c: Rect, list: &[Disk]) -> Option<DonutPlan> {
    let n = u16::try_from(list.len()).ok().filter(|n| *n > 0)?;
    let col_w = c.cols / n;
    if col_w < DONUT_COL_MIN {
        return None;
    }
    let bars_show_rates = c.cols >= RATES_MIN_COLS;
    let spare_row = c.rows >= 1 + 2 + 1 + DONUT_RING_MIN;
    let rates = col_w >= DONUT_RATES_COL_MIN && (spare_row || bars_show_rates);
    let ring_rows = c.rows.saturating_sub(1 + 2 + u16::from(rates));
    if ring_rows < DONUT_RING_MIN {
        return None;
    }
    let totals = list.iter().all(|d| tgk::TextLayer::width_of(&size_text(d)) + 1 < col_w);
    Some(DonutPlan { col_w, left: (c.cols - col_w * n) / 2, ring_rows, rates, totals })
}

impl DonutPlan {
    fn rows_for(&self, cv: &Canvas) -> u16 {
        let by_width = (f32::from(self.col_w - 1) * cv.cw / cv.ch) as u16;
        self.ring_rows.min(by_width).max(3)
    }

    /// The ring follows the percent text, which sits on whole cells: its centre is the text centre.
    #[cfg(test)]
    fn ring_at(&self, cv: &Canvas, c: Rect, i: usize, text_w: u16) -> (f32, f32, f32) {
        let g = self.geometry(cv, c, i, text_w);
        (g.cx, g.cy, g.r)
    }

    fn geometry(&self, cv: &Canvas, c: Rect, i: usize, text_w: u16) -> Ring {
        let ring_rows = self.rows_for(cv);
        let used = ring_rows + 2 + u16::from(self.rates);
        let top = c.row + 1 + (c.rows - 1).saturating_sub(used) / 2;
        let k = (ring_rows - 1) / 2;
        let text_row = top + k;
        let col0 = c.col + self.left + self.col_w * i as u16;
        let text_col = col0 + (self.col_w - text_w.min(self.col_w)) / 2;
        let cx = (f32::from(text_col) + f32::from(text_w) / 2.0) * cv.cw;
        let cy = (f32::from(text_row) + 0.5) * cv.ch;
        let up = (f32::from(k) + 0.5) * cv.ch;
        let down = (f32::from(ring_rows - k) - 0.5) * cv.ch;
        let side = (f32::from(col0) + 0.5) * cv.cw;
        let side_end = (f32::from(col0 + self.col_w) - 0.5) * cv.cw;
        let r = up.min(down).min(cx - side).min(side_end - cx) - cv.s;
        Ring { cx, cy, r, mount_row: top + ring_rows, text_row }
    }
}

fn disk_donut(cv: &mut Canvas, c: Rect, plan: &DonutPlan, i: usize, d: &Disk) {
    let t = cv.theme.clone();
    let pct = disk_pct(d);
    let pct_txt = format::percent(pct);
    let pct_w = tgk::TextLayer::width_of(&pct_txt);
    let g = plan.geometry(cv, c, i, pct_w);
    let col0 = c.col + plan.left + plan.col_w * i as u16;
    cv.hits.push((Rect::new(col0, c.row + 1, plan.col_w, c.rows - 1), Hit::Disk(i)));
    let centred = |cv: &mut Canvas, row: u16, text: &str, style: Style| {
        let fitted = tgk::TextLayer::truncate(&format::clean(text), plan.col_w - 2);
        let w = tgk::TextLayer::width_of(&fitted);
        cv.put(col0 + (plan.col_w - w) / 2, row, &fitted, style);
    };
    let level = t.level(pct, t.disk);
    cv.ring(g.cx, g.cy, g.r, g.r * STROKE, pct / 100.0, level, t.track);
    cv.put(((g.cx / cv.cw) - f32::from(pct_w) / 2.0).round() as u16, g.text_row, &pct_txt, cv.bold(level));
    centred(cv, g.mount_row, &d.mount, cv.style(t.fg));
    let used = if plan.totals { size_text(d) } else { format::bytes(d.used) };
    centred(cv, g.mount_row + 1, &used, cv.style(t.dim));
    if plan.rates {
        centred(cv, g.mount_row + 2, &rates_text(d), cv.style(t.dim));
    }
}

fn disk_pct(d: &Disk) -> f32 {
    if d.total > 0 { d.used as f32 / d.total as f32 * 100.0 } else { 0.0 }
}

fn disk_two_rows(cv: &mut Canvas, c: Rect, row: u16, d: &Disk) {
    let t = cv.theme.clone();
    let pct = disk_pct(d);
    let used = format::bytes(d.used);
    let total = format::bytes(d.total);
    let pct_txt = format::pad_left(&format::percent(pct), 4);
    let right = [(&*used, cv.bold(t.fg)), (" / ", cv.style(t.dim)), (&*total, cv.style(t.dim)), (&*pct_txt, cv.bold(t.level(pct, t.disk)))];
    let rw = Canvas::segs_width(&right);
    cv.put_fit(c.col, row, c.cols.saturating_sub(rw + 2), &d.mount, cv.style(t.fg));
    cv.segs_right(c.right(), row, &right);
    let rates_w = 25u16;
    let with_rates = c.cols >= rates_w + 24;
    let bar_w = if with_rates { c.cols - rates_w - 2 } else { c.cols };
    cv.bar(c.col, row + 1, bar_w, 0.3, pct / 100.0, t.level(pct, t.disk), 0.0);
    if with_rates {
        let (r, w) = (format::rate(d.read), format::rate(d.write));
        let (dim, val) = (cv.style(t.dim), cv.style(t.fg));
        cv.segs_right(c.right(), row + 1, &[("R ", dim), (&format::pad_left(&r, 9), val), ("  W ", dim), (&format::pad_left(&w, 9), val)]);
    }
}

fn disk_one_row(cv: &mut Canvas, c: Rect, row: u16, d: &Disk) {
    let t = cv.theme.clone();
    let pct = disk_pct(d);
    let name_w = (c.cols / 3).min(14);
    cv.put_fit(c.col, row, name_w, &d.mount, cv.style(t.fg));
    let pct_txt = format::pad_left(&format::percent(pct), 4);
    cv.put(c.right().saturating_sub(4), row, &pct_txt, cv.bold(t.level(pct, t.disk)));
    let bar_col = c.col + name_w + 1;
    let bar_end = c.right().saturating_sub(5);
    if bar_end > bar_col + 3 {
        cv.bar(bar_col, row, bar_end - bar_col, 0.3, pct / 100.0, t.level(pct, t.disk), 0.0);
    }
}

/// Fits 9999.9, so a process on 24 cores can show 2400.0.
const CPU_VALUE: u16 = 6;
/// Smallest peak, in CPU% as shown, that a row graph scales to.
const TRAIL_FLOOR: f32 = 10.0;
/// Narrowest table text width that shows THR and still leaves NAME and COMMAND good room.
/// A 120-column window gives the table 114.
const THREADS_MIN_WIDTH: u16 = 114;

struct Column {
    key: SortKey,
    label: &'static str,
    col: u16,
    width: u16,
    right: bool,
}

/// Sort keys whose columns show at this text width, in on-screen order.
pub fn sortable(width: u16) -> Vec<SortKey> {
    columns(width).iter().map(|c| c.key).collect()
}

fn columns(width: u16) -> Vec<Column> {
    let spacing = 2;
    let show_bar = width >= 58;
    let show_user = width >= 70;
    let show_command = width >= 100;
    let show_threads = width >= THREADS_MIN_WIDTH;
    let mut fixed: Vec<(SortKey, &'static str, u16, bool)> = vec![(SortKey::Pid, "PID", 7, true)];
    let mut flex = 1u16;
    if show_command {
        flex = 2;
    }
    fixed.push((SortKey::Name, "NAME", 0, false));
    if show_command {
        fixed.push((SortKey::Command, "COMMAND", 0, false));
    }
    if show_user {
        fixed.push((SortKey::User, "USER", 10, false));
    }
    if show_threads {
        fixed.push((SortKey::Threads, "THR", 5, true));
    }
    fixed.push((SortKey::Cpu, "CPU%", if show_bar { CPU_VALUE + 1 + 8 } else { CPU_VALUE }, true));
    fixed.push((SortKey::Mem, "MEM", 5, true));
    let spent: u16 = fixed.iter().map(|f| f.2).sum::<u16>() + spacing * (fixed.len() as u16 - 1);
    let free = width.saturating_sub(spent);
    let name_w = if flex == 2 { (free / 3).clamp(12, 26).min(free) } else { free };
    let cmd_w = free.saturating_sub(name_w);
    let mut col = 0;
    let mut out: Vec<Column> = Vec::new();
    for (key, label, w, right) in fixed {
        let w = match key {
            SortKey::Name => name_w,
            SortKey::Command => cmd_w,
            _ => w,
        };
        if w == 0 || col + w > width {
            break;
        }
        out.push(Column { key, label, col, width: w, right });
        col += w + spacing;
    }
    out
}

/// Boxes follow the sort: CPU when sorted by CPU, memory otherwise.
fn boxes_metric(state: &State, snap: &Snapshot) -> boxes::Metric {
    if state.sort == SortKey::Cpu {
        let scale = if state.per_core { snap.cpu.cores.len().max(1) as f32 } else { 1.0 };
        boxes::Metric::Cpu { scale }
    } else {
        boxes::Metric::Memory
    }
}

pub fn table(cv: &mut Canvas, card: Rect, snap: &Snapshot, state: &State) -> usize {
    let c = content(card);
    cv.clip = c;
    if c.rows == 0 || c.cols < 8 {
        return 0;
    }
    let t = cv.theme.clone();
    let boxed = state.boxes_shown() && boxes::fits(c);
    let rows = if boxed { Vec::new() } else { state.rows(snap) };
    let shown = if boxed { state.matching(snap).len() } else { rows.len() };
    let (dim, val) = (cv.style(t.dim), cv.bold(t.fg));

    let count = if shown == snap.processes.len() {
        shown.to_string()
    } else {
        format!("{shown} of {}", snap.processes.len())
    };
    let mode = if boxed {
        match boxes_metric(state, snap) {
            boxes::Metric::Memory => "   boxes   memory",
            boxes::Metric::Cpu { .. } => "   boxes   cpu",
        }
    } else if state.tree {
        "   tree"
    } else {
        ""
    };
    let cpu_mode = match (state.sort == SortKey::Cpu && !boxed, state.cpu_lazy) {
        (false, _) => "",
        (true, true) => "   cpu lazy",
        (true, false) => "   cpu direct",
    };
    let used = cv.segs(c.col, c.row, &[("Processes  ", val), (&count, dim), (mode, dim), (cpu_mode, dim)]);
    let filtering = state.mode == Mode::Filter;
    if filtering || !state.filter.is_empty() {
        let cursor = if filtering { "\u{258f}" } else { "" };
        let shown = format!("{}{cursor}", state.filter);
        let room = c.cols.saturating_sub(used + 4);
        let w = tgk::TextLayer::width_of(&shown).min(room);
        if w > 0 {
            let col = c.right() - (w + 2);
            cv.put(col, c.row, "/ ", cv.style(t.dim));
            cv.put(col + 2, c.row, &tgk_tail(&shown, w), cv.bold(t.fg));
        }
    }
    if boxed {
        let metric = boxes_metric(state, snap);
        let groups = boxes::group(&state.matching(snap), metric, &|p| state.lazy_cpu(p));
        boxes::draw(cv, Rect::new(c.col, c.row + 1, c.cols, c.rows - 1), groups, snap.memory.total, metric);
        return 0;
    }
    if c.rows < 2 {
        return 0;
    }

    let fit = match &state.pane {
        Some(_) => detail::fit(c),
        None => detail::Fit { form: detail::Form::TooSmall, rows: 0 },
    };
    if let Some(pane) = &state.pane {
        detail::draw(cv, card, c, fit, pane, snap, state.per_core);
    }
    let cols = columns(c.cols);
    let head = c.row + 1 + fit.rows;
    for col in &cols {
        let arrow = if state.sort == col.key { if state.desc { "\u{25be}" } else { "\u{25b4}" } } else { "" };
        let name = if col.key == SortKey::Cpu && state.per_core { "CORE%" } else { col.label };
        let label = format!("{name}{arrow}");
        let style = if state.sort == col.key { cv.bold(t.fg) } else { dim };
        let label = tgk::TextLayer::truncate(&label, col.width);
        let w = tgk::TextLayer::width_of(&label);
        let at = if col.right { c.col + col.col + col.width.saturating_sub(w) } else { c.col + col.col };
        let (x, _) = (at, 0);
        cv.put(x, head, &label, style);
        let hit_w = if col.key == SortKey::Cpu { col.width } else { col.width.max(w) };
        cv.hits.push((Rect::new(c.col + col.col, head, hit_w, 1), Hit::Header(col.key)));
    }

    let page = usize::from(c.rows.saturating_sub(2 + fit.rows));
    if page == 0 {
        return 0;
    }
    let scroll = state.scroll_for(rows.len(), page);
    let selected = state.selected_row(&rows);
    let scale = if state.per_core { snap.cpu.cores.len().max(1) as f32 } else { 1.0 };
    for (i, r) in rows.iter().enumerate().skip(scroll).take(page) {
        let p = r.p;
        let row = head + 1 + (i - scroll) as u16;
        let hi = state.selected.is_some() && i == selected;
        let dim = if hi { cv.style(t.dim_hi) } else { dim };
        if hi {
            cv.row_highlight(Rect::new(card.col + 1, row, card.cols.saturating_sub(2), 1), t.card_hi);
        }
        cv.hits.push((Rect::new(card.col, row, card.cols, 1), Hit::Row(p.pid)));
        for col in &cols {
            let x = c.col + col.col;
            match col.key {
                SortKey::Pid => cv.put(x + col.width.saturating_sub(digits(p.pid)), row, &p.pid.to_string(), dim),
                SortKey::Name => name_cell(cv, x, row, col.width, r, hi),
                SortKey::Command => cv.put_fit(x, row, col.width, &p.command, dim),
                SortKey::User => cv.put_fit(x, row, col.width, &p.user, dim),
                SortKey::Threads => {
                    let txt = if p.threads == 0 { "-".to_owned() } else { p.threads.min(99_999).to_string() };
                    cv.put_right(x + col.width, row, col.width, &txt, dim);
                }
                SortKey::Cpu => {
                    let share = p.cpu * scale;
                    let txt = format::pad_left(&format!("{:.1}", share.clamp(0.0, 9999.9)), usize::from(CPU_VALUE));
                    cv.put(x, row, &txt, if share >= 0.05 { cv.style(t.fg) } else { dim });
                    if col.width > CPU_VALUE + 8 {
                        let level = share.min(100.0);
                        let track = if hi { t.track_hi } else { t.track };
                        let shown: Vec<f32> = state.cpu_trail(p).iter().map(|v| v * scale).collect();
                        let top = draw::trail_scale(&shown, TRAIL_FLOOR);
                        cv.trail(x + CPU_VALUE + 1, row, 8, &shown, top, t.level(level, t.cpu), track);
                    }
                }
                SortKey::Mem => {
                    cv.put(x, row, &format::pad_left(&format::bytes_short(p.memory), 5), cv.style(t.fg));
                }
            }
        }
    }
    if rows.len() > page {
        scrollbar(cv, card, head + 1, page, scroll, rows.len());
    }
    page
}

/// NAME cell: quiet guide lines, the name, and the count of rows a fold hides.
fn name_cell(cv: &mut Canvas, x: u16, row: u16, width: u16, r: &tree::Row, hi: bool) {
    let t = cv.theme.clone();
    let dim = cv.style(if hi { t.dim_hi } else { t.dim });
    let name_style = if r.dim { dim } else { cv.style(t.fg) };
    // Leave the name at least half the column.
    let skip = r.prefix.chars().count().saturating_sub(usize::from((width / 2) & !1));
    let prefix: String = r.prefix.chars().skip(skip).collect();
    let mut at = x + cv.segs(x, row, &[(&prefix, dim)]);
    let count = if r.collapsed { format!(" +{}", r.descendants) } else { String::new() };
    let room = (x + width).saturating_sub(at);
    let name = tgk::TextLayer::truncate(&r.p.name, room.saturating_sub(tgk::TextLayer::width_of(&count)));
    at += cv.segs(at, row, &[(&name, name_style)]);
    if at < x + width {
        cv.put_fit(at, row, x + width - at, &count, dim);
    }
}

fn digits(n: u32) -> u16 {
    n.checked_ilog10().map_or(1, |d| d as u16 + 1)
}

/// The end of the text, so the cursor stays visible while typing.
fn tgk_tail(text: &str, cols: u16) -> String {
    let mut out: Vec<char> = Vec::new();
    let mut w = 0;
    for ch in text.chars().rev() {
        let mut buf = [0u8; 4];
        let cw = tgk::TextLayer::width_of(ch.encode_utf8(&mut buf));
        if w + cw > cols {
            break;
        }
        w += cw;
        out.push(ch);
    }
    out.iter().rev().collect()
}

fn scrollbar(cv: &mut Canvas, card: Rect, first_row: u16, page: usize, scroll: usize, len: usize) {
    let (x, y) = cv.px(card.right(), first_row);
    let h = page as f32 * cv.ch;
    let w = 2.5 * cv.s;
    let x = x - 6.0 * cv.s - w;
    let thumb = (h * page as f32 / len as f32).max(14.0 * cv.s).min(h);
    let travel = h - thumb;
    let off = travel * scroll as f32 / (len - page).max(1) as f32;
    let (track, fill) = (cv.theme.track, cv.theme.dim);
    cv.fill_rrect(x, y, w, h, w / 2.0, track, 1.0);
    cv.fill_rrect(x, y + off, w, thumb, w / 2.0, fill, 1.0);
}

pub fn help(cv: &mut Canvas, screen: Rect) {
    let rows: &[(&str, &str)] = &[
        ("j k \u{2191} \u{2193}", "move selection"),
        ("PgUp PgDn", "move a page"),
        ("Home End", "first or last"),
        ("wheel", "scroll"),
        ("click", "select row or sort column"),
        ("\u{2190} \u{2192}", "sort by previous or next column"),
        ("c m p n", "sort by cpu, memory, pid, name"),
        ("C", "CPU sort: lazy (smoothed) or direct"),
        ("Enter", "open or close process details"),
        ("t", "list or process tree"),
        ("b", "boxes, one per program, by CPU or memory"),
        ("[ ]", "fold or unfold a tree branch"),
        ("i", "CPU per machine or per core"),
        ("h", "CPU card: graph or per-core heatmap"),
        ("s", "CPU card: graph or CPU by program"),
        ("/", "filter (Enter keeps, Esc clears)"),
        ("x", "send TERM to selection"),
        ("X", "send KILL to selection"),
        ("space", "pause sampling"),
        ("+ -", "longer or shorter interval"),
        ("?", "this help"),
        ("Esc", "close details, then quit"),
        ("q", "quit"),
    ];
    let w = 56.min(screen.cols);
    let h = (rows.len() as u16 + 4).min(screen.rows);
    let r = Rect::new(screen.col + (screen.cols - w) / 2, screen.row + (screen.rows - h) / 2, w, h);
    let t = cv.theme.clone();
    let inner = overlay(cv, r);
    cv.clip = inner;
    cv.put(inner.col, inner.row, "Keys", cv.bold(t.fg));
    for (i, (k, d)) in rows.iter().enumerate() {
        let row = inner.row + 2 + i as u16;
        cv.put(inner.col, row, k, cv.bold(t.fg));
        cv.put_fit(inner.col + 12, row, inner.cols.saturating_sub(12), d, cv.style(t.dim));
    }
}

pub fn confirm(cv: &mut Canvas, screen: Rect, pid: u32, name: &str, force: bool) {
    let t = cv.theme.clone();
    let signal = if force { "KILL" } else { "TERM" };
    let name = format::clean(name);
    let line = format!("Send {signal} to {name} (pid {pid})?");
    let want = tgk::TextLayer::width_of(&line) + 6;
    let w = want.max(36).min(screen.cols);
    let h = 5.min(screen.rows);
    let r = Rect::new(screen.col + (screen.cols - w) / 2, screen.row + (screen.rows - h) / 2, w, h);
    let inner = overlay(cv, r);
    cv.clip = inner;
    let accent = if force { t.crit } else { t.fg };
    cv.put_fit(inner.col, inner.row, inner.cols, &line, cv.bold(accent));
    cv.segs(
        inner.col,
        inner.row + 2,
        &[("y", cv.bold(t.fg)), (" confirm    ", cv.style(t.dim)), ("any other key", cv.bold(t.fg)), (" cancel", cv.style(t.dim))],
    );
}

/// Details of one disk, in a box beside `over` (the disk's hit area), away from the `others`. Draws nothing when no
/// place inside the screen leaves `over` free, so the box never hides the disk under the pointer.
pub fn disk_tip(cv: &mut Canvas, screen: Rect, over: Rect, others: &[Rect], d: &Disk) {
    let t = cv.theme.clone();
    let pct = disk_pct(d);
    // `used` is total minus what a normal user may still write, so blocks kept for root are not free here.
    let avail = d.total.saturating_sub(d.used);
    let (dim, val) = (cv.style(t.dim), cv.style(t.fg));
    let label = |s: &'static str| (s, dim);
    let used = format!("{} / {}", format::bytes(d.used), format::bytes(d.total));
    let pct_txt = format::percent(pct);
    let avail_txt = format::bytes(avail);
    let read = format::rate(d.read);
    let write = format::rate(d.write);
    let lines: [Vec<(&str, Style)>; 4] = [
        vec![(&d.mount, cv.bold(t.fg))],
        vec![label("Used   "), (&used, val), ("  ", dim), (&pct_txt, cv.bold(t.level(pct, t.disk)))],
        vec![label("Avail  "), (&avail_txt, val)],
        vec![label("Read "), (&read, val), label("  Write "), (&write, val)],
    ];
    let clean: Vec<String> = lines.iter().map(|l| l.iter().map(|(x, _)| format::clean(x)).collect::<String>()).collect();
    let text_w = clean.iter().map(|l| tgk::TextLayer::width_of(l)).max().unwrap_or(0).min(44);
    let (w, h) = (text_w + 4, lines.len() as u16 + 2);
    if w > screen.cols || h > screen.rows {
        return;
    }
    let clamp_col = |c: u16| c.min(screen.right() - w);
    let clamp_row = |r: u16| r.min(screen.bottom() - h);
    let middle = clamp_row(over.row.saturating_sub(h.saturating_sub(over.rows) / 2));
    let candidates = [
        (over.right(), middle),
        (over.col.wrapping_sub(w), middle),
        (clamp_col(over.col), over.bottom()),
        (clamp_col(over.col), over.row.wrapping_sub(h)),
    ];
    let fits = |&(c, r): &(u16, u16)| {
        c.checked_add(w).is_some_and(|e| e <= screen.right()) && r.checked_add(h).is_some_and(|e| e <= screen.bottom()) && !Rect::new(c, r, w, h).intersects(over)
    };
    // A place that leaves the other disks in view is better than the first place that fits.
    let clear = |&(c, r): &(u16, u16)| fits(&(c, r)) && !others.iter().any(|o| Rect::new(c, r, w, h).intersects(*o));
    let Some(&(col, row)) = candidates.iter().find(|c| clear(c)).or_else(|| candidates.iter().find(|c| fits(c))) else { return };
    let inner = overlay(cv, Rect::new(col, row, w, h));
    cv.clip = inner;
    for (i, line) in lines.iter().enumerate() {
        if i == 0 {
            cv.put_fit(inner.col, inner.row, inner.cols, &d.mount, cv.bold(t.fg));
        } else {
            cv.segs(inner.col, inner.row + i as u16, line);
        }
    }
}

/// Draws a lifted card over `r`, removing text and hit areas below it. Returns the text area.
fn overlay(cv: &mut Canvas, r: Rect) -> Rect {
    cv.knock_out(r);
    let (x, y) = cv.px(r.col, r.row);
    let (w, h) = (f32::from(r.cols) * cv.cw, f32::from(r.rows) * cv.ch);
    let (edge, fill) = (cv.theme.dim.mix(cv.theme.card, 0.6), cv.theme.card_hi.mix(cv.theme.bg, 0.15));
    let inset = 3.0 * cv.s;
    cv.fill_rrect(x + inset, y + inset, w - inset * 2.0, h - inset * 2.0, 8.0 * cv.s, edge, 1.0);
    let line = cv.s.max(1.0);
    cv.fill_rrect(x + inset + line, y + inset + line, w - (inset + line) * 2.0, h - (inset + line) * 2.0, 7.0 * cv.s, fill, 1.0);
    r.inset(2.min(r.cols / 2), u16::from(r.rows >= 4))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{demo, theme::Theme};

    fn disks_of(n: usize) -> Vec<Disk> {
        demo::snapshot().disks.into_iter().cycle().take(n).collect()
    }

    fn card_content(cols: u16, rows: u16) -> Rect {
        content(Rect::new(0, 0, cols, rows))
    }

    #[test]
    fn donuts_need_room_and_columns() {
        // Narrow card: 1 disk of 13 cols.
        assert!(donut_plan(card_content(17, 10), &disks_of(1)).is_some());
        assert!(donut_plan(card_content(30, 9), &disks_of(1)).is_some());
        assert!(donut_plan(card_content(30, 8), &disks_of(1)).is_none(), "under 7 content rows");
        assert!(donut_plan(card_content(10, 12), &disks_of(1)).is_none(), "column under 11 cells");
        assert!(donut_plan(card_content(0, 0), &disks_of(1)).is_none());
        assert!(donut_plan(card_content(40, 12), &[]).is_none());
    }

    #[test]
    fn more_disks_than_columns_use_bars() {
        let c = card_content(40, 12);
        assert!(donut_plan(c, &disks_of(3)).is_some());
        assert!(donut_plan(c, &disks_of(4)).is_none());
        assert!(donut_plan(card_content(48, 12), &disks_of(4)).is_some());
    }

    #[test]
    fn wide_cards_keep_rates_or_bars() {
        let wide = card_content(53, 9);
        assert!(wide.cols >= 49);
        assert!(donut_plan(wide, &disks_of(1)).is_none(), "no spare row for rates");
        let p = donut_plan(card_content(53, 10), &disks_of(1)).expect("donut with rates");
        assert!(p.rates);
        assert!(p.ring_rows >= 4);
        let p = donut_plan(card_content(40, 9), &disks_of(1)).expect("narrow card");
        assert!(!p.rates);
    }

    #[test]
    fn donut_layout_ignores_live_rates() {
        let busy = |rate: f64| disks_of(3).into_iter().map(|d| Disk { read: rate, write: rate, ..d }).collect::<Vec<_>>();
        for cols in 30..=140u16 {
            let c = card_content(cols, 12);
            assert_eq!(donut_plan(c, &busy(0.0)), donut_plan(c, &busy(1023.0 * 1024.0)), "{cols} columns");
        }
        let p = donut_plan(card_content(100, 12), &busy(1023.0 * 1024.0)).expect("donuts");
        assert!(p.rates && tgk::TextLayer::width_of(&rates_text(&busy(1023.0 * 1024.0)[0])) < p.col_w);
    }

    #[test]
    fn a_heat_label_names_the_core_drawn_on_its_row() {
        for n in [1usize, 4, 8, 12, 16, 24, 32, 64, 128, 200] {
            for body in 3u16..=30 {
                let (ch, y0) = (20.0, 40);
                let strips = draw::heat_strips(u32::from(body) * 20 - 6, n);
                let labels = heat_labels(&strips, y0, ch, &(2..2 + body));
                assert!(!labels.is_empty(), "{n} cores in {body} rows");
                assert!(labels.windows(2).all(|w| w[0].1 < w[1].1), "{labels:?}");
                for (core, row) in labels {
                    let mid = u32::from(row) * 20 + 10 - y0;
                    let s = strips.iter().find(|s| (s.y0..s.y1).contains(&mid)).expect("a strip on the row");
                    assert!((s.first..s.end).contains(&core), "{n} cores in {body} rows: label {core}, strip {s:?}");
                }
            }
        }
    }

    #[test]
    fn donuts_too_narrow_for_rates_show_the_sum_in_the_title_row() {
        let theme = Theme::new(None, None);
        let list: Vec<Disk> = disks_of(3).into_iter().map(|d| Disk { read: 1024.0, write: 2048.0, ..d }).collect();
        let snap = Snapshot { disks: list, ..demo::snapshot() };
        let row = |cols: u16| {
            let mut cv = Canvas::new(cols, 12, (10, 20), &theme);
            disks(&mut cv, Rect::new(0, 0, cols, 12), &snap);
            cv.runs.iter().filter(|r| r.row == 1).map(|r| r.text.as_str()).collect::<String>()
        };
        assert!(row(56).contains("R 3.00 KiB/s  W 6.00 KiB/s"), "{}", row(56));
        assert!(!row(100).contains("R "), "each donut shows its own rates");
    }

    #[test]
    fn disk_text_stays_inside_the_card() {
        let theme = Theme::new(None, None);
        let snap = demo::snapshot();
        for n in [1, 2, 3, 6] {
            let snap = Snapshot { disks: disks_of(n), ..snap.clone() };
            for cols in 0..=120u16 {
                for rows in 0..=16u16 {
                    let mut cv = Canvas::new(cols + 4, rows + 2, (10, 20), &theme);
                    let card = Rect::new(2, 1, cols, rows);
                    disks(&mut cv, card, &snap);
                    for r in &cv.runs {
                        let run = Rect::new(r.col, r.row, r.width(), 1);
                        assert!(run.col >= card.col && run.right() <= card.right() && run.row >= card.row && run.bottom() <= card.bottom(), "{n} disks {cols}x{rows}: {r:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn donut_ring_sits_on_the_percent_text_and_clear_of_other_rows() {
        let theme = Theme::new(None, None);
        let snap = Snapshot { disks: disks_of(2), ..demo::snapshot() };
        let mut cv = Canvas::new(60, 14, (10, 20), &theme);
        let card = Rect::new(0, 0, 60, 14);
        disks(&mut cv, card, &snap);
        let pcts: Vec<_> = cv.runs.iter().filter(|r| r.text.ends_with('%')).collect();
        assert_eq!(pcts.len(), 2);
        let c = content(card);
        let plan = donut_plan(c, &snap.disks).expect("donut");
        for r in pcts {
            let want_x = (f32::from(r.col) + f32::from(r.width()) / 2.0) * 10.0;
            let (cx, cy, rad) = plan.ring_at(&cv, c, if r.col < 30 { 0 } else { 1 }, r.width());
            assert!((cx - want_x).abs() < 0.01);
            assert!((cy - (f32::from(r.row) + 0.5) * 20.0).abs() < 0.01);
            let mounts = cv.runs.iter().filter(|m| m.row > r.row && !m.text.ends_with('%')).map(|m| m.row).min().expect("mount row");
            assert!(cy + rad <= f32::from(mounts) * 20.0, "ring reaches the mount row");
            assert!(cy - rad >= f32::from(c.row + 1) * 20.0, "ring reaches the title row");
        }
    }
}
