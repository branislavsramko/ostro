//! Snímka obrazovky: zmrazený obraz všetkých monitorov, výber oblasti, kreslenie a čo s ňou ďalej.
//! Beží v pomocnom procese (`--snimka`), po zavretí nič neostane v pamäti ani nezdrží ostrov.
use crate::card::{Action, Ui};
use crate::day::button;
use crate::gfx::*;
use crate::icons::{self, Seg};
use crate::lang::{LANGS, tf, tr};
use crate::settings::Settings;
use crate::theme::*;
use crate::{clips, manager, mouse, picture, shell};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{FOLDERID_Screenshots, KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Error, HSTRING, PCWSTR, Result, w};

const CLASS: PCWSTR = w!("OstroSnimka");
const PINNED: PCWSTR = w!("OstroPripnute");
const MSG_READ: u32 = WM_APP + 1;
const T_DONE: usize = 1;
/// Sem sa dá obrázok vložiť zo schránky, sám sa neposiela nikam.
const LENS: PCWSTR = w!("https://www.google.com/?olud");

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tool {
    Pen,
    Line,
    Arrow,
    Frame,
    Marker,
    Text,
    Blur,
    Cover,
    Number,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Act {
    Tool(Tool),
    Color(usize),
    Width(usize),
    Undo,
    Copy,
    Save,
    Print,
    Pin,
    Read,
    Web,
    Close,
    /// Odpoveď na otázku pred hľadaním na webe a pozadie panela.
    Answer(bool),
    Panel,
}

/// Čo sa má urobiť hneď po výbere.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    Tools,
    Copy,
    Read,
}

fn tools() -> [(Tool, &'static str, &'static str); 9] {
    [
    (Tool::Pen, icons::PEN, tr("Pero")),
    (Tool::Line, icons::LINE, tr("Čiara")),
    (Tool::Arrow, icons::ARROW, tr("Šípka")),
    (Tool::Frame, icons::FRAME, tr("Rámik")),
    (Tool::Marker, icons::MARKER, tr("Zvýrazňovač")),
    (Tool::Text, icons::LETTER, tr("Text")),
    (Tool::Blur, icons::BLUR, tr("Rozmazať")),
    (Tool::Cover, icons::COVER, tr("Prekryť")),
    (Tool::Number, icons::NUMBER, tr("Číslovaný bod")),
    ]
}

fn actions() -> [(Act, &'static str, &'static str, &'static str); 7] {
    [
    (Act::Copy, icons::SQUARES, tr("Kopírovať"), "Ctrl+C"),
    (Act::Save, icons::DOWNLOAD, tr("Uložiť"), "Ctrl+S"),
    (Act::Print, icons::PRINT, tr("Tlačiť"), "Ctrl+P"),
    (Act::Pin, icons::PIN, tr("Pripnúť na obrazovku, dvojklik zavrie"), ""),
    (Act::Read, icons::SCAN, tr("Skopírovať text z obrázka"), ""),
    (Act::Web, icons::GLOBE, tr("Hľadať obrázok na webe"), ""),
    (Act::Close, icons::CLOSE, tr("Zrušiť"), "Esc"),
    ]
}

const COLORS: [u32; 8] = [0xe5484d, 0xf5a524, 0xffe14d, 0x46a758, 0x3e8bff, 0x8e4ec6, 0x111111, 0xfefefe];
const WIDTHS: [f32; 3] = [2.0, 4.0, 8.0];
const FONTS: [f32; 3] = [16.0, 24.0, 38.0];
const CELL: f32 = 34.0;
/// Panel s nástrojmi v jednotkách návrhu.
const PANEL: (f32, f32) = (CELL * 14.0 + 12.0, CELL * 2.0 + 12.0);

type Point = (f32, f32);

fn wide(r: &Rect) -> f32 {
    r.right - r.left
}

fn high(r: &Rect) -> f32 {
    r.bottom - r.top
}

fn inside(r: &Rect, p: Point) -> bool {
    p.0 >= r.left && p.0 < r.right && p.1 >= r.top && p.1 < r.bottom
}

/// Obdĺžnik medzi dvoma bodmi na celých pixeloch, vnútri `b`.
fn between(a: Point, c: Point, b: &Rect) -> Rect {
    let x = |v: f32| v.clamp(b.left, b.right).round();
    let y = |v: f32| v.clamp(b.top, b.bottom).round();
    Rect { left: x(a.0.min(c.0)), top: y(a.1.min(c.1)), right: x(a.0.max(c.0)), bottom: y(a.1.max(c.1)) }
}

/// Posunie výber, za okraj `b` nejde.
fn shifted(r: &Rect, dx: f32, dy: f32, b: &Rect) -> Rect {
    let x = (r.left + dx).round().clamp(b.left, b.right - wide(r));
    let y = (r.top + dy).round().clamp(b.top, b.bottom - high(r));
    rect(x, y, wide(r), high(r))
}

/// Potiahne roh alebo stranu (`h` je -1, 0 alebo 1 na každej osi) do bodu. Cez opačnú stranu sa výber preklopí.
fn pulled(r: &Rect, h: (i8, i8), to: Point, b: &Rect) -> Rect {
    let side = |h: i8, lo: f32, hi: f32, v: f32| match h {
        -1 => (v, hi),
        1 => (lo, v),
        _ => (lo, hi),
    };
    let ((l, r2), (t, bo)) = (side(h.0, r.left, r.right, to.0), side(h.1, r.top, r.bottom, to.1));
    between((l, t), (r2, bo), b)
}

const HANDLES: [(i8, i8); 8] = [(-1, -1), (0, -1), (1, -1), (1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0)];

fn handle(r: &Rect, (x, y): (i8, i8)) -> Point {
    (r.left + wide(r) * (x + 1) as f32 / 2.0, r.top + high(r) * (y + 1) as f32 / 2.0)
}

/// Kam dať panel: pod výber, inak nad, inak dovnútra. Vždy celý na monitore `m`.
fn beside(sel: &Rect, (w, h): (f32, f32), gap: f32, m: &Rect) -> Point {
    let y = [sel.bottom + gap, sel.top - gap - h].into_iter().find(|&y| y >= m.top && y + h <= m.bottom);
    let y = y.unwrap_or(sel.bottom.min(m.bottom) - gap - h);
    let x = (sel.right - w).clamp(m.left, (m.right - w).max(m.left));
    (x.round(), y.clamp(m.top, (m.bottom - h).max(m.top)).round())
}

/// Obraz celej plochy: ľavý horný roh na obrazovke, rozmery a pixely BGRA.
struct Screen {
    at: (i32, i32),
    w: u32,
    h: u32,
    px: Vec<u8>,
}

impl Screen {
    fn all(&self) -> Rect {
        rect(0.0, 0.0, self.w as f32, self.h as f32)
    }

    /// Oblasť ako priemery štvorcov so stranou `n`. Štvorce sú väčšie ako bežné písmo, z menších sa dá text uhádnuť.
    fn mosaic(&self, r: &Rect, n: usize) -> (u32, u32, Vec<u8>) {
        let (x0, y0) = (r.left as usize, r.top as usize);
        let (w, h) = (wide(r) as usize, high(r) as usize);
        let (cols, rows) = (w.div_ceil(n).max(1), h.div_ceil(n).max(1));
        let mut out = Vec::with_capacity(cols * rows * 4);
        for cy in 0..rows {
            for cx in 0..cols {
                let (mut sum, mut count) = ([0u32; 3], 0);
                for y in (cy * n..((cy + 1) * n).min(h)).map(|y| y + y0) {
                    for x in (cx * n..((cx + 1) * n).min(w)).map(|x| x + x0) {
                        let i = (y * self.w as usize + x) * 4;
                        let Some(p) = self.px.get(i..i + 3) else { continue };
                        (0..3).for_each(|c| sum[c] += p[c] as u32);
                        count += 1;
                    }
                }
                out.extend(sum.map(|s| (s / count.max(1)) as u8));
                out.push(255);
            }
        }
        (cols as u32, rows as u32, out)
    }
}

/// Odfotí všetky monitory naraz.
fn capture(cursor: bool) -> Result<Screen> {
    unsafe {
        let [x, y, w, h] =
            [SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN].map(|m| GetSystemMetrics(m));
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                // Záporná výška = riadky zhora nadol.
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let mut shot = || {
            let bmp = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let old = SelectObject(dc, bmp.into());
            let mut done = BitBlt(dc, 0, 0, w, h, Some(screen), x, y, SRCCOPY);
            if cursor && done.is_ok() {
                draw_cursor(dc, x, y);
            }
            _ = GdiFlush();
            let mut px = Vec::new();
            if bits.is_null() {
                done = Err(E_FAIL.into());
            } else {
                px = std::slice::from_raw_parts(bits.cast::<u8>(), w as usize * h as usize * 4).to_vec();
            }
            SelectObject(dc, old);
            _ = DeleteObject(bmp.into());
            done.map(|_| px)
        };
        let px = shot();
        _ = DeleteDC(dc);
        ReleaseDC(None, screen);
        let mut px = px?;
        // GDI priehľadnosť nevypĺňa.
        px.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[3] = 255);
        Ok(Screen { at: (x, y), w: w as u32, h: h as u32, px })
    }
}

unsafe fn draw_cursor(dc: HDC, x: i32, y: i32) {
    let mut c = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
    let mut i = ICONINFO::default();
    unsafe {
        if GetCursorInfo(&mut c).is_err() || c.flags != CURSOR_SHOWING || GetIconInfo(c.hCursor.into(), &mut i).is_err() {
            return;
        }
        let (cx, cy) = (c.ptScreenPos.x - i.xHotspot as i32 - x, c.ptScreenPos.y - i.yHotspot as i32 - y);
        _ = DrawIconEx(dc, cx, cy, c.hCursor.into(), 0, 0, 0, None, DI_NORMAL);
        _ = DeleteObject(i.hbmMask.into());
        _ = DeleteObject(i.hbmColor.into());
    }
}

/// Monitory v súradniciach snímky a ich mierka.
fn monitors(at: (i32, i32)) -> Vec<(Rect, f32)> {
    unsafe extern "system" fn add(m: HMONITOR, _: HDC, r: *mut RECT, to: LPARAM) -> BOOL {
        let (mut x, mut y) = (96, 96);
        unsafe {
            _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut x, &mut y);
            (*(to.0 as *mut Vec<(RECT, u32)>)).push((*r, x));
        }
        true.into()
    }
    let mut all: Vec<(RECT, u32)> = Vec::new();
    unsafe { _ = EnumDisplayMonitors(None, None, Some(add), LPARAM(&raw mut all as isize)) };
    let one = |(r, dpi): (RECT, u32)| {
        let r = rect((r.left - at.0) as f32, (r.top - at.1) as f32, (r.right - r.left) as f32, (r.bottom - r.top) as f32);
        (r, dpi as f32 / 96.0)
    };
    all.into_iter().map(one).collect()
}

struct Mark {
    tool: Tool,
    color: Color,
    /// Hrúbka čiary, pri texte a čísle výška písma, pri rozmazaní strana štvorca. V pixeloch.
    size: f32,
    pts: Vec<Point>,
    text: String,
    /// Hotové rozmazanie a kam patrí.
    blur: Option<(Rect, picture::Pixels)>,
}

impl Mark {
    fn paint(&self, p: &Painter) {
        let (Some(&a), Some(&b)) = (self.pts.first(), self.pts.last()) else { return };
        let (c, s) = (self.color, self.size);
        match self.tool {
            Tool::Pen if self.pts.len() == 1 => p.circle(a.0, a.1, s / 2.0, c),
            Tool::Pen => p.line(&self.pts, s, c),
            Tool::Marker => p.line(&self.pts, s * 5.0, fade(c, 0.4)),
            Tool::Line => p.line(&[a, b], s, c),
            Tool::Arrow => {
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                let len = dx.hypot(dy);
                if len < 1.0 {
                    return;
                }
                let (ux, uy) = (dx / len, dy / len);
                let head = (s * 4.0 + 6.0).min(len);
                let back = |side: f32| {
                    let k = head * 0.45 * side;
                    Seg::Line(b.0 - ux * head - uy * k, b.1 - uy * head + ux * k)
                };
                // Čiara končí v hlave, jej zaoblený koniec by inak trčal cez hrot.
                p.line(&[a, (b.0 - ux * head * 0.8, b.1 - uy * head * 0.8)], s, c);
                if let Ok(g) = p.g.path(&[Seg::Move(b.0, b.1), back(1.0), back(-1.0), Seg::Close], true) {
                    unsafe { p.dc.FillGeometry(&g, p.ink(c), None) };
                }
            }
            Tool::Frame => p.stroke(between(a, b, &rect(-1e6, -1e6, 2e6, 2e6)), s, s, c),
            // Na celých pixeloch a bez priehľadnosti, aby spod okraja nič nepresvitalo.
            Tool::Cover => p.fill(between(a, b, &rect(-1e6, -1e6, 2e6, 2e6)), 0.0, c),
            Tool::Text => {
                for (i, l) in self.text.split('\n').enumerate() {
                    let r = rect(a.0, a.1 + s * 1.35 * i as f32, 1e4, s * 1.35);
                    p.text(l, r, Font::Semibold, s, Align::Left, c);
                }
            }
            Tool::Number => {
                let r = s * 0.8;
                p.circle(a.0, a.1, r, c);
                let light = c.r * 0.3 + c.g * 0.59 + c.b * 0.11 > 0.6;
                let ink = rgb(if light { 0x111111 } else { 0xfefefe });
                let at = rect(a.0 - r, a.1 - r, r * 2.0, r * 2.0);
                p.text(&self.text, at, Font::Semibold, s * 0.85, Align::Center, ink);
            }
            Tool::Blur => {
                if let Some((r, (w, h, px))) = &self.blur
                    && let Ok(b) = p.bitmap(*w, *h, px)
                {
                    p.crop(*r, || p.backdrop(&b, rect(r.left, r.top, *w as f32 * s, *h as f32 * s), 1.0));
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Drag {
    New(Point),
    /// Posledné miesto myši.
    Move(Point),
    Size((i8, i8)),
    Draw,
}

/// Výber a kresby, bez okna. Všetko je v pixeloch snímky.
struct Board {
    th: Theme,
    screen: Screen,
    mons: Vec<(Rect, f32)>,
    mode: Mode,
    sel: Option<Rect>,
    marks: Vec<Mark>,
    tool: Option<Tool>,
    color: usize,
    width: usize,
    drag: Option<Drag>,
    /// Posledná značka je text a práve sa píše.
    typing: bool,
    /// Otázka pred hľadaním na webe.
    ask: bool,
    note: Option<String>,
}

impl Board {
    fn new(th: Theme, screen: Screen, mons: Vec<(Rect, f32)>, mode: Mode) -> Self {
        Self {
            th,
            screen,
            mons,
            mode,
            sel: None,
            marks: Vec::new(),
            tool: None,
            color: 0,
            width: 1,
            drag: None,
            typing: false,
            ask: false,
            note: None,
        }
    }

    /// Monitor, na ktorom je bod, inak prvý.
    fn monitor(&self, at: Point) -> (Rect, f32) {
        let hit = self.mons.iter().find(|m| inside(&m.0, at)).or(self.mons.first());
        hit.copied().unwrap_or((self.screen.all(), 1.0))
    }

    /// Monitor s pravým dolným rohom výberu, pri ňom je panel.
    fn home(&self) -> (Rect, f32) {
        self.monitor(self.sel.map_or((0.0, 0.0), |s| (s.right - 1.0, s.bottom - 1.0)))
    }

    fn grip(&self, at: Point) -> Option<(i8, i8)> {
        let (s, k) = (self.sel?, self.home().1);
        let near = |h: &(i8, i8)| {
            let p = handle(&s, *h);
            (p.0 - at.0).abs() <= 8.0 * k && (p.1 - at.1).abs() <= 8.0 * k
        };
        HANDLES.into_iter().find(near)
    }

    /// Dopísaný text, prázdny sa zahodí.
    fn end_text(&mut self) {
        if std::mem::take(&mut self.typing) && self.marks.last().is_some_and(|m| m.text.trim().is_empty()) {
            self.marks.pop();
        }
    }

    fn undo(&mut self) {
        self.typing = false;
        self.marks.pop();
    }

    fn down(&mut self, at: Point) {
        self.end_text();
        if let Some(h) = self.grip(at) {
            self.drag = Some(Drag::Size(h));
            return;
        }
        let Some(s) = self.sel.filter(|s| inside(s, at)) else {
            self.drag = Some(Drag::New(at));
            return;
        };
        let Some(tool) = self.tool else {
            self.drag = Some(Drag::Move(at));
            return;
        };
        let k = self.monitor(at).1;
        let size = k * match tool {
            Tool::Text | Tool::Number => FONTS[self.width],
            Tool::Blur => WIDTHS[self.width] * 3.0 + 12.0,
            _ => WIDTHS[self.width],
        };
        let n = self.marks.iter().filter(|m| m.tool == Tool::Number).count() + 1;
        let text = if tool == Tool::Number { n.to_string() } else { String::new() };
        let mut pts = vec![at];
        match tool {
            // Písmo má kurzor v strede riadka, nie nad ním.
            Tool::Text => pts[0].1 = (at.1 - size * 0.68).max(s.top),
            Tool::Number => {}
            _ => self.drag = Some(Drag::Draw),
        }
        self.typing = tool == Tool::Text;
        let size = if tool == Tool::Blur { size.round() } else { size };
        self.marks.push(Mark { tool, color: rgb(COLORS[self.color]), size, pts, text, blur: None });
    }

    fn moved(&mut self, at: Point) {
        let all = self.screen.all();
        match (self.drag, self.sel) {
            (Some(Drag::New(from)), _) => {
                let r = between(from, at, &all);
                // Samotný klik doterajší výber nezruší.
                if wide(&r) >= 3.0 && high(&r) >= 3.0 {
                    self.sel = Some(r);
                }
            }
            (Some(Drag::Move(from)), Some(s)) => {
                self.sel = Some(shifted(&s, at.0 - from.0, at.1 - from.1, &all));
                self.drag = Some(Drag::Move(at));
            }
            (Some(Drag::Size(h)), Some(s)) => {
                let r = pulled(&s, h, at, &all);
                // Po preklopení drží myš opačný roh.
                let flip = |h: i8, now: f32, old_lo: f32, old_hi: f32| match h {
                    -1 if now > old_hi => 1,
                    1 if now < old_lo => -1,
                    h => h,
                };
                self.drag = Some(Drag::Size((flip(h.0, at.0, s.left, s.right), flip(h.1, at.1, s.top, s.bottom))));
                if wide(&r) >= 1.0 && high(&r) >= 1.0 {
                    self.sel = Some(r);
                }
            }
            (Some(Drag::Draw), Some(s)) => {
                let Some(m) = self.marks.last_mut() else { return };
                if matches!(m.tool, Tool::Pen | Tool::Marker) {
                    m.pts.push(at);
                    return;
                }
                m.pts.truncate(1);
                m.pts.push(at);
                if m.tool == Tool::Blur {
                    let r = between(m.pts[0], at, &s);
                    let some = wide(&r) >= 1.0 && high(&r) >= 1.0;
                    m.blur = some.then(|| (r, self.screen.mosaic(&r, m.size as usize)));
                }
            }
            _ => {}
        }
    }

    /// Pustená myš. `true`, keď je práve hotový nový výber.
    fn up(&mut self) -> bool {
        let was = self.drag.take();
        // Klik bez ťahania nič nenakreslil, iba pero nechá bodku.
        if was == Some(Drag::Draw) && self.marks.last().is_some_and(|m| m.pts.len() < 2 && m.tool != Tool::Pen) {
            self.marks.pop();
        }
        matches!(was, Some(Drag::New(_))) && self.sel.is_some()
    }

    /// Kresby orezané na výber, začiatok súradníc už musí byť nastavený.
    fn paint_marks(&self, p: &Painter, s: &Rect) {
        p.crop(*s, || self.marks.iter().for_each(|m| m.paint(p)));
    }

    /// Hotový obrázok, `k`-krát zväčšený.
    fn result(&self, p: &Painter, image: &ID2D1Bitmap1, k: f32) -> Result<picture::Pixels> {
        let s = self.sel.ok_or(E_FAIL)?;
        let (w, h) = ((wide(&s) * k).round() as u32, (high(&s) * k).round() as u32);
        let px = p.pixels(w, h, || {
            p.place(-s.left * k, -s.top * k, k);
            // Zväčšený obrázok je na čítanie textu, tam na ostrosti záleží.
            if k == 1.0 { p.backdrop(image, self.screen.all(), 1.0) } else { p.image(image, self.screen.all(), 1.0) }
            self.paint_marks(p, &s);
        })?;
        Ok((w, h, px))
    }

    fn draw(&self, p: &Painter, ui: &mut Ui, image: &ID2D1Bitmap1, caret: bool) {
        ui.hits.clear();
        p.place(0.0, 0.0, 1.0);
        p.wear(None);
        let all = self.screen.all();
        p.backdrop(image, all, 1.0);
        let dim = fade(rgb(0), 0.5);
        let Some(s) = self.sel else {
            p.fill(all, 0.0, dim);
            for &(m, k) in &self.mons {
                let t = if self.mode == Mode::Read {
                    tr("Ťahaním vyber text. Esc zruší.")
                } else {
                    tr("Ťahaním vyber oblasť. Enter vezme celú obrazovku, Esc zruší.")
                };
                let w = p.width(t, Font::Semibold, 15.0) + 40.0;
                p.place(m.left + (wide(&m) - w * k) / 2.0, m.top + 40.0 * k, k);
                p.fill(rect(0.0, 0.0, w, 40.0), 20.0, fade(rgb(0x0b0b0c), 0.85));
                p.text(t, rect(0.0, 0.0, w, 40.0), Font::Semibold, 15.0, Align::Center, rgb(0xfefefe));
            }
            return;
        };
        for r in [
            Rect { bottom: s.top, ..all },
            Rect { top: s.bottom, ..all },
            Rect { top: s.top, bottom: s.bottom, right: s.left, ..all },
            Rect { top: s.top, bottom: s.bottom, left: s.right, ..all },
        ] {
            p.fill(r, 0.0, dim);
        }
        self.paint_marks(p, &s);
        let (mon, k) = self.home();
        if let Some(m) = self.marks.last().filter(|_| self.typing && caret) {
            let (n, last) = (m.text.split('\n').count() - 1, m.text.rsplit('\n').next().unwrap_or_default());
            let x = m.pts[0].0 + p.width(last, Font::Semibold, m.size);
            p.fill(rect(x + k, m.pts[0].1 + m.size * (1.35 * n as f32 + 0.15), 2.0 * k, m.size * 1.1), 0.0, m.color);
        }
        let white = rgb(0xfefefe);
        p.stroke(s, 0.0, k, white);
        if !matches!(self.drag, Some(Drag::Draw | Drag::New(_))) {
            for h in HANDLES {
                let (x, y) = handle(&s, h);
                p.circle(x, y, 5.0 * k, rgb(0x111111));
                p.circle(x, y, 4.0 * k, white);
            }
        }
        // Rozmer nad ľavým rohom, pri hornom okraji vnútri.
        let t = format!("{} × {}", wide(&s), high(&s));
        let w = p.width(&t, Font::Semibold, 13.0) + 18.0;
        let y = if s.top - 32.0 * k >= mon.top { s.top - 32.0 * k } else { s.top + 8.0 * k };
        p.place(s.left.min(mon.right - w * k), y, k);
        p.fill(rect(0.0, 0.0, w, 24.0), 7.0, fade(rgb(0x0b0b0c), 0.85));
        p.text(&t, rect(0.0, 0.0, w, 24.0), Font::Semibold, 13.0, Align::Center, white);
        if self.drag.is_none() && self.mode == Mode::Tools || self.note.is_some() {
            self.panel(p, ui, &s, &mon, k);
        }
        p.place(0.0, 0.0, 1.0);
        ui.at = (0.0, 0.0, 1.0);
    }

    fn panel(&self, p: &Painter, ui: &mut Ui, s: &Rect, mon: &Rect, k: f32) {
        // Na úzkom monitore s veľkou mierkou sa panel zmenší, aby sa zmestil.
        let k = k.min(wide(mon) / (PANEL.0 + 16.0));
        let (w, h) = PANEL;
        let at = beside(s, (w * k, h * k), 12.0 * k, mon);
        p.place(at.0, at.1, k);
        ui.at = (at.0, at.1, k);
        let box_ = rect(0.0, 0.0, w, h);
        let round = ROUND_M * self.th.round;
        ui.hot(box_, Action::Shot(Act::Panel));
        p.fill(box_, round, Color { a: 1.0, ..self.th.bg });
        p.wear(Some(&self.th));
        p.border(box_, round, &self.th, 0.18);
        if let Some(n) = &self.note {
            return p.text(n, rect(18.0, 0.0, w - 36.0, h), Font::Semibold, 14.0, Align::Left, WHITE);
        }
        if self.ask {
            let t = tr("Snímka sa skopíruje a otvorí sa Google. Nahrá sa, až keď ju tam vložíš cez Ctrl+V.");
            p.text(t, rect(16.0, 10.0, w - 32.0, 42.0), Font::Regular, 13.0, Align::Left, fade(WHITE, 0.85));
            let mut x = w - 12.0;
            for (name, yes) in [(tr("Otvoriť Google"), true), (tr("Zrušiť"), false)] {
                let n = p.width(name, Font::Semibold, 13.5) + 28.0;
                x -= n;
                button(p, ui, rect(x, h - 32.0, n, 26.0), name, yes, Action::Shot(Act::Answer(yes)));
                x -= 8.0;
            }
            return;
        }
        let mut tip = None;
        let mut cell = |ui: &mut Ui, col: f32, row: f32, a: Act, on: bool, name: String| {
            let r = rect(6.0 + CELL * col, 6.0 + CELL * row, CELL, CELL);
            let over = ui.hot(r, Action::Shot(a));
            if over {
                tip = Some(name);
            }
            let c = if on { fade(self.th.accent, 0.4) } else { fade(WHITE, if over { 0.12 } else { 0.0 }) };
            p.fill(rect(r.left + 1.0, r.top + 1.0, CELL - 2.0, CELL - 2.0), ROUND_S * self.th.round, c);
            (r.left + CELL / 2.0, r.top + CELL / 2.0)
        };
        for (i, (t, icon, name)) in tools().into_iter().enumerate() {
            let (x, y) = cell(ui, i as f32, 0.0, Act::Tool(t), self.tool == Some(t), name.into());
            p.icon(icon, x, y, 19.0, 1.9, WHITE);
        }
        for i in 0..WIDTHS.len() {
            let (x, y) = cell(ui, 9.5 + i as f32, 0.0, Act::Width(i), self.width == i, tr("Hrúbka a veľkosť písma").into());
            p.circle(x, y, 2.0 + 2.0 * i as f32, WHITE);
        }
        let (x, y) = cell(ui, 13.0, 0.0, Act::Undo, false, format!("{}  Ctrl+Z", tr("Vrátiť späť")));
        p.icon(icons::UNDO, x, y, 19.0, 1.9, fade(WHITE, if self.marks.is_empty() { 0.35 } else { 1.0 }));
        // Osem farieb je užších, aby sa vedľa nich zmestili všetky akcie.
        for (i, c) in COLORS.into_iter().enumerate() {
            let step = CELL * 6.6 / COLORS.len() as f32;
            let r = rect(8.0 + step * i as f32, 6.0 + CELL, step, CELL);
            let over = ui.hot(r, Action::Shot(Act::Color(i)));
            let (x, y) = (r.left + step / 2.0, r.top + CELL / 2.0);
            p.wear(None);
            p.circle(x, y, if over { 9.0 } else { 8.0 }, rgb(c));
            p.wear(Some(&self.th));
            p.stroke(rect(x - 8.0, y - 8.0, 16.0, 16.0), 8.0, 1.0, fade(WHITE, 0.35));
            if i == self.color {
                p.stroke(rect(x - 10.5, y - 10.5, 21.0, 21.0), 10.5, 1.8, WHITE);
            }
        }
        for (i, (a, icon, name, key)) in actions().into_iter().enumerate() {
            let t = if key.is_empty() { name.into() } else { format!("{name}  {key}") };
            let (x, y) = cell(ui, 7.0 + i as f32, 1.0, a, false, t);
            p.icon(icon, x, y, 19.0, 1.9, WHITE);
        }
        if let Some(t) = tip {
            let n = p.width(&t, Font::Regular, 12.5) + 20.0;
            // Popis je na opačnej strane od výberu, pri okraji obrazovky nad panelom.
            let below = at.1 > s.top && at.1 + (h + 34.0) * k <= mon.bottom;
            let r = rect((w - n) / 2.0, if below { h + 6.0 } else { -32.0 }, n, 26.0);
            p.fill(r, 8.0, Color { a: 0.95, ..self.th.bg });
            p.text(&t, r, Font::Regular, 12.5, Align::Center, WHITE);
        }
    }
}

// --- Súbory a schránka ---

/// Dočasné snímky, ktoré si polica skopíruje k sebe.
fn temp_dir() -> PathBuf {
    std::env::temp_dir().join("ostro-snimky")
}

/// Predošlé dočasné snímky už nikto nepotrebuje. Maže sa iba vlastný priečinok a iba súbory staršie ako deň.
fn clean_temp() {
    for f in std::fs::read_dir(temp_dir()).into_iter().flatten().flatten() {
        let age = f.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        if age.is_some_and(|a| a > Duration::from_secs(86_400)) {
            _ = std::fs::remove_file(f.path());
        }
    }
}

/// Kam sa ukladá: vybraný priečinok, inak Snímky obrazovky vo Windowse.
pub fn folder(set: &Settings) -> PathBuf {
    if !set.shot.dir.is_empty() {
        return PathBuf::from(&set.shot.dir);
    }
    let known = || unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Screenshots, KF_FLAG_DONT_VERIFY, None)?;
        let path = p.to_string();
        CoTaskMemFree(Some(p.0.cast()));
        Ok::<_, Error>(PathBuf::from(path?))
    };
    known().unwrap_or_else(|_| std::env::temp_dir())
}

/// Voľný názov s dátumom, existujúci súbor sa nikdy neprepíše.
fn free_name(dir: &Path, ext: &str) -> PathBuf {
    let t = unsafe { GetLocalTime() };
    let base = format!(
        "{} {}-{:02}-{:02} {:02}-{:02}-{:02}",
        tr("Snímka"),
        t.wYear,
        t.wMonth,
        t.wDay,
        t.wHour,
        t.wMinute,
        t.wSecond
    );
    let name = |n: u32| dir.join(if n == 1 { format!("{base}.{ext}") } else { format!("{base} ({n}).{ext}") });
    (1..).map(name).find(|p| !p.exists()).unwrap_or_else(|| name(1))
}

fn store(px: &picture::Pixels, dir: &Path, jpg: bool) -> Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = free_name(dir, if jpg { "jpg" } else { "png" });
    picture::save_pixels(&picture::factory()?, px, &path, jpg)?;
    Ok(path)
}

/// Text z obrázka cez OCR vo Windowse, celé v tomto počítači.
fn read(px: &picture::Pixels, language: &str) -> Result<String> {
    let (w, h, px) = px;
    let own = Language::CreateLanguage(&HSTRING::from(language));
    let engine = own
        .and_then(|l| OcrEngine::TryCreateFromLanguage(&l))
        .or_else(|_| OcrEngine::TryCreateFromUserProfileLanguages())
        .map_err(|_| Error::new(E_FAIL, tr("Windows nemá nainštalované čítanie textu pre žiadny z tvojich jazykov")))?;
    let d = DataWriter::new()?;
    d.WriteBytes(px)?;
    let b = SoftwareBitmap::CreateCopyFromBuffer(&d.DetachBuffer()?, BitmapPixelFormat::Bgra8, *w as i32, *h as i32)?;
    let mut out = Vec::new();
    for l in engine.RecognizeAsync(&b)?.join()?.Lines()? {
        out.push(l.Text()?.to_string_lossy());
    }
    Ok(out.join("\r\n"))
}

/// Bežné písmo číta Windows spoľahlivo až trikrát zväčšené, pri dvojnásobku vynechával písmená.
/// Väčší obrázok, ako dovolí, sa zmenší.
fn reading_scale(w: f32, h: f32, max: f32) -> f32 {
    (max / w.max(h).max(1.0)).min(3.0)
}

// --- Okno ---

/// Čo sa urobí, až keď zmrazená obrazovka zmizne, inak by to prekryla.
enum After {
    Print(PathBuf),
    Web,
    Pin(picture::Pixels, (i32, i32)),
}

struct Window {
    hwnd: HWND,
    g: Gfx,
    surf: Surface,
    image: ID2D1Bitmap1,
    ui: Ui,
    b: Board,
    set: Settings,
    dirty: bool,
    after: Option<After>,
    text: Option<Receiver<Result<String>>>,
}

thread_local!(static WINDOW: RefCell<Option<Window>> = const { RefCell::new(None) });

fn with<T>(f: impl FnOnce(&mut Window) -> T) -> Option<T> {
    WINDOW.with(|a| a.try_borrow_mut().ok()?.as_mut().map(f))
}

/// Spustí snímku. Volá ostrov: `None` = vybrať oblasť, inak `cela` alebo `text`.
pub fn open(what: Option<&str>) {
    let Ok(exe) = std::env::current_exe() else { return };
    match std::process::Command::new(exe).arg("--snimka").args(what).spawn() {
        Ok(c) => unsafe { _ = AllowSetForegroundWindow(c.id()) },
        Err(e) => eprintln!("snímka: {e}"),
    }
}

/// Telo pomocného procesu.
pub fn serve(whole: bool, text: bool) {
    let set = Settings::load();
    // Najprv odfotiť, ponuky a bubliny by inak stihli zmiznúť.
    let shot = capture(set.shot.cursor);
    if unsafe { FindWindowW(CLASS, None) }.is_ok() {
        return;
    }
    unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    clean_temp();
    let mode = match () {
        _ if text => Mode::Read,
        _ if set.shot.copy => Mode::Copy,
        _ => Mode::Tools,
    };
    match shot.and_then(|s| run(s, set, mode, whole)) {
        Ok(Some(After::Print(p))) => {
            if let Err(e) = shell::execute(&p, w!("print"), 0).inspect(|_| wait_windows()) {
                let t = HSTRING::from(tf("Tlač sa nepodarilo otvoriť: {}", &[&e.message()]));
                unsafe { MessageBoxW(None, &t, w!("Ostro"), MB_ICONWARNING | MB_SETFOREGROUND) };
            }
        }
        Ok(Some(After::Web)) => unsafe { _ = ShellExecuteW(None, w!("open"), LENS, None, None, SW_SHOWNORMAL) },
        Ok(Some(After::Pin(px, at))) => {
            if let Err(e) = pin(px, at) {
                eprintln!("pripnutá snímka: {e:?}");
            }
        }
        Ok(None) => {}
        Err(e) => {
            let t = HSTRING::from(tf("Obrazovku sa nepodarilo odfotiť: {}", &[&e.message()]));
            unsafe { MessageBoxW(None, &t, w!("Ostro"), MB_ICONWARNING | MB_SETFOREGROUND) };
        }
    }
}

/// Okno tlače obrázkov beží v procese, ktorý ho otvoril. Čaká, kým ho človek zavrie, a keď sa do 15 sekúnd neukáže,
/// tlač prevzal niekto iný.
fn wait_windows() {
    unsafe extern "system" fn ours(h: HWND, found: LPARAM) -> BOOL {
        let mut pid = 0;
        unsafe {
            GetWindowThreadProcessId(h, Some(&mut pid));
            let hit = pid == std::process::id() && IsWindowVisible(h).as_bool();
            if hit {
                *(found.0 as *mut HWND) = h;
            }
            (!hit).into()
        }
    }
    let (start, mut seen) = (std::time::Instant::now(), false);
    unsafe {
        SetTimer(None, 0, 300, None);
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            _ = TranslateMessage(&m);
            DispatchMessageW(&m);
            let mut now = HWND::default();
            _ = EnumWindows(Some(ours), LPARAM(&raw mut now as isize));
            if now.is_invalid() && (seen || start.elapsed() > Duration::from_secs(15)) {
                return;
            }
            if !now.is_invalid() && !seen {
                // Po zmiznutí snímky dostala popredie iná appka a okno tlače by ostalo za ňou.
                _ = SetForegroundWindow(now);
                seen = true;
            }
        }
    }
}

fn window(class: PCWSTR, proc: WNDPROC, r: &Rect) -> Result<HWND> {
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: proc,
            hInstance: inst,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: class,
            ..Default::default()
        });
        let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP;
        let (x, y, w, h) = (r.left as i32, r.top as i32, wide(r) as i32, high(r) as i32);
        CreateWindowExW(ex, class, w!("Ostro"), WS_POPUP, x, y, w, h, None, None, Some(inst), None)
    }
}

fn run(screen: Screen, set: Settings, mode: Mode, whole: bool) -> Result<Option<After>> {
    unsafe {
        let (at, w, h) = (screen.at, screen.w, screen.h);
        let hwnd = window(CLASS, Some(wndproc), &rect(at.0 as f32, at.1 as f32, w as f32, h as f32))?;
        // Celá obrazovka sa pri ťahaní prekresľuje, procesor by nestíhal.
        let g = Gfx::new(true)?;
        let surf = Surface::new(&g, hwnd, w, h)?;
        let image = surf.painter(&g).bitmap(w, h, &screen.px)?;
        let mut b = Board::new(set.theme_of(crate::settings::SHOTS), screen, monitors(at), mode);
        if whole {
            let mut p = POINT::default();
            _ = GetCursorPos(&mut p);
            b.sel = Some(b.monitor(((p.x - at.0) as f32, (p.y - at.1) as f32)).0);
        }
        let (text, after, ui) = (None, None, Ui::default());
        let mut win = Window { hwnd, g, surf, image, ui, b, set, dirty: true, after, text };
        if whole && mode == Mode::Copy && win.done(Act::Copy) {
            return Ok(None);
        }
        win.frame();
        WINDOW.set(Some(win));
        _ = ShowWindow(hwnd, SW_SHOW);
        _ = SetForegroundWindow(hwnd);
        // Bliká kurzor v texte.
        SetTimer(Some(hwnd), 2, 500, None);
        pump(|| _ = with(|w| w.frame()));
        Ok(WINDOW.take().and_then(|w| w.after))
    }
}

fn pump(frame: impl Fn()) {
    unsafe {
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            _ = TranslateMessage(&m);
            DispatchMessageW(&m);
            if !PeekMessageW(&mut m, None, 0, 0, PM_NOREMOVE).as_bool() {
                frame();
            }
        }
    }
}

impl Window {
    fn frame(&mut self) {
        if !std::mem::take(&mut self.dirty) {
            return;
        }
        {
            let p = self.surf.begin(&self.g);
            let caret = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
            self.b.draw(&p, &mut self.ui, &self.image, caret.as_millis() % 1000 < 500);
        }
        if let Err(e) = self.surf.end(1) {
            eprintln!("snímka, kreslenie: {e:?}");
            self.close();
        }
    }

    fn close(&self) {
        unsafe { _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    }

    fn result(&self, k: f32) -> Result<picture::Pixels> {
        self.b.result(&self.surf.painter(&self.g), &self.image, k)
    }

    /// Skopíruje, uloží alebo pripraví výsledok. `false` = nepodarilo sa, okno ostáva a povie prečo.
    fn done(&mut self, a: Act) -> bool {
        self.b.end_text();
        let copy = |px: &picture::Pixels, hwnd| {
            let file = store(px, &temp_dir(), false)?;
            clips::copy_image(hwnd, &std::fs::read(&file)?, &picture::dib_of(px))?;
            Ok::<_, Error>(file)
        };
        let mut work = || {
            let px = self.result(1.0)?;
            // Kým sa obrázok balí, nech už človek vidí svoju plochu.
            unsafe { _ = ShowWindow(self.hwnd, SW_HIDE) };
            match a {
                Act::Copy => manager::shelve(&[copy(&px, self.hwnd)?])?,
                Act::Save => manager::shelve(&[store(&px, &folder(&self.set), self.set.shot.jpg)?])?,
                Act::Web => {
                    copy(&px, self.hwnd)?;
                    self.after = Some(After::Web);
                }
                Act::Print => self.after = Some(After::Print(store(&px, &temp_dir(), false)?)),
                _ => {
                    let (s, at) = (self.b.sel.ok_or(E_FAIL)?, self.b.screen.at);
                    self.after = Some(After::Pin(px, (at.0 + s.left as i32, at.1 + s.top as i32)));
                }
            }
            Ok::<_, Error>(())
        };
        match work() {
            Ok(()) => {
                self.close();
                true
            }
            Err(e) => {
                self.say(tf("Nepodarilo sa: {}", &[&e.message()]), 4000);
                unsafe { _ = ShowWindow(self.hwnd, SW_SHOW) };
                false
            }
        }
    }

    /// Správa namiesto panela, potom sa okno zavrie (`0` = nezavrie).
    fn say(&mut self, t: String, ms: u32) {
        (self.b.note, self.dirty) = (Some(t), true);
        if ms > 0 {
            unsafe { SetTimer(Some(self.hwnd), T_DONE, ms, None) };
        }
    }

    fn read(&mut self) {
        let Some(s) = self.b.sel else { return };
        let max = OcrEngine::MaxImageDimension().unwrap_or(2600) as f32;
        let px = match self.result(reading_scale(wide(&s), high(&s), max)) {
            Ok(px) => px,
            Err(e) => return self.say(tf("Nepodarilo sa: {}", &[&e.message()]), 4000),
        };
        let ((tx, rx), to) = (channel(), self.hwnd.0 as isize);
        let language = LANGS[self.set.language].0;
        std::thread::spawn(move || {
            unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
            _ = tx.send(read(&px, language));
            unsafe { _ = PostMessageW(Some(HWND(to as _)), MSG_READ, WPARAM(0), LPARAM(0)) };
        });
        self.text = Some(rx);
        self.say(tr("Čítam text…").into(), 0);
    }

    fn was_read(&mut self) {
        let Some(r) = self.text.take().and_then(|t| t.try_recv().ok()) else { return };
        let t = match r {
            Ok(t) if t.trim().is_empty() => tr("Text sa v obrázku nenašiel").into(),
            Ok(t) => match clips::copy_text(self.hwnd, &t) {
                Ok(()) => tf("Text je v schránke, znakov: {}", &[&t.chars().count()]),
                Err(e) => tf("Nepodarilo sa: {}", &[&e.message()]),
            },
            Err(e) => tf("Nepodarilo sa: {}", &[&e.message()]),
        };
        self.say(t, 1800);
    }

    fn act(&mut self, a: Act) {
        self.dirty = true;
        // Text sa číta alebo je hotovo, ďalší príkaz by sa s tým bil.
        if self.b.note.is_some() || self.b.sel.is_none() && a != Act::Close {
            return;
        }
        match a {
            Act::Panel => {}
            Act::Tool(t) => {
                self.b.end_text();
                self.b.tool = (self.b.tool != Some(t)).then_some(t);
            }
            Act::Color(i) => {
                self.b.color = i;
                if let Some(m) = self.b.marks.last_mut().filter(|_| self.b.typing) {
                    m.color = rgb(COLORS[i]);
                }
            }
            Act::Width(i) => self.b.width = i,
            Act::Undo => self.b.undo(),
            Act::Read => self.read(),
            Act::Web => self.b.ask = true,
            Act::Answer(yes) => {
                self.b.ask = false;
                if yes {
                    self.done(Act::Web);
                }
            }
            Act::Close => self.close(),
            Act::Copy | Act::Save | Act::Print | Act::Pin => _ = self.done(a),
        }
    }

    fn key(&mut self, key: VIRTUAL_KEY) {
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
        // Pravý Alt sa hlási ako Ctrl+Alt a píše znaky.
        let alt = unsafe { GetKeyState(VK_MENU.0 as i32) } < 0;
        self.dirty = true;
        match key {
            VK_ESCAPE if self.b.ask => self.b.ask = false,
            VK_ESCAPE if self.b.typing => self.b.end_text(),
            VK_ESCAPE => self.close(),
            VK_RETURN if self.b.ask => self.act(Act::Answer(true)),
            _ if self.b.ask || self.b.note.is_some() => {}
            VK_C if ctrl && !alt => self.act(Act::Copy),
            VK_S if ctrl && !alt => self.act(Act::Save),
            VK_P if ctrl && !alt => self.act(Act::Print),
            VK_Z if ctrl && !alt => self.act(Act::Undo),
            VK_RETURN if self.b.typing => {}
            VK_RETURN if self.b.sel.is_none() => {
                let mut p = POINT::default();
                unsafe { _ = GetCursorPos(&mut p) };
                let at = self.b.screen.at;
                self.b.sel = Some(self.b.monitor(((p.x - at.0) as f32, (p.y - at.1) as f32)).0);
                self.chosen();
            }
            VK_RETURN => self.act(Act::Copy),
            _ => {}
        }
    }

    fn letter(&mut self, c: char) {
        let Some(m) = self.b.marks.last_mut().filter(|_| self.b.typing) else { return };
        match c {
            '\u{8}' => _ = m.text.pop(),
            '\r' => m.text.push('\n'),
            c if !c.is_control() && m.text.len() < 2000 => m.text.push(c),
            _ => {}
        }
        self.dirty = true;
    }

    /// Výber je hotový.
    fn chosen(&mut self) {
        match self.b.mode {
            Mode::Tools => {}
            Mode::Copy => _ = self.done(Act::Copy),
            Mode::Read => self.read(),
        }
    }

    fn cursor(&self) -> PCWSTR {
        let Some(at) = self.ui.mouse else { return IDC_CROSS };
        if self.b.note.is_some() || self.ui.under(at).is_some() {
            return IDC_ARROW;
        }
        let grip = match self.b.drag {
            Some(Drag::Size(h)) => Some(h),
            _ => self.b.grip(at),
        };
        match grip {
            Some((0, _)) => IDC_SIZENS,
            Some((_, 0)) => IDC_SIZEWE,
            Some((x, y)) if x == y => IDC_SIZENWSE,
            Some(_) => IDC_SIZENESW,
            None if !self.b.sel.is_some_and(|s| inside(&s, at)) => IDC_CROSS,
            None => match self.b.tool {
                None => IDC_SIZEALL,
                Some(Tool::Text) => IDC_IBEAM,
                Some(_) => IDC_CROSS,
            },
        }
    }

    fn message(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<isize> {
        let at = mouse(lp);
        match msg {
            WM_MOUSEMOVE => {
                (self.ui.mouse, self.dirty) = (Some(at), true);
                self.b.moved(at);
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                self.dirty = true;
                match self.ui.under(at).map(|h| h.a) {
                    Some(Action::Shot(a)) => self.act(a),
                    _ if self.b.ask || self.b.note.is_some() => {}
                    _ => {
                        self.b.down(at);
                        unsafe { SetCapture(self.hwnd) };
                    }
                }
            }
            WM_LBUTTONUP => {
                self.dirty = true;
                unsafe { _ = ReleaseCapture() };
                if self.b.up() {
                    self.chosen();
                }
            }
            WM_RBUTTONUP => self.close(),
            WM_KEYDOWN => self.key(VIRTUAL_KEY(wp.0 as u16)),
            WM_CHAR => self.letter(char::from_u32(wp.0 as u32)?),
            WM_SETCURSOR => unsafe {
                SetCursor(LoadCursorW(None, self.cursor()).ok());
                return Some(1);
            },
            WM_TIMER if wp.0 == T_DONE => self.close(),
            WM_TIMER => self.dirty |= self.b.typing,
            MSG_READ => self.was_read(),
            _ => return None,
        }
        Some(0)
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_DESTROY {
        unsafe { PostQuitMessage(0) };
        return LRESULT(0);
    }
    match with(|w| w.message(msg, wp, lp)).flatten() {
        Some(r) => LRESULT(r),
        None => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

// --- Pripnutá snímka ---

struct Pinned {
    g: Gfx,
    surf: Surface,
    image: ID2D1Bitmap1,
    size: (f32, f32),
    k: f32,
    th: Theme,
}

impl Pinned {
    fn draw(&mut self) {
        let (w, h) = ((self.size.0 * self.k).max(1.0), (self.size.1 * self.k).max(1.0));
        if let Err(e) = self.surf.resize(w as u32, h as u32) {
            eprintln!("pripnutá snímka: {e:?}");
        }
        {
            let p = self.surf.begin(&self.g);
            let r = rect(0.0, 0.0, w, h);
            p.image(&self.image, r, 1.0);
            p.stroke(rect(1.0, 1.0, w - 2.0, h - 2.0), 0.0, 2.0, self.th.accent);
        }
        _ = self.surf.end(0);
        self.g.trim();
    }
}

thread_local!(static PIN: RefCell<Option<Pinned>> = const { RefCell::new(None) });

fn pin(px: picture::Pixels, at: (i32, i32)) -> Result<()> {
    let (w, h, px) = px;
    let hwnd = window(PINNED, Some(pin_proc), &rect(at.0 as f32, at.1 as f32, w as f32, h as f32))?;
    // Stojí na obrazovke dlho a kreslí sa raz, bez grafickej karty berie menej pamäte.
    let g = Gfx::new(false)?;
    let surf = Surface::new(&g, hwnd, w, h)?;
    let image = surf.painter(&g).bitmap(w, h, &px)?;
    drop(px);
    let mut p = Pinned { g, surf, image, size: (w as f32, h as f32), k: 1.0, th: Settings::load().theme_of(crate::settings::SHOTS) };
    p.draw();
    PIN.set(Some(p));
    unsafe { _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
    pump(|| {});
    PIN.take();
    Ok(())
}

extern "system" fn pin_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_DESTROY => PostQuitMessage(0),
            // Celé sa dá ťahať ako titulok okna.
            WM_NCHITTEST => return LRESULT(HTCAPTION as isize),
            WM_NCLBUTTONDBLCLK | WM_NCRBUTTONUP => _ = DestroyWindow(hwnd),
            WM_KEYDOWN if wp.0 == VK_ESCAPE.0 as usize => _ = DestroyWindow(hwnd),
            WM_MOUSEWHEEL => {
                let by = if (wp.0 >> 16) as i16 > 0 { 1.1 } else { 1.0 / 1.1 };
                PIN.with_borrow_mut(|p| {
                    if let Some(p) = p {
                        // Najmenej 40 pixelov, aby sa dala chytiť, a najviac, koľko prijme grafika.
                        let (small, big) = (p.size.0.min(p.size.1), p.size.0.max(p.size.1));
                        p.k = (p.k * by).min(4.0).min(8000.0 / big).max((40.0 / small).min(1.0));
                        p.draw();
                        let (w, h) = ((p.size.0 * p.k) as i32, (p.size.1 * p.k) as i32);
                        _ = SetWindowPos(hwnd, None, 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
                    }
                });
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board() -> Board {
        let (w, h) = (400u32, 200u32);
        let px = (0..w * h).flat_map(|i| [(i % w) as u8, (i / w) as u8, 7, 255]).collect();
        // Druhý monitor je vpravo a má inú mierku.
        let mons = vec![(rect(0.0, 0.0, 250.0, 200.0), 1.0), (rect(250.0, 0.0, 150.0, 150.0), 1.5)];
        Board::new(THEMES[0], Screen { at: (-250, 0), w, h, px }, mons, Mode::Tools)
    }

    fn sides(r: Rect) -> [f32; 4] {
        [r.left, r.top, r.right, r.bottom]
    }

    #[test]
    fn selection_moves_resizes_and_stays_on_screen() {
        let mut b = board();
        b.down((300.0, 150.0));
        b.moved((100.4, 50.0));
        // Ťahanie doľava nahor a cez dva monitory.
        assert_eq!(sides(b.sel.unwrap()), [100.0, 50.0, 300.0, 150.0]);
        assert!(b.up());
        b.down((200.0, 100.0));
        b.moved((2000.0, 100.0));
        assert_eq!(sides(b.sel.unwrap()), [200.0, 50.0, 400.0, 150.0]);
        assert!(!b.up(), "posun nie je nový výber");
        // Roh cez opačný roh: výber sa preklopí.
        b.down((400.0, 150.0));
        b.moved((150.0, 20.0));
        assert_eq!(sides(b.sel.unwrap()), [150.0, 20.0, 200.0, 50.0]);
        b.moved((120.0, 10.0));
        assert_eq!(sides(b.sel.unwrap()), [120.0, 10.0, 200.0, 50.0]);
        b.up();
        // Klik vedľa výber nezruší.
        b.down((10.0, 190.0));
        b.up();
        assert!(b.sel.is_some());
    }

    #[test]
    fn marks_are_added_undone_and_numbered() {
        let mut b = board();
        b.sel = Some(rect(0.0, 0.0, 200.0, 200.0));
        b.tool = Some(Tool::Number);
        for x in [50.0, 80.0] {
            b.down((x, 50.0));
            b.up();
        }
        assert_eq!(b.marks.iter().map(|m| &*m.text).collect::<Vec<_>>(), ["1", "2"]);
        b.undo();
        b.tool = Some(Tool::Line);
        b.down((50.0, 50.0));
        b.up();
        assert_eq!(b.marks.len(), 1, "čiara bez ťahania sa nepočíta");
        b.tool = Some(Tool::Text);
        b.down((50.0, 50.0));
        assert!(b.typing);
        b.end_text();
        assert!(!b.typing && b.marks.len() == 1, "prázdny text sa zahodí");
    }

    #[test]
    fn blur_keeps_no_detail() {
        let b = board();
        let (w, h, px) = b.screen.mosaic(&rect(0.0, 0.0, 25.0, 10.0), 10);
        assert_eq!((w, h, px.len()), (3, 1, 12));
        // Stĺpce 0 až 9 majú priemer 4, posledný štvorec je užší.
        assert_eq!((px[0], px[4], px[8], px[11]), (4, 14, 22, 255));
    }

    #[test]
    fn panel_stays_on_its_monitor() {
        let m = rect(250.0, 0.0, 1000.0, 800.0);
        let size = (400.0, 80.0);
        assert_eq!(beside(&rect(300.0, 100.0, 600.0, 200.0), size, 10.0, &m), (500.0, 310.0));
        assert_eq!(beside(&rect(300.0, 400.0, 600.0, 380.0), size, 10.0, &m), (500.0, 310.0));
        // Celá obrazovka: dovnútra dole.
        assert_eq!(beside(&m, size, 10.0, &m), (850.0, 710.0));
        assert_eq!(beside(&rect(250.0, 100.0, 50.0, 50.0), size, 10.0, &m).0, 250.0);
        assert_eq!((reading_scale(100.0, 50.0, 1000.0), reading_scale(2000.0, 50.0, 1000.0)), (3.0, 0.5));
    }

    /// Nakreslí výber s nástrojmi na skutočnú snímku, výsledok uloží do dočasného priečinka a prečíta z neho text.
    #[test]
    #[ignore]
    fn pc_shot_preview() {
        unsafe {
            _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            use windows::Win32::UI::HiDpi::*;
            _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        let hwnd = window(w!("OstroSkuska"), Some(pin_proc), &rect(0.0, 0.0, 10.0, 10.0)).unwrap();
        let g = Gfx::new(true).unwrap();
        let surf = Surface::new(&g, hwnd, 10, 10).unwrap();
        let p = surf.painter(&g);
        // Vlastný obsah, nie plocha používateľa.
        let (w, h) = (1400u32, 800u32);
        let px = p
            .pixels(w, h, || {
                p.place(0.0, 0.0, 1.0);
                p.fill(rect(0.0, 0.0, 1400.0, 800.0), 0.0, rgb(0xf4f4f0));
                let t = "Príliš žltý kôň úpel ďábelské ódy. Ľúbezná šťuka.";
                p.text(t, rect(330.0, 210.0, 800.0, 40.0), Font::Regular, 20.0, Align::Left, rgb(0x111111));
                p.text("Heslo: tajne123", rect(330.0, 260.0, 800.0, 40.0), Font::Regular, 20.0, Align::Left, rgb(0x111111));
            })
            .unwrap();
        let image = p.bitmap(w, h, &px).unwrap();
        let mut b = Board::new(THEMES[0], Screen { at: (0, 0), w, h, px }, vec![(rect(0.0, 0.0, 1400.0, 800.0), 1.0)], Mode::Tools);
        b.sel = Some(rect(300.0, 180.0, 800.0, 400.0));
        let text = read(&b.result(&p, &image, 2.0).unwrap(), "sk").unwrap();
        println!("OCR: {text}");
        assert!(text.contains("žltý kôň") && text.contains("šťuka"), "{text}");
        for (i, (t, ..)) in tools().into_iter().enumerate() {
            (b.tool, b.color) = (Some(t), i % 6);
            let x = 340.0 + 90.0 * i as f32;
            let (from, to) = match t {
                Tool::Blur => ((390.0, 262.0), (500.0, 300.0)),
                Tool::Cover => ((330.0, 212.0), (420.0, 244.0)),
                _ => ((x, 340.0), (x + 70.0, 420.0)),
            };
            b.down(from);
            b.moved((to.0, from.1 + 10.0));
            b.moved(to);
            if t == Tool::Text {
                b.marks.last_mut().unwrap().text = "Pozri\nsem".into();
            }
            b.up();
            b.end_text();
        }
        let wic = picture::factory().unwrap();
        let out = |name: &str| std::env::temp_dir().join(format!("ostro-snimka-{name}.png"));
        // Pod prekrytím nesmie po písmenách ostať žiadna stopa.
        let px = b.result(&p, &image, 1.0).unwrap();
        let under = |px: &picture::Pixels| {
            let row = |y: u32| px.2[((y * px.0 + 30) * 4) as usize..((y * px.0 + 120) * 4) as usize].to_vec();
            let all: Vec<u8> = (32..64).flat_map(row).collect();
            all.chunks(4).map(<[u8]>::to_vec).collect::<std::collections::HashSet<_>>().len()
        };
        let marks = std::mem::take(&mut b.marks);
        assert!(under(&b.result(&p, &image, 1.0).unwrap()) > 1, "pod prekrytím má byť text");
        b.marks = marks;
        assert_eq!(under(&px), 1);
        picture::save_pixels(&wic, &px, &out("vysledok"), false).unwrap();
        for (name, ask) in [("okno", false), ("otazka", true)] {
            b.ask = ask;
            let mut ui = Ui { mouse: Some((880.0, 640.0)), ..Default::default() };
            let px = p
                .pixels(w, h, || {
                    // Druhé kreslenie už pozná miesta tlačidiel.
                    b.draw(&p, &mut ui, &image, true);
                    b.draw(&p, &mut ui, &image, true);
                })
                .unwrap();
            picture::save_pixels(&wic, &(w, h, px), &out(name), false).unwrap();
        }
        // Nové stránky nastavení.
        let mut set = Settings::default();
        (set.keys[1], set.keys[6]) = ((0, 0), set.keys[3]);
        let mut taken = [false; crate::keys::N];
        taken[5] = true;
        use crate::settings_ui::{self, State};
        set.skin_mut(crate::settings::DOCK).theme = 7;
        set.skin_mut(crate::settings::FILES).theme = 4;
        set.skin_mut(crate::settings::GAME).look_mut().on = true;
        set.skin_mut(crate::settings::TASKS).light = true;
        set.skin_mut(crate::settings::FILES).light = true;
        let colors = settings_ui::COLORS_AT;
        let pages = [
            (8, 0, "nastavenia"),
            (9, 0, "skratky"),
            (2, 0, "temy"),
            (colors, 0, "farby-ostrov"),
            (colors, crate::settings::FILES, "farby-subory"),
            (colors, crate::settings::GAME, "farby-pas"),
        ];
        for (section, area, name) in pages {
            let (settings, k) = (&set, 1.5);
            let (part, autostart, takes, sample, previews, links) = (0, true, [true; 2], None, &[][..], &[][..]);
            let st =
                State { settings, section, part, area, autostart, takes, sample, k, previews, links, taken, catch: Some((2, false)) };
            let (w, h) = ((settings_ui::W * k) as u32, (settings_ui::H * k) as u32);
            let px = p.pixels(w, h, || settings_ui::draw(&p, &mut Ui::default(), &st)).unwrap();
            picture::save_pixels(&wic, &(w, h, px), &out(name), false).unwrap();
        }
        unsafe { _ = DestroyWindow(hwnd) };
    }
}
