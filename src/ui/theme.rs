//! Colours. Every surface and text tone derives from the terminal's own background and foreground.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub fn mix(self, other: Rgb, t: f32) -> Rgb {
        let f = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round().clamp(0.0, 255.0) as u8;
        Rgb(f(self.0, other.0), f(self.1, other.1), f(self.2, other.2))
    }

    pub fn luma(self) -> f32 {
        (0.2126 * f32::from(self.0) + 0.7152 * f32::from(self.1) + 0.0722 * f32::from(self.2)) / 255.0
    }

    pub fn hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct Theme {
    pub bg: Rgb,
    pub fg: Rgb,
    pub card: Rgb,
    pub card_hi: Rgb,
    pub track: Rgb,
    pub grid: Rgb,
    pub dim: Rgb,
    pub faint: Rgb,
    /// Selected-row variants: `card_hi` is too close to the normal track and dim text.
    pub track_hi: Rgb,
    pub dim_hi: Rgb,
    pub cpu: Rgb,
    pub mem: Rgb,
    pub gpu: Rgb,
    pub down: Rgb,
    pub up: Rgb,
    pub disk: Rgb,
    pub warn: Rgb,
    pub crit: Rgb,
    /// One colour for each program band of the stacked CPU view. Not the warn or crit hues, which mean load.
    pub bands: [Rgb; 5],
    /// Every program below the shown ones.
    pub other: Rgb,
    /// Time before otop started, which has a total but no programs.
    pub unknown: Rgb,
    pub dark: bool,
}

impl Theme {
    pub fn new(bg: Option<Rgb>, fg: Option<Rgb>) -> Self {
        let bg = bg.unwrap_or(Rgb(0x15, 0x17, 0x1c));
        let dark = bg.luma() < 0.5;
        let fg = fg.unwrap_or(if dark { Rgb(0xd5, 0xda, 0xe3) } else { Rgb(0x2a, 0x2e, 0x37) });
        let card = bg.mix(fg, 0.055);
        // Light themes need deeper accents to stay readable on pale cards.
        let card_hi = bg.mix(fg, 0.15);
        let tone = |c: Rgb| if dark { c } else { c.mix(Rgb(0, 0, 0), 0.38) };
        let (track, dim, faint) = (card.mix(fg, 0.11), fg.mix(card, 0.42), fg.mix(card, 0.62));
        Self {
            bg,
            fg,
            card,
            card_hi,
            track,
            grid: card.mix(fg, 0.075),
            dim,
            faint,
            track_hi: card_hi.mix(fg, 0.22),
            dim_hi: fg.mix(card_hi, 0.2),
            cpu: tone(Rgb(0x7a, 0xa2, 0xf7)),
            mem: tone(Rgb(0xb7, 0x94, 0xf6)),
            gpu: tone(Rgb(0x7f, 0xd8, 0x9a)),
            down: tone(Rgb(0x5f, 0xcf, 0xe0)),
            up: tone(Rgb(0xe8, 0x9b, 0xd0)),
            disk: tone(Rgb(0x6f, 0xd3, 0xb8)),
            warn: tone(Rgb(0xea, 0xa8, 0x3c)),
            crit: tone(Rgb(0xf0, 0x5f, 0x5f)),
            bands: [
                tone(Rgb(0x6e, 0xa8, 0xfe)),
                tone(Rgb(0xee, 0x9f, 0x5a)),
                tone(Rgb(0x5f, 0xcf, 0x8a)),
                tone(Rgb(0xe0, 0x70, 0xb8)),
                tone(Rgb(0xd8, 0xd0, 0x50)),
            ],
            other: fg.mix(card, 0.5),
            unknown: card.mix(fg, 0.16),
            dark,
        }
    }

    /// Accent, turned warm only when the load is high.
    pub fn level(&self, pct: f32, accent: Rgb) -> Rgb {
        if pct >= 92.0 {
            self.crit
        } else if pct >= 80.0 {
            self.warn
        } else {
            accent
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn linear(c: u8) -> f32 {
        let v = f32::from(c) / 255.0;
        if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    }

    fn lum(c: Rgb) -> f32 {
        0.2126 * linear(c.0) + 0.7152 * linear(c.1) + 0.0722 * linear(c.2)
    }

    fn contrast(a: Rgb, b: Rgb) -> f32 {
        let (x, y) = (lum(a), lum(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    fn themes() -> [Theme; 2] {
        [Theme::new(None, None), Theme::new(Some(Rgb(0xff, 0xff, 0xff)), Some(Rgb(0x1f, 0x23, 0x28)))]
    }

    #[test]
    fn dim_text_is_readable_on_the_selected_row() {
        for t in themes() {
            assert!(contrast(t.dim_hi, t.card_hi) >= 4.5, "dark={}: {}", t.dark, contrast(t.dim_hi, t.card_hi));
        }
    }

    #[test]
    fn selected_row_track_is_as_visible_as_the_normal_track() {
        for t in themes() {
            let normal = contrast(t.track, t.card);
            let hi = contrast(t.track_hi, t.card_hi);
            assert!(hi >= normal && hi >= 1.25, "dark={}: {hi} vs {normal}", t.dark);
        }
    }

    /// CIE76 colour difference.
    fn delta_e(a: Rgb, b: Rgb) -> f32 {
        let lab = |c: Rgb| {
            let (r, g, bl) = (linear(c.0), linear(c.1), linear(c.2));
            let x = (0.4124 * r + 0.3576 * g + 0.1805 * bl) / 0.95047;
            let y = 0.2126 * r + 0.7152 * g + 0.0722 * bl;
            let z = (0.0193 * r + 0.1192 * g + 0.9505 * bl) / 1.08883;
            let f = |t: f32| if t > 216.0 / 24389.0 { t.cbrt() } else { (24389.0 / 27.0 * t + 16.0) / 116.0 };
            let (fx, fy, fz) = (f(x), f(y), f(z));
            (116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz))
        };
        let (a, b) = (lab(a), lab(b));
        ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2) + (a.2 - b.2).powi(2)).sqrt()
    }

    #[test]
    fn band_colours_stand_out_from_the_card_and_from_each_other() {
        for t in themes() {
            let all: Vec<Rgb> = t.bands.iter().copied().chain([t.other]).collect();
            for (i, c) in all.iter().enumerate() {
                assert!(contrast(*c, t.card) >= 3.0, "dark={}: colour {i} on the card: {}", t.dark, contrast(*c, t.card));
                for (j, d) in all.iter().enumerate().skip(i + 1) {
                    assert!(delta_e(*c, *d) >= 25.0, "dark={}: colours {i} and {j} differ by {}", t.dark, delta_e(*c, *d));
                }
            }
        }
    }

    #[test]
    fn the_unrecorded_band_differs_from_other_and_from_the_card() {
        for t in themes() {
            assert!(delta_e(t.unknown, t.other) >= 20.0, "dark={}", t.dark);
            assert!(contrast(t.unknown, t.card) >= 1.2, "dark={}", t.dark);
            assert!(contrast(t.other, t.unknown) >= 1.5, "dark={}", t.dark);
        }
    }

    #[test]
    fn warm_colours_only_when_hot() {
        let t = Theme::new(None, None);
        assert_eq!(t.level(79.9, t.cpu), t.cpu);
        assert_eq!(t.level(80.0, t.cpu), t.warn);
        assert_eq!(t.level(92.0, t.cpu), t.crit);
    }

    #[test]
    fn light_background_gets_darker_accents() {
        let dark = Theme::new(Some(Rgb(0, 0, 0)), Some(Rgb(255, 255, 255)));
        let light = Theme::new(Some(Rgb(255, 255, 255)), Some(Rgb(0, 0, 0)));
        assert!(dark.dark && !light.dark);
        assert!(light.cpu.luma() < dark.cpu.luma());
        assert!(light.card.luma() < 1.0 && light.card.luma() > 0.9);
    }
}
