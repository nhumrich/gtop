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
    pub cpu: Rgb,
    pub mem: Rgb,
    pub gpu: Rgb,
    pub down: Rgb,
    pub up: Rgb,
    pub disk: Rgb,
    pub warn: Rgb,
    pub crit: Rgb,
    pub dark: bool,
}

impl Theme {
    pub fn new(bg: Option<Rgb>, fg: Option<Rgb>) -> Self {
        let bg = bg.unwrap_or(Rgb(0x15, 0x17, 0x1c));
        let dark = bg.luma() < 0.5;
        let fg = fg.unwrap_or(if dark { Rgb(0xd5, 0xda, 0xe3) } else { Rgb(0x2a, 0x2e, 0x37) });
        let card = bg.mix(fg, 0.055);
        // Light themes need deeper accents to stay readable on pale cards.
        let tone = |c: Rgb| if dark { c } else { c.mix(Rgb(0, 0, 0), 0.38) };
        Self {
            bg,
            fg,
            card,
            card_hi: bg.mix(fg, 0.15),
            track: card.mix(fg, 0.11),
            grid: card.mix(fg, 0.075),
            dim: fg.mix(card, 0.42),
            faint: fg.mix(card, 0.62),
            cpu: tone(Rgb(0x7a, 0xa2, 0xf7)),
            mem: tone(Rgb(0xb7, 0x94, 0xf6)),
            gpu: tone(Rgb(0x7f, 0xd8, 0x9a)),
            down: tone(Rgb(0x5f, 0xcf, 0xe0)),
            up: tone(Rgb(0xe8, 0x9b, 0xd0)),
            disk: tone(Rgb(0x6f, 0xd3, 0xb8)),
            warn: tone(Rgb(0xea, 0xa8, 0x3c)),
            crit: tone(Rgb(0xf0, 0x5f, 0x5f)),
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
