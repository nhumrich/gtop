//! Number formatting for the UI. Widths stay small and stable so right-aligned columns do not jitter.

const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
const SHORT: [&str; 6] = ["B", "K", "M", "G", "T", "P"];

/// Pick the unit so the shown number stays below 1000.
fn scale(value: f64) -> (f64, usize) {
    let mut v = value.max(0.0);
    let mut unit = 0;
    while v >= 999.5 && unit < UNITS.len() - 1 {
        v /= 1024.0;
        unit += 1;
    }
    (v, unit)
}

/// Three significant digits: 1.23, 12.3, 123.
fn sig3(v: f64, unit: usize) -> String {
    if unit == 0 {
        format!("{v:.0}")
    } else if v < 9.995 {
        format!("{v:.2}")
    } else if v < 99.95 {
        format!("{v:.1}")
    } else {
        format!("{v:.0}")
    }
}

/// "12.3 GiB".
pub fn bytes(n: u64) -> String {
    let (v, unit) = scale(n as f64);
    format!("{} {}", sig3(v, unit), UNITS[unit])
}

/// "12.3 MiB/s".
pub fn rate(bytes_per_sec: f64) -> String {
    let (v, unit) = scale(bytes_per_sec);
    format!("{} {}/s", sig3(v, unit), UNITS[unit])
}

/// A rounded axis scale such as "2 MiB/s".
pub fn rate_label(bytes_per_sec: f64) -> String {
    let (v, unit) = scale(bytes_per_sec);
    if (v - v.round()).abs() < 0.005 {
        format!("{v:.0} {}/s", UNITS[unit])
    } else {
        rate(bytes_per_sec)
    }
}

/// The smallest 1-2-5 step at or above `value`, never below 10 KiB/s.
pub fn nice_scale(value: f64) -> f64 {
    let mut unit = 1024.0_f64;
    let value = value.max(10.0 * 1024.0);
    while value > unit * 1000.0 {
        unit *= 1024.0;
    }
    let m = value / unit;
    let step = [1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0, 500.0, 1000.0]
        .into_iter()
        .find(|s| *s >= m)
        .unwrap_or(1000.0);
    step * unit
}

/// At most four columns: "512M", "1.5G".
pub fn bytes_short(n: u64) -> String {
    let (v, unit) = scale(n as f64);
    let number = if unit == 0 || v >= 9.95 {
        format!("{v:.0}")
    } else {
        format!("{v:.1}")
    };
    format!("{number}{}", SHORT[unit])
}

/// "3d 4h", "4h 12m", "12m 05s", "5s".
pub fn uptime(secs: u64) -> String {
    let (d, h, m, s) = (secs / 86_400, secs / 3600 % 24, secs / 60 % 60, secs % 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m:02}m")
    } else if m > 0 {
        format!("{m}m {s:02}s")
    } else {
        format!("{s}s")
    }
}

/// Whole percent, clamped: "37%".
pub fn percent(p: f32) -> String {
    format!("{:.0}%", p.clamp(0.0, 100.0))
}

/// Interval as "250ms" or "1.5s".
pub fn interval(ms: u32) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else if ms.is_multiple_of(1000) {
        format!("{}s", ms / 1000)
    } else {
        format!("{:.1}s", f64::from(ms) / 1000.0)
    }
}

/// Pads on the left to `width` columns. Never cuts.
pub fn pad_left(text: &str, width: usize) -> String {
    let w = tgk::TextLayer::width_of(text) as usize;
    format!("{}{text}", " ".repeat(width.saturating_sub(w)))
}

/// Removes control characters (process names are untrusted) and collapses them to nothing.
pub fn clean(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

/// Splits text over at most `rows` lines of `width` columns. Cuts mid-word, because commands are long paths.
/// When text is left over, the last line ends with an ellipsis.
pub fn wrap(text: &str, width: u16, rows: u16) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    if width == 0 || rows == 0 {
        return lines;
    }
    let width = usize::from(width);
    let cw = |c: char| tgk::TextLayer::width_of(c.encode_utf8(&mut [0u8; 4])) as usize;
    let text = clean(text);
    let mut chars = text.chars().peekable();
    while lines.len() < usize::from(rows) && chars.peek().is_some() {
        let last = lines.len() + 1 == usize::from(rows);
        let mut line = String::new();
        let mut used = 0;
        while let Some(&c) = chars.peek() {
            if used + cw(c) > width {
                break;
            }
            used += cw(c);
            line.push(c);
            chars.next();
        }
        if last && chars.peek().is_some() {
            while used + 1 > width && line.pop().is_some() {
                used = tgk::TextLayer::width_of(&line) as usize;
            }
            line.push('\u{2026}');
        }
        if line.is_empty() {
            break;
        }
        lines.push(line);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_have_three_significant_digits() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(999), "999 B");
        assert_eq!(bytes(1024), "1.00 KiB");
        assert_eq!(bytes(1536), "1.50 KiB");
        assert_eq!(bytes(15 * 1024 * 1024 * 1024), "15.0 GiB");
        assert_eq!(bytes(128 * 1024 * 1024 * 1024), "128 GiB");
    }

    #[test]
    fn units_roll_over_before_four_digits() {
        assert_eq!(bytes(1000), "0.98 KiB");
        assert_eq!(bytes(1023 * 1024), "1.00 MiB");
    }

    #[test]
    fn rates_end_in_per_second() {
        assert_eq!(rate(0.0), "0 B/s");
        assert_eq!(rate(1_500_000.0), "1.43 MiB/s");
        assert_eq!(rate(-5.0), "0 B/s");
    }

    #[test]
    fn short_bytes_never_exceed_four_columns() {
        for n in [0u64, 1, 999, 1000, 1023, 1024, 10_000, 1 << 20, 5 << 30, 1 << 40, 1 << 50] {
            assert!(bytes_short(n).len() <= 4, "{n} -> {}", bytes_short(n));
        }
        assert_eq!(bytes_short(512 << 20), "512M");
        assert_eq!(bytes_short(1536 << 20), "1.5G");
    }

    #[test]
    fn uptime_picks_two_units() {
        assert_eq!(uptime(5), "5s");
        assert_eq!(uptime(65), "1m 05s");
        assert_eq!(uptime(3 * 3600 + 120), "3h 02m");
        assert_eq!(uptime(3 * 86_400 + 4 * 3600), "3d 4h");
    }

    #[test]
    fn scales_round_up_to_one_two_five() {
        assert_eq!(nice_scale(0.0), 10.0 * 1024.0);
        assert_eq!(nice_scale(3.0 * 1024.0 * 1024.0), 5.0 * 1024.0 * 1024.0);
        assert_eq!(rate_label(nice_scale(1.1 * 1024.0 * 1024.0)), "2 MiB/s");
        assert_eq!(rate_label(nice_scale(80.0 * 1024.0)), "100 KiB/s");
    }

    #[test]
    fn percent_clamps() {
        assert_eq!(percent(-3.0), "0%");
        assert_eq!(percent(37.4), "37%");
        assert_eq!(percent(250.0), "100%");
    }

    #[test]
    fn interval_reads_well() {
        assert_eq!(interval(250), "250ms");
        assert_eq!(interval(1000), "1s");
        assert_eq!(interval(1500), "1.5s");
    }

    #[test]
    fn clean_strips_controls() {
        assert_eq!(clean("a\x1b[31mb\n\tc"), "a[31mbc");
    }

    #[test]
    fn pad_left_counts_columns() {
        assert_eq!(pad_left("ab", 4), "  ab");
        assert_eq!(pad_left("abcdef", 4), "abcdef");
    }

    #[test]
    fn wrap_fills_lines_then_ends_with_ellipsis() {
        assert_eq!(wrap("abcdefgh", 3, 3), ["abc", "def", "gh"]);
        assert_eq!(wrap("abcdefghij", 3, 2), ["abc", "de\u{2026}"]);
        assert_eq!(wrap("abc", 10, 3), ["abc"]);
        assert!(wrap("abc", 0, 3).is_empty());
        assert!(wrap("abc", 3, 0).is_empty());
        assert!(wrap("", 3, 3).is_empty());
    }

    #[test]
    fn wrap_respects_wide_characters_and_control_characters() {
        for line in wrap("\u{65e5}\u{672c}\u{8a9e}\u{65e5}\u{672c}\u{8a9e}x\x1b[0m", 5, 3) {
            assert!(tgk::TextLayer::width_of(&line) <= 5, "{line}");
            assert!(!line.contains('\x1b'));
        }
        assert_eq!(wrap("\u{65e5}\u{672c}", 1, 2).len(), 0);
    }
}
