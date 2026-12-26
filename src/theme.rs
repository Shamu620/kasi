//! Colour themes and fonts.
use eframe::egui::{self, Color32};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub name: &'static str,
    pub dark: bool,
    pub bg: Color32,
    pub panel: Color32,
    pub line: Color32,
    pub sel: Color32,
    pub border: Color32,
    pub text: Color32,
    pub dim: Color32,
    pub accent: Color32,
    pub keyword: Color32,
    pub types: Color32,
    pub func: Color32,
    pub macros: Color32,
    pub number: Color32,
    pub string: Color32,
    pub comment: Color32,
    pub preproc: Color32,
    pub error: Color32,
    pub warn: Color32,
}
const fn c(h: u32) -> Color32 {
    Color32::from_rgb((h >> 16) as u8, (h >> 8) as u8, h as u8)
}
#[allow(clippy::too_many_arguments)]
const fn t(name: &'static str, dark: bool, u: [u32; 8], s: [u32; 8]) -> Theme {
    Theme {
        name, dark,
        bg: c(u[0]), panel: c(u[1]), line: c(u[2]), sel: c(u[3]), border: c(u[4]), text: c(u[5]), dim: c(u[6]), accent: c(u[7]),
        keyword: c(s[0]), types: c(s[1]), func: c(s[2]), macros: c(s[3]), number: c(s[4]), string: c(s[5]), comment: c(s[6]), preproc: c(s[7]),
        error: if dark { c(0xff7b72) } else { c(0xb3261e) },
        warn: if dark { c(0xe3b341) } else { c(0x8a5a00) },
    }
}
//                     bg        panel     line      select    border    text      dim       accent
//                     keyword   type      function  macro     number    string    comment   preproc
pub const THEMES: &[Theme] = &[
    t("Kasi Dark", true, [0x1f1b18, 0x26211d, 0x2a2521, 0x4d3a30, 0x3a332d, 0xeae0d5, 0xa3978b, 0xe08b66],
      [0xe9956e, 0x8fc1b5, 0xf0c987, 0xd6a5c9, 0xc9a7eb, 0xa9c181, 0x988a7d, 0xd99a9a]),
    t("Kasi Light", false, [0xfdfaf4, 0xf6eee3, 0xf6f0e5, 0xf0d9cb, 0xe3d5c3, 0x2e2925, 0x6f645b, 0xa8563a],
      [0xa04a2c, 0x1f6b63, 0x7a5200, 0x8a3b73, 0x6a48a0, 0x47691f, 0x76695e, 0x9a3f4c]),
    t("Midnight", true, [0x0f1420, 0x151b2a, 0x182033, 0x2b3a5c, 0x26304a, 0xd8e0f0, 0x8896b3, 0x7aa2ff],
      [0x82aaff, 0x7fdbca, 0xf5d67b, 0xf29ac0, 0xf7a072, 0xa8d977, 0x7f8dab, 0xc39bf5]),
    t("Graphite", true, [0x1e1e1f, 0x262627, 0x29292b, 0x3f4650, 0x3a3a3c, 0xdcdcdd, 0x9b9b9f, 0x6cb2eb],
      [0x7ab7ee, 0x6fcfb0, 0xe2d08a, 0xd7a0dd, 0xb8d7a3, 0xdba482, 0x86a57a, 0xc79ad0]),
    t("Forest", true, [0x141c18, 0x1a2420, 0x1d2924, 0x2f4a3e, 0x2b3a33, 0xdbe6dc, 0x8ea398, 0x7cc79a],
      [0x7ed0a0, 0x86c5d8, 0xe6d38a, 0xe0a58e, 0xd3b0ea, 0xc4d67c, 0x859a8e, 0xe39b9b]),
    t("Plum", true, [0x1d1724, 0x251e2e, 0x2a2234, 0x48365f, 0x3b3048, 0xe8dff0, 0xa294b0, 0xc792ea],
      [0xd09bf0, 0x89c9e8, 0xf2c879, 0xf08fb0, 0xf5a97f, 0xa9d68b, 0x9786a8, 0x7fd1c0]),
    t("Ocean", true, [0x0e1c22, 0x13252d, 0x162b34, 0x23495a, 0x21404c, 0xd5e6ea, 0x84a3ad, 0x4fc3d9],
      [0x5fcde0, 0x9ad4a0, 0xf3d08a, 0xf0a3a3, 0xe7a977, 0xb5d99c, 0x7d9aa4, 0xc2a8ee]),
    t("High Contrast", true, [0x000000, 0x0c0c0c, 0x141414, 0x1f4a7a, 0x6a6a6a, 0xffffff, 0xc4c4c4, 0xffd24a],
      [0x7cc7ff, 0x6fffc1, 0xffe27a, 0xff9ee0, 0xffb37a, 0xb8ff8a, 0xb5b5b5, 0xd9b3ff]),
    t("Daylight", false, [0xffffff, 0xf4f5f7, 0xf5f7fa, 0xcfe1fb, 0xd9dde3, 0x20242b, 0x5d6673, 0x1f5fbf],
      [0x1b4fb3, 0x0b6e75, 0x7a4d00, 0x94298a, 0xa03c00, 0x22701f, 0x667080, 0x8a2f5c]),
    t("Mint Paper", false, [0xf6fbf7, 0xe9f3ec, 0xecf5ee, 0xc9e6d4, 0xcfe0d4, 0x1f2b25, 0x55685d, 0x1d7a50],
      [0x17704a, 0x1b5f8a, 0x7a5300, 0x9a3a5a, 0x6b46a8, 0x55660f, 0x5f7267, 0xa0432a]),
];
pub fn by_name(n: &str) -> &'static Theme {
    THEMES.iter().find(|t| t.name == n).unwrap_or(&THEMES[0])
}

macro_rules! font {
    ($n:literal, $f:literal) => {
        ($n, include_bytes!(concat!("../assets/", $f, "-Regular.ttf")) as &'static [u8])
    };
}
pub const FONTS: &[(&str, &[u8])] = &[
    font!("JetBrains Mono", "JetBrainsMonoNL"),
    font!("Cascadia Code", "CascadiaCode"),
    font!("Fira Code", "FiraCode"),
    font!("IBM Plex Mono", "IBMPlexMono"),
    font!("Inconsolata", "Inconsolata"),
    font!("Roboto Mono", "RobotoMono"),
    font!("Source Code Pro", "SourceCodePro"),
    font!("Ubuntu Mono", "UbuntuMono"),
];

/// Only the chosen code font is loaded, to keep memory down.
pub fn apply_font(ctx: &egui::Context, name: &str) {
    let (n, data) = FONTS.iter().find(|f| f.0 == name).unwrap_or(&FONTS[0]);
    let mut d = egui::FontDefinitions::default();
    d.font_data.insert("code".into(), Arc::new(egui::FontData::from_static(data)));
    d.font_data.insert("ui".into(), Arc::new(egui::FontData::from_static(include_bytes!("../assets/Inter-Regular.ttf"))));
    let _ = n;
    d.families.entry(egui::FontFamily::Monospace).or_default().insert(0, "code".into());
    d.families.entry(egui::FontFamily::Proportional).or_default().insert(0, "ui".into());
    ctx.set_fonts(d);
}
pub fn apply(ctx: &egui::Context, t: &Theme) {
    let mut v = if t.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    v.panel_fill = t.panel;
    v.window_fill = t.panel;
    v.extreme_bg_color = t.bg;
    v.faint_bg_color = t.line;
    v.override_text_color = Some(t.text);
    v.window_stroke = egui::Stroke::new(1.0, t.border);
    v.selection.bg_fill = t.sel;
    v.selection.stroke = egui::Stroke::new(1.0, t.text);
    v.hyperlink_color = t.accent;
    let w = &mut v.widgets;
    w.noninteractive.bg_stroke = egui::Stroke::new(1.0, t.border);
    for (s, fill) in [(&mut w.inactive, t.line), (&mut w.hovered, t.sel), (&mut w.active, t.sel), (&mut w.open, t.sel)] {
        // Slider tracks and scroll bars use this one; it must stand out from the panel.
        s.bg_fill = t.border;
        s.weak_bg_fill = fill;
        s.bg_stroke = egui::Stroke::new(1.0, t.border);
        s.fg_stroke = egui::Stroke::new(1.0, t.text);
    }
    let v2 = v.clone();
    ctx.set_theme(if t.dark { egui::Theme::Dark } else { egui::Theme::Light });
    ctx.all_styles_mut(move |s| {
        s.visuals = v2.clone();
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(9.0, 4.0);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    fn lum(c: Color32) -> f32 {
        let f = |v: u8| {
            let v = v as f32 / 255.0;
            if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
    }
    #[test]
    fn every_colour_is_readable() {
        for t in THEMES {
            for bg in [t.bg, t.line, t.panel] {
                for (n, c) in [("text", t.text), ("dim", t.dim), ("accent", t.accent), ("kw", t.keyword), ("type", t.types), ("func", t.func),
                    ("macro", t.macros), ("num", t.number), ("str", t.string), ("comment", t.comment), ("pre", t.preproc), ("err", t.error), ("warn", t.warn)] {
                    let (a, b) = (lum(c), lum(bg));
                    let r = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                    assert!(r >= 4.5, "{} {n}: {r:.2}", t.name);
                }
            }
            let (a, b) = (lum(t.text), lum(t.sel));
            assert!((a.max(b) + 0.05) / (a.min(b) + 0.05) >= 4.5, "{} selection", t.name);
        }
    }
}
