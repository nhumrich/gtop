//! Where each card goes. Pure geometry: it never draws.

use super::draw::Rect;
use crate::sample::Snapshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Cpu,
    Mem,
    Gpu,
    Net,
    Disk,
    Table,
}

#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub header: Option<Rect>,
    pub footer: Option<Rect>,
    pub cards: Vec<(Kind, Rect)>,
}

impl Plan {
    pub fn table(&self) -> Option<Rect> {
        self.cards.iter().find(|(k, _)| *k == Kind::Table).map(|(_, r)| *r)
    }
}

/// Columns the per-core grid uses at a content width.
pub fn core_columns(width: u16, cores: usize) -> usize {
    ((usize::from(width) + 2) / 15).clamp(1, 8).min(cores.max(1))
}

pub fn core_rows(width: u16, cores: usize) -> u16 {
    cores.div_ceil(core_columns(width, cores)) as u16
}

struct Want {
    kind: Kind,
    min: u16,
    ideal: u16,
}

/// Up to three disks get a donut with a rates row (10 rows); more disks stay on bars.
fn disk_ideal(disks: u16) -> u16 {
    if disks <= 3 { 10 } else { 3 + disks * 2 }
}

fn wants(snap: &Snapshot, width: u16) -> Vec<Want> {
    let inner = width.saturating_sub(4);
    let cores = core_rows(inner, snap.cpu.cores.len());
    let disks = u16::try_from(snap.disks.len().min(5)).unwrap_or(5);
    let mut v = vec![
        Want { kind: Kind::Cpu, min: 5, ideal: 10 + cores },
        Want { kind: Kind::Mem, min: 5, ideal: 10 },
    ];
    if !snap.gpus.is_empty() {
        let extra = u16::try_from(snap.gpus.len().min(3) - 1).unwrap_or(0);
        v.push(Want { kind: Kind::Gpu, min: 5, ideal: 9 + extra });
    }
    v.push(Want { kind: Kind::Net, min: 6, ideal: 11 });
    if !snap.disks.is_empty() {
        v.push(Want { kind: Kind::Disk, min: 5, ideal: disk_ideal(disks) });
    }
    v
}

pub fn plan(cols: u16, rows: u16, snap: &Snapshot) -> Plan {
    let mut plan = Plan::default();
    if cols == 0 || rows == 0 {
        return plan;
    }
    let framed = rows >= 8 && cols >= 20;
    let (top, bottom) = if framed { (1, rows - 1) } else { (0, rows) };
    if framed {
        plan.header = Some(Rect::new(0, 0, cols, 1));
        plan.footer = Some(Rect::new(0, rows - 1, cols, 1));
    }
    let margin = u16::from(cols >= 50);
    let body = Rect::new(margin, top, cols - margin * 2, bottom - top);
    let table_min = (body.rows * 4 / 10).max(10).min(body.rows);
    let avail = body.rows.saturating_sub(table_min);
    let wants = wants(snap, body.cols);

    let mut used = 0;
    if body.cols >= 76 {
        used = wide(&mut plan, body, avail, &wants);
    } else if avail >= 3 {
        used = stacked(&mut plan, body, avail, &wants);
    }
    let table = Rect::new(body.col, body.row + used, body.cols, body.rows - used);
    plan.cards.push((Kind::Table, table));
    plan
}

fn want(wants: &[Want], kind: Kind) -> Option<&Want> {
    wants.iter().find(|w| w.kind == kind)
}

fn wide(plan: &mut Plan, body: Rect, avail: u16, wants: &[Want]) -> u16 {
    let (cpu, mem) = (&wants[0], &wants[1]);
    let ideal1 = cpu.ideal.max(mem.ideal);
    let second_min = 6;
    let two_rows = avail >= 10 + second_min;
    let h1 = if two_rows { ideal1.min(avail - second_min) } else { ideal1.min(avail) };
    if h1 < cpu.min {
        return 0;
    }
    let cpu_w = (u32::from(body.cols) * 62 / 100) as u16;
    plan.cards.push((Kind::Cpu, Rect::new(body.col, body.row, cpu_w, h1)));
    plan.cards.push((Kind::Mem, Rect::new(body.col + cpu_w, body.row, body.cols - cpu_w, h1)));
    let mut used = h1;
    if !two_rows {
        return used;
    }

    // Each second-row card needs about 30 columns; drop the least important first.
    let mut kinds: Vec<Kind> = [Kind::Gpu, Kind::Net, Kind::Disk]
        .into_iter()
        .filter(|k| want(wants, *k).is_some())
        .collect();
    let fit = usize::from((body.cols / 30).max(1));
    while kinds.len() > fit {
        let drop = if kinds.contains(&Kind::Disk) {
            Kind::Disk
        } else if kinds.contains(&Kind::Gpu) {
            Kind::Gpu
        } else {
            Kind::Net
        };
        kinds.retain(|k| *k != drop);
    }
    let ideal2 = kinds.iter().filter_map(|k| want(wants, *k)).map(|w| w.ideal).max().unwrap_or(0);
    let h2 = ideal2.min(avail - h1);
    let weights: Vec<u32> = kinds.iter().map(|k| if *k == Kind::Net { 14 } else { 10 }).collect();
    let total: u32 = weights.iter().sum();
    let mut col = body.col;
    for (i, kind) in kinds.iter().enumerate() {
        let w = if i + 1 == kinds.len() {
            body.right() - col
        } else {
            (u32::from(body.cols) * weights[i] / total) as u16
        };
        plan.cards.push((*kind, Rect::new(col, body.row + h1, w, h2)));
        col += w;
    }
    used += h2;
    used
}

/// One column of full-width cards, in priority order, each at least its minimum.
fn stacked(plan: &mut Plan, body: Rect, avail: u16, wants: &[Want]) -> u16 {
    let mut heights: Vec<u16> = Vec::new();
    let mut left = avail;
    for w in wants {
        if left < w.min {
            break;
        }
        heights.push(w.min);
        left -= w.min;
    }
    for (h, w) in heights.iter_mut().zip(wants) {
        let more = (w.ideal - w.min).min(left);
        *h += more;
        left -= more;
    }
    let mut row = body.row;
    for (h, w) in heights.iter().zip(wants) {
        plan.cards.push((w.kind, Rect::new(body.col, row, body.cols, *h)));
        row += h;
    }
    row - body.row
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::demo;

    fn overlaps(plan: &Plan) -> Option<(Kind, Kind)> {
        for (i, (ka, a)) in plan.cards.iter().enumerate() {
            for (kb, b) in &plan.cards[i + 1..] {
                if a.intersects(*b) {
                    return Some((*ka, *kb));
                }
            }
        }
        None
    }

    #[test]
    fn every_size_stays_inside_and_never_overlaps() {
        let snap = demo::snapshot();
        for cols in 0..=200u16 {
            for rows in 0..=60u16 {
                let plan = plan(cols, rows, &snap);
                let screen = Rect::new(0, 0, cols, rows);
                for (kind, r) in &plan.cards {
                    assert!(r.right() <= screen.right() && r.bottom() <= screen.bottom(), "{cols}x{rows} {kind:?} {r:?}");
                }
                for r in plan.header.iter().chain(plan.footer.iter()) {
                    assert!(r.right() <= cols && r.bottom() <= rows);
                    assert!(plan.cards.iter().all(|(_, c)| !c.intersects(*r)), "{cols}x{rows}");
                }
                assert_eq!(overlaps(&plan), None, "{cols}x{rows}");
            }
        }
    }

    #[test]
    fn wide_screen_shows_everything() {
        let plan = plan(160, 45, &demo::snapshot());
        let kinds: Vec<Kind> = plan.cards.iter().map(|(k, _)| *k).collect();
        for k in [Kind::Cpu, Kind::Mem, Kind::Gpu, Kind::Net, Kind::Disk, Kind::Table] {
            assert!(kinds.contains(&k), "{k:?}");
        }
        let table = plan.table().expect("table");
        assert!(table.rows >= 12);
    }

    #[test]
    fn small_screens_keep_cpu_and_table() {
        let plan = plan(80, 24, &demo::snapshot());
        let kinds: Vec<Kind> = plan.cards.iter().map(|(k, _)| *k).collect();
        assert!(kinds.contains(&Kind::Cpu) && kinds.contains(&Kind::Mem) && kinds.contains(&Kind::Table));
    }

    #[test]
    fn narrow_tall_screens_stack() {
        let plan = plan(70, 50, &demo::snapshot());
        let cpu = plan.cards.iter().find(|(k, _)| *k == Kind::Cpu).expect("cpu").1;
        assert_eq!(cpu.cols, 68);
        assert!(plan.cards.len() >= 5);
    }

    #[test]
    fn stacked_cards_keep_room_for_padding() {
        let snap = demo::snapshot();
        for rows in 30..=60 {
            for (kind, r) in plan(70, rows, &snap).cards {
                assert!(r.rows >= 5, "70x{rows} {kind:?} {r:?}");
            }
        }
    }

    #[test]
    fn core_grid_fits_any_count() {
        for n in 0..70 {
            for w in 0..120u16 {
                let c = core_columns(w, n);
                assert!(c >= 1);
                assert!(usize::from(core_rows(w, n)) * c >= n);
            }
        }
    }

    #[test]
    fn up_to_three_disks_get_room_for_donuts() {
        let mut snap = demo::snapshot();
        for n in 1..=3 {
            snap.disks.truncate(n);
            let w = wants(&snap, 100);
            assert_eq!(want(&w, Kind::Disk).map(|w| w.ideal), Some(10), "{n} disks");
        }
    }
}
