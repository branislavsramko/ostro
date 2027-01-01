use crate::card::mix;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F as Color;

pub const fn rgb(hex: u32) -> Color {
    Color {
        r: ((hex >> 16) & 255) as f32 / 255.0,
        g: ((hex >> 8) & 255) as f32 / 255.0,
        b: (hex & 255) as f32 / 255.0,
        a: 1.0,
    }
}

pub const fn fade(c: Color, a: f32) -> Color {
    Color { a: c.a * a, ..c }
}

pub const WHITE: Color = rgb(0xffffff);

/// Jediné zaoblenia v celej appke: tlačidlo a riadok, dlaždica a ponuka, okno a veľká plocha.
/// Výnimky: kapsuly majú polovicu výšky, vnorené tvary sú sústredné a obrys notchu a docku má vlastné.
pub const ROUND_S: f32 = 8.0;
pub const ROUND_M: f32 = 12.0;
pub const ROUND_L: f32 = 16.0;

#[derive(Clone, Copy, PartialEq)]
pub enum Progress {
    Wave,
    Hearts,
    Beads,
    Line,
}

#[derive(Clone, Copy)]
pub struct Theme {
    /// Kľúč v súbore nastavení, nemeniť.
    pub id: &'static str,
    pub name: &'static str,
    pub bg: Color,
    pub accent: Color,
    pub progress: Progress,
    /// Kresliť na kartu farebné pozadie z obalu.
    pub cover: bool,
    /// Farba prvkov podľa obalu.
    pub art: bool,
    pub glass: bool,
    pub text: Color,
    /// Farba a hrúbka vlastného okraja. `None` = vstavaná téma s jemnou hranou.
    pub edge: Option<(Color, f32)>,
    /// Násobok zaoblenia rohov.
    pub round: f32,
    /// Nepriehľadnosť pozadia.
    pub alpha: f32,
}

impl Theme {
    /// Svetlá podoba témy: takmer biela s nádychom jej farby. Čím je téma farebnejšia, tým silnejším.
    pub fn light(self) -> Theme {
        let ink = rgb(0x17151f);
        // Akcent tem je pastelový, na svetlom treba tmavší. Farby z obalu by na svetlom neboli čitateľné.
        let accent = mix(self.accent, ink, 0.35);
        let bg = mix(rgb(0xf6f5f9), self.accent, 0.35 * to_hsv(self.bg)[1]);
        let edge = Some((fade(ink, 0.14), 1.0));
        Theme { bg, accent, text: ink, edge, cover: false, art: false, ..self }
    }
}

const fn t(id: &'static str, name: &'static str, bg: u32, accent: u32, progress: Progress) -> Theme {
    Theme {
        id,
        name,
        bg: rgb(bg),
        accent: rgb(accent),
        progress,
        cover: false,
        art: false,
        glass: false,
        text: WHITE,
        edge: None,
        round: 1.0,
        alpha: 1.0,
    }
}

pub const THEMES: [Theme; 8] = [
    Theme { cover: true, art: true, ..t("black", "Čierna", 0x0a0a0a, 0xa9c48f, Progress::Wave) },
    t("graphite", "Grafit", 0x25272b, 0x9db4cf, Progress::Wave),
    Theme { glass: true, art: true, ..t("glass", "Sklo", 0x101214, 0xd9e4ee, Progress::Wave) },
    t("rose", "Ruža", 0x3a1629, 0xe58aa8, Progress::Hearts),
    t("mint", "Mäta", 0x10302a, 0x86d3b4, Progress::Beads),
    t("lavender", "Levanduľa", 0x272142, 0xb3a1ec, Progress::Beads),
    t("sand", "Piesok", 0x37291a, 0xe3bd86, Progress::Line),
    t("sky", "Obloha", 0x14293f, 0x8cc0ee, Progress::Line),
];

pub fn index_of(id: &str) -> Option<usize> {
    THEMES.iter().position(|t| t.id == id)
}

/// Odtieň, sýtosť a jas, všetko 0..1. Takto sa farba aj ukladá, aby sivá a čierna nezabudli odtieň.
pub type Hsv = [f32; 3];

pub fn from_hsv([h, s, v]: Hsv) -> Color {
    let part = |n: f32| {
        let k = (n + h * 6.0).rem_euclid(6.0);
        // O chlp tmavšia, aby sa biela od používateľa v `tone` nepomýlila s bielou z návrhu.
        v * (1.0 - s * k.min(4.0 - k).clamp(0.0, 1.0)) * 0.9999
    };
    Color { r: part(5.0), g: part(3.0), b: part(1.0), a: 1.0 }
}

pub fn to_hsv(c: Color) -> Hsv {
    let hi = c.r.max(c.g).max(c.b);
    let d = hi - c.r.min(c.g).min(c.b);
    let h = match () {
        _ if d <= 0.0 => 0.0,
        _ if hi == c.r => (c.g - c.b) / d,
        _ if hi == c.g => (c.b - c.r) / d + 2.0,
        _ => (c.r - c.g) / d + 4.0,
    };
    [h.rem_euclid(6.0) / 6.0, if hi > 0.0 { d / hi } else { 0.0 }, hi]
}

/// Neutrálne farby, ktorými je napísaný celý ostrov: text, svetlé tlačidlá a tmavé plochy.
const NEUTRAL: [u32; 11] =
    [0xffffff, 0xf2f1ed, 0x111111, 0x1a1a1a, 0x0a0a0a, 0x1d1d1f, 0x2a2a2d, 0x343437, 0x5a5a5e, 0x29292c, 0x4a4a4e];

/// Neutrálnu farbu posunie na prechod medzi vlastným pozadím a textom, ostatné nechá.
pub fn tone(c: Color, bg: Color, text: Color) -> Color {
    let hit = NEUTRAL.iter().map(|n| rgb(*n)).any(|n| (n.r, n.g, n.b) == (c.r, c.g, c.b));
    if hit { Color { a: c.a, ..mix(bg, text, ((c.g - 0.04) / 0.96).clamp(0.0, 1.0)) } } else { c }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_there_and_back() {
        for hex in [0x000000, 0xffffff, 0xff0000, 0x00ff00, 0x0000ff, 0x3a1629, 0x86d3b4, 0xe3bd86, 0x808080] {
            let (a, b) = (rgb(hex), from_hsv(to_hsv(rgb(hex))));
            let far = (a.r - b.r).abs().max((a.g - b.g).abs()).max((a.b - b.b).abs());
            assert!(far < 0.002, "{hex:06x}: {b:?}");
        }
    }

    #[test]
    fn only_design_colors_follow_the_look() {
        let (bg, text) = (from_hsv([0.0, 0.0, 1.0]), from_hsv([0.6, 0.5, 0.1]));
        let half = tone(fade(WHITE, 0.5), bg, text);
        assert!((half.b - text.b).abs() < 0.001 && half.a == 0.5);
        assert!(tone(rgb(0x1d1d1f), bg, text).g > 0.9, "tmavá dlaždica je na bielom pozadí svetlá");
        assert_eq!(tone(bg, bg, text), bg);
        assert_eq!(tone(rgb(0xe5484d), bg, text), rgb(0xe5484d));
    }
}
