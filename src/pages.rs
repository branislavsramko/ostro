//! Stránky karty: história schránky a polica.
use crate::card::{Action, Ui, W, mix};
use crate::clips::{Clip, Data, Kind, count, name, now};
use crate::day::Day;
use crate::files::{Seen, Thumbs, ext};
use crate::gfx::*;
use crate::icons;
use crate::lang::tr;
use crate::panels::Panel;
use crate::theme::*;
use crate::{agents, web, widgets};
use std::path::{Path, PathBuf};

pub const CLIPS_H: f32 = 295.0;
pub const SHELF_H: f32 = 235.0;
const X: f32 = 24.0;
const CLIP: (f32, f32, f32) = (169.0, 184.0, 191.0); // šírka, krok, výška
const ITEM: f32 = 114.0;

pub struct Desk<'a> {
    pub clips: &'a [Clip],
    pub filter: usize,
    /// Hľadaný text v histórii, kým nie je prázdny, filtre sa neberú.
    pub query: &'a str,
    pub shelf: &'a [PathBuf],
    pub thumbs: &'a Thumbs,
    pub scroll: f32,
    pub scroll_max: f32,
    /// Položka, ktorá sa práve skopírovala.
    pub copied: Option<u64>,
    /// Nad ostrovom sú ťahané súbory.
    pub dropping: bool,
    pub panel: Panel<'a>,
    pub day: Day<'a>,
    pub widgets: widgets::Page<'a>,
    pub web: web::Page<'a>,
    pub agents: agents::Page<'a>,
    /// Farba témy.
    pub accent: Color,
    /// Koľko sekúnd nahráva OBS.
    pub recording: Option<f32>,
}

type Filter = (&'static str, fn(&Clip) -> bool);
const FILTERS: [Filter; 6] = [
    ("Všetko", |_| true),
    ("Text", |c| c.kind == Kind::Text),
    ("Odkazy", |c| c.kind == Kind::Link),
    ("Obrázky", |c| c.kind == Kind::Image),
    ("Súbory", |c| c.kind == Kind::Files),
    ("Pripnuté", |c| c.pinned),
];

/// Čo je vidno: nájdené hľadaním, inak podľa filtra.
/// shortcut: texty sa prevádzajú na malé písmená pri každom kreslení; pri veľkej histórii si ich odložiť.
pub fn shown<'a>(clips: &'a [Clip], filter: usize, query: &str) -> Vec<&'a Clip> {
    let q = query.to_lowercase();
    let fits = |c: &Clip| if q.is_empty() { FILTERS[filter].1(c) } else { c.hay().contains(&q) };
    clips.iter().filter(|c| fits(c)).collect()
}

pub fn clips_scroll(clips: &[Clip], filter: usize, query: &str) -> f32 {
    let n = shown(clips, filter, query).len() as f32;
    (n * CLIP.1 - (CLIP.1 - CLIP.0) - (W - 2.0 * X)).max(0.0)
}

pub fn shelf_scroll(n: usize) -> f32 {
    (n as f32 * ITEM - (W - 2.0 * X)).max(0.0)
}

/// O koľko posunie šípka: celé viditeľné položky.
pub fn page_step(shelf: bool) -> f32 {
    if shelf { 4.0 * ITEM } else { 3.0 * CLIP.1 }
}

pub fn ago(at: u64, now: u64) -> String {
    let min = now.saturating_sub(at) / 60_000;
    match min {
        0 => tr("teraz").into(),
        1..60 => format!("{min} min"),
        60..1440 => format!("{} h", min / 60),
        _ => format!("{} d", min / 1440),
    }
}

pub fn pill(p: &Painter, ui: &mut Ui, x: f32, text: &str, on: bool, a: Action) -> f32 {
    pill_pad(p, ui, x, text, 24.0, on, a)
}

#[allow(clippy::too_many_arguments)]
fn pill_pad(p: &Painter, ui: &mut Ui, x: f32, text: &str, pad: f32, on: bool, a: Action) -> f32 {
    let w = p.width(text, Font::Semibold, 14.0) + pad;
    let r = rect(x, 41.0, w, 31.0);
    let hot = ui.hot(r, a);
    p.fill(r, 15.5, if on { rgb(0xf2f1ed) } else { fade(WHITE, if hot { 0.18 } else { 0.1 }) });
    p.text(text, r, Font::Semibold, 14.0, Align::Center, if on { rgb(0x111111) } else { fade(WHITE, 0.82) });
    x + w + 6.0
}

pub fn small(p: &Painter, ui: &mut Ui, icon: &'static str, x: f32, y: f32, a: Action) {
    let r = rect(x - 12.0, y - 12.0, 24.0, 24.0);
    let hot = ui.hot(r, a);
    p.fill(r, 12.0, if hot { rgb(0x5a5a5e) } else { rgb(0x343437) });
    p.icon(icon, x, y, 13.0, 2.4, WHITE);
}

pub fn arrows(p: &Painter, ui: &mut Ui, d: &Desk, y: f32) {
    let ends =
        [(d.scroll > 1.0, icons::LEFT, 28.0, false), (d.scroll < d.scroll_max - 1.0, icons::RIGHT, W - 28.0, true)];
    for (show, icon, x, right) in ends {
        if show {
            let r = rect(x - 19.0, y - 19.0, 38.0, 38.0);
            let hot = ui.hot(r, Action::Scroll(right));
            p.fill(r, 19.0, if hot { rgb(0x4a4a4e) } else { rgb(0x29292c) });
            p.stroke(r, 19.0, 1.0, fade(WHITE, 0.14));
            p.icon(icon, x, y, 17.0, 2.4, WHITE);
        }
    }
}

pub fn clips(p: &Painter, ui: &mut Ui, d: &Desk) {
    let typing = d.panel.typing;
    if typing || !d.query.is_empty() {
        let r = rect(X, 41.0, W - 2.0 * X, 31.0);
        let hint = tr("Hľadať v schránke");
        crate::panels::field(p, ui, r, icons::SEARCH, hint, d.query, typing, 0.0, Action::ClipSearch);
    } else {
        // Vpravo sú dve okrúhle tlačidlá, pri dlhších slovách sa filtre zúžia.
        let text: f32 = FILTERS.iter().map(|f| p.width(tr(f.0), Font::Semibold, 14.0)).sum();
        let pad = ((W - 2.0 * X - 74.0 - 6.0 * 6.0 - text) / 6.0).clamp(8.0, 24.0);
        let mut x = X;
        for (i, f) in FILTERS.iter().enumerate() {
            x = pill_pad(p, ui, x, tr(f.0), pad, i == d.filter, Action::Filter(i));
        }
        let mut round = |right: f32, icon: &'static str, a: Action| {
            let r = rect(right - 31.0, 41.0, 31.0, 31.0);
            let hot = ui.hot(r, a);
            p.fill(r, 15.5, fade(WHITE, if hot { 0.18 } else { 0.1 }));
            p.icon(icon, right - 15.5, 56.5, 15.0, 2.0, fade(WHITE, 0.82));
        };
        round(W - X, icons::SEARCH, Action::ClipSearch);
        if d.clips.iter().any(|c| !c.pinned) {
            round(W - X - 37.0, icons::TRASH, Action::ClipsClear);
        }
    }
    let shown = shown(d.clips, d.filter, d.query);
    if shown.is_empty() {
        let r = rect(X, 160.0, W - 2.0 * X, 30.0);
        p.text(tr("Nič tu nie je"), r, Font::Regular, 16.0, Align::Center, fade(WHITE, 0.55));
    }
    for (i, c) in shown.into_iter().enumerate() {
        let x = X + CLIP.1 * i as f32 - d.scroll;
        if x > -CLIP.0 && x < W {
            clip(p, ui, d, c, rect(x, 85.0, CLIP.0, CLIP.2));
        }
    }
    arrows(p, ui, d, 85.0 + CLIP.2 / 2.0);
}

fn clip(p: &Painter, ui: &mut Ui, d: &Desk, c: &Clip, r: Rect) {
    let (icon, title, accent) = match (&c.data, c.kind) {
        (_, Kind::Text) => (icons::TEXT, tr("Text"), rgb(0x86b8f5)),
        (_, Kind::Link) => (icons::LINK, tr("Odkaz"), rgb(0xbca4ff)),
        (_, Kind::Image) => (icons::IMAGE, tr("Obrázok"), rgb(0x6fd79a)),
        (Data::Files(f), _) if f.len() > 1 => (icons::PAGE, tr("Súbory"), rgb(0xf0ab52)),
        _ => (icons::PAGE, tr("Súbor"), rgb(0xf0ab52)),
    };
    let hot = ui.hot(r, Action::Clip(c.id));
    p.fill(r, ROUND_L, if hot { rgb(0x2a2a2d) } else { rgb(0x1d1d1f) });
    // Farebná hlavička: horné rohy má zaoblené, dolné rovné.
    let head = mix(p.tone(rgb(0x1d1d1f)), accent, if hot { 0.28 } else { 0.2 });
    p.fill(rect(r.left, r.top, CLIP.0, 33.0), ROUND_L, head);
    p.fill(rect(r.left, r.top + 17.0, CLIP.0, 16.0), 0.0, head);
    p.icon(icon, r.left + 20.0, r.top + 16.5, 16.0, 2.0, accent);
    let line = |x: f32, w: f32| rect(r.left + x, r.top, w, 33.0);
    p.text(title, line(34.0, 74.0), Font::Semibold, 14.0, Align::Left, accent);
    if d.copied == Some(c.id) {
        p.icon(icons::CHECK, r.right - 21.0, r.top + 16.5, 18.0, 2.6, WHITE);
    } else if hot {
        let pin = rect(r.right - 60.0, r.top + 4.0, 25.0, 25.0);
        let over = ui.hot(pin, Action::ClipPin(c.id));
        p.icon(
            icons::PIN,
            r.right - 47.5,
            r.top + 16.5,
            17.0,
            if c.pinned { 0.0 } else { 1.9 },
            fade(WHITE, if over { 1.0 } else { 0.7 }),
        );
        let del = rect(r.right - 33.0, r.top + 4.0, 25.0, 25.0);
        let over = ui.hot(del, Action::ClipRemove(c.id));
        p.icon(icons::CLOSE, r.right - 20.5, r.top + 16.5, 16.0, 2.2, fade(WHITE, if over { 1.0 } else { 0.7 }));
    } else if c.pinned {
        p.icon(icons::PIN, r.right - 20.5, r.top + 16.5, 16.0, 0.0, accent);
    } else {
        p.text(&ago(c.at, now()), line(95.0, 62.0), Font::Regular, 13.0, Align::Right, fade(WHITE, 0.75));
    }

    let body = |y: f32, h: f32| rect(r.left + 13.0, r.top + y, CLIP.0 - 26.0, h);
    match &c.data {
        Data::Text(_) => p.text(&c.preview, body(43.0, 116.0), Font::Regular, 14.0, Align::Left, fade(WHITE, 0.92)),
        Data::Image(path) => {
            if let Seen::Picture(b) = d.thumbs.get(path) {
                p.image(&b, rect(r.left, r.top + 33.0, CLIP.0, 132.0), 1.0);
            }
        }
        Data::Files(f) => {
            for (i, path) in f.iter().take(3).enumerate().rev() {
                tile(p, d, path, rect(r.left + 13.0 + 27.0 * i as f32, r.top + 44.0, 44.0, 44.0));
            }
            let many = f.len() > 1;
            if many {
                p.text(&count(f.len()), body(96.0, 22.0), Font::Semibold, 16.0, Align::Left, WHITE);
            }
            let (y, h) = if many { (119.0, 20.0) } else { (95.0, 44.0) };
            p.text(&c.preview, body(y, h), Font::Regular, 14.0, Align::Left, fade(WHITE, 0.92));
        }
    }
    p.text(&c.note, body(165.0, 22.0), Font::Regular, 13.0, Align::Left, fade(WHITE, 0.6));
}

fn color(ext: &str) -> Color {
    rgb(match ext {
        "PDF" => 0xe5484d,
        "DOC" | "DOCX" | "ODT" | "RTF" | "TXT" | "MD" => 0x4a8fe7,
        "XLS" | "XLSX" | "CSV" | "ODS" => 0x3fa66a,
        "PPT" | "PPTX" | "ODP" => 0xe07b39,
        "ZIP" | "RAR" | "7Z" | "TAR" | "GZ" => 0xc9962e,
        "EXE" | "MSI" | "BAT" | "PS1" => 0x7c8794,
        _ => 0x8a78d6,
    })
}

/// Malá dlaždica súboru na kartičke schránky.
fn tile(p: &Painter, d: &Desk, path: &Path, r: Rect) {
    p.fill(rect(r.left - 2.0, r.top - 2.0, 48.0, 48.0), 13.0, rgb(0x1d1d1f));
    let (x, y) = ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
    match d.thumbs.get(path) {
        Seen::Picture(b) => return p.rounded_image(&b, r, 11.0),
        Seen::Folder => p.fill(r, ROUND_M, rgb(0xc9962e)),
        _ => p.fill(r, ROUND_M, color(&ext(path))),
    }
    let icon = if matches!(d.thumbs.get(path), Seen::Folder) { icons::FOLDER } else { icons::PAGE };
    p.icon(icon, x, y, 24.0, 1.8, WHITE);
}

/// Dlhý názov sa skráti v strede, aby ostalo vidno príponu.
fn shorten(s: &str, max: usize) -> String {
    let c: Vec<char> = s.chars().collect();
    if c.len() <= max {
        return s.into();
    }
    let tail = max / 2;
    let head = max - tail - 1;
    c[..head].iter().chain(['…'].iter()).chain(&c[c.len() - tail..]).collect()
}

pub fn shelf(p: &Painter, ui: &mut Ui, d: &Desk) {
    p.text(tr("Polica"), rect(X + 3.0, 42.0, 80.0, 28.0), Font::Semibold, 18.0, Align::Left, WHITE);
    let r = rect(X + 9.0 + p.width(tr("Polica"), Font::Semibold, 18.0), 43.0, 160.0, 28.0);
    p.text(&format!("· {}", count(d.shelf.len())), r, Font::Regular, 15.0, Align::Left, fade(WHITE, 0.62));
    let r = rect(W - 60.0, 40.0, 34.0, 34.0);
    let hot = ui.hot(r, Action::ShelfClear);
    p.fill(r, ROUND_M, fade(WHITE, if hot { 0.18 } else { 0.0 }));
    p.icon(icons::TRASH, W - 43.0, 57.0, 21.0, 1.8, fade(WHITE, if hot { 1.0 } else { 0.7 }));
    let mut x = W - 68.0;
    if d.shelf.len() > 1 {
        x -= p.width(tr("Potiahnuť všetko"), Font::Semibold, 14.0) + 24.0;
        pill(p, ui, x, tr("Potiahnuť všetko"), true, Action::ShelfAll);
        x -= 6.0;
    }
    files_pill(p, ui, x);
    for (i, path) in d.shelf.iter().enumerate() {
        let x = X + ITEM * i as f32 - d.scroll;
        if x < -ITEM || x > W {
            continue;
        }
        let hot = ui.hot(rect(x, 80.0, ITEM - 4.0, 142.0), Action::ShelfItem(i));
        if hot {
            p.fill(rect(x, 80.0, ITEM - 4.0, 142.0), ROUND_L, fade(WHITE, 0.07));
        }
        let (cx, cy) = (x + ITEM / 2.0 - 2.0, 138.0);
        let seen = d.thumbs.get(path);
        art(p, path, &seen, cx, cy);
        let label = if matches!(seen, Seen::Missing) { tr("nenašiel sa").into() } else { shorten(&name(path), 13) };
        let r = rect(x + 2.0, 194.0, ITEM - 8.0, 22.0);
        p.text(&label, r, Font::Regular, 14.0, Align::Center, fade(WHITE, if hot { 1.0 } else { 0.8 }));
        if hot {
            small(p, ui, icons::CLOSE, x + ITEM - 18.0, 94.0, Action::ShelfRemove(i));
        }
    }
    arrows(p, ui, d, 138.0);
}

/// Tlačidlo, ktoré otvorí správcu súborov. Končí na `right`.
pub fn files_pill(p: &Painter, ui: &mut Ui, right: f32) {
    let text = tr("Súbory");
    pill(p, ui, right - p.width(text, Font::Semibold, 14.0) - 24.0, text, false, Action::Manager);
}

/// Kresba súboru podľa druhu.
fn art(p: &Painter, path: &Path, seen: &Seen, x: f32, y: f32) {
    let ext = ext(path);
    match (seen, ext.as_str()) {
        (Seen::Picture(b), _) => {
            p.fill(rect(x - 44.0, y - 36.0, 88.0, 72.0), 7.0, rgb(0xf4f3ef));
            p.rounded_image(b, rect(x - 40.0, y - 32.0, 80.0, 64.0), 4.0);
        }
        (Seen::Missing, _) => p.icon(icons::PAGE, x, y, 80.0, 0.6, fade(WHITE, 0.45)),
        (Seen::Folder, _) => p.icon(icons::FOLDER, x, y, 86.0, 0.0, rgb(0xd9a441)),
        (_, "MP4" | "MKV" | "MOV" | "AVI" | "WEBM") => {
            p.fill(rect(x - 45.0, y - 33.0, 90.0, 66.0), ROUND_S, rgb(0x34343a));
            for i in 0..7 {
                let a = x - 39.0 + 12.0 * i as f32;
                p.fill(rect(a, y - 29.0, 6.0, 5.0), 1.5, rgb(0x0f0f11));
                p.fill(rect(a, y + 24.0, 6.0, 5.0), 1.5, rgb(0x0f0f11));
            }
            p.fill(rect(x - 45.0, y - 20.0, 90.0, 40.0), 0.0, rgb(0x4d7fd6));
            p.icon(icons::PLAY, x + 1.0, y, 22.0, 0.0, WHITE);
        }
        (_, "MP3" | "FLAC" | "WAV" | "M4A" | "OGG" | "AAC" | "OPUS") => {
            for (r, c) in [(40.0, 0x2b2b30), (33.0, 0x232327), (26.0, 0x2b2b30), (15.0, 0xe5637f), (3.0, 0x141416)] {
                p.circle(x, y, r, rgb(c));
            }
        }
        _ => {
            let c = color(&ext);
            p.icon(icons::SHEET, x, y, 92.0, 0.0, mix(rgb(0xf4f3ef), c, 0.16));
            p.icon(icons::FOLD, x, y, 92.0, 0.0, mix(rgb(0xf4f3ef), c, 0.55));
            for i in 0..3 {
                p.fill(rect(x - 20.0, y - 18.0 + 9.0 * i as f32, 30.0 - 6.0 * i as f32, 3.0), 1.5, fade(c, 0.4));
            }
            if !ext.is_empty() {
                let r = rect(x - 26.0, y + 12.0, 52.0, 19.0);
                p.fill(r, 5.0, c);
                p.text(&shorten(&ext, 5), r, Font::Semibold, 12.5, Align::Center, WHITE);
            }
        }
    }
}

/// Rám, ktorý ukáže, že sa sem dajú súbory pustiť.
pub fn drop_hint(p: &Painter, h: f32, c: Color) {
    p.stroke(rect(12.0, 38.0, W - 24.0, h - 50.0), 30.0, 2.5, c);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_keep_extension() {
        assert_eq!(shorten("a.txt", 14), "a.txt");
        let s = shorten("Faktúra za október 2026.pdf", 14);
        assert!(s.chars().count() == 14 && s.starts_with("Faktúr") && s.ends_with(".pdf"), "{s}");
    }

    #[test]
    fn scroll_stops_at_the_last_item() {
        assert_eq!((shelf_scroll(4), shelf_scroll(10)), (0.0, 10.0 * ITEM - 552.0));
    }
}
