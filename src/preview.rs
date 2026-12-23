//! Náhľad súborov bez okna: čítanie obrázkov, textu, PDF a videa na vlákne, zalomenie a farby kódu, veľkosť strán.
use crate::browse::Entry;
use crate::hook::hidden;
use crate::jobs::{long, why};
use crate::lang::tr;
use crate::picture::Pixels;
use crate::wallpaper::Video;
use crate::{find, gfx, picture, shell};
use std::fs::File;
use std::io::Read;
use std::ops::Range;
use std::path::Path;
use std::sync::mpsc::Receiver;
use windows::Data::Pdf::*;
use windows::Storage::Streams::*;
use windows::Win32::Foundation::{ERROR_WRONG_PASSWORD, POINT};
use windows::Win32::Graphics::Direct2D::Common::D2D_COLOR_F;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::WinRT::Pdf::*;
use windows::Win32::System::WinRT::*;
use windows::core::{HSTRING, Interface, Result};

/// Objekt Windows, ktorý sa smie používať z viacerých vlákien, iba o tom Rust nevie.
pub struct Sent<T>(pub T);
unsafe impl<T> Send for Sent<T> {}

/// Čo vlákno prečítalo.
pub enum Loaded {
    /// Skutočné rozmery, obrázok (veľký je zmenšený) a či je niekde priesvitný.
    Image((u32, u32), Pixels, bool),
    Text(Text),
    /// Rozmery strán v bodoch 1/96 palca.
    Pdf(Vec<(f32, f32)>),
    /// Strana, žiadaná šírka a obrázok, ak sa podaril.
    Page(usize, u32, Option<Pixels>),
    Video(Sent<Video>),
    /// Prečo sa nedá zobraziť.
    No(String),
}

#[derive(PartialEq, Debug)]
enum Kind {
    Image,
    Pdf,
    Video,
    Text,
}

/// Cez Windows sa otvára iba to, čo sa tak volá. Ostatné sa číta ako text.
fn kind(ext: &str) -> Kind {
    match ext {
        "JPG" | "JPEG" | "JPE" | "JFIF" | "PNG" | "GIF" | "BMP" | "DIB" | "ICO" | "TIF" | "TIFF" | "WEBP" | "HEIC"
        | "HEIF" | "AVIF" | "JXR" | "WDP" | "DDS" | "DNG" | "CR2" | "CR3" | "NEF" | "ARW" | "ORF" | "RW2" | "RAF" => {
            Kind::Image
        }
        "PDF" => Kind::Pdf,
        "MP4" | "M4V" | "MOV" | "WMV" | "MKV" | "WEBM" | "AVI" | "MPG" | "MPEG" | "M2TS" | "MTS" | "3GP" => Kind::Video,
        _ => Kind::Text,
    }
}

pub fn is_text(path: &Path) -> bool {
    kind(&Entry { name: path.into(), size: 0, time: 0, attr: 0, tag: 0, other: (0, 0) }.ext()) == Kind::Text
}

/// Telo vlákna jedného náhľadu. Po prečítaní kreslí strany PDF, o ktoré si okno povie, a skončí, keď sa náhľad zavrie.
pub fn serve(
    path: &Path,
    gpu: Sent<ID3D11Device>,
    wake: (isize, u32),
    pages: Receiver<(usize, u32)>,
    say: impl Fn(Loaded),
) {
    // Bez `CoUninitialize`: video a PDF by prišli o prostredie, kým ich okno ešte drží.
    unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
    let kind = kind(&Entry { name: path.into(), size: 0, time: 0, attr: 0, tag: 0, other: (0, 0) }.ext());
    let mut pdf = None;
    let mut load = || match kind {
        Kind::Image => image(path)
            .map_err(|_| tr("Obrázok je poškodený, príliš veľký, alebo na jeho formát chýba doplnok Windows").into()),
        Kind::Text => text(path, &crate::browse::label(path)),
        Kind::Video => {
            Video::open(&gpu.0, path.as_os_str(), Some(wake)).map(|v| Loaded::Video(Sent(v))).map_err(|e| e.message())
        }
        Kind::Pdf => open_pdf(path).and_then(|(d, sizes)| {
            pdf = Some((d, gfx::device(D3D_DRIVER_TYPE_WARP).map_err(|e| e.message())?));
            Ok(Loaded::Pdf(sizes))
        }),
    };
    // Prečo sa súbor nedá otvoriť, povie Windows presnejšie než čítanie obrázka.
    let ready = || {
        let path = shell::exact(path).map_err(|e| e.message())?;
        File::open(long(&path)).map_err(|e| why(&e)).map(|_| ())
    };
    say(ready().and_then(|_| load()).unwrap_or_else(Loaded::No));
    for (n, width) in pages {
        if let Some((d, gpu)) = &pdf {
            say(Loaded::Page(n, width, page(gpu, d, n, width).ok()));
        }
    }
}

// --- Obrázky a PDF ---

fn image(path: &Path) -> Result<Loaded> {
    let wic = picture::factory()?;
    let (size, px) = picture::upright(&wic, &picture::from_file(&wic, &long(path))?)?;
    let clear = px.2.as_chunks::<4>().0.iter().any(|c| c[3] != 255);
    Ok(Loaded::Image(size, px, clear))
}

fn open_pdf(path: &Path) -> std::result::Result<(PdfDocument, Vec<(f32, f32)>), String> {
    let open = || {
        let s: IRandomAccessStream = unsafe { CreateRandomAccessStreamOnFile(&HSTRING::from(path), 0)? };
        let d = PdfDocument::LoadFromStreamAsync(&s)?.join()?;
        let size = |n| d.GetPage(n)?.Size().map(|s| (s.Width.max(1.0), s.Height.max(1.0)));
        let sizes = (0..d.PageCount()?).map(size).collect::<Result<Vec<_>>>()?;
        Ok((d, sizes))
    };
    open().map_err(|e: windows::core::Error| match e.code() {
        c if c == ERROR_WRONG_PASSWORD.to_hresult() => tr("PDF je chránené heslom").into(),
        _ => tr("PDF je poškodené alebo sa nedá prečítať").into(),
    })
}

/// Kreslí na zariadenie vlákna. `RenderToStreamAsync` si robí vlastné a jeho ovládač potom zhodí končiaci proces.
fn page((gpu, dc): &(ID3D11Device, ID3D11DeviceContext), d: &PdfDocument, n: usize, width: u32) -> Result<Pixels> {
    let page = d.GetPage(n as u32)?;
    let size = page.Size()?;
    let height = ((width as f32 * size.Height / size.Width).round() as u32).max(1);
    let how = PDF_RENDER_PARAMS {
        DestinationWidth: width,
        DestinationHeight: height,
        BackgroundColor: D2D_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 },
        IgnoreHighContrast: 1,
        ..Default::default()
    };
    let mut desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        ..Default::default()
    };
    unsafe {
        let (mut drawn, mut read) = (None, None);
        gpu.CreateTexture2D(&desc, None, Some(&mut drawn))?;
        (desc.Usage, desc.BindFlags, desc.CPUAccessFlags) = (D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32);
        gpu.CreateTexture2D(&desc, None, Some(&mut read))?;
        let (drawn, read) = (drawn.unwrap(), read.unwrap());
        let pen = PdfCreateRenderer(&gpu.cast::<IDXGIDevice>()?)?;
        pen.RenderPageToSurface(&page, &drawn.cast::<IDXGISurface>()?, POINT::default(), Some(&how))?;
        dc.CopyResource(&read, &drawn);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        dc.Map(&read, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
        let row =
            |y| std::slice::from_raw_parts((m.pData as *const u8).add(y * m.RowPitch as usize), width as usize * 4);
        let px = (0..height as usize).flat_map(row).copied().collect();
        dc.Unmap(&read, 0);
        Ok((width, height, px))
    }
}

/// Najviac pixelov jednej strany PDF, veľmi priblížená sa už iba zväčšuje.
const PAGE_PIXELS: f32 = 8e6;
/// Väčšiu stranu bitmapy grafika neprijme.
const SIDE: f32 = 16384.0;

/// Strany pod sebou, obrázok je jediná. Rozmery sú v jednotkách strany, na obrazovke ich je `scale` pixelov.
pub struct Sheet {
    pub pages: Vec<(f32, f32)>,
    pub pdf: bool,
    pub scale: f64,
    /// Mierka sa mení s oknom.
    pub fit: bool,
}

impl Sheet {
    const GAP: f64 = 12.0;

    pub fn new(pages: Vec<(f32, f32)>, pdf: bool) -> Self {
        Self { pages, pdf, scale: 1.0, fit: true }
    }

    fn wide(&self) -> f64 {
        self.pages.iter().map(|p| p.0 as f64).fold(1.0, f64::max)
    }

    /// Celý obsah v pixeloch.
    pub fn size(&self) -> (f64, f64) {
        let h: f64 = self.pages.iter().map(|p| p.1 as f64 + Self::GAP).sum();
        (self.wide() * self.scale, (h - Self::GAP) * self.scale)
    }

    /// Obrázok sa zmestí celý a nezväčší sa, PDF je na šírku okna, najviac o polovicu väčšie než na papieri.
    pub fn fitting(&self, view: (f64, f64), k: f64) -> f64 {
        let wide = view.0 / self.wide();
        match self.pages.first() {
            Some(p) if !self.pdf => wide.min(view.1 / p.1 as f64).min(1.0),
            _ => wide.min(1.5 * k),
        }
    }

    /// Zmení mierku tak, aby bod `at` okna ostal na mieste. Vráti nový posun.
    pub fn zoom(&mut self, to: f64, at: (f64, f64), top: (f64, f64), view: (f64, f64), k: f64) -> (f64, f64) {
        let least = self.fitting(view, k).min(0.1 * k);
        let to = to.clamp(least, if self.pdf { 6.0 * k } else { 16.0 });
        let by = to / self.scale;
        (self.scale, self.fit) = (to, false);
        ((top.0 + at.0) * by - at.0, (top.1 + at.1) * by - at.1)
    }

    /// Strany, ktoré vidno: poradie, miesto v obsahu, šírka a výška v pixeloch.
    pub fn seen(&self, top: f64, view: f64) -> Vec<(usize, f64, f64, f64, f64)> {
        let (all, mut y, mut out) = (self.size().0, 0.0, Vec::new());
        for (i, p) in self.pages.iter().enumerate() {
            let (w, h) = (p.0 as f64 * self.scale, p.1 as f64 * self.scale);
            if y >= top + view {
                break;
            }
            if y + h > top {
                out.push((i, (all - w) / 2.0, y, w, h));
            }
            y += h + Self::GAP * self.scale;
        }
        out
    }

    /// V akej šírke sa má strana PDF nakresliť.
    pub fn sharp(&self, n: usize) -> u32 {
        let (w, h) = self.pages[n];
        let k = (self.scale as f32).min((PAGE_PIXELS / (w * h)).sqrt()).min(SIDE / w.max(h));
        (w * k).round().max(1.0) as u32
    }
}

// --- Text a kód ---

/// Dlhší súbor ukáže iba svoj začiatok.
pub const TEXT: u64 = 2 << 20;
/// Dlhší riadok ostane bez farieb, zisťovali by sa pri každom jeho zalomenom kúsku znova.
const LONG: usize = 4 << 10;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Ink {
    Plain,
    Word,
    /// Reťazec alebo číslo.
    Value,
    Note,
}

/// Čo treba o jazyku vedieť, aby sa dal farebne odlíšiť. Presný rozbor to nie je.
// shortcut: reťazec sa končí s riadkom, viacriadkový (Python, JS) má farbu iba na prvom. Doplniť, keby to niekomu prekážalo.
#[derive(Debug)]
struct Code {
    ext: &'static str,
    line: &'static [&'static str],
    block: Option<(&'static str, &'static str)>,
    quotes: &'static str,
    tags: bool,
}

const C: Code = Code {
    ext: " C H CPP HPP CC CXX HXX CS JAVA JS MJS CJS JSX TS TSX GO SWIFT KT KTS PHP DART SCALA HLSL GLSL SCSS LESS JSON JSONC ",
    line: &["//"],
    block: Some(("/*", "*/")),
    quotes: "\"'`",
    tags: false,
};

const CODE: [Code; 9] = [
    C,
    // Apostrof je v Ruste aj životnosť, nie iba znak.
    Code { ext: " RS ", quotes: "\"", ..C },
    Code { ext: " CSS ", line: &[], ..C },
    Code {
        ext: " PY SH BASH ZSH RB PL R TOML YAML YML CONF CFG CMAKE MK GITIGNORE DOCKERFILE MAKEFILE ",
        line: &["#"],
        block: None,
        ..C
    },
    Code { ext: " PS1 PSM1 PSD1 ", line: &["#"], block: Some(("<#", "#>")), ..C },
    Code { ext: " SQL LUA ", line: &["--"], ..C },
    Code { ext: " INI REG INF ", line: &[";", "#"], block: None, quotes: "\"", ..C },
    Code { ext: " BAT CMD ", line: &["rem ", "REM ", "::"], block: None, quotes: "\"", ..C },
    Code {
        ext: " HTML HTM XML SVG XAML VUE XSL XSD CSPROJ RESX PLIST ",
        line: &[],
        block: Some(("<!--", "-->")),
        quotes: "\"",
        tags: true,
    },
];

/// Slová, ktoré majú význam aspoň v jednom z bežných jazykov.
const WORDS: &str = " abstract and as async await bool boolean break case catch char class const continue def default \
    del delete do double elif else end enum export extends extern False false final finally float fn for foreach from \
    func function global go if impl implements import in include instanceof int interface is lambda let local long \
    loop match mod module move mut namespace new nil None not null nullptr of or override package param pass private \
    protected pub public raise readonly ref return self Self short signed sizeof static str string struct super \
    switch template then this throw throws trait True true try type typedef typeof undefined union unsafe unsigned \
    use using var virtual void volatile when where while with yield \
    SELECT FROM WHERE INSERT INTO UPDATE DELETE CREATE TABLE JOIN LEFT INNER ON GROUP ORDER BY AND OR NOT NULL VALUES SET ";

impl Code {
    /// Rozdelí riadok na farebné časti. `open` = začína sa vnútri komentára, vráti aj to, či v ňom končí.
    fn paint(&self, s: &str, mut open: bool) -> (Vec<(Range<usize>, Ink)>, bool) {
        let mut out: Vec<(Range<usize>, Ink)> = Vec::new();
        let mut i = 0;
        while i < s.len() {
            let rest = &s[i..];
            let c = rest.chars().next().expect("nie je koniec");
            let word = |c: char| c.is_alphanumeric() || c == '_';
            // `#` uprostred slova, napríklad vo farbe alebo v adrese, komentár nezačína.
            let note = |m: &str| {
                rest.starts_with(m) && (m != "#" || s[..i].chars().next_back().is_none_or(char::is_whitespace))
            };
            let (n, ink) = match self.block {
                Some((_, end)) if open => {
                    let at = rest.find(end).map(|e| e + end.len());
                    open = at.is_none();
                    (at.unwrap_or(rest.len()), Ink::Note)
                }
                Some((start, _)) if rest.starts_with(start) => {
                    open = true;
                    (start.len(), Ink::Note)
                }
                _ if self.line.iter().any(|m| note(m)) => (rest.len(), Ink::Note),
                _ if self.quotes.contains(c) => (quoted(rest, c), Ink::Value),
                _ if word(c) => {
                    let n = rest.find(|c| !word(c)).unwrap_or(rest.len());
                    let tag = self.tags && (s[..i].ends_with('<') || s[..i].ends_with("</"));
                    let known = || !self.tags && WORDS.contains(&format!(" {} ", &rest[..n]));
                    match () {
                        _ if c.is_ascii_digit() => (n, Ink::Value),
                        _ if tag || known() => (n, Ink::Word),
                        _ => (n, Ink::Plain),
                    }
                }
                _ => (c.len_utf8(), Ink::Plain),
            };
            match out.last_mut() {
                Some(l) if l.1 == ink => l.0.end = i + n,
                _ => out.push((i..i + n, ink)),
            }
            i += n;
        }
        (out, open)
    }
}

/// Dĺžka reťazca aj s úvodzovkami, neukončený siaha po koniec riadka.
fn quoted(s: &str, q: char) -> usize {
    let mut skip = false;
    for (i, c) in s.char_indices().skip(1) {
        match c {
            _ if skip => skip = false,
            '\\' => skip = true,
            _ if c == q => return i + c.len_utf8(),
            _ => {}
        }
    }
    s.len()
}

/// Kúsok riadka na jednom riadku obrazovky.
#[derive(Clone, Copy, Debug)]
pub struct Row {
    pub line: u32,
    from: u32,
    to: u32,
}

pub struct Text {
    text: String,
    /// Kde sa riadok začína a či je to vnútri komentára.
    lines: Vec<(u32, bool)>,
    code: Option<&'static Code>,
    pub rows: Vec<Row>,
    /// Koľko znakov sa zmestí na riadok, podľa toho je text zalomený.
    cols: usize,
    /// Súbor pokračuje.
    pub cut: bool,
}

/// Koľko miesta zaberie znak v písme s rovnako širokými znakmi.
fn cells(c: char) -> usize {
    match c as u32 {
        0x300..=0x36f | 0x200d | 0xfe00..=0xfe0f => 0,
        0x1100..=0x115f | 0x2e80..=0xa4cf | 0xac00..=0xd7a3 | 0xf900..=0xfaff | 0xfe30..=0xfe6f => 2,
        0xff00..=0xff60 | 0xffe0..=0xffe6 | 0x1f300..=0x1faff | 0x20000..=0x3fffd => 2,
        _ => 1,
    }
}

fn text(path: &Path, name: &str) -> std::result::Result<Loaded, String> {
    let mut b = Vec::new();
    let r = File::open(long(path)).and_then(|f| f.take(TEXT + 1).read_to_end(&mut b));
    r.map_err(|e| why(&e))?;
    let cut = b.len() as u64 > TEXT;
    b.truncate(TEXT as usize);
    let t = Text::new(&b, name, cut).ok_or(tr("Tento typ súboru sa tu nedá zobraziť"))?;
    Ok(Loaded::Text(t))
}

impl Text {
    /// `None` = nie je to text.
    pub fn new(b: &[u8], name: &str, cut: bool) -> Option<Self> {
        let head = [b.first(), b.get(1)].map(|x| x.copied().unwrap_or(0));
        if !matches!(head, [0xff, 0xfe] | [0xfe, 0xff]) && b.iter().take(64 << 10).any(|c| *c == 0) {
            return None;
        }
        let raw = find::decode(b, head, true);
        let raw = String::from_utf8_lossy(&raw);
        let raw = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
        // Odrezaný koniec môže byť uprostred znaku.
        let raw = if cut { raw.trim_end_matches('\u{fffd}') } else { raw };
        let (mut text, mut col) = (String::with_capacity(raw.len()), 0);
        let mut all = raw.chars().peekable();
        while let Some(c) = all.next() {
            match c {
                '\r' if all.peek() == Some(&'\n') => {}
                '\r' | '\n' => {
                    text.push('\n');
                    col = 0;
                }
                '\t' => {
                    let n = 4 - col % 4;
                    text.extend(std::iter::repeat_n(' ', n));
                    col += n;
                }
                // Skryté znaky by vedeli ukázať iný text, než aký v súbore je.
                c => {
                    text.push(if hidden(c) && cells(c) > 0 { '�' } else { c });
                    col += cells(c);
                }
            }
        }
        let ext = name.rsplit('.').next().unwrap_or(name).to_uppercase();
        let code = CODE.iter().find(|c| c.ext.contains(&format!(" {ext} ")));
        let (mut lines, mut at, mut open) = (Vec::new(), 0, false);
        for l in text.split('\n') {
            lines.push((at as u32, open));
            at += l.len() + 1;
            if let Some(c) = code {
                open = c.paint(l, open).1;
            }
        }
        // Za posledným koncom riadka už žiadny riadok nie je.
        if lines.len() > 1 && text.ends_with('\n') {
            lines.pop();
        }
        Some(Self { text, lines, code, rows: Vec::new(), cols: 0, cut })
    }

    pub fn count(&self) -> usize {
        self.lines.len()
    }

    fn line(&self, n: usize) -> &str {
        let from = self.lines[n].0 as usize;
        let to = self.lines.get(n + 1).map_or(self.text.trim_end_matches('\n').len().max(from), |l| l.0 as usize - 1);
        &self.text[from..to]
    }

    /// Zalomí text na `cols` znakov, ak ešte taký nie je. Vráti riadok, na ktorom je teraz to, čo bolo na `top`.
    pub fn wrap(&mut self, cols: usize, top: usize) -> usize {
        let cols = cols.max(10);
        if cols == self.cols {
            return top;
        }
        let was = self.rows.get(top).map_or(0, |r| r.from);
        let mut rows = Vec::with_capacity(self.lines.len());
        for n in 0..self.lines.len() {
            let (s, zero) = (self.line(n), self.lines[n].0);
            let mut add =
                |a: usize, b: usize| rows.push(Row { line: n as u32, from: zero + a as u32, to: zero + b as u32 });
            let (mut start, mut used, mut space) = (0, 0, 0);
            for (i, c) in s.char_indices() {
                // Medzera na konci riadka smie prečnievať, nevidno ju.
                if c != ' ' && used + cells(c) > cols {
                    let at = if space > start { space } else { i };
                    add(start, at);
                    (start, used) = (at, s[at..i].chars().map(cells).sum());
                }
                used += cells(c);
                if c == ' ' {
                    space = i + 1;
                }
            }
            add(start, s.len());
        }
        (self.rows, self.cols) = (rows, cols);
        self.rows.partition_point(|r| r.from <= was).saturating_sub(1)
    }

    /// Začína sa na tomto riadku obrazovky riadok súboru?
    pub fn starts(&self, r: &Row) -> bool {
        self.lines[r.line as usize].0 == r.from
    }

    /// Farebné časti riadka obrazovky a stĺpec, na ktorom sa začínajú.
    pub fn parts(&self, r: &Row) -> Vec<(usize, &str, Ink)> {
        let (s, (zero, open)) = (self.line(r.line as usize), self.lines[r.line as usize]);
        let (from, to) = ((r.from - zero) as usize, (r.to - zero) as usize);
        let all = match self.code {
            Some(c) if s.len() <= LONG => c.paint(s, open).0,
            _ => vec![(from..to, Ink::Plain)],
        };
        let mut col = 0;
        let one = |(p, ink): (Range<usize>, Ink)| {
            let (a, b) = (p.start.max(from), p.end.min(to));
            (a < b).then(|| {
                let at = col;
                col += s[a..b].chars().map(cells).sum::<usize>();
                (at, &s[a..b], ink)
            })
        };
        all.into_iter().filter_map(one).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn made(s: &str, name: &str) -> Text {
        Text::new(s.as_bytes(), name, false).unwrap()
    }

    fn shown(t: &Text) -> Vec<String> {
        t.rows.iter().map(|r| t.parts(r).iter().map(|p| p.1).collect()).collect()
    }

    #[test]
    fn text_is_cleaned_and_wrapped() {
        let mut t = made("\u{feff}a\tb\r\n\r\nabc\u{1b}d\u{202e} ❤\u{fe0f}\rx\n", "a.txt");
        assert_eq!((t.count(), t.wrap(80, 0)), (4, 0));
        assert_eq!(shown(&t), ["a   b", "", "abc�d� ❤\u{fe0f}", "x"]);
        // Láme sa za medzerou, dlhé slovo kdekoľvek a široký znak zaberie dve miesta.
        let mut t = made("jeden dva tri\nabcdefghijklmno\n中中中中中中\n0123456789 x", "a.txt");
        t.wrap(10, 0);
        assert_eq!(shown(&t), ["jeden dva ", "tri", "abcdefghij", "klmno", "中中中中中", "中", "0123456789 ", "x"]);
        assert_eq!(t.rows.iter().map(|r| t.starts(r)).filter(|x| *x).count(), 4);
        // Po zmene šírky okna ostane hore ten istý text.
        assert_eq!((t.wrap(80, 6), t.rows.len()), (3, 4));
        assert_eq!((t.wrap(10, 3), t.wrap(10, 5)), (6, 5));
        let mut t = made("", "a");
        t.wrap(80, 0);
        assert_eq!((t.count(), shown(&t)), (1, vec![String::new()]));
    }

    #[test]
    fn only_text_is_text() {
        assert!(Text::new(b"PK\x03\x04\0\0", "a.zip", false).is_none());
        let wide: Vec<u8> = "\u{feff}žltý".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut t = Text::new(&wide, "a.txt", false).unwrap();
        t.wrap(80, 0);
        assert_eq!(shown(&t), ["žltý"]);
        // Odrezané uprostred znaku.
        let mut t = Text::new(&"až".as_bytes()[..2], "a.txt", true).unwrap();
        t.wrap(80, 0);
        assert_eq!(shown(&t), ["a"]);
    }

    fn inks(s: &str, name: &str) -> Vec<(String, Ink)> {
        let mut t = made(s, name);
        t.wrap(200, 0);
        let all = t.rows.iter().flat_map(|r| t.parts(r));
        all.filter(|p| p.2 != Ink::Plain).map(|p| (p.1.to_string(), p.2)).collect()
    }

    #[test]
    fn code_has_colors() {
        let want = |v: &[(&str, Ink)]| v.iter().map(|x| (x.0.to_string(), x.1)).collect::<Vec<_>>();
        use Ink::*;
        assert_eq!(
            inks("let a1 = \"x\\\"y\"; // 5\n/* if\nif */ fn 'a 0x1f", "A.RS"),
            want(&[
                ("let", Word),
                ("\"x\\\"y\"", Value),
                ("// 5", Note),
                ("/* if", Note),
                ("if */", Note),
                ("fn", Word),
                ("0x1f", Value)
            ])
        );
        assert_eq!(inks("a#b # if", "x.py"), want(&[("# if", Note)]));
        assert_eq!(
            inks("<b id=\"1\">if</b><!-- x", "x.html"),
            want(&[("b", Word), ("\"1\"", Value), ("b", Word), ("<!-- x", Note)])
        );
        assert!(inks("if \"x\" // y", "x.txt").is_empty() && inks("# a", "Dockerfile").len() == 1);
        assert!(CODE.iter().all(|c| c.ext.starts_with(' ') && c.ext.ends_with(' ')));
    }

    #[test]
    fn wrapped_code_keeps_columns() {
        let mut t = made("let abcdef = \"dlhý text\";", "a.rs");
        t.wrap(10, 0);
        let all: Vec<_> = t.rows.iter().map(|r| t.parts(r)).collect();
        assert_eq!(all[0], [(0, "let", Ink::Word), (3, " abcdef ", Ink::Plain)][..].to_vec());
        assert_eq!(shown(&t).concat(), "let abcdef = \"dlhý text\";");
    }

    #[test]
    fn zoom_keeps_the_point() {
        let mut s = Sheet::new(vec![(1000.0, 500.0)], false);
        let view = (500.0, 500.0);
        assert_eq!(s.fitting(view, 1.0), 0.5);
        assert_eq!(Sheet::new(vec![(100.0, 50.0)], false).fitting(view, 1.0), 1.0);
        s.scale = 0.5;
        // Bod obrázka 200, 100 je na 100, 50 a tam aj ostane.
        let at = s.zoom(2.0, (100.0, 50.0), (0.0, 0.0), view, 1.0);
        assert_eq!((at, s.scale, s.fit), ((300.0, 150.0), 2.0, false));
        s.zoom(1000.0, (0.0, 0.0), at, view, 1.0);
        assert_eq!(s.scale, 16.0);
    }

    #[test]
    fn pages_are_under_each_other() {
        let mut s = Sheet::new(vec![(100.0, 200.0), (50.0, 100.0), (100.0, 200.0)], true);
        s.scale = 2.0;
        assert_eq!(s.size(), (200.0, 1048.0));
        assert_eq!(s.seen(0.0, 400.0), [(0, 0.0, 0.0, 200.0, 400.0)]);
        assert_eq!(s.seen(410.0, 300.0), [(1, 50.0, 424.0, 100.0, 200.0), (2, 0.0, 648.0, 200.0, 400.0)]);
        assert_eq!((s.sharp(0), Sheet { scale: 100.0, ..s }.sharp(0)), (200, 2000));
    }

    /// Dve strany, na prvej čierny štvorec vľavo hore, druhá je otočená.
    fn small_pdf() -> Vec<u8> {
        let draw = "0 0 0 rg 0 50 50 50 re f";
        let objects = [
            "<</Type/Catalog/Pages 2 0 R>>".to_string(),
            "<</Type/Pages/Kids[3 0 R 4 0 R]/Count 2>>".into(),
            "<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 100]/Contents 5 0 R>>".into(),
            "<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 100]/Rotate 90>>".into(),
            format!("<</Length {}>>stream\n{draw}\nendstream", draw.len()),
        ];
        let (mut out, mut table) = (String::from("%PDF-1.4\n"), String::from("0000000000 65535 f \n"));
        for (i, o) in objects.iter().enumerate() {
            table += &format!("{:010} 00000 n \n", out.len());
            out += &format!("{} 0 obj\n{o}\nendobj\n", i + 1);
        }
        let at = out.len();
        out += &format!("xref\n0 6\n{table}trailer<</Size 6/Root 1 0 R>>\nstartxref\n{at}\n%%EOF");
        out.into_bytes()
    }

    #[test]
    fn pdf_pages_are_drawn() {
        unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
        let f = std::env::temp_dir().join(format!("ostro-nahlad-{}.pdf", std::process::id()));
        std::fs::write(&f, small_pdf()).unwrap();
        let (d, sizes) = open_pdf(&f).unwrap();
        let near = |a: f32, b: f32| (a - b).abs() < 1.0;
        assert!(near(sizes[0].0, 266.7) && near(sizes[0].1, 133.3) && near(sizes[1].0, 133.3), "{sizes:?}");
        let gpu = gfx::device(D3D_DRIVER_TYPE_WARP).unwrap();
        let (w, h, px) = page(&gpu, &d, 0, 100).unwrap();
        assert_eq!((w, h), (100, 50));
        let at = |x: usize, y: usize| px[(y * 100 + x) * 4];
        assert!(at(5, 5) < 20 && at(60, 5) > 235 && at(5, 40) > 235);
        drop(d);
        std::fs::write(&f, "%PDF-1.4 nic").unwrap();
        assert!(open_pdf(&f).is_err());
        std::fs::remove_file(f).unwrap();
    }

    #[test]
    fn kinds_by_extension() {
        assert_eq!((kind("JPG"), kind("PDF"), kind("MP4")), (Kind::Image, Kind::Pdf, Kind::Video));
        // TypeScript, nie video.
        assert_eq!((kind("TS"), kind("SVG"), kind("")), (Kind::Text, Kind::Text, Kind::Text));
    }
}
