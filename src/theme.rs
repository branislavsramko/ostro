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

#[derive(Clone, Copy, PartialEq)]
pub enum Progress {
    Wave,
    Hearts,
    Beads,
    Line,
}

pub struct Theme {
    /// Kľúč v súbore nastavení, nemeniť.
    pub id: &'static str,
    pub name: &'static str,
    pub bg: Color,
    pub accent: Color,
    pub progress: Progress,
    /// Kresliť na kartu farebné pozadie z obalu.
    pub cover: bool,
    pub glass: bool,
}

const fn t(id: &'static str, name: &'static str, bg: u32, accent: u32, progress: Progress) -> Theme {
    Theme { id, name, bg: rgb(bg), accent: rgb(accent), progress, cover: false, glass: false }
}

pub const THEMES: [Theme; 8] = [
    Theme { cover: true, ..t("black", "Čierna", 0x0a0a0a, 0xa9c48f, Progress::Wave) },
    t("graphite", "Grafit", 0x25272b, 0x9db4cf, Progress::Wave),
    Theme { glass: true, ..t("glass", "Sklo", 0x101214, 0xd9e4ee, Progress::Wave) },
    t("rose", "Ruža", 0x3a1629, 0xe58aa8, Progress::Hearts),
    t("mint", "Mäta", 0x10302a, 0x86d3b4, Progress::Beads),
    t("lavender", "Levanduľa", 0x272142, 0xb3a1ec, Progress::Beads),
    t("sand", "Piesok", 0x37291a, 0xe3bd86, Progress::Line),
    t("sky", "Obloha", 0x14293f, 0x8cc0ee, Progress::Line),
];

pub fn index_of(id: &str) -> Option<usize> {
    THEMES.iter().position(|t| t.id == id)
}
