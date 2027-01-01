//! Process tree order. Pure: it takes sorted processes and returns display rows.

use std::collections::HashMap;

use crate::sample::Process;

/// Levels of guide lines kept in a row prefix. Deeper rows lose their inner levels.
const MAX_LEVELS: usize = 6;

#[derive(Debug, Clone)]
pub struct Row<'a> {
    pub p: &'a Process,
    /// Guide lines for the NAME column, two columns per level.
    pub prefix: String,
    /// Rows below this one in the full tree, shown or not.
    pub descendants: usize,
    /// Hidden descendants are folded into this row.
    pub collapsed: bool,
    /// Kept only because a match sits below it.
    pub dim: bool,
    /// The parent row in this tree. `None` for a root.
    pub up: Option<u32>,
}

impl<'a> Row<'a> {
    pub fn flat(p: &'a Process) -> Self {
        Row { p, prefix: String::new(), descendants: 0, collapsed: false, dim: false, up: None }
    }
}

/// Orders `sorted` as a tree. Siblings keep the order of `sorted`. With `matches` set, only those
/// processes and their ancestors show, and collapsed branches stay open so no match hides.
pub fn build<'a>(
    sorted: &[&'a Process],
    matches: Option<&dyn Fn(&Process) -> bool>,
    collapsed: &HashMap<u32, u64>,
) -> Vec<Row<'a>> {
    let n = sorted.len();
    let index: HashMap<u32, usize> = sorted.iter().enumerate().map(|(i, p)| (p.pid, i)).collect();
    let parent_of = |i: usize| sorted[i].parent.and_then(|pid| index.get(&pid).copied()).filter(|&j| j != i);

    let mut keep = vec![true; n];
    let mut matched = vec![true; n];
    if let Some(is_match) = matches {
        matched = sorted.iter().map(|p| is_match(p)).collect();
        keep = matched.clone();
        for i in (0..n).filter(|&i| matched[i]) {
            let (mut cur, mut steps) = (i, 0);
            while let Some(j) = parent_of(cur) {
                if keep[j] || steps > n {
                    break;
                }
                keep[j] = true;
                cur = j;
                steps += 1;
            }
        }
    }

    let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut roots: Vec<usize> = Vec::new();
    let mut up: Vec<Option<usize>> = vec![None; n];
    for i in (0..n).filter(|&i| keep[i]) {
        match parent_of(i).filter(|&j| keep[j]) {
            Some(j) => {
                children[j].push(i);
                up[i] = Some(j);
            }
            None => roots.push(i),
        }
    }

    // Preorder with an explicit stack, so a deep tree cannot overflow the call stack. Rows still
    // unseen after the roots sit in a parent cycle; each cycle gets one root of its own.
    struct Entry {
        idx: usize,
        depth: usize,
        parent_pos: Option<usize>,
    }
    let mut order: Vec<Entry> = Vec::with_capacity(n);
    let mut seen = vec![false; n];
    let walk = |root: usize, order: &mut Vec<Entry>, seen: &mut Vec<bool>| {
        let mut stack = vec![(root, 0usize, None)];
        while let Some((idx, depth, parent_pos)) = stack.pop() {
            if std::mem::replace(&mut seen[idx], true) {
                continue;
            }
            let pos = order.len();
            order.push(Entry { idx, depth, parent_pos });
            stack.extend(children[idx].iter().rev().map(|&c| (c, depth + 1, Some(pos))));
        }
    };
    for &r in &roots {
        walk(r, &mut order, &mut seen);
    }
    for i in (0..n).filter(|&i| keep[i]) {
        if !seen[i] {
            up[i] = None;
            walk(i, &mut order, &mut seen);
        }
    }

    let mut size = vec![0usize; order.len()];
    for pos in (0..order.len()).rev() {
        if let Some(parent) = order[pos].parent_pos {
            size[parent] += size[pos] + 1;
        }
    }

    let filtering = matches.is_some();
    let mut rows: Vec<Row<'a>> = Vec::with_capacity(order.len());
    let mut lasts: Vec<bool> = Vec::new();
    let mut pos = 0;
    while pos < order.len() {
        let Entry { idx, depth, .. } = order[pos];
        let p = sorted[idx];
        let fold = !filtering && size[pos] > 0 && collapsed.get(&p.pid) == Some(&p.start);
        lasts.truncate(depth);
        let last = up[idx].is_none_or(|j| children[j].last() == Some(&idx));
        lasts.push(last);
        rows.push(Row {
            p,
            prefix: prefix(&lasts),
            descendants: size[pos],
            collapsed: fold,
            dim: !matched[idx],
            up: up[idx].map(|j| sorted[j].pid),
        });
        pos += if fold { size[pos] + 1 } else { 1 };
    }
    rows
}

/// `lasts[d]` says whether the ancestor at depth `d` is the last child. Index 0 is a root and draws nothing.
fn prefix(lasts: &[bool]) -> String {
    let Some((own, outer)) = lasts.split_last().filter(|_| lasts.len() > 1) else { return String::new() };
    let outer = &outer[1..];
    // Keep the outermost levels so each guide keeps one column from row to row. Levels past the cap
    // are not drawn, and the row's own branch sits in the last column.
    let keep = MAX_LEVELS - 1;
    let mut out = String::new();
    for last in outer.iter().take(keep) {
        out.push_str(if *last { "  " } else { "\u{2502} " });
    }
    out.push_str(if *own { "\u{2514} " } else { "\u{251c} " });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: u32, parent: Option<u32>) -> Process {
        Process { pid, parent, start: u64::from(pid), name: format!("p{pid}"), ..Process::default() }
    }

    fn pids(rows: &[Row]) -> Vec<u32> {
        rows.iter().map(|r| r.p.pid).collect()
    }

    fn run<'a>(list: &'a [Process], collapsed: &HashMap<u32, u64>) -> Vec<Row<'a>> {
        let sorted: Vec<&Process> = list.iter().collect();
        build(&sorted, None, collapsed)
    }

    #[test]
    fn children_follow_their_parent_in_sort_order() {
        let list = [p(1, None), p(5, Some(1)), p(2, Some(1)), p(9, None), p(3, Some(2))];
        let rows = run(&list, &HashMap::new());
        assert_eq!(pids(&rows), [1, 5, 2, 3, 9]);
        assert_eq!(rows[0].up, None);
        assert_eq!(rows[3].up, Some(2));
        assert_eq!(rows[0].descendants, 3);
    }

    #[test]
    fn a_parent_outside_the_list_makes_a_root() {
        let list = [p(7, Some(1)), p(8, Some(7))];
        let rows = run(&list, &HashMap::new());
        assert_eq!(pids(&rows), [7, 8]);
        assert_eq!(rows[0].up, None);
    }

    #[test]
    fn guide_lines_mark_branches_and_ends() {
        let list = [p(1, None), p(2, Some(1)), p(3, Some(2)), p(4, Some(1))];
        let rows = run(&list, &HashMap::new());
        let prefixes: Vec<&str> = rows.iter().map(|r| r.prefix.as_str()).collect();
        assert_eq!(prefixes, ["", "\u{251c} ", "\u{2502} \u{2514} ", "\u{2514} "]);
    }

    #[test]
    fn collapse_hides_descendants_and_counts_them() {
        let list = [p(1, None), p(2, Some(1)), p(3, Some(2)), p(4, Some(1)), p(5, None)];
        let rows = run(&list, &HashMap::from([(1, 1)]));
        assert_eq!(pids(&rows), [1, 5]);
        assert!(rows[0].collapsed);
        assert_eq!(rows[0].descendants, 3);
    }

    #[test]
    fn collapse_of_a_reused_pid_is_ignored() {
        let list = [p(1, None), p(2, Some(1))];
        let rows = run(&list, &HashMap::from([(1, 999)]));
        assert_eq!(pids(&rows), [1, 2]);
    }

    #[test]
    fn filter_keeps_matches_and_dimmed_ancestors_even_in_collapsed_branches() {
        let list = [p(1, None), p(2, Some(1)), p(3, Some(2)), p(4, Some(1)), p(5, None)];
        let sorted: Vec<&Process> = list.iter().collect();
        let is_match = |q: &Process| q.pid == 3;
        let rows = build(&sorted, Some(&is_match), &HashMap::from([(1, 1)]));
        assert_eq!(pids(&rows), [1, 2, 3]);
        assert_eq!(rows.iter().map(|r| r.dim).collect::<Vec<_>>(), [true, true, false]);
        assert!(rows.iter().all(|r| !r.collapsed));
    }

    #[test]
    fn parent_cycles_and_self_parents_terminate() {
        let list = [p(1, Some(2)), p(2, Some(1)), p(3, Some(3)), p(4, Some(2))];
        let rows = run(&list, &HashMap::new());
        let mut seen = pids(&rows);
        seen.sort_unstable();
        assert_eq!(seen, [1, 2, 3, 4]);
    }

    #[test]
    fn guides_stay_in_their_column_at_every_depth_including_past_the_cap() {
        // A spine 12 deep. Every spine node has a leaf sibling.
        let mut list = vec![p(1, None)];
        let mut next = 100;
        for d in 1..12u32 {
            // Alternate which child comes last, so the guide pattern differs from level to level.
            if d % 2 == 0 {
                list.push(p(next, Some(d)));
                list.push(p(d + 1, Some(d)));
            } else {
                list.push(p(d + 1, Some(d)));
                list.push(p(next, Some(d)));
            }
            next += 1;
        }
        let rows = run(&list, &HashMap::new());
        let glyphs: Vec<Vec<char>> = rows.iter().map(|r| r.prefix.chars().collect()).collect();
        let at = |i: usize, c: usize| glyphs[i].get(c * 2).copied().unwrap_or(' ');
        let keep = MAX_LEVELS - 1;
        assert!(rows.len() > 20);
        for i in 1..rows.len() {
            for c in 0..keep {
                let (above, below) = (at(i - 1, c), at(i, c));
                if below == '\u{2502}' {
                    assert!(above == '\u{2502}' || above == '\u{251c}', "row {i} col {c}: guide starts from {above:?}");
                }
                if above == '\u{2502}' || above == '\u{251c}' {
                    assert!(matches!(below, '\u{2502}' | '\u{251c}' | '\u{2514}'), "row {i} col {c}: guide breaks into {below:?}");
                }
            }
        }
        // The outer guides of the deepest rows are the outer guides of the top rows.
        let deepest = rows.iter().map(|r| r.prefix.chars().count()).max().unwrap_or(0);
        assert!(deepest <= MAX_LEVELS * 2);
    }

    #[test]
    fn very_deep_trees_keep_a_short_prefix() {
        let list: Vec<Process> = (1..=50_000u32).map(|i| p(i, (i > 1).then(|| i - 1))).collect();
        let rows = run(&list, &HashMap::new());
        assert_eq!(rows.len(), 50_000);
        assert!(rows.iter().all(|r| r.prefix.chars().count() <= MAX_LEVELS * 2));
        assert_eq!(rows[0].descendants, 49_999);
    }
}
