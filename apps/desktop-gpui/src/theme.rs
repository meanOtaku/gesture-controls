//! The NERV theme of `apps/desktop/src/nerv-theme.css`, the app's default look, as colours and fonts GPUI can use.
//!
//! GPUI has no letter spacing and cannot squeeze text sideways, so both are baked into derived copies of the bundled
//! fonts (`assets/fonts`, made by `tools/derive.py`): "NERV Title" is the Mincho squeezed to 66 % like the CSS's
//! `--squeeze: 0.66`, "NERV Readout" the bold monospace squeezed to 72 %, and the others carry the CSS's tracking.

use std::borrow::Cow;

use gpui::{App, Hsla, Rgba};

/// The CSS's `--eva-*` tokens, with the app tokens they re-point.
pub struct Theme {
    pub bg: Rgba,
    pub surface: Rgba,
    pub surface_2: Rgba,
    pub orange: Rgba,
    pub green: Rgba,
    pub red: Rgba,
    pub cyan: Rgba,
    pub purple: Rgba,
    pub amber: Rgba,
    pub text: Rgba,
    pub text_2: Rgba,
    pub muted: Rgba,
    /// `--eva-border`: the green-grey frame of inputs and switches.
    pub border: Rgba,
    /// `--eva-frame`: the dim orange line of panels, so the bright orange is left for brackets and plates.
    pub frame: Rgba,
    /// `--wash`: a faint green, for hover.
    pub wash: Rgba,
    /// `rgba(255,153,0,.16)`: a hovered menu entry.
    pub orange_wash: Rgba,
    /// `#0a1a0a`: a lit gesture card.
    pub lit: Rgba,
    /// `#1a2a1a`: an unlit meter cell.
    pub cell_off: Rgba,
}

pub const NERV: Theme = Theme {
    bg: rgb_const(0x000000),
    surface: rgb_const(0x0a0a0a),
    surface_2: rgb_const(0x050505),
    orange: rgb_const(0xff9900),
    green: rgb_const(0x50ff50),
    red: rgb_const(0xff3030),
    cyan: rgb_const(0x20f0ff),
    purple: rgb_const(0x6b3299),
    amber: rgb_const(0xffcc00),
    text: rgb_const(0xe8e8e0),
    text_2: rgba_const(0xe8e8e0e6),
    muted: rgb_const(0x9a9a94),
    border: rgb_const(0x365236),
    frame: rgb_const(0x6b4100),
    wash: rgba_const(0x50ff501a),
    orange_wash: rgba_const(0xff990029),
    lit: rgb_const(0x0a1a0a),
    cell_off: rgb_const(0x1a2a1a),
};

/// The font families. Each name is the family inside the bundled file.
pub mod font {
    /// Page titles: heavy Mincho, squeezed.
    pub const TITLE: &str = "NERV Title";
    /// Japanese words and the WARNING plate: heavy Mincho, spaced.
    pub const MINCHO: &str = "NERV Mincho";
    /// Headings, card titles, the menu (`--font-tall`, League Gothic, `letter-spacing: .05em`).
    pub const TALL: &str = "NERV Tall";
    /// The top bar's name and page plate (League Gothic, `.1em`).
    pub const TALL_WIDE: &str = "NERV Tall Wide";
    /// Buttons (`--font-display`, Oswald 700, `.12em`).
    pub const LABEL: &str = "NERV Label";
    /// Small labels and field names (Oswald 600, `.06em`).
    pub const LABEL_LIGHT: &str = "NERV Label Light";
    /// Plates, eyebrows, group labels, the bottom bar (JetBrains Mono 700, `.2em`).
    pub const MONO_WIDE: &str = "NERV Mono Wide";
    /// Data values (JetBrains Mono 700).
    pub const MONO_BOLD: &str = "NERV Mono Bold";
    /// Code and logs (JetBrains Mono 400).
    pub const MONO: &str = "NERV Mono";
    /// Big readouts (JetBrains Mono 700, squeezed to 72 %).
    pub const READOUT: &str = "NERV Readout";
    /// Paragraphs stay in the normal sans-serif.
    pub const SANS: &str = "Helvetica Neue";
}

/// Registers the bundled fonts. Without them GPUI falls back to the system font, which still works.
pub fn load_fonts(cx: &mut App) {
    let fonts: Vec<Cow<'static, [u8]>> = vec![
        Cow::Borrowed(include_bytes!("../assets/fonts/NERVTitle.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/NERVMincho.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/NERVTall.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/NERVTallWide.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/NERVLabel.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/NERVLabelLight.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/NERVMonoWide.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/NERVMonoBold.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/NERVMono.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/NERVReadout.ttf")),
    ];
    if let Err(error) = cx.text_system().add_fonts(fonts) {
        tracing::warn!(%error, "the NERV fonts could not be loaded; using the system font");
    }
    let nerv: Vec<String> = cx
        .text_system()
        .all_font_names()
        .into_iter()
        .filter(|n| n.starts_with("NERV"))
        .collect();
    tracing::info!(?nerv, "fonts loaded");
}

/// `rgb` as a constant (GPUI's is not `const`).
pub const fn rgb_const(hex: u32) -> Rgba {
    rgba_const((hex << 8) | 0xff)
}

pub const fn rgba_const(hex: u32) -> Rgba {
    Rgba {
        r: ((hex >> 24) & 0xff) as f32 / 255.0,
        g: ((hex >> 16) & 0xff) as f32 / 255.0,
        b: ((hex >> 8) & 0xff) as f32 / 255.0,
        a: (hex & 0xff) as f32 / 255.0,
    }
}

/// A colour at another opacity.
pub fn alpha(colour: Rgba, a: f32) -> Hsla {
    let mut hsla: Hsla = colour.into();
    hsla.a = a;
    hsla
}

/// The four states a device or reading can be in, each with a symbol so colour is never the only signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Active,
    Offline,
    Unknown,
    Caution,
}

impl Tone {
    pub fn symbol(self) -> &'static str {
        match self {
            Tone::Active => "●",
            Tone::Offline => "○",
            Tone::Unknown => "?",
            Tone::Caution => "▲",
        }
    }

    pub fn colour(self) -> Rgba {
        match self {
            Tone::Active => NERV.green,
            Tone::Offline => NERV.muted,
            Tone::Unknown => rgb_const(0xb48cff),
            Tone::Caution => NERV.amber,
        }
    }

    /// `● ACTIVE` and so on, the telemetry panel's tags.
    pub fn tag(self) -> &'static str {
        match self {
            Tone::Active => "● ACTIVE",
            Tone::Offline => "○ OFFLINE",
            Tone::Unknown => "? UNKNOWN",
            Tone::Caution => "▲ CAUTION",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{rgb, rgba};

    #[test]
    fn constant_colours_match_gpuis_own() {
        assert_eq!(NERV.orange, rgb(0xff9900));
        assert_eq!(NERV.wash, rgba(0x50ff501a));
    }
}
