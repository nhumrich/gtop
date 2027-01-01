//! One SVG per scene: the pixmap as an embedded PNG and the text on the exact cell grid.

use std::fmt::Write as _;

use super::Scene;
use super::theme::Theme;

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = u32::from(chunk[0]) << 16 | u32::from(*chunk.get(1).unwrap_or(&0)) << 8 | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Cells are 10x20 units; the image is `scene.cell` pixels per cell, so it shows at that scale.
pub fn to_svg(scene: &Scene, theme: &Theme) -> Result<String, String> {
    let png = scene.pixmap.encode_png().map_err(|e| e.to_string())?;
    let (w, h) = (u32::from(scene.cols) * 10, u32::from(scene.rows) * 20);
    let scale = scene.cell.0 / 10;
    let mut s = String::new();
    let _ = writeln!(
        s,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"{}\" height=\"{}\" viewBox=\"0 0 {w} {h}\" xml:space=\"preserve\">",
        w * scale.max(1),
        h * scale.max(1),
    );
    let _ = writeln!(s, "<rect width=\"{w}\" height=\"{h}\" fill=\"{}\"/>", theme.bg.hex());
    let _ = writeln!(s, "<image width=\"{w}\" height=\"{h}\" href=\"data:image/png;base64,{}\"/>", base64(&png));
    let _ = writeln!(s, "<g font-family=\"'DejaVu Sans Mono','JetBrains Mono',monospace\" font-size=\"16.4\">");
    for run in &scene.text {
        let _ = writeln!(
            s,
            "<text x=\"{}\" y=\"{}\" textLength=\"{}\" lengthAdjust=\"spacing\" fill=\"{}\"{}>{}</text>",
            u32::from(run.col) * 10,
            u32::from(run.row) * 20 + 15,
            u32::from(run.width()) * 10,
            run.style.fg.hex(),
            if run.style.bold { " font-weight=\"bold\"" } else { "" },
            escape(&run.text),
        );
    }
    s.push_str("</g>\n</svg>\n");
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc_vectors() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn svg_escapes_text_and_holds_the_grid() {
        let theme = Theme::new(None, None);
        let mut state = super::super::state::State::new(1000);
        state.filter = "<&>".into();
        let scene = super::super::render(&super::super::demo::snapshot(), &state, (100, 30), (20, 40), &theme);
        let svg = to_svg(&scene, &theme).expect("svg");
        assert!(svg.contains("textLength"));
        assert!(svg.contains("&lt;&amp;&gt;"));
        assert!(svg.contains("viewBox=\"0 0 1000 600\""));
        assert!(svg.contains("width=\"2000\""));
    }
}
