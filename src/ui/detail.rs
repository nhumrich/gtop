//! The process detail pane. It sits at the top of the Processes card, above the column headers.

use super::draw::{Canvas, Grow, Rect, Style};
use super::format;
use super::state::Pane;
use crate::sample::{Details, Snapshot};

/// The list keeps at least this many rows while the pane is open.
pub const MIN_LIST: u16 = 3;
/// Title row and column header row of the Processes card.
const CHROME: u16 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// Padded, with a CPU history graph.
    Full,
    /// One line of numbers, no graph.
    Mid,
    /// Two lines.
    Compact,
    /// Nothing fits; the card shows a notice.
    TooSmall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fit {
    pub form: Form,
    pub rows: u16,
}

/// Picks the largest form that leaves `MIN_LIST` list rows. `c` is the text area of the card.
pub fn fit(c: Rect) -> Fit {
    let avail = c.rows.saturating_sub(CHROME + MIN_LIST);
    match avail {
        10.. => Fit { form: Form::Full, rows: avail.min(11) },
        6.. => Fit { form: Form::Mid, rows: avail.min(8) },
        4.. => Fit { form: Form::Compact, rows: 4 },
        2.. => Fit { form: Form::Compact, rows: 2 },
        _ => Fit { form: Form::TooSmall, rows: 0 },
    }
}

type Piece = Vec<(String, Style)>;

/// Draws pieces left to right, three columns apart. Pieces that do not fit are dropped from the right.
fn line(cv: &mut Canvas, col: u16, row: u16, width: u16, pieces: &[Piece]) {
    let mut at = col;
    let end = col.saturating_add(width);
    for (i, piece) in pieces.iter().enumerate() {
        let segs: Vec<(&str, Style)> = piece.iter().map(|(s, st)| (s.as_str(), *st)).collect();
        let sep = if i > 0 { 3 } else { 0 };
        let w = Canvas::segs_width(&segs);
        if at + sep + w > end {
            if let (0, Some((text, style))) = (i, segs.first()) {
                cv.put_fit(col, row, width, text, *style);
            }
            break;
        }
        at += sep;
        at += cv.segs(at, row, &segs);
    }
}

/// CPU share with one decimal. A per-core share says so, because it can pass 100.
fn pct1(v: f32, per_core: bool) -> String {
    format!("{:.1}%{}", v.clamp(0.0, 9999.9), if per_core { " core" } else { "" })
}

fn pair(cv: &Canvas, label: &str, value: String) -> Piece {
    vec![(format!("{label} "), cv.style(cv.theme.dim)), (value, cv.style(cv.theme.fg))]
}

fn or_dash<T>(value: Option<T>, show: impl Fn(T) -> String) -> String {
    value.map_or_else(|| "-".to_owned(), show)
}

fn title(cv: &Canvas, pane: &Pane, snap: &Snapshot) -> Piece {
    let t = &cv.theme;
    let d = pane.data.as_ref();
    let fallback = snap.processes.iter().find(|p| p.pid == pane.pid).map_or("", |p| p.name.as_str());
    let name = d.map_or(fallback, |d| d.name.as_str());
    let mut piece = vec![
        (name.to_owned(), cv.bold(t.fg)),
        ("  pid ".to_owned(), cv.style(t.dim)),
        (pane.pid.to_string(), cv.style(t.fg)),
    ];
    if pane.exited {
        piece.push(("  exited".to_owned(), cv.bold(t.crit)));
    } else if let Some(d) = d {
        let tone = if d.state == "running" { t.gpu } else { t.dim };
        piece.push((format!("  {}", d.state), cv.style(tone)));
    }
    piece
}

fn info(cv: &Canvas, d: &Details) -> Vec<Piece> {
    vec![
        pair(cv, "user", d.user.clone()),
        pair(cv, "parent", or_dash(d.parent.as_ref(), |(pid, name)| format!("{name} ({pid})"))),
        pair(cv, "up", or_dash(d.elapsed_secs, format::uptime)),
        pair(cv, "threads", or_dash(d.threads, |n| n.to_string())),
    ]
}

fn mem_text(d: &Details, snap: &Snapshot) -> String {
    let pct = if snap.memory.total == 0 { 0.0 } else { d.memory as f64 / snap.memory.total as f64 * 100.0 };
    format!("{}  {pct:.1}%", format::bytes(d.memory))
}

fn io_text(rate: Option<f64>, total: Option<u64>) -> String {
    match (rate, total) {
        (Some(r), Some(t)) => format!("{}  {} total", format::rate(r), format::bytes(t)),
        (None, Some(t)) => format!("-  {} total", format::bytes(t)),
        _ => "-".to_owned(),
    }
}

pub fn draw(cv: &mut Canvas, card: Rect, c: Rect, fit: Fit, pane: &Pane, snap: &Snapshot, per_core: bool) {
    let t = cv.theme.clone();
    let top = c.row + 1;
    if fit.form == Form::TooSmall {
        cv.put_right(c.right(), c.row, c.cols.saturating_sub(16), "window too small for details", cv.style(t.warn));
        return;
    }
    let area = Rect::new(card.col + 1, top, card.cols.saturating_sub(2), fit.rows);
    let (x, y) = cv.px(area.col, area.row);
    let inset = 3.0 * cv.s;
    let fill = t.card.mix(t.card_hi, 0.7);
    cv.fill_rrect(
        x + inset,
        y + inset,
        f32::from(area.cols) * cv.cw - inset * 2.0,
        f32::from(area.rows) * cv.ch - inset * 2.0,
        6.0 * cv.s,
        fill,
        1.0,
    );
    let old = cv.clip;
    cv.clip = Rect::new(c.col, top, c.cols, fit.rows);
    let head = title(cv, pane, snap);
    let Some(d) = pane.data.as_ref() else {
        line(cv, c.col, top + u16::from(fit.form == Form::Full), c.cols, &[head, vec![("reading".into(), cv.style(t.dim))]]);
        cv.clip = old;
        return;
    };
    let mult = if per_core { snap.cpu.cores.len().max(1) as f32 } else { 1.0 };
    let cpu = pane.cpu.last() * mult;
    let cpu_piece = vec![
        ("CPU ".to_owned(), cv.style(t.dim)),
        (pct1(cpu, per_core), cv.bold(t.level(cpu.min(100.0), t.cpu))),
    ];
    // Padding above and below keeps text off the lifted edge.
    let pad = u16::from(fit.rows >= 4);
    let top = top + if fit.form == Form::Full { 0 } else { pad };
    let cwd = or_dash(d.cwd.as_deref(), str::to_owned);
    match fit.form {
        Form::Full => full(cv, c, top + 1, fit.rows - 2, head, d, (pane, snap, &cwd), (mult, per_core)),
        Form::Mid => {
            line(cv, c.col, top, c.cols, &[head]);
            line(cv, c.col, top + 1, c.cols, &info(cv, d));
            line(cv, c.col, top + 2, c.cols, &numbers(cv, cpu_piece, d, snap));
            let inner = fit.rows.saturating_sub(2 * pad);
            let mut at = top + 3;
            if inner >= 5 {
                cv.put(c.col, at, "cwd", cv.style(t.dim));
                cv.put_fit(c.col + 4, at, c.cols.saturating_sub(4), &cwd, cv.style(t.fg));
                at += 1;
            }
            command(cv, c, at, (top + inner).saturating_sub(at), d);
        }
        _ => {
            let mut first = vec![head];
            first.extend(info(cv, d));
            line(cv, c.col, top, c.cols, &first);
            line(cv, c.col, top + 1, c.cols, &numbers(cv, cpu_piece, d, snap));
        }
    }
    cv.clip = old;
}

fn numbers(cv: &Canvas, cpu: Piece, d: &Details, snap: &Snapshot) -> Vec<Piece> {
    vec![
        cpu,
        pair(cv, "MEM", mem_text(d, snap)),
        pair(cv, "READ", or_dash(d.read_rate, format::rate)),
        pair(cv, "WRITE", or_dash(d.write_rate, format::rate)),
    ]
}

/// The full command, wrapped over the rows left, with an ellipsis if it does not fit.
fn command(cv: &mut Canvas, c: Rect, row: u16, rows: u16, d: &Details) {
    let label = 4;
    let (dim, fg) = (cv.style(cv.theme.dim), cv.style(cv.theme.fg));
    for (i, text) in format::wrap(&d.command, c.cols.saturating_sub(label), rows).iter().enumerate() {
        if i == 0 {
            cv.put(c.col, row, "cmd", dim);
        }
        cv.put(c.col + label, row + i as u16, text, fg);
    }
}

#[allow(clippy::too_many_arguments)]
fn full(cv: &mut Canvas, c: Rect, top: u16, rows: u16, head: Piece, d: &Details, (pane, snap, cwd): (&Pane, &Snapshot, &str), (mult, per_core): (f32, bool)) {
    let t = cv.theme.clone();
    line(cv, c.col, top, c.cols, &[head]);
    line(cv, c.col, top + 1, c.cols, &info(cv, d));
    let cpu = pane.cpu.last() * mult;
    let left = if c.cols >= 66 { 40 } else { c.cols };
    let rows4 = [
        vec![("CPU    ".to_owned(), cv.style(t.dim)), (pct1(cpu, per_core), cv.bold(t.level(cpu.min(100.0), t.cpu)))],
        vec![("MEM    ".to_owned(), cv.style(t.dim)), (mem_text(d, snap), cv.style(t.fg))],
        vec![("READ   ".to_owned(), cv.style(t.dim)), (io_text(d.read_rate, d.read_total), cv.style(t.fg))],
        vec![("WRITE  ".to_owned(), cv.style(t.dim)), (io_text(d.write_rate, d.write_total), cv.style(t.fg))],
    ];
    for (i, piece) in rows4.iter().enumerate() {
        line(cv, c.col, top + 2 + i as u16, left, std::slice::from_ref(piece));
    }
    if left < c.cols {
        let gx = c.col + left + 2;
        let gw = c.right().saturating_sub(gx);
        let (x, y) = cv.px(gx, top + 2);
        let (w, h) = (f32::from(gw) * cv.cw, 4.0 * cv.ch - 2.0 * cv.s);
        let vals: Vec<f32> = pane.cpu.values().map(|v| v * mult).collect();
        let max = vals.iter().copied().fold(5.0_f32, f32::max);
        let scaled: Vec<f32> = vals.iter().map(|v| v / max).collect();
        cv.grid(x, y, w, h);
        cv.graph(x, y, w, h, &scaled, t.level(cpu.min(100.0), t.cpu), Grow::Up);
    }
    let (dim, fg) = (cv.style(t.dim), cv.style(t.fg));
    cv.put(c.col, top + 6, "cwd", dim);
    cv.put_fit(c.col + 7, top + 6, c.cols.saturating_sub(7), cwd, fg);
    let cmd_rows = rows.saturating_sub(7);
    for (i, text) in format::wrap(&d.command, c.cols.saturating_sub(7), cmd_rows).iter().enumerate() {
        if i == 0 {
            cv.put(c.col, top + 7, "cmd", dim);
        }
        cv.put(c.col + 7, top + 7 + i as u16, text, fg);
    }
}
