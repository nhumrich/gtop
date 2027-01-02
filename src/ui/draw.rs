//! A cell-aligned canvas: tiny-skia pixels plus the text runs that go over them.

use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Paint, Path, PathBuilder,
    Pixmap, Point, Rect as SkRect, SpreadMode, Stroke, Transform,
};

use super::state::Hit;
use crate::sample::Series;
use super::theme::{Rgb, Theme};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub col: u16,
    pub row: u16,
    pub cols: u16,
    pub rows: u16,
}

impl Rect {
    pub fn new(col: u16, row: u16, cols: u16, rows: u16) -> Self {
        Self { col, row, cols, rows }
    }

    pub fn right(self) -> u16 {
        self.col.saturating_add(self.cols)
    }

    pub fn bottom(self) -> u16 {
        self.row.saturating_add(self.rows)
    }

    pub fn is_empty(self) -> bool {
        self.cols == 0 || self.rows == 0
    }

    pub fn inset(self, x: u16, y: u16) -> Rect {
        Rect::new(
            self.col.saturating_add(x).min(self.right()),
            self.row.saturating_add(y).min(self.bottom()),
            self.cols.saturating_sub(x * 2),
            self.rows.saturating_sub(y * 2),
        )
    }

    pub fn contains(self, col: u16, row: u16) -> bool {
        col >= self.col && col < self.right() && row >= self.row && row < self.bottom()
    }

    pub fn intersects(self, o: Rect) -> bool {
        !self.is_empty()
            && !o.is_empty()
            && self.col < o.right()
            && o.col < self.right()
            && self.row < o.bottom()
            && o.row < self.bottom()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Style {
    pub fg: Rgb,
    pub bold: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub col: u16,
    pub row: u16,
    pub text: String,
    pub style: Style,
}

impl Run {
    pub fn width(&self) -> u16 {
        tgk::TextLayer::width_of(&self.text)
    }
}

pub struct Canvas {
    pub pm: Pixmap,
    pub runs: Vec<Run>,
    pub hits: Vec<(Rect, Hit)>,
    #[allow(dead_code)]
    pub cols: u16,
    pub rows: u16,
    pub cw: f32,
    pub ch: f32,
    /// Pixels per 1x logical pixel; cells are 10x20 at 1x.
    pub s: f32,
    pub clip: Rect,
    pub theme: Theme,
}

fn color(c: Rgb, alpha: f32) -> Color {
    Color::from_rgba8(c.0, c.1, c.2, (alpha.clamp(0.0, 1.0) * 255.0).round() as u8)
}

fn paint(c: Rgb, alpha: f32) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(color(c, alpha));
    p.anti_alias = true;
    // Opaque paint needs no blending, and Source skips the slow read-modify-write path.
    if alpha >= 1.0 {
        p.blend_mode = tiny_skia::BlendMode::Source;
    }
    p
}

pub fn rrect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    let k = r * 0.552_285;
    let (x2, y2) = (x + w, y + h);
    let mut b = PathBuilder::new();
    b.move_to(x + r, y);
    b.line_to(x2 - r, y);
    b.cubic_to(x2 - r + k, y, x2, y + r - k, x2, y + r);
    b.line_to(x2, y2 - r);
    b.cubic_to(x2, y2 - r + k, x2 - r + k, y2, x2 - r, y2);
    b.line_to(x + r, y2);
    b.cubic_to(x + r - k, y2, x, y2 - r + k, x, y2 - r);
    b.line_to(x, y + r);
    b.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    b.close();
    b.finish()
}

/// Value at full height of a row graph: the window peak, but never below `floor`.
/// The floor keeps idle noise flat, so a row at 0.1% does not draw the same tall shape as one at 90%.
pub fn trail_scale(vals: &[f32], floor: f32) -> f32 {
    let floor = if floor.is_finite() && floor > 0.0 { floor } else { f32::MIN_POSITIVE };
    vals.iter().copied().filter(|v| v.is_finite()).fold(floor, f32::max)
}

/// Which side of the baseline a graph grows to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Grow {
    Up,
    Down,
}

impl Canvas {
    pub fn new(cols: u16, rows: u16, cell: (u32, u32), theme: &Theme) -> Self {
        let (w, h) = (u32::from(cols).max(1) * cell.0, u32::from(rows).max(1) * cell.1);
        let mut pm = Pixmap::new(w, h).unwrap_or_else(|| Pixmap::new(1, 1).expect("1x1 pixmap"));
        pm.fill(color(theme.bg, 1.0));
        Self {
            pm,
            runs: Vec::new(),
            hits: Vec::new(),
            cols,
            rows,
            cw: cell.0 as f32,
            ch: cell.1 as f32,
            s: cell.1 as f32 / 20.0,
            clip: Rect::new(0, 0, cols, rows),
            theme: theme.clone(),
        }
    }

    pub fn px(&self, col: u16, row: u16) -> (f32, f32) {
        (f32::from(col) * self.cw, f32::from(row) * self.ch)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn fill_rrect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, c: Rgb, alpha: f32) {
        if let Some(path) = rrect_path(x, y, w, h, r) {
            self.pm.fill_path(&path, &paint(c, alpha), FillRule::Winding, Transform::identity(), None);
        }
    }

    /// A card aligned to cells, inset a few pixels so neighbours leave a gap.
    pub fn card(&mut self, r: Rect) {
        if r.is_empty() {
            return;
        }
        let (x, y) = self.px(r.col, r.row);
        let inset = 3.0 * self.s;
        let fill = self.theme.card;
        self.fill_rrect(
            x + inset,
            y + inset,
            f32::from(r.cols) * self.cw - inset * 2.0,
            f32::from(r.rows) * self.ch - inset * 2.0,
            7.0 * self.s,
            fill,
            1.0,
        );
    }

    /// A highlight over whole cell rows.
    pub fn row_highlight(&mut self, r: Rect, c: Rgb) {
        let (x, y) = self.px(r.col, r.row);
        self.fill_rrect(x, y + self.s, f32::from(r.cols) * self.cw, self.ch - 2.0 * self.s, 5.0 * self.s, c, 1.0);
    }

    /// A rounded usage bar in cell row `row`, `cols` wide. `frac` is 0..=1; `ghost` draws a fainter
    /// second segment (such as cached memory) after the first.
    #[allow(clippy::too_many_arguments)]
    pub fn bar(&mut self, col: u16, row: u16, cols: u16, thick: f32, frac: f32, fill: Rgb, ghost: f32) {
        self.bar_on(col, row, cols, thick, frac, fill, ghost, self.theme.track);
    }

    /// Like `bar`, on a track of the given colour.
    #[allow(clippy::too_many_arguments)]
    pub fn bar_on(&mut self, col: u16, row: u16, cols: u16, thick: f32, frac: f32, fill: Rgb, ghost: f32, track: Rgb) {
        if cols == 0 || row >= self.rows {
            return;
        }
        let (x, y) = self.px(col, row);
        let w = f32::from(cols) * self.cw;
        let h = (thick * self.ch).round().max(2.0);
        let y = y + ((self.ch - h) / 2.0).round();
        let r = h / 2.0;
        self.fill_rrect(x, y, w, h, r, track, 1.0);
        let min = h.min(w);
        // A share that prints as 0% must not show the rounded end cap as a dot.
        let frac = if frac < 0.005 { 0.0 } else { frac };
        let used = (w * frac.clamp(0.0, 1.0)).max(if frac > 0.0 { min } else { 0.0 });
        let ghost_w = (w * ghost.clamp(0.0, 1.0)).min(w - used.min(w));
        if ghost_w > 0.0 {
            self.fill_rrect(x, y, (used + ghost_w).min(w), h, r, fill, 0.30);
        }
        if used > 0.0 {
            self.fill_rrect(x, y, used.min(w), h, r, fill, 1.0);
        }
    }

    /// A donut gauge centred on (`cx`, `cy`) with outer radius `r` (pixels). The arc starts at 12 o'clock,
    /// runs clockwise and covers `frac` (0..=1) of the ring; the rest shows `track`.
    #[allow(clippy::too_many_arguments)]
    pub fn ring(&mut self, cx: f32, cy: f32, r: f32, thick: f32, frac: f32, fill: Rgb, track: Rgb) {
        if ![cx, cy, r, thick].iter().all(|v| v.is_finite()) || r <= 0.0 || thick <= 0.0 {
            return;
        }
        let thick = thick.min(r);
        let mid = r - thick / 2.0;
        let mut stroke = Stroke { width: thick, line_cap: LineCap::Butt, ..Stroke::default() };
        if let Some(path) = arc_path(cx, cy, mid, std::f32::consts::TAU) {
            self.pm.stroke_path(&path, &paint(track, 1.0), &stroke, Transform::identity(), None);
        }
        // Like `bar`: a share that prints as 0% shows no arc, and one that prints as 100% closes the ring.
        let frac = if frac.is_nan() { 0.0 } else { frac.clamp(0.0, 1.0) };
        if frac < 0.005 {
            return;
        }
        if frac > 0.995 {
            if let Some(path) = arc_path(cx, cy, mid, std::f32::consts::TAU) {
                self.pm.stroke_path(&path, &paint(fill, 1.0), &stroke, Transform::identity(), None);
            }
            return;
        }
        stroke.line_cap = LineCap::Round;
        if let Some(path) = arc_path(cx, cy, mid, frac * std::f32::consts::TAU) {
            self.pm.stroke_path(&path, &paint(fill, 1.0), &stroke, Transform::identity(), None);
        }
    }

    /// Draws a faint grid for the plot rectangle (pixels).
    pub fn grid(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let c = self.theme.grid;
        for i in 1..4 {
            let gy = (y + h * i as f32 / 4.0).round();
            self.fill_rrect(x, gy, w, self.s.max(1.0), 0.0, c, 1.0);
        }
    }

    /// A smooth line with a soft fill. `vals` are 0..=1, oldest first; the newest sits at the right edge.
    /// A value that is not finite is a missing sample: it leaves a gap in the line.
    #[allow(clippy::too_many_arguments)]
    pub fn graph(&mut self, x: f32, y: f32, w: f32, h: f32, vals: &[f32], c: Rgb, grow: Grow) {
        if w < 4.0 || h < 4.0 || vals.is_empty() {
            return;
        }
        let step = (self.cw / 2.0).max(2.0);
        let fit = (w / step) as usize + 1;
        let vals = &vals[vals.len().saturating_sub(fit)..];
        let pad = 2.0 * self.s;
        let (base, span) = match grow {
            Grow::Up => (y + h - pad, h - pad * 2.0),
            Grow::Down => (y + pad, h - pad * 2.0),
        };
        let sign = if grow == Grow::Up { -1.0 } else { 1.0 };
        let right = x + w;
        let n = vals.len();
        let pts: Vec<Option<(f32, f32)>> = vals
            .iter()
            .enumerate()
            .map(|(i, v)| v.is_finite().then(|| (right - (n - 1 - i) as f32 * step, base + sign * v.clamp(0.0, 1.0) * span)))
            .collect();
        for run in pts.split(Option::is_none) {
            let run: Vec<(f32, f32)> = run.iter().flatten().copied().collect();
            self.graph_run(&run, y, h, base, c, grow);
        }
    }

    /// Samples a `graph` of width `w` pixels shows, so other views can cover the same time span.
    pub fn graph_cells(&self, w: f32) -> usize {
        (w.max(0.0) / (self.cw / 2.0).max(2.0)) as usize + 1
    }

    /// Stacked areas with the geometry of `graph`. `layers` go bottom first; each holds one 0..=1 share of the
    /// full height per sample, oldest first, newest at the right edge. A sample where any layer is not finite is
    /// missing and leaves a gap. The stack stops at the top of the plot.
    /// Paints from the top layer down, each over the area below it, so edges never leave a seam.
    pub fn stacked(&mut self, x: f32, y: f32, w: f32, h: f32, layers: &[(Rgb, &[f32])]) {
        if !(w >= 4.0 && h >= 4.0 && x.is_finite() && y.is_finite()) || layers.is_empty() {
            return;
        }
        let step = (self.cw / 2.0).max(2.0);
        let n = layers.iter().map(|(_, v)| v.len()).min().unwrap_or(0).min((w / step) as usize + 1);
        if n == 0 {
            return;
        }
        let pad = 2.0 * self.s;
        let (base, span) = (y + h - pad, h - pad * 2.0);
        let right = x + w;
        let px_at = |i: usize| right - (n - 1 - i) as f32 * step;
        let mut tops: Vec<Option<Vec<f32>>> = Vec::with_capacity(n);
        for i in 0..n {
            let mut acc = 0.0f32;
            let mut col = Vec::with_capacity(layers.len());
            let mut ok = true;
            for (_, v) in layers {
                let v = v[v.len() - n + i];
                ok &= v.is_finite();
                acc = (acc + v.max(0.0)).min(1.0);
                col.push(base - acc * span);
            }
            tops.push(ok.then_some(col));
        }
        let mut i = 0;
        while i < n {
            if tops[i].is_none() {
                i += 1;
                continue;
            }
            let start = i;
            while i < n && tops[i].is_some() {
                i += 1;
            }
            for k in (0..layers.len()).rev() {
                let empty = (start..i).all(|j| tops[j].as_ref().is_some_and(|t| t[k] >= if k == 0 { base } else { t[k - 1] }));
                if empty {
                    continue;
                }
                let c = layers[k].0;
                let pts: Vec<(f32, f32)> = (start..i).filter_map(|j| tops[j].as_ref().map(|t| (px_at(j), t[k]))).collect();
                self.stacked_area(&pts, base, c);
            }
        }
    }

    fn stacked_area(&mut self, pts: &[(f32, f32)], base: f32, c: Rgb) {
        let Some(&(x0, y0)) = pts.first() else { return };
        let mut pb = PathBuilder::new();
        if pts.len() == 1 {
            let half = self.cw / 4.0;
            pb.push_rect(SkRect::from_ltrb(x0 - half, y0, x0, base).unwrap_or_else(|| SkRect::from_xywh(x0, y0, 0.01, 0.01).expect("rect")));
        } else {
            pb.move_to(x0, base);
            for (px, py) in pts {
                pb.line_to(*px, *py);
            }
            pb.line_to(pts[pts.len() - 1].0, base);
            pb.close();
        }
        if let Some(path) = pb.finish() {
            self.pm.fill_path(&path, &paint(c, 1.0), FillRule::Winding, Transform::identity(), None);
        }
    }

    /// One unbroken part of a graph. `pts` are pixels, left to right.
    #[allow(clippy::too_many_arguments)]
    fn graph_run(&mut self, pts: &[(f32, f32)], y: f32, h: f32, base: f32, c: Rgb, grow: Grow) {
        let n = pts.len();
        if n == 0 {
            return;
        }
        let trace = |pb: &mut PathBuilder| {
            for i in 0..n.saturating_sub(1) {
                let (p0, p1, p2) = (pts[i.saturating_sub(1)], pts[i], pts[i + 1]);
                let p3 = pts[(i + 2).min(n - 1)];
                let (lo, hi) = (p1.1.min(p2.1), p1.1.max(p2.1));
                let c1 = (p1.0 + (p2.0 - p0.0) / 6.0, (p1.1 + (p2.1 - p0.1) / 6.0).clamp(lo, hi));
                let c2 = (p2.0 - (p3.0 - p1.0) / 6.0, (p2.1 - (p3.1 - p1.1) / 6.0).clamp(lo, hi));
                pb.cubic_to(c1.0, c1.1, c2.0, c2.1, p2.0, p2.1);
            }
        };
        let mut line = PathBuilder::new();
        line.move_to(pts[0].0, pts[0].1);
        if n == 1 {
            line.line_to(pts[0].0 + 0.01, pts[0].1);
        }
        trace(&mut line);
        let Some(line) = line.finish() else { return };

        let mut area = PathBuilder::new();
        area.move_to(pts[0].0, base);
        area.line_to(pts[0].0, pts[0].1);
        trace(&mut area);
        area.line_to(pts[n - 1].0, base);
        area.close();
        if let Some(area) = area.finish() {
            let (top, bottom) = match grow {
                Grow::Up => (y, base),
                Grow::Down => (y + h, base),
            };
            let stops = vec![
                GradientStop::new(0.0, color(c, 0.36)),
                GradientStop::new(1.0, color(c, 0.02)),
            ];
            let mut p = Paint { anti_alias: true, ..Paint::default() };
            if let Some(shader) = LinearGradient::new(
                Point::from_xy(0.0, top),
                Point::from_xy(0.0, bottom),
                stops,
                SpreadMode::Pad,
                Transform::identity(),
            ) {
                p.shader = shader;
                self.pm.fill_path(&area, &p, FillRule::Winding, Transform::identity(), None);
            }
        }
        let stroke = Stroke { width: 1.75 * self.s, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Stroke::default() };
        self.pm.stroke_path(&line, &paint(c, 1.0), &stroke, Transform::identity(), None);
    }

    /// A small history graph in one cell row, `cols` wide, newest sample at the right.
    /// `vals` are in the unit of `top`, the value at full height. A quiet line in `base` always shows,
    /// so a row with no history or no load is not blank.
    #[allow(clippy::too_many_arguments)]
    pub fn trail(&mut self, col: u16, row: u16, cols: u16, vals: &[f32], top: f32, c: Rgb, base: Rgb) {
        if cols == 0 || row >= self.rows {
            return;
        }
        let (x, y) = self.px(col, row);
        let w = f32::from(cols) * self.cw;
        let top = if top.is_finite() && top > 0.0 { top } else { f32::MIN_POSITIVE };
        let gap = (self.ch * 0.15).round();
        let h = self.ch - 2.0 * gap;
        let line = self.s.max(1.0).round();
        let by = y + gap + h - line;
        self.fill_rrect(x, by, w, line, 0.0, base, 1.0);
        let norm: Vec<f32> = vals.iter().map(|v| if v.is_finite() { (v / top).clamp(0.0, 1.0) } else { 0.0 }).collect();
        // The round stroke ends would overhang the box by half the line width.
        let inset = 1.5 * self.s;
        self.graph(x, y + gap, w - inset, h, &norm, c, Grow::Up);
    }

    /// One strip per series, first series on top, newest sample at the right edge.
    /// Samples use the spacing of `graph`, so both views cover the same time span.
    /// Writes whole pixels: no anti-aliasing, so cells meet without seams.
    pub fn heatmap(&mut self, x: f32, y: f32, w: f32, h: f32, rows: &[Series]) {
        let step = (self.cw / 2.0).max(2.0);
        let (pw, ph) = (self.pm.width() as i64, self.pm.height() as i64);
        let (x0, x1) = ((x.round() as i64).clamp(0, pw), ((x + w).round() as i64).clamp(0, pw));
        let (y0, y1) = ((y.round() as i64).clamp(0, ph), ((y + h).round() as i64).clamp(0, ph));
        if x1 - x0 < 1 || y1 - y0 < 1 || rows.is_empty() {
            return;
        }
        let lut: Vec<[u8; 4]> = (0..=255u32)
            .map(|i| {
                let c = heat_color(&self.theme, i as f32 / 2.55);
                [c.0, c.1, c.2, 255]
            })
            .collect();
        let idle = lut[0];
        let cells = (((x1 - x0) as f32 / step).ceil() as usize).max(1);
        let recent: Vec<Vec<f32>> = rows.iter().map(|s| s.values().rev().take(cells).collect()).collect();
        let width = self.pm.width() as usize;
        let data = self.pm.data_mut();
        let mut line = vec![idle; (x1 - x0) as usize];
        for strip in heat_strips((y1 - y0) as u32, rows.len()) {
            line.fill(idle);
            for j in 0..cells {
                let hot = recent[strip.first..strip.end]
                    .iter()
                    .filter_map(|r| r.get(j))
                    .fold(None, |m: Option<f32>, v| Some(m.map_or(*v, |m| m.max(*v))));
                let Some(v) = hot else { continue };
                let v = if v.is_finite() { v.clamp(0.0, 100.0) } else { 0.0 };
                let xr = x1 - (j as f32 * step).round() as i64;
                let xl = (x1 - ((j + 1) as f32 * step).round() as i64).max(x0);
                if xr > xl {
                    line[(xl - x0) as usize..(xr - x0) as usize].fill(lut[(v * 2.55).round() as usize]);
                }
            }
            let gap = u32::from(strip.y1 - strip.y0 >= 4);
            for py in strip.y0..strip.y1 - gap {
                let at = ((y0 + i64::from(py)) as usize * width + x0 as usize) * 4;
                for (k, px) in line.iter().enumerate() {
                    data[at + k * 4..at + k * 4 + 4].copy_from_slice(px);
                }
            }
        }
    }

    /// A 1px hairline across `w` pixels.
    pub fn hline(&mut self, x: f32, y: f32, w: f32, c: Rgb) {
        if let Some(r) = SkRect::from_xywh(x, y.round(), w.max(0.0), self.s.max(1.0)) {
            self.pm.fill_rect(r, &paint(c, 1.0), Transform::identity(), None);
        }
    }

    pub fn put(&mut self, col: u16, row: u16, text: &str, style: Style) {
        let clip = self.clip;
        if !clip.contains(col, row) {
            return;
        }
        let max = clip.right() - col;
        let clean = super::format::clean(text);
        let cut = cut_to(&clean, max);
        // First text wins: a panel that squeezes into a tiny cell never overprints another.
        let end = col + tgk::TextLayer::width_of(&cut);
        let taken = self.runs.iter().any(|r| r.row == row && r.col < end && col < r.col + r.width());
        if !cut.is_empty() && !taken {
            self.runs.push(Run { col, row, text: cut, style });
        }
    }

    /// Text ending at `end` (exclusive), cut with an ellipsis to `max` columns.
    pub fn put_right(&mut self, end: u16, row: u16, max: u16, text: &str, style: Style) {
        let clean = super::format::clean(text);
        let fitted = tgk::TextLayer::truncate(&clean, max);
        let w = tgk::TextLayer::width_of(&fitted);
        self.put(end.saturating_sub(w), row, &fitted, style);
    }

    /// Text cut with an ellipsis to `max` columns.
    pub fn put_fit(&mut self, col: u16, row: u16, max: u16, text: &str, style: Style) {
        let clean = super::format::clean(text);
        self.put(col, row, &tgk::TextLayer::truncate(&clean, max), style);
    }

    /// Draws segments left to right and returns the width used.
    pub fn segs(&mut self, col: u16, row: u16, segs: &[(&str, Style)]) -> u16 {
        let mut at = col;
        for (text, style) in segs {
            self.put(at, row, text, *style);
            at = at.saturating_add(tgk::TextLayer::width_of(&super::format::clean(text)));
        }
        at - col
    }

    pub fn segs_width(segs: &[(&str, Style)]) -> u16 {
        segs.iter().map(|(t, _)| tgk::TextLayer::width_of(&super::format::clean(t))).sum()
    }

    /// Draws segments ending at `end`; draws nothing when they do not fit inside the clip.
    pub fn segs_right(&mut self, end: u16, row: u16, segs: &[(&str, Style)]) {
        let w = Self::segs_width(segs);
        if end >= self.clip.col.saturating_add(w) {
            self.segs(end - w, row, segs);
        }
    }

    /// Clears text and hit areas under `r`, keeping the parts of runs that lie outside it.
    pub fn knock_out(&mut self, r: Rect) {
        self.hits.retain(|(h, _)| !h.intersects(r));
        let mut kept = Vec::with_capacity(self.runs.len());
        for run in self.runs.drain(..) {
            let line = Rect::new(run.col, run.row, run.width(), 1);
            if !line.intersects(r) {
                kept.push(run);
                continue;
            }
            let (mut left, mut right) = (String::new(), String::new());
            let (mut col, mut right_col) = (run.col, None);
            for ch in run.text.chars() {
                let mut buf = [0u8; 4];
                let w = tgk::TextLayer::width_of(ch.encode_utf8(&mut buf));
                if col + w <= r.col {
                    left.push(ch);
                } else if col >= r.right() {
                    right_col.get_or_insert(col);
                    right.push(ch);
                }
                col += w;
            }
            if !left.is_empty() {
                kept.push(Run { text: left, ..run.clone() });
            }
            if let Some(c) = right_col {
                kept.push(Run { col: c, text: right, ..run });
            }
        }
        self.runs = kept;
    }

    pub fn style(&self, fg: Rgb) -> Style {
        Style { fg, bold: false }
    }

    pub fn bold(&self, fg: Rgb) -> Style {
        Style { fg, bold: true }
    }
}

/// An arc of `sweep` radians, clockwise on screen from 12 o'clock. tiny-skia has no arc, so each piece of
/// at most 90 degrees becomes one cubic curve.
fn arc_path(cx: f32, cy: f32, r: f32, sweep: f32) -> Option<Path> {
    let start = -std::f32::consts::FRAC_PI_2;
    let pieces = (sweep / std::f32::consts::FRAC_PI_2 - 1e-4).ceil().max(1.0) as u32;
    let step = sweep / pieces as f32;
    // Control-point distance that makes a cubic follow a circle over `step` radians.
    let k = 4.0 / 3.0 * (step / 4.0).tan();
    let mut pb = PathBuilder::new();
    pb.move_to(cx + r * start.cos(), cy + r * start.sin());
    for i in 0..pieces {
        let (a0, a1) = (start + step * i as f32, start + step * (i + 1) as f32);
        let (s0, c0, s1, c1) = (a0.sin(), a0.cos(), a1.sin(), a1.cos());
        pb.cubic_to(
            cx + r * (c0 - k * s0),
            cy + r * (s0 + k * c0),
            cx + r * (c1 + k * s1),
            cy + r * (s1 - k * c1),
            cx + r * c1,
            cy + r * s1,
        );
    }
    if sweep >= std::f32::consts::TAU - 1e-4 {
        pb.close();
    }
    pb.finish()
}

/// Cut text to at most `max` columns without an ellipsis.
pub fn cut_to(text: &str, max: u16) -> String {
    let mut used = 0u16;
    let mut out = String::new();
    for ch in text.chars() {
        let mut buf = [0u8; 4];
        let w = tgk::TextLayer::width_of(ch.encode_utf8(&mut buf));
        if used + w > max {
            break;
        }
        used += w;
        out.push(ch);
    }
    out
}

/// A band of pixel rows for one strip of the heatmap, and the cores it shows (merged by max).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Strip {
    pub y0: u32,
    pub y1: u32,
    pub first: usize,
    pub end: usize,
}

/// Splits `h` pixel rows among `n` cores. With more cores than pixels, neighbours share a strip.
pub fn heat_strips(h: u32, n: usize) -> Vec<Strip> {
    let m = n.min(h as usize);
    (0..m)
        .map(|k| Strip {
            y0: (k as u64 * u64::from(h) / m as u64) as u32,
            y1: ((k as u64 + 1) * u64::from(h) / m as u64) as u32,
            first: k * n / m,
            end: (k + 1) * n / m,
        })
        .collect()
}

/// Idle is just above the card, then the CPU accent, then the warning and critical colours at the `Theme::level` limits.
pub fn heat_color(t: &Theme, pct: f32) -> Rgb {
    let idle = t.card.mix(t.fg, 0.06);
    let p = if pct.is_finite() { pct.clamp(0.0, 100.0) } else { 0.0 };
    // A blend from the blue accent to the orange warning passes through grey, so the hue steps at 80 as in `Theme::level`.
    if p < 80.0 {
        idle.mix(t.cpu, p / 80.0)
    } else if p < 92.0 {
        t.warn.mix(t.crit, (p - 80.0) / 12.0)
    } else {
        t.crit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_inset_never_underflows() {
        let r = Rect::new(2, 2, 3, 1).inset(5, 5);
        assert!(r.is_empty());
        assert!(r.right() >= r.col);
    }

    #[test]
    fn rect_intersection() {
        let a = Rect::new(0, 0, 4, 4);
        assert!(a.intersects(Rect::new(3, 3, 4, 4)));
        assert!(!a.intersects(Rect::new(4, 0, 4, 4)));
        assert!(!a.intersects(Rect::new(0, 0, 0, 4)));
    }

    #[test]
    fn cut_respects_wide_chars() {
        assert_eq!(cut_to("ab\u{4e2d}d", 3), "ab");
        assert_eq!(cut_to("ab\u{4e2d}d", 4), "ab\u{4e2d}");
    }

    #[test]
    fn put_clips_to_the_clip_rect_and_strips_controls() {
        let t = Theme::new(None, None);
        let mut cv = Canvas::new(20, 5, (10, 20), &t);
        cv.clip = Rect::new(2, 1, 5, 1);
        let st = cv.style(t.fg);
        cv.put(2, 1, "he\x1bllo world", st);
        cv.put(2, 2, "outside", st);
        cv.put(9, 1, "outside", st);
        assert_eq!(cv.runs.len(), 1);
        assert_eq!(cv.runs[0].text, "hello");
    }

    #[test]
    fn graph_leaves_missing_samples_empty() {
        let t = Theme::new(None, None);
        let bg = t.bg;
        let gap = f32::NAN;
        let mut cv = Canvas::new(10, 5, (10, 20), &t);
        // One sample each 5 px: the line covers x 50..=65 and 90..=100.
        cv.graph(0.0, 0.0, 100.0, 100.0, &[0.8, 0.8, 0.8, 0.8, gap, gap, gap, gap, 0.8, 0.8, 0.8], t.cpu, Grow::Up);
        let drawn = |x: u32| (0..100).any(|y| px(&cv, x, y) != bg);
        assert!(drawn(58) && drawn(95), "samples on both sides of the gap");
        assert!((69..87).all(|x| !drawn(x)), "no line, fill or zero in the gap");
        assert!(!drawn(40), "nothing before the first sample");
    }

    #[test]
    fn graph_handles_degenerate_input() {
        let t = Theme::new(None, None);
        let mut cv = Canvas::new(10, 5, (10, 20), &t);
        cv.graph(0.0, 0.0, 50.0, 40.0, &[], t.cpu, Grow::Up);
        cv.graph(0.0, 0.0, 50.0, 40.0, &[0.5], t.cpu, Grow::Up);
        cv.graph(0.0, 0.0, 50.0, 40.0, &[f32::NAN, 2.0, -1.0], t.cpu, Grow::Down);
        cv.graph(0.0, 0.0, 1.0, 1.0, &[0.5, 0.2], t.cpu, Grow::Up);
    }

    fn px(cv: &Canvas, x: u32, y: u32) -> Rgb {
        let p = cv.pm.pixel(x, y).expect("pixel");
        Rgb(p.red(), p.green(), p.blue())
    }

    fn ring_canvas(frac: f32) -> (Canvas, Theme) {
        let t = Theme::new(None, None);
        let mut cv = Canvas::new(20, 10, (10, 20), &t);
        cv.ring(100.0, 100.0, 80.0, 16.0, frac, t.cpu, t.track);
        (cv, t)
    }

    #[test]
    fn ring_zero_draws_track_only() {
        let (cv, t) = ring_canvas(0.0);
        for (x, y) in [(172, 100), (28, 100), (100, 28), (100, 172)] {
            assert_eq!(px(&cv, x, y), t.track, "{x},{y}");
        }
        assert_eq!(px(&cv, 100, 100), t.bg, "hole stays empty");
    }

    #[test]
    fn ring_half_fills_right_and_not_left() {
        let (cv, t) = ring_canvas(0.5);
        assert_eq!(px(&cv, 172, 100), t.cpu);
        assert_eq!(px(&cv, 28, 100), t.track);
        assert_eq!(px(&cv, 100, 172 - 8), t.cpu, "ends at 6 o'clock");
    }

    #[test]
    fn ring_full_is_closed() {
        let (cv, t) = ring_canvas(1.0);
        for (x, y) in [(172, 100), (28, 100), (100, 28), (100, 172)] {
            assert_eq!(px(&cv, x, y), t.cpu, "{x},{y}");
        }
    }

    #[test]
    fn ring_quarter_runs_clockwise_from_the_top() {
        let (cv, t) = ring_canvas(0.25);
        assert_eq!(px(&cv, 172, 100), t.cpu);
        assert_eq!(px(&cv, 28, 100), t.track);
        assert_eq!(px(&cv, 100, 172), t.track);
    }

    #[test]
    fn ring_handles_degenerate_input() {
        let t = Theme::new(None, None);
        let mut cv = Canvas::new(10, 5, (10, 20), &t);
        cv.ring(50.0, 50.0, 30.0, 6.0, f32::NAN, t.cpu, t.track);
        assert_eq!(px(&cv, 50 + 27, 50), t.track);
        cv.ring(50.0, 50.0, 30.0, 6.0, -3.0, t.cpu, t.track);
        cv.ring(50.0, 50.0, 30.0, 6.0, 9.0, t.cpu, t.track);
        cv.ring(50.0, 50.0, 30.0, 6.0, f32::INFINITY, t.cpu, t.track);
        cv.ring(f32::NAN, 50.0, 30.0, 6.0, 0.5, t.cpu, t.track);
        cv.ring(50.0, 50.0, 0.0, 6.0, 0.5, t.cpu, t.track);
        cv.ring(50.0, 50.0, -4.0, 6.0, 0.5, t.cpu, t.track);
        cv.ring(50.0, 50.0, 30.0, 0.0, 0.5, t.cpu, t.track);
        cv.ring(50.0, 50.0, 30.0, 90.0, 0.5, t.cpu, t.track);
        cv.ring(-500.0, 1e9, 30.0, 6.0, 0.5, t.cpu, t.track);
    }

    fn series(vals: &[f32]) -> Series {
        let mut s = Series::default();
        vals.iter().for_each(|v| s.push(*v));
        s
    }

    #[test]
    fn heat_ramp_runs_from_near_the_card_to_critical_in_both_themes() {
        for t in [Theme::new(None, None), Theme::new(Some(Rgb(255, 255, 255)), Some(Rgb(0x1f, 0x23, 0x28)))] {
            assert_eq!(heat_color(&t, 100.0), t.crit);
            assert_eq!(heat_color(&t, 92.0), t.crit);
            assert_eq!(heat_color(&t, 80.0), t.warn);
            for i in 0..=79 {
                let (a, b) = (t.card.mix(t.fg, 0.06), t.cpu);
                let c = heat_color(&t, i as f32);
                let within = |c: u8, a: u8, b: u8| (a.min(b)..=a.max(b)).contains(&c);
                assert!(within(c.0, a.0, b.0) && within(c.1, a.1, b.1) && within(c.2, a.2, b.2), "{i}% is a shade of the accent, not a blend with warn");
            }
            assert!(heat_color(&t, 50.0) != heat_color(&t, 79.0), "mid loads differ");
            let idle = heat_color(&t, 0.0);
            assert!(idle != t.card && (i32::from(idle.0) - i32::from(t.card.0)).abs() < 24, "idle hugs the card");
            assert!(heat_color(&t, 15.0) != idle, "low load shows");
            assert!((heat_color(&t, 100.0).luma() - t.card.luma()).abs() > 0.2, "hot stands out, dark={}", t.dark);
            assert_eq!(heat_color(&t, f32::NAN), idle);
        }
    }

    #[test]
    fn heatmap_paints_hot_core_over_idle_core_with_newest_at_the_right() {
        let t = Theme::new(None, None);
        let mut cv = Canvas::new(12, 6, (10, 20), &t);
        let rows = [series(&[0.0, 0.0, 0.0, 0.0]), series(&[100.0, 100.0, 100.0, 0.0]), series(&[0.0, 0.0, 0.0, 100.0])];
        cv.heatmap(0.0, 0.0, 100.0, 60.0, &rows);
        let (idle, hot) = (heat_color(&t, 0.0), t.crit);
        assert_eq!(px(&cv, 50, 10), idle);
        assert_eq!(px(&cv, 99, 30), idle, "core 1 is quiet now");
        assert_eq!(px(&cv, 99, 50), hot, "core 2 is hot at the right edge");
        assert_eq!(px(&cv, 90, 50), idle);
        assert_eq!(px(&cv, 94, 30), hot, "core 1 was hot a sample ago");
        assert_eq!(px(&cv, 2, 30), idle, "no history yet at the far left");
        assert_eq!(px(&cv, 101, 30), t.bg, "outside stays untouched");
    }

    #[test]
    fn heat_strips_cover_every_pixel_row_once_and_merge_when_short_of_pixels() {
        let a = heat_strips(24, 4);
        assert_eq!(a.iter().map(|s| (s.y0, s.y1)).collect::<Vec<_>>(), [(0, 6), (6, 12), (12, 18), (18, 24)]);
        let b = heat_strips(10, 128);
        assert_eq!(b.len(), 10);
        assert_eq!((b[0].first, b[9].end), (0, 128));
        assert!(b.windows(2).all(|w| w[0].end == w[1].first && w[0].y1 == w[1].y0));
        assert!(heat_strips(0, 5).is_empty() && heat_strips(5, 0).is_empty());
    }

    #[test]
    fn merged_strip_shows_the_hottest_core_and_tall_strips_leave_a_gap() {
        let t = Theme::new(None, None);
        let mut cv = Canvas::new(10, 3, (10, 20), &t);
        let rows: Vec<Series> = (0..100).map(|i| series(&[if i == 77 { 100.0 } else { 0.0 }])).collect();
        cv.heatmap(0.0, 0.0, 100.0, 4.0, &rows);
        assert_eq!(px(&cv, 99, 3), t.crit, "core 77 lands in the last of 4 strips");
        assert_eq!(px(&cv, 99, 0), heat_color(&t, 0.0));
        let mut cv = Canvas::new(10, 3, (10, 20), &t);
        cv.heatmap(0.0, 0.0, 100.0, 40.0, &[series(&[100.0]), series(&[100.0])]);
        assert_eq!(px(&cv, 99, 18), t.crit);
        assert_eq!(px(&cv, 99, 19), t.bg, "1px gap between tall strips");
    }

    #[test]
    fn heatmap_ignores_degenerate_input() {
        let t = Theme::new(None, None);
        let mut cv = Canvas::new(4, 2, (10, 20), &t);
        cv.heatmap(0.0, 0.0, 0.0, 10.0, &[series(&[1.0])]);
        cv.heatmap(-50.0, -50.0, 500.0, 500.0, &[series(&[f32::NAN, 1e9])]);
        cv.heatmap(0.0, 0.0, 10.0, 10.0, &[]);
        cv.heatmap(0.0, 0.0, 10.0, 10.0, &[Series::default()]);
    }

    #[test]
    fn stacked_layers_sit_on_each_other_with_the_newest_at_the_right() {
        let t = Theme::new(None, None);
        let mut cv = Canvas::new(12, 6, (10, 20), &t);
        let (a, b) = (Rgb(200, 30, 30), Rgb(30, 30, 200));
        // Three samples, 10px apart at the right edge of a 100x100 plot: the top of each layer is flat.
        cv.stacked(0.0, 0.0, 100.0, 100.0, &[(a, &[0.4, 0.4, 0.4]), (b, &[0.3, 0.3, 0.3])]);
        assert_eq!(px(&cv, 95, 95), a, "layer one at the bottom");
        assert_eq!(px(&cv, 95, 100 - 2 - (0.55 * 96.0) as u32), b, "layer two above it");
        assert_eq!(px(&cv, 95, 100 - 2 - (0.85 * 96.0) as u32), t.bg, "nothing above the total");
        assert_eq!(px(&cv, 50, 95), t.bg, "no samples at the far left");
    }

    #[test]
    fn a_missing_sample_leaves_a_gap_in_every_layer() {
        let t = Theme::new(None, None);
        let mut cv = Canvas::new(20, 6, (10, 20), &t);
        let a = Rgb(200, 30, 30);
        cv.stacked(0.0, 0.0, 200.0, 100.0, &[(a, &[0.5, 0.5, f32::NAN, 0.5, 0.5, 0.5, 0.5])]);
        let xs: Vec<u32> = (0..200).filter(|x| px(&cv, *x, 97) == a).collect();
        assert!(!xs.is_empty());
        let gap = xs.windows(2).any(|w| w[1] - w[0] > 4);
        assert!(gap, "the NaN splits the area: {xs:?}");
    }

    #[test]
    fn a_layer_of_zeros_draws_nothing_and_sums_above_one_stop_at_the_top() {
        let t = Theme::new(None, None);
        let mut cv = Canvas::new(12, 6, (10, 20), &t);
        let (a, b) = (Rgb(200, 30, 30), Rgb(30, 30, 200));
        cv.stacked(0.0, 0.0, 100.0, 100.0, &[(a, &[0.0, 0.0]), (b, &[5.0, 5.0])]);
        assert_eq!(px(&cv, 95, 60), b);
        assert!(!(0..100).any(|y| px(&cv, 95, y) == a), "the empty layer leaves no pixel");
        assert_eq!(painted(&cv, t.bg, 0, 0, 100, 100).1, 0, "everything stays inside the plot");
    }

    #[test]
    fn a_single_sample_still_shows() {
        let t = Theme::new(None, None);
        let mut cv = Canvas::new(12, 6, (10, 20), &t);
        cv.stacked(0.0, 0.0, 100.0, 100.0, &[(Rgb(200, 30, 30), &[0.8])]);
        assert!(painted(&cv, t.bg, 0, 0, 100, 100).0 > 0);
    }

    #[test]
    fn stacked_ignores_degenerate_input() {
        let t = Theme::new(None, None);
        let mut cv = Canvas::new(4, 2, (10, 20), &t);
        let a = Rgb(1, 2, 3);
        cv.stacked(0.0, 0.0, 0.0, 10.0, &[(a, &[1.0])]);
        cv.stacked(-50.0, -50.0, 500.0, 500.0, &[(a, &[f32::NAN, 1e9, f32::INFINITY, -4.0])]);
        cv.stacked(0.0, 0.0, 10.0, 10.0, &[]);
        cv.stacked(0.0, 0.0, 10.0, 10.0, &[(a, &[])]);
        cv.stacked(0.0, 0.0, 10.0, 10.0, &[(a, &[0.5, 0.5]), (a, &[0.5])]);
        cv.stacked(f32::NAN, 0.0, 10.0, 10.0, &[(a, &[0.5])]);
    }

    #[test]
    fn graph_cells_matches_the_samples_the_graph_draws() {
        let t = Theme::new(None, None);
        let cv = Canvas::new(10, 3, (10, 20), &t);
        assert_eq!(cv.graph_cells(100.0), 21);
        assert_eq!(cv.graph_cells(0.0), 1);
    }

    /// Counts the pixels that differ from the background inside and outside a pixel box.
    fn painted(cv: &Canvas, bg: Rgb, x0: u32, y0: u32, x1: u32, y1: u32) -> (usize, usize) {
        let (mut inside, mut outside) = (0, 0);
        for y in 0..cv.pm.height() {
            for x in 0..cv.pm.width() {
                if px(cv, x, y) != bg {
                    if (x0..x1).contains(&x) && (y0..y1).contains(&y) {
                        inside += 1;
                    } else {
                        outside += 1;
                    }
                }
            }
        }
        (inside, outside)
    }

    #[test]
    fn trail_scale_uses_the_peak_but_never_less_than_the_floor() {
        assert_eq!(trail_scale(&[1.0, 4.0, 2.0], 10.0), 10.0, "idle noise stays under the floor");
        assert_eq!(trail_scale(&[1.0, 40.0, 2.0], 10.0), 40.0);
        assert_eq!(trail_scale(&[], 10.0), 10.0);
        assert_eq!(trail_scale(&[f32::NAN, f32::INFINITY, 3.0], 10.0), 10.0);
        assert!(trail_scale(&[1.0], 0.0) > 0.0, "a zero floor cannot divide by zero");
    }

    #[test]
    fn trail_stays_inside_its_row_with_space_above_and_below() {
        for (cell, dark) in [((10u32, 20u32), true), ((20, 40), true), ((10, 20), false), ((8, 14), false)] {
            let t = if dark { Theme::new(None, None) } else { Theme::new(Some(Rgb(255, 255, 255)), Some(Rgb(0x1f, 0x23, 0x28))) };
            let mut cv = Canvas::new(20, 5, cell, &t);
            let (col, row, cols) = (4u16, 2u16, 8u16);
            let vals: Vec<f32> = (0..16).map(|i| if i % 2 == 0 { 100.0 } else { 0.0 }).collect();
            cv.trail(col, row, cols, &vals, 100.0, t.cpu, t.track);
            let (x0, x1) = (u32::from(col) * cell.0, u32::from(col + cols) * cell.0);
            let (y0, y1) = (u32::from(row) * cell.1, u32::from(row + 1) * cell.1);
            let margin = (cell.1 / 10).max(1);
            let (inside, outside) = painted(&cv, t.bg, x0, y0 + margin, x1, y1 - margin);
            assert!(inside > 20, "{cell:?}: the trail draws something");
            assert_eq!(outside, 0, "{cell:?}: nothing leaves the row box or its vertical margin");
        }
    }

    #[test]
    fn an_empty_or_idle_trail_still_shows_a_quiet_base_line() {
        let t = Theme::new(None, None);
        let mut cv = Canvas::new(20, 3, (10, 20), &t);
        cv.trail(2, 1, 8, &[], 10.0, t.cpu, t.track);
        let (inside, outside) = painted(&cv, t.bg, 20, 20, 100, 40);
        assert!(inside >= 40 && outside == 0, "{inside} {outside}");
        let mut cv = Canvas::new(20, 3, (10, 20), &t);
        cv.trail(2, 1, 8, &[0.0; 16], 10.0, t.cpu, t.track);
        let under = |cv: &Canvas| (20..100).filter(|x| (20..40).any(|y| px(cv, *x, y) == t.track)).count();
        assert!(under(&cv) > 60, "base line in the track colour");
    }

    #[test]
    fn a_taller_peak_draws_higher_and_the_newest_sample_is_at_the_right() {
        let t = Theme::new(None, None);
        let top_of = |vals: &[f32]| {
            let mut cv = Canvas::new(20, 3, (10, 20), &t);
            cv.trail(2, 1, 8, vals, 100.0, t.cpu, t.track);
            (0..100).filter(|x| *x >= 20).find_map(|x| (20..40).find(|y| px(&cv, x, *y) == t.cpu).map(|y| (x, y)))
        };
        let low = top_of(&[20.0; 16]).expect("drawn");
        let high = top_of(&[90.0; 16]).expect("drawn");
        assert!(high.1 < low.1, "{high:?} vs {low:?}");
        let mut cv = Canvas::new(20, 3, (10, 20), &t);
        let mut rising = vec![0.0; 15];
        rising.push(100.0);
        cv.trail(2, 1, 8, &rising, 100.0, t.cpu, t.track);
        let right = (80..100).any(|x| (20..30).any(|y| px(&cv, x, y) == t.cpu));
        let left = (20..60).any(|x| (20..30).any(|y| px(&cv, x, y) == t.cpu));
        assert!(right && !left, "a late spike stays on the right");
    }

    #[test]
    fn trail_handles_degenerate_input() {
        let t = Theme::new(None, None);
        let mut cv = Canvas::new(10, 3, (10, 20), &t);
        cv.trail(0, 0, 0, &[1.0], 10.0, t.cpu, t.track);
        cv.trail(0, 9, 8, &[1.0], 10.0, t.cpu, t.track);
        cv.trail(0, 0, 8, &[f32::NAN, -1.0, 1e30], 0.0, t.cpu, t.track);
        cv.trail(0, 0, 8, &[1.0], f32::NAN, t.cpu, t.track);
    }
}
