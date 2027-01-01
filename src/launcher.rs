//! Vlastná ponuka namiesto Štartu (pripnuté, najpoužívanejšie) a hľadanie appiek a súborov cez Alt+medzerník.
//! Súbory hľadá Everything, ak je v PC. Okno existuje iba kým je otvorené.
use crate::apps::{self, App, Helper};
use crate::browse::Line;
use crate::gfx::*;
use crate::icons;
use crate::lang::tr;
use crate::settings;
use crate::sources;
use crate::theme::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::os::windows::fs::MetadataExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::SetSuspendState;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::Win32::System::Threading::{CREATE_NEW_CONSOLE, CREATE_NO_WINDOW};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, PWSTR, Result, w};

/// Časovač, po ktorom sa dopyt na práve spustené Everything zopakuje.
pub const T_FIND: usize = 21;

const WIDE: f32 = 700.0;
const BAR: f32 = 68.0;
const ROW: f32 = 52.0;
const SHOWN: usize = 7;
const FOOT: f32 = 32.0;
const CELL: f32 = (WIDE - 24.0) / 6.0;
const TILE: f32 = 90.0;
const HEAD: f32 = 28.0;
/// Spodok ponuky s menom a vypínaním.
const BOTTOM: f32 = 58.0;
/// Výška nápovedy namiesto pripnutých, kým žiadne nie sú.
const HINT: f32 = 40.0;
const PINS: &str = "ponuka.txt";
/// Posledný hľadaný text aj po reštarte.
const LAST: &str = "hladanie.txt";
/// Koľko súborov si vypýtať od Everything a koľko z nich ukázať.
const ASK: u32 = 200;
const FILES: usize = 30;
/// Tlačidlá ponuky majú čísla nad všetkými položkami.
const BUTTON: usize = 10_000;

thread_local! {
    /// Odpoveď Everything: číslo dopytu a súbory. Príde uprostred posielania dopytu, preto sa iba odloží.
    static FOUND: RefCell<Option<(u32, Vec<PathBuf>)>> = const { RefCell::new(None) };
    /// Naposledy hľadaný text, kým Ostro beží.
    static TYPED: RefCell<Option<String>> = const { RefCell::new(None) };
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Sys {
    Lock,
    Sleep,
    Restart,
    Off,
    SignOut,
}

/// Poradie tlačidiel v ponuke a anglický názov, podľa ktorého sa dá tiež hľadať.
const SYSTEM: [(Sys, &str, &str, &str); 5] = [
    (Sys::Lock, "Zamknúť", "lock", icons::LOCK),
    (Sys::Sleep, "Uspať", "sleep", icons::MOON),
    (Sys::Restart, "Reštartovať", "restart", icons::RELOAD),
    (Sys::Off, "Vypnúť počítač", "shutdown", icons::POWER),
    (Sys::SignOut, "Odhlásiť sa", "sign out", icons::RIGHT),
];

impl Sys {
    fn info(self) -> &'static (Sys, &'static str, &'static str, &'static str) {
        &SYSTEM[SYSTEM.iter().position(|s| s.0 == self).unwrap_or(0)]
    }

    /// Po týchto sa neuložená práca môže stratiť, chcú druhé potvrdenie.
    fn risky(self) -> bool {
        matches!(self, Sys::Restart | Sys::Off | Sys::SignOut)
    }

    fn run(self) {
        let off = |arg: &[&str]| {
            let exe = apps::system_dir().join("shutdown.exe");
            _ = std::process::Command::new(exe).args(arg).creation_flags(CREATE_NO_WINDOW.0).spawn();
        };
        match self {
            Sys::Lock => unsafe { _ = LockWorkStation() },
            Sys::Sleep => unsafe { _ = SetSuspendState(0, 0, 0) },
            Sys::Restart => off(&["/r", "/t", "0"]),
            Sys::Off => off(&["/s", "/t", "0"]),
            Sys::SignOut => off(&["/l"]),
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
enum Kind {
    App,
    File,
    Folder,
    /// Priečinok, ktorého obsah sa práve prezerá.
    Here,
    Calc,
    Url,
    Web,
    Sys(Sys),
    Shell,
    Setting,
    /// Otvorené okno.
    Window(isize),
    /// Ukončenie všetkých procesov zo súboru `path`.
    Kill,
    Bookmark,
    /// Položka histórie schránky.
    Clip(u64),
}

/// Zdroje, ktoré sa načítajú až pri prvom dopyte a platia do zavretia okna.
#[derive(Default)]
struct Extra {
    windows: Vec<(isize, String, PathBuf)>,
    processes: Vec<(u32, PathBuf)>,
    bookmarks: Vec<(String, String)>,
    /// Číslo, náhľad a text na hľadanie.
    clips: Vec<(u64, String, String)>,
    loaded: (bool, bool),
}

impl Extra {
    fn load(&mut self, q: &str) {
        if q.starts_with("kill ") {
            if !std::mem::replace(&mut self.loaded.1, true) {
                self.processes = sources::processes();
            }
        } else if !q.is_empty() && !std::mem::replace(&mut self.loaded.0, true) {
            self.windows = sources::windows();
            self.bookmarks = sources::bookmarks();
        }
    }
}

#[derive(Clone)]
struct Row {
    kind: Kind,
    name: String,
    sub: String,
    /// Cesta, pri webe adresa a pri príkaze jeho text.
    path: PathBuf,
}

fn made(kind: Kind, name: impl Into<String>, sub: impl Into<String>, path: impl Into<PathBuf>) -> Row {
    Row { kind, name: name.into(), sub: sub.into(), path: path.into() }
}

type Loaded = Arc<Mutex<Vec<(PathBuf, Option<Vec<u8>>)>>>;

pub struct Launcher {
    hwnd: HWND,
    surf: Surface,
    /// Ponuka z docku, inak iba vyhľadávanie.
    menu: bool,
    query: String,
    /// To isté s kurzorom a výberom.
    line: Line,
    /// Vodorovné miesto kurzora pred každým znakom, z posledného kreslenia.
    stops: Vec<f32>,
    /// Myšou sa práve vyberá text.
    selecting: bool,
    rows: Vec<Row>,
    files: Vec<PathBuf>,
    pins: Vec<Row>,
    top: Vec<Row>,
    used: HashMap<String, u32>,
    extra: Extra,
    selected: usize,
    scroll: usize,
    hits: Vec<(Rect, usize)>,
    pics: HashMap<PathBuf, Option<ID2D1Bitmap1>>,
    want: Sender<PathBuf>,
    loaded: Loaded,
    seq: u32,
    started: bool,
    mouse: (i32, i32),
    /// Tlačidlo ponuky pod myšou.
    over: Option<usize>,
    /// Vypnutie alebo reštart, ktorý čaká na druhé potvrdenie.
    confirm: Option<Kind>,
    mon: RECT,
    k: f32,
    view: HWND,
}

/// Čo má appka urobiť po správe od okna.
pub enum Done {
    Keep,
    Close,
    /// Skopírovať položku histórie schránky a zavrieť.
    Copy(u64),
}

/// Aktivácia a odpoveď Everything prichádzajú aj počas práce appky, tie sa tu iba prepošlú do radu.
extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ACTIVATE if wp.0 as u32 & 0xffff == WA_INACTIVE => unsafe {
            _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        },
        // Alt by inak zapol systémové menu okna a zožral ďalšie klávesy.
        WM_SYSCOMMAND if wp.0 as u32 & 0xfff0 == SC_KEYMENU => return LRESULT(0),
        // Nad poľom je kurzor na písanie.
        WM_SETCURSOR => unsafe {
            let mut at = POINT::default();
            let over = GetCursorPos(&mut at).is_ok() && ScreenToClient(hwnd, &mut at).as_bool();
            let text = over && (at.y as f32) < BAR * GetDpiForWindow(hwnd) as f32 / 96.0;
            SetCursor(LoadCursorW(None, if text { IDC_IBEAM } else { IDC_ARROW }).ok());
            return LRESULT(1);
        },
        WM_COPYDATA => {
            let data = unsafe { &*(lp.0 as *const COPYDATASTRUCT) };
            if data.lpData.is_null() {
                return LRESULT(0);
            }
            let b = unsafe { std::slice::from_raw_parts(data.lpData.cast::<u8>(), data.cbData as usize) };
            FOUND.set(Some((data.dwData as u32, parse(b))));
            unsafe { _ = PostMessageW(Some(hwnd), WM_APP, WPARAM(0), LPARAM(0)) };
            return LRESULT(1);
        }
        _ => return crate::wndproc(hwnd, msg, wp, lp),
    }
    LRESULT(0)
}

/// `EVERYTHING_IPC_LIST`: 7 čísel hlavičky, potom položky (príznaky, miesto názvu, miesto cesty).
fn parse(b: &[u8]) -> Vec<PathBuf> {
    let num = |at: usize| b.get(at..at + 4).map(|x| u32::from_le_bytes(x.try_into().unwrap()) as usize);
    let text = |at: usize| {
        let units = b.get(at..).unwrap_or_default().as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c));
        String::from_utf16_lossy(&units.take_while(|c| *c != 0).collect::<Vec<_>>())
    };
    let n = num(20).unwrap_or(0).min(ASK as usize);
    (0..n)
        .filter_map(|i| {
            let (name, dir) = (text(num(28 + 12 * i + 4)?), text(num(28 + 12 * i + 8)?));
            (!name.is_empty() && !dir.is_empty()).then(|| Path::new(&dir).join(name))
        })
        .collect()
}

fn rot13(s: &str) -> String {
    let turn = |c: char, a: u8| ((c as u8 - a + 13) % 26 + a) as char;
    s.chars()
        .map(|c| match c {
            'a'..='z' => turn(c, b'a'),
            'A'..='Z' => turn(c, b'A'),
            _ => c,
        })
        .collect()
}

/// Koľkokrát bola ktorá appka spustená, podľa toho, čo si vedie samo Windows (UserAssist).
fn usage() -> HashMap<String, u32> {
    let mut out = HashMap::new();
    let path = w!(
        "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\UserAssist\\{CEBFF5CD-ACE2-4F4F-9178-9926F41749EA}\\Count"
    );
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, path, None, KEY_READ, &mut key).is_err() {
            return out;
        }
        for i in 0.. {
            let (mut name, mut data) = ([0u16; 512], [0u8; 128]);
            let (mut n, mut size) = (name.len() as u32, data.len() as u32);
            let name_at = Some(PWSTR(name.as_mut_ptr()));
            let r = RegEnumValueW(key, i, name_at, &mut n, None, None, Some(data.as_mut_ptr()), Some(&mut size));
            if r == ERROR_NO_MORE_ITEMS {
                break;
            }
            if r.is_ok() && size >= 8 {
                let id = rot13(&String::from_utf16_lossy(&name[..n as usize])).to_lowercase();
                out.insert(id, u32::from_le_bytes(data[4..8].try_into().unwrap()));
            }
        }
        _ = RegCloseKey(key);
    }
    out
}

fn row(a: &App) -> Row {
    made(Kind::App, a.name.clone(), tr("Aplikácia"), a.path.clone())
}

fn file_row(p: &Path, folder: bool) -> Row {
    let name = p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned();
    let sub = p.parent().map(|d| d.display().to_string()).unwrap_or_default();
    made(if folder { Kind::Folder } else { Kind::File }, name, sub, p)
}

/// Písaná cesta rozdelená na priečinok a zvyšok. Iba disky, sieťová cesta by pri každom písmene mohla zamrznúť.
fn split_path(q: &str) -> Option<(String, &str)> {
    let b = q.as_bytes();
    let drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/');
    if !drive {
        return None;
    }
    let at = q.rfind(['\\', '/'])? + 1;
    Some((q[..at].replace('/', "\\"), &q[at..]))
}

/// Obsah priečinka: najprv priečinky, potom súbory. `*.pdf` vyberá podľa prípony.
/// shortcut: číta sa pri každom písmene a najviac 2000 položiek; pri pomalom disku prejsť na vlákno.
fn browse(dir: &str, filter: &str) -> Vec<Row> {
    let mut out = vec![made(
        Kind::Here,
        tr("Otvoriť v správcovi súborov"),
        tr("> hľadá aj v podpriečinkoch, *.pdf podľa prípony"),
        dir,
    )];
    let ends = filter.strip_prefix('*').map(str::to_lowercase);
    let mut found: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .take(2000)
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            // FILE_ATTRIBUTE_HIDDEN
            if meta.file_attributes() & 2 != 0 {
                return None;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            let fits = match &ends {
                Some(end) => name.to_lowercase().ends_with(end),
                None => filter.is_empty() || apps::rank(&name, filter).is_some(),
            };
            fits.then(|| (!meta.is_dir(), name.to_lowercase(), e.path()))
        })
        .collect();
    found.sort();
    out.extend(found.into_iter().map(|f| file_row(&f.2, !f.0)));
    out
}

/// Jednoduchá kalkulačka: `+ - * / ^ %`, zátvorky, desatinná čiarka aj bodka.
fn calc(q: &str) -> Option<String> {
    let c: Vec<char> = q.chars().filter(|c| !c.is_whitespace()).map(|c| if c == ',' { '.' } else { c }).collect();
    // Samotné číslo nie je príklad; dĺžka drží rekurziu na uzde.
    if c.len() > 100 || !c.iter().skip(1).any(|c| "+-*/^%".contains(*c)) {
        return None;
    }
    let mut at = 0;
    let v = sum(&c, &mut at)?;
    if at != c.len() || !v.is_finite() {
        return None;
    }
    let s = format!("{v:.10}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    Some(if s == "-0" { "0".into() } else { s.into() })
}

fn eat(c: &[char], at: &mut usize, of: &str) -> Option<char> {
    let x = *c.get(*at).filter(|x| of.contains(**x))?;
    *at += 1;
    Some(x)
}

fn sum(c: &[char], at: &mut usize) -> Option<f64> {
    let mut v = product(c, at)?;
    while let Some(op) = eat(c, at, "+-") {
        let b = product(c, at)?;
        v = if op == '+' { v + b } else { v - b };
    }
    Some(v)
}

fn product(c: &[char], at: &mut usize) -> Option<f64> {
    let mut v = power(c, at)?;
    while let Some(op) = eat(c, at, "*/") {
        let b = power(c, at)?;
        v = if op == '*' { v * b } else { v / b };
    }
    Some(v)
}

fn power(c: &[char], at: &mut usize) -> Option<f64> {
    if eat(c, at, "-").is_some() {
        return Some(-power(c, at)?);
    }
    let mut v = if eat(c, at, "(").is_some() {
        let v = sum(c, at)?;
        eat(c, at, ")")?;
        v
    } else {
        let from = *at;
        while eat(c, at, "0123456789.").is_some() {}
        c[from..*at].iter().collect::<String>().parse().ok()?
    };
    if eat(c, at, "%").is_some() {
        v /= 100.0;
    }
    if eat(c, at, "^").is_some() {
        v = v.powf(power(c, at)?);
    }
    Some(v)
}

/// Príkaz pre PowerShell môže obsahovať heslo, na disk sa preto nezapíše.
fn saved(query: &str) -> &str {
    if query.trim_start().starts_with('>') { "" } else { query }
}

fn web(q: &str) -> Row {
    let code: String = q
        .bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    made(Kind::Web, q, tr("Hľadať na Google"), format!("https://www.google.com/search?q={code}"))
}

/// Príklad alebo adresa, appky podľa zhody a častosti, príkazy systému, web a súbory podľa zhody a dĺžky cesty.
fn results(all: &[App], used: &HashMap<String, u32>, extra: &Extra, files: &[PathBuf], q: &str) -> Vec<Row> {
    if let Some(cmd) = q.strip_prefix('>') {
        let cmd = cmd.trim();
        return if cmd.is_empty() {
            Vec::new()
        } else {
            vec![made(Kind::Shell, cmd, tr("Spustiť v PowerShelli"), cmd)]
        };
    }
    if let Some((dir, rest)) = split_path(q) {
        return match rest.strip_prefix('>') {
            Some(_) => files.iter().take(FILES * 2).map(|p| file_row(p, p.is_dir())).collect(),
            None => browse(&dir, rest),
        };
    }
    if let Some(text) = q.strip_prefix("g ") {
        return vec![web(text.trim())];
    }
    if let Some(name) = q.strip_prefix("kill ") {
        return kills(&extra.processes, name.trim());
    }
    if let Some(text) = q.strip_prefix("c ") {
        return clips(&extra.clips, text.trim(), usize::MAX);
    }
    let mut rows = Vec::new();
    let unit = sources::convert(q).map(|(v, u)| (format!("= {v} {u}"), v));
    if let Some((shown, v)) = unit.or_else(|| calc(q).map(|v| (format!("= {v}"), v))) {
        rows.push(made(Kind::Calc, shown, tr("Enter skopíruje výsledok"), v));
    }
    if !q.contains(' ') && ["http://", "https://", "www."].iter().any(|p| q.starts_with(p)) {
        let url = if q.starts_with("www.") { format!("https://{q}") } else { q.into() };
        rows.push(made(Kind::Url, q, tr("Otvoriť adresu"), url));
    }
    let count = |a: &App| used.get(&a.id.to_lowercase()).copied().unwrap_or(0);
    let mut found: Vec<_> = all.iter().filter_map(|a| Some((apps::rank(&a.name, q)?, a))).collect();
    found.sort_by_key(|(r, a)| (*r, std::cmp::Reverse(count(a))));
    rows.extend(found.iter().map(|(_, a)| row(a)));
    if q.chars().count() >= 2 {
        let near = |name: &str| apps::rank(name, q).is_some_and(|r| r < 2);
        let system = SYSTEM.iter().filter(|s| near(tr(s.1)) || near(s.2));
        rows.extend(system.map(|s| made(Kind::Sys(s.0), tr(s.1), tr("Príkaz systému"), "")));
        let low = q.to_lowercase();
        let open = extra.windows.iter().filter(|w| {
            let exe = w.2.file_stem().unwrap_or_default().to_string_lossy().to_lowercase();
            w.1.to_lowercase().contains(&low) || exe.starts_with(&low)
        });
        rows.extend(open.take(5).map(|w| made(Kind::Window(w.0), w.1.clone(), tr("Prepnúť na okno"), w.2.clone())));
        let set = sources::SETTINGS
            .iter()
            .filter(|s| near(tr(s.0)) || near(s.0) || s.1.split(' ').any(|w| w.starts_with(&low)));
        rows.extend(set.take(5).map(|s| made(Kind::Setting, tr(s.0), tr("Nastavenia Windows"), s.2)));
        let marks = extra.bookmarks.iter().filter(|b| near(&b.0) || b.1.to_lowercase().contains(&low));
        rows.extend(marks.take(5).map(|b| made(Kind::Bookmark, b.0.clone(), b.1.clone(), b.1.clone())));
        rows.extend(clips(&extra.clips, q, 3));
    }
    rows.push(web(q));
    let mut other: Vec<Row> = files.iter().take(ASK as usize).map(|p| file_row(p, false)).collect();
    other.sort_by_cached_key(|r| (apps::rank(&r.name, q).unwrap_or(3), r.path.as_os_str().len()));
    other.truncate(FILES);
    for r in &mut other {
        if r.path.is_dir() {
            r.kind = Kind::Folder;
        }
    }
    rows.extend(other);
    rows
}

fn clips(all: &[(u64, String, String)], q: &str, most: usize) -> Vec<Row> {
    let q = q.to_lowercase();
    let line = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let found = all.iter().filter(|c| c.2.contains(&q)).take(most);
    found.map(|c| made(Kind::Clip(c.0), line(&c.1), tr("Schránka – Enter skopíruje"), "")).collect()
}

/// Jeden riadok za každý program, ktorého názov sedí.
fn kills(processes: &[(u32, PathBuf)], name: &str) -> Vec<Row> {
    let mut found: Vec<&PathBuf> = processes
        .iter()
        .map(|p| &p.1)
        .filter(|p| {
            !name.is_empty() && apps::rank(&p.file_stem().unwrap_or_default().to_string_lossy(), name).is_some()
        })
        .collect();
    found.sort();
    found.dedup();
    let row = |p: &&PathBuf| {
        let file = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        made(Kind::Kill, file, tr("Ukončiť proces"), (*p).clone())
    };
    found.iter().map(row).collect()
}

impl Launcher {
    /// `message` príde oknu `view`, keď sú načítané ikony.
    pub fn open(g: &Gfx, view: HWND, message: u32, mon: &RECT, dpi: f32, menu: bool) -> Result<Self> {
        let hwnd = unsafe {
            let inst: HINSTANCE = GetModuleHandleW(None)?.into();
            let class = WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: inst,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: w!("OstroLauncher"),
                ..Default::default()
            };
            // Druhé zapísanie tej istej triedy iba zlyhá.
            RegisterClassW(&class);
            let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP;
            let (class, name) = (w!("OstroLauncher"), w!("Ostro – hľadanie"));
            CreateWindowExW(ex, class, name, WS_POPUP, 0, 0, 8, 8, None, None, Some(inst), None)?
        };
        let surf = Surface::new(g, hwnd, 8, 8).inspect_err(|_| unsafe { _ = DestroyWindow(hwnd) })?;
        let (want, asked) = channel::<PathBuf>();
        let loaded = Loaded::default();
        let (out, to) = (loaded.clone(), view.0 as isize);
        // Skončí so zavretím okna a s ním aj pomocný proces.
        std::thread::spawn(move || {
            let Ok(mut h) = Helper::start() else { return };
            for p in asked {
                let px = h.icon(&p);
                out.lock().unwrap().push((p, px));
                unsafe { _ = PostMessageW(Some(HWND(to as _)), message, WPARAM(0), LPARAM(0)) };
            }
        });
        // Hľadanie začína s naposledy písaným textom, ponuka prázdna.
        let last = match TYPED.with_borrow(Clone::clone) {
            _ if menu => String::new(),
            Some(text) => text,
            None => settings::read(LAST).trim_end_matches(['\r', '\n']).to_string(),
        };
        let mut line = Line::new(&last);
        line.anchor = line.caret;
        let mut new = Self {
            hwnd,
            surf,
            menu,
            query: last,
            line,
            stops: Vec::new(),
            selecting: false,
            rows: Vec::new(),
            files: Vec::new(),
            pins: Vec::new(),
            top: Vec::new(),
            used: usage(),
            extra: Extra::default(),
            selected: 0,
            scroll: 0,
            hits: Vec::new(),
            pics: HashMap::new(),
            want,
            loaded,
            seq: 0,
            started: false,
            mouse: (i32::MIN, 0),
            over: None,
            confirm: None,
            mon: *mon,
            k: dpi,
            view,
        };
        new.find();
        Ok(new)
    }

    pub fn set_clips(&mut self, clips: &[crate::clips::Clip]) {
        self.extra.clips = clips.iter().map(|c| (c.id, c.preview.clone(), c.hay())).collect();
    }

    pub fn owns(&self, hwnd: HWND) -> bool {
        self.hwnd == hwnd
    }

    pub fn is_menu(&self) -> bool {
        self.menu
    }

    /// Po prvom nakreslení, okno sa dovtedy neukáže prázdne.
    pub fn show(&self) {
        unsafe {
            _ = ShowWindow(self.hwnd, SW_SHOW);
            _ = SetForegroundWindow(self.hwnd);
            _ = SetFocus(Some(self.hwnd));
        }
    }

    /// Zoznam appiek prišiel alebo sa zmenili pripnuté.
    pub fn refresh(&mut self, all: &[App]) {
        let pinned = settings::read(PINS);
        self.pins =
            pinned.lines().filter_map(|l| all.iter().find(|a| a.path == Path::new(l))).take(12).map(row).collect();
        let count = |a: &App| self.used.get(&a.id.to_lowercase()).copied().unwrap_or(0);
        let mut often: Vec<_> =
            all.iter().filter(|a| count(a) > 0 && !self.pins.iter().any(|p| p.path == a.path)).collect();
        often.sort_by_key(|a| std::cmp::Reverse(count(a)));
        self.top = often.into_iter().take(12).map(row).collect();
        // Bez orezania zľava by `kill ` a `c ` nemali koniec.
        let q = self.query.trim_start();
        self.extra.load(q);
        self.rows = if q.is_empty() { Vec::new() } else { results(all, &self.used, &self.extra, &self.files, q) };
        self.selected = self.selected.min(self.items().len().saturating_sub(1));
    }

    /// Dlaždice ponuky, alebo riadky výsledkov, keď sa píše.
    fn grid(&self) -> bool {
        self.menu && self.query.trim().is_empty()
    }

    fn items(&self) -> Vec<&Row> {
        if self.grid() { self.pins.iter().chain(&self.top).collect() } else { self.rows.iter().collect() }
    }

    fn menu_height(&self) -> f32 {
        let pins = if self.pins.is_empty() { HINT } else { self.pins.len().div_ceil(6) as f32 * TILE };
        BAR + HEAD + pins + HEAD + self.top.len().div_ceil(6).max(1) as f32 * TILE + 6.0 + BOTTOM
    }

    fn height(&self) -> f32 {
        match () {
            // Ponuka má stálu výšku, pri písaní neskáče.
            _ if self.menu => self.menu_height(),
            _ if self.query.trim().is_empty() => BAR,
            _ => BAR + 8.0 + self.rows.len().clamp(1, SHOWN) as f32 * ROW + FOOT,
        }
    }

    /// Koľko riadkov sa zmestí.
    fn page(&self) -> usize {
        if !self.menu {
            return SHOWN;
        }
        (((self.menu_height() - BAR - 8.0 - FOOT) / ROW) as usize).max(1)
    }

    /// Súbory od Everything. Keď nebeží a v PC je, spustí sa na pozadí.
    pub fn find(&mut self) {
        unsafe { _ = KillTimer(Some(self.view), T_FIND) };
        let q = self.query.trim();
        // Čo Everything hľadá: v ceste iba po `>`, inak v profile.
        let (inside, text) = match split_path(q) {
            Some((dir, rest)) => match rest.strip_prefix('>') {
                Some(text) => (Some(dir), text.trim()),
                None => return,
            },
            None => (None, q.strip_prefix("g ").map_or(q, |_| "")),
        };
        if text.is_empty() || q.starts_with('>') || q.starts_with("kill ") || q.starts_with("c ") {
            return;
        }
        let Ok(everything) = (unsafe { FindWindowW(w!("EVERYTHING_TASKBAR_NOTIFICATION"), PCWSTR::null()) }) else {
            let dir = std::env::var_os("ProgramFiles").map(PathBuf::from).unwrap_or_default();
            let exe = dir.join("Everything").join("Everything.exe");
            if exe.is_file() {
                if !std::mem::replace(&mut self.started, true) {
                    _ = std::process::Command::new(exe).arg("-startup").spawn();
                }
                unsafe { SetTimer(Some(self.view), T_FIND, 700, None) };
            }
            return;
        };
        // shortcut: iba profil používateľa bez AppData a skrytých priečinkov, zvyšok disku je pri hľadaní iba šum.
        let search = match inside {
            Some(dir) => format!("\"{dir}\" {text}"),
            None => {
                let home = std::env::var("USERPROFILE").unwrap_or_default();
                format!("\"{home}\\\" !\\AppData\\ !node_modules\\ !\\. {text}")
            }
        };
        self.seq += 1;
        // `EVERYTHING_IPC_QUERYW`: okno na odpoveď, jej číslo, voľby, od koľkej, koľko, text.
        let head = [self.hwnd.0 as usize as u32, self.seq, 0, 0, ASK];
        let mut b: Vec<u8> = head.iter().flat_map(|n| n.to_le_bytes()).collect();
        b.extend(search.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
        let data = COPYDATASTRUCT { dwData: 2, cbData: b.len() as u32, lpData: b.as_mut_ptr().cast() };
        unsafe {
            let lp = LPARAM(&raw const data as isize);
            let wp = WPARAM(self.hwnd.0 as usize);
            SendMessageTimeoutW(everything, WM_COPYDATA, wp, lp, SMTO_ABORTIFHUNG, 500, None);
        }
    }

    fn typed(&mut self, all: &[App]) {
        let text = self.line.string();
        if text == self.query {
            return;
        }
        self.query = text;
        (self.selected, self.scroll, self.confirm) = (0, 0, None);
        self.files.clear();
        self.find();
        self.refresh(all);
    }

    /// `other` = Ctrl: súbor v jeho priečinku, appka ako správca.
    fn run(&mut self, n: usize, other: bool) -> Done {
        if n >= BUTTON {
            return self.system(SYSTEM[n - BUTTON].0);
        }
        let Some(r) = self.items().get(n).map(|r| (*r).clone()) else { return Done::Keep };
        let manager = |p: &Path| {
            let path = p.to_string_lossy();
            crate::manager::open(&path).unwrap_or_else(|e| eprintln!("správca súborov: {e}"));
        };
        match r.kind {
            Kind::Sys(what) => return self.system(what),
            Kind::Window(h) => crate::taskbar::raise(h),
            Kind::Clip(id) => return Done::Copy(id),
            Kind::Kill => {
                // Zmena výberu potvrdenie ruší, takže patrí práve tomuto riadku.
                // Alt+číslo spustí aj nevybraný riadok, ten sa najprv iba vyberie.
                if self.confirm != Some(Kind::Kill) || self.selected != n {
                    (self.selected, self.confirm) = (n, Some(Kind::Kill));
                    return Done::Keep;
                }
                sources::kill(&r.path);
            }
            Kind::Setting | Kind::Bookmark => apps::launch(r.path),
            Kind::Calc => {
                if let Err(e) = crate::clips::copy_text(self.hwnd, &r.path.to_string_lossy()) {
                    eprintln!("schránka: {e:?}");
                }
            }
            Kind::Shell => {
                let exe = apps::system_dir().join("WindowsPowerShell\\v1.0\\powershell.exe");
                let mut c = std::process::Command::new(exe);
                c.arg("-NoExit").arg("-Command").arg(&r.path).creation_flags(CREATE_NEW_CONSOLE.0);
                c.current_dir(std::env::var_os("USERPROFILE").unwrap_or_default());
                if let Err(e) = c.spawn() {
                    eprintln!("PowerShell: {e}");
                }
            }
            Kind::Url | Kind::Web => apps::launch(r.path),
            Kind::Here => manager(&r.path),
            // Správca pri súbore otvorí jeho priečinok a označí ho.
            Kind::File | Kind::Folder if other => manager(&r.path),
            Kind::File => apps::open_file(r.path),
            Kind::Folder => manager(&r.path),
            Kind::App if other => apps::launch_admin(r.path),
            Kind::App => apps::launch(r.path),
        }
        Done::Close
    }

    fn system(&mut self, what: Sys) -> Done {
        if what.risky() && self.confirm != Some(Kind::Sys(what)) {
            self.confirm = Some(Kind::Sys(what));
            return Done::Keep;
        }
        what.run();
        Done::Close
    }

    fn pin(&mut self, n: usize, all: &[App]) -> std::io::Result<()> {
        let Some(r) = self.items().get(n).map(|r| (*r).clone()) else { return Ok(()) };
        if !all.iter().any(|a| a.path == r.path) {
            return Ok(());
        }
        let old = settings::read(PINS);
        let mut lines: Vec<&str> = old.lines().filter(|l| Path::new(l) != r.path).collect();
        let path = r.path.to_string_lossy();
        if lines.len() == old.lines().count() {
            lines.push(&path);
        }
        settings::write(PINS, &(lines.join("\n") + "\n"))?;
        self.refresh(all);
        Ok(())
    }

    fn select(&mut self, n: usize) {
        if n != self.selected {
            (self.selected, self.confirm) = (n, None);
        }
        if !self.grid() {
            let page = self.page();
            self.scroll = self.scroll.clamp(n.saturating_sub(page - 1), n);
        }
    }

    fn step(&mut self, by: isize) {
        let n = self.items().len();
        if n > 0 {
            self.select((self.selected as isize + by).clamp(0, n as isize - 1) as usize);
        }
    }

    /// V mriežke o rad hore alebo dole: rady nemusia byť plné, rozhoduje poloha.
    fn jump(&mut self, down: bool) {
        let Some(&(from, _)) = self.hits.iter().find(|h| h.1 == self.selected) else { return };
        let beyond = |r: &Rect| if down { r.top > from.top + 1.0 } else { r.top < from.top - 1.0 };
        let far = |r: &Rect| ((r.top - from.top).abs() as i32, (r.left - from.left).abs() as i32);
        let to = self.hits.iter().filter(|h| h.1 < BUTTON && beyond(&h.0)).min_by_key(|h| far(&h.0));
        if let Some(n) = to.map(|h| h.1) {
            self.select(n);
        }
    }

    /// Kam by klik na tomto mieste dal kurzor.
    fn caret_at(&self, lp: LPARAM) -> usize {
        let x = crate::mouse(lp).0 / self.k;
        let near = self.stops.iter().enumerate().min_by(|a, b| (a.1 - x).abs().total_cmp(&(b.1 - x).abs()));
        near.map_or(0, |n| n.0)
    }

    /// Miesto v jednotkách okna.
    fn at(&self, lp: LPARAM) -> Option<usize> {
        let (x, y) = crate::mouse(lp);
        let (x, y) = (x / self.k, y / self.k);
        self.hits.iter().find(|(r, _)| x >= r.left && x < r.right && y >= r.top && y < r.bottom).map(|h| h.1)
    }

    /// Správa okna. Po `Done::Keep` treba okno prekresliť.
    pub fn message(&mut self, msg: u32, wp: WPARAM, lp: LPARAM, all: &[App]) -> Option<Done> {
        let down = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
        match msg {
            WM_CLOSE => return Some(Done::Close),
            // Odpoveď Everything.
            WM_APP => {
                let found = FOUND.take().filter(|f| f.0 == self.seq)?;
                self.files = found.1;
                self.refresh(all);
            }
            WM_KEYDOWN => {
                let columns: isize = if self.grid() { 6 } else { 1 };
                match VIRTUAL_KEY(wp.0 as u16) {
                    VK_ESCAPE => return Some(Done::Close),
                    VK_RETURN => return Some(self.run(self.selected, down(VK_CONTROL))),
                    VK_UP if columns > 1 => self.jump(false),
                    VK_DOWN if columns > 1 => self.jump(true),
                    VK_UP => self.step(-1),
                    VK_DOWN => self.step(1),
                    VK_LEFT if columns > 1 => self.step(-1),
                    VK_RIGHT if columns > 1 => self.step(1),
                    VK_TAB => {
                        // Do priečinka sa vojde, inak sa doplní názov.
                        if let Some(r) = self.items().get(self.selected).map(|r| (*r).clone())
                            && !self.grid()
                            && matches!(r.kind, Kind::App | Kind::File | Kind::Folder)
                        {
                            let text = match r.kind {
                                Kind::Folder => format!("{}\\", r.path.display()),
                                _ => r.name,
                            };
                            self.line = Line::new(&text);
                            self.line.anchor = self.line.caret;
                            self.typed(all);
                        }
                    }
                    // Bez vybratého textu kopíruje Ctrl+C cestu vybratého riadka.
                    VK_C if down(VK_CONTROL) && self.line.picked().is_empty() => {
                        let path = self.items().get(self.selected).map(|r| r.path.to_string_lossy().into_owned());
                        crate::clips::copy_text(self.hwnd, &path?).unwrap_or_else(|e| eprintln!("schránka: {e:?}"));
                        return Some(Done::Close);
                    }
                    // Úpravy textu ako v správcovi súborov; mazanie dozadu príde ako `WM_CHAR`.
                    key @ (VK_LEFT | VK_RIGHT | VK_HOME | VK_END | VK_DELETE | VK_A | VK_C | VK_X | VK_V) => {
                        let ctrl = down(VK_CONTROL) && !down(VK_MENU);
                        crate::manager::line_key(self.hwnd, &mut self.line, key, ctrl, down(VK_SHIFT));
                        self.typed(all);
                    }
                    _ => return None,
                }
            }
            // Alt+1 až Alt+9 spustí riadok.
            WM_SYSKEYDOWN if (b'1' as usize..=b'9' as usize).contains(&wp.0) && !self.grid() => {
                return Some(self.run(self.scroll + wp.0 - b'1' as usize, false));
            }
            WM_CHAR => {
                match wp.0 as u32 {
                    0x08 => self.line.delete(true, false),
                    // Ctrl+Backspace
                    0x7f => self.line.delete(true, true),
                    c => {
                        let c = char::from_u32(c).filter(|c| !c.is_control())?;
                        self.line.insert(c.encode_utf8(&mut [0; 4]));
                    }
                }
                self.typed(all);
            }
            WM_LBUTTONDOWN if crate::mouse(lp).1 < BAR * self.k => {
                let at = self.caret_at(lp);
                self.line.jump(at, down(VK_SHIFT));
                self.selecting = true;
                unsafe { SetCapture(self.hwnd) };
            }
            WM_MOUSEMOVE if self.selecting => {
                let at = self.caret_at(lp);
                if at == self.line.caret {
                    return None;
                }
                self.line.jump(at, true);
            }
            WM_LBUTTONUP if self.selecting => {
                self.selecting = false;
                unsafe { _ = ReleaseCapture() };
            }
            WM_CAPTURECHANGED => self.selecting = false,
            WM_MOUSEMOVE => {
                // Windows posiela pohyb aj keď sa pod stojacou myšou iba zmení obsah, klávesy by tak prebíjal.
                let m = crate::mouse(lp);
                let m = (m.0 as i32, m.1 as i32);
                let moved = self.mouse.0 != i32::MIN && self.mouse != m;
                self.mouse = m;
                if !moved {
                    return None;
                }
                let at = self.at(lp);
                let over = at.filter(|n| *n >= BUTTON);
                let n = at.filter(|n| *n < BUTTON && *n != self.selected);
                if n.is_none() && over == self.over {
                    return None;
                }
                if over != self.over {
                    (self.over, self.confirm) = (over, None);
                }
                if let Some(n) = n {
                    (self.selected, self.confirm) = (n, None);
                }
            }
            WM_MOUSEWHEEL if !self.grid() => {
                let by = if (wp.0 >> 16) as i16 > 0 { -1 } else { 1 };
                let (page, rows) = (self.page(), self.rows.len());
                self.scroll = self.scroll.saturating_add_signed(by).min(rows.saturating_sub(page));
                self.selected = self.selected.clamp(self.scroll, self.scroll + page - 1).min(rows.saturating_sub(1));
            }
            WM_LBUTTONUP => return Some(self.run(self.at(lp)?, false)),
            WM_RBUTTONUP => {
                let n = self.at(lp)?;
                self.pin(n, all).unwrap_or_else(|e| eprintln!("ponuka: {e}"));
            }
            _ => return None,
        }
        Some(Done::Keep)
    }

    /// Prišli ikony.
    pub fn collect(&mut self, g: &Gfx) {
        let p = self.surf.painter(g);
        for (path, px) in self.loaded.lock().unwrap().drain(..) {
            self.pics.insert(path, px.and_then(|px| p.bitmap(apps::ICON, apps::ICON, &px).ok()));
        }
    }

    pub fn draw(&mut self, g: &Gfx, th: &Theme) -> Result<()> {
        let (grid, page, h) = (self.grid(), self.page(), self.height());
        let k = self.k;
        let (pw, ph) = ((WIDE * k).round() as i32, (h * k).round() as i32);
        let mon = self.mon;
        let x = mon.left + (mon.right - mon.left - pw) / 2;
        let y = if self.menu { mon.bottom - ph - (58.0 * k) as i32 } else { mon.top + (mon.bottom - mon.top) / 5 };
        self.surf.resize(pw as u32, ph as u32)?;
        unsafe { SetWindowPos(self.hwnd, Some(HWND_TOPMOST), x, y, pw, ph, SWP_NOACTIVATE)? };

        // Ikony, ktoré ešte nikto nepýtal.
        let visible: Vec<PathBuf> = self
            .items()
            .iter()
            .skip(if grid { 0 } else { self.scroll })
            .take(if grid { usize::MAX } else { page })
            .filter(|r| {
                matches!(r.kind, Kind::App | Kind::File | Kind::Folder | Kind::Here | Kind::Window(_) | Kind::Kill)
            })
            .map(|r| r.path.clone())
            .collect();
        for p in visible {
            if !self.pics.contains_key(&p) {
                _ = self.want.send(p.clone());
                self.pics.insert(p, None);
            }
        }

        let mut hits = Vec::new();
        let p = self.surf.begin(g);
        p.place(0.0, 0.0, k);
        crate::taskbar::glass(&p, rect(0.0, 0.0, WIDE, h), ROUND_L, th, 0.98);
        let grey = |a| fade(WHITE, a);
        let pic = |r: &Row, at: Rect| {
            let line = match &r.kind {
                Kind::App | Kind::File | Kind::Folder | Kind::Here => match self.pics.get(&r.path) {
                    Some(Some(b)) => return p.small_image(b, at),
                    _ => return p.fill(at, ROUND_S, grey(0.08)),
                },
                Kind::Calc => icons::PLUS,
                Kind::Url => icons::LINK,
                Kind::Web => icons::GLOBE,
                Kind::Shell => icons::TEXT,
                Kind::Sys(s) => s.info().3,
                Kind::Setting => icons::GEAR,
                Kind::Bookmark => icons::LINK,
                Kind::Clip(_) => icons::TEXT,
                Kind::Window(_) | Kind::Kill => match self.pics.get(&r.path) {
                    Some(Some(b)) => return p.small_image(b, at),
                    _ => return p.fill(at, ROUND_S, grey(0.08)),
                },
            };
            p.fill(at, ROUND_S, fade(th.accent, 0.22));
            let (cx, cy) = ((at.left + at.right) / 2.0, (at.top + at.bottom) / 2.0);
            p.icon(line, cx, cy, (at.right - at.left) * 0.6, 1.8, WHITE);
        };

        // Pole. V ponuke je vsadené, samotné hľadanie je ním celé.
        let left = 58.0;
        if self.menu {
            p.fill(rect(14.0, 13.0, WIDE - 28.0, BAR - 22.0), ROUND_M, grey(0.07));
        }
        let mid = if self.menu { 36.0 } else { BAR / 2.0 };
        p.icon(icons::SEARCH, 34.0, mid, 21.0, 1.9, grey(0.55));
        let size = if self.menu { 17.0 } else { 22.0 };
        // Vyšší rámec by `text` bral ako odsek a písal hore.
        let field = rect(left, mid - size, WIDE - left - 24.0, 2.0 * size);
        // Dlhý text sa posúva tak, aby bolo kurzor vidno.
        let room = WIDE - left - 28.0;
        let widths: Vec<f32> = (0..=self.line.text.len())
            .map(|n| p.width(&self.line.text[..n].iter().collect::<String>(), Font::Regular, size))
            .collect();
        let at = widths[self.line.caret];
        let from = left - (at - room + 2.0).max(0.0);
        let stops = widths.iter().map(|w| from + w).collect();
        let typed = widths[widths.len() - 1];
        let (top, high) = (field.top, 2.0 * size);
        let path = icons::parse(&format!("R {} {top} {} {high} 1", left - 1.0, room + 3.0));
        if let Ok(geo) = p.g.path(&path, true) {
            p.clip(&geo, || {
                let picked = self.line.picked();
                if !picked.is_empty() {
                    let (a, b) = (from + widths[picked.start], from + widths[picked.end]);
                    p.fill(rect(a, mid - size * 0.7, b - a, size * 1.4), 3.0, fade(th.accent, 0.45));
                }
                if self.query.is_empty() {
                    p.text(tr("Hľadať"), field, Font::Regular, size, Align::Left, grey(0.4));
                } else {
                    // Šedé doplnenie prvého výsledku.
                    let name = self.rows.first().map_or("", |r| r.name.as_str());
                    let count = self.query.chars().count();
                    let start: String = name.chars().take(count).collect();
                    let end = self.line.caret == self.line.text.len() && picked.is_empty();
                    if end && typed < room && start.to_lowercase() == self.query.to_lowercase() {
                        let rest: String = name.chars().skip(count).collect();
                        let at = rect(left + typed, top, room - typed, high);
                        p.text(&rest, at, Font::Regular, size, Align::Left, grey(0.33));
                    }
                    let all = rect(from, top, typed + 20.0, high);
                    p.text(&self.query, all, Font::Regular, size, Align::Left, WHITE);
                }
                p.fill(rect(from + at, mid - size * 0.55, 1.5, size * 1.1), 0.7, th.accent);
            });
        }
        let line = |y: f32| p.fill(rect(16.0, y, WIDE - 32.0, 1.0), 0.0, grey(0.09));
        if h > BAR && !self.menu {
            line(BAR - 1.0);
        }

        if grid {
            let mut y = BAR + 2.0;
            let mut n = 0;
            for (title, list) in [(tr("Pripnuté"), &self.pins), (tr("Najpoužívanejšie"), &self.top)] {
                p.text(title, rect(24.0, y, 300.0, HEAD), Font::Semibold, 12.5, Align::Left, grey(0.55));
                y += HEAD;
                if list.is_empty() {
                    let hint = tr("Pravým klikom appku pripneš");
                    p.text(hint, rect(24.0, y, WIDE - 48.0, HINT - 8.0), Font::Regular, 12.5, Align::Left, grey(0.35));
                    y += HINT;
                    continue;
                }
                for (i, r) in list.iter().enumerate() {
                    let (cx, cy) = (12.0 + (i % 6) as f32 * CELL, y + (i / 6) as f32 * TILE);
                    let cell = rect(cx + 3.0, cy + 2.0, CELL - 6.0, TILE - 4.0);
                    if n == self.selected && self.over.is_none() {
                        p.fill(cell, ROUND_M, grey(0.09));
                    }
                    pic(r, rect(cx + (CELL - 42.0) / 2.0, cy + 12.0, 42.0, 42.0));
                    let label = rect(cx + 8.0, cy + 60.0, CELL - 16.0, 22.0);
                    // Dlhý názov sa zarovná doľava, inak by sa orezal z oboch strán.
                    let fits = p.width(&r.name, Font::Regular, 12.0) <= CELL - 16.0;
                    let align = if fits { Align::Center } else { Align::Left };
                    p.text(&r.name, label, Font::Regular, 12.0, align, grey(0.9));
                    hits.push((cell, n));
                    n += 1;
                }
                y += list.len().div_ceil(6) as f32 * TILE;
            }
        } else if !self.query.trim().is_empty() {
            if self.rows.is_empty() {
                let at = rect(12.0, BAR + 4.0, WIDE - 24.0, ROW);
                p.text(tr("Nič sa nenašlo"), at, Font::Regular, 14.0, Align::Center, grey(0.5));
            }
            for (i, r) in self.rows.iter().enumerate().skip(self.scroll).take(page) {
                let top = BAR + 4.0 + (i - self.scroll) as f32 * ROW;
                let at = rect(10.0, top, WIDE - 20.0, ROW - 2.0);
                let chosen = i == self.selected;
                if chosen {
                    p.fill(at, ROUND_M, fade(th.accent, 0.2));
                }
                pic(r, rect(24.0, top + 9.0, 32.0, 32.0));
                let wide = WIDE - 156.0;
                let waits = match r.kind {
                    Kind::Sys(_) => self.confirm.as_ref() == Some(&r.kind),
                    Kind::Kill => chosen && self.confirm == Some(Kind::Kill),
                    _ => false,
                };
                let sub = if waits { tr("Stlač ešte raz na potvrdenie") } else { r.sub.as_str() };
                let tint = if waits { crate::panels::RED } else { grey(if chosen { 0.6 } else { 0.42 }) };
                p.text(&r.name, rect(70.0, top + 6.0, wide, 21.0), Font::Regular, 15.0, Align::Left, WHITE);
                p.text(sub, rect(70.0, top + 27.0, wide, 17.0), Font::Regular, 11.5, Align::Left, tint);
                let key = i - self.scroll + 1;
                if key <= 9 {
                    let badge = rect(WIDE - 70.0, top + 15.0, 46.0, 20.0);
                    p.fill(badge, 6.0, grey(0.06));
                    p.text(&format!("Alt+{key}"), badge, Font::Regular, 10.5, Align::Center, grey(0.45));
                }
                hits.push((at, i));
            }
            // Posuvník.
            if self.rows.len() > page {
                let (track, all) = (page as f32 * ROW - 2.0, self.rows.len() as f32);
                let top = BAR + 4.0 + track * self.scroll as f32 / all;
                p.fill(rect(WIDE - 6.0, top, 3.0, track * page as f32 / all), 1.5, grey(0.2));
            }
        }

        if self.menu && grid {
            let top = h - BOTTOM;
            line(top);
            let mid = top + BOTTOM / 2.0;
            let user = std::env::var("USERNAME").unwrap_or_default();
            p.circle(36.0, mid, 15.0, fade(th.accent, 0.35));
            let first: String = user.chars().take(1).flat_map(char::to_uppercase).collect();
            p.text(&first, rect(21.0, mid - 15.0, 30.0, 30.0), Font::Semibold, 14.0, Align::Center, WHITE);
            p.text(&user, rect(60.0, mid - 12.0, 220.0, 24.0), Font::Regular, 13.5, Align::Left, grey(0.85));
            for (i, s) in SYSTEM.iter().take(4).enumerate() {
                let x = WIDE - 16.0 - (4 - i) as f32 * 42.0;
                let at = rect(x, mid - 18.0, 36.0, 36.0);
                let waits = self.confirm == Some(Kind::Sys(s.0));
                if waits || self.over == Some(BUTTON + i) {
                    p.fill(at, 10.0, if waits { fade(crate::panels::RED, 0.85) } else { grey(0.11) });
                    let text = match waits {
                        true => format!("{} · {}", tr(s.1), tr("Stlač ešte raz na potvrdenie")),
                        false => tr(s.1).into(),
                    };
                    let label = rect(230.0, mid - 12.0, WIDE - 16.0 - 4.0 * 42.0 - 242.0, 24.0);
                    p.text(&text, label, Font::Regular, 12.0, Align::Right, grey(0.7));
                }
                p.icon(s.3, x + 18.0, mid, 18.0, 1.8, grey(0.9));
                hits.push((at, BUTTON + i));
            }
        } else if h > BAR {
            let top = h - FOOT;
            line(top);
            let hint = tr("↵ otvoriť    Tab doplniť    Ctrl+↵ v priečinku    Ctrl+C kopírovať cestu");
            p.text(hint, rect(24.0, top, WIDE - 48.0, FOOT), Font::Regular, 11.0, Align::Left, grey(0.38));
        }
        (self.hits, self.stops) = (hits, stops);
        self.surf.end(0)
    }
}

impl Drop for Launcher {
    fn drop(&mut self) {
        if !self.menu {
            TYPED.set(Some(self.query.clone()));
            let keep = saved(&self.query);
            if keep != settings::read(LAST)
                && let Err(e) = settings::write(LAST, keep)
            {
                eprintln!("hľadanie: {e}");
            }
        }
        unsafe {
            _ = KillTimer(Some(self.view), T_FIND);
            _ = DestroyWindow(self.hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_reply_is_read_safely() {
        let mut b: Vec<u8> = [0u32, 1, 1, 0, 1, 1, 0, 0, 40, 46].iter().flat_map(|n| n.to_le_bytes()).collect();
        b.extend("a.\0C:\\\0".encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(parse(&b), [PathBuf::from(r"C:\a.")]);
        assert!(parse(&b[..30]).is_empty() && parse(&[0xff; 40]).is_empty() && parse(&[]).is_empty());
    }

    #[test]
    fn apps_come_before_files_and_often_used_first() {
        let app = |n: &str| App { id: n.into(), name: n.into(), path: n.into(), pinned: false };
        let used = HashMap::from([("claude".to_string(), 9)]);
        let files = [PathBuf::from(r"C:\x\y\my clip.txt"), PathBuf::from(r"C:\x\cl.txt")];
        let all = [app("Clock"), app("Claude"), app("Paint")];
        let found = results(&all, &used, &Extra::default(), &files, "cl");
        let names: Vec<_> = found.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["Claude", "Clock", "cl", "cl.txt", "my clip.txt"]);
        assert_eq!(rot13("{Pebc}\\Abgrcnq.rkr"), "{Crop}\\Notepad.exe");
    }

    #[test]
    fn calculator() {
        let is = |q: &str, v: &str| assert_eq!(calc(q).as_deref(), Some(v), "{q}");
        is("2+3*4", "14");
        is("(2 + 3) * 4", "20");
        is("10/4", "2.5");
        is("2^3^2", "512");
        is("0,1+0,2", "0.3");
        is("200*15%", "30");
        is("-2+5", "3");
        for q in ["42", "-5", "1/0", "2+", "(1+2", "code", "c++", &"(".repeat(5000)] {
            assert_eq!(calc(q), None, "{q}");
        }
    }

    #[test]
    fn typed_paths() {
        assert_eq!(split_path(r"C:\a b\fo"), Some((r"C:\a b\".into(), "fo")));
        assert_eq!(split_path("d:/x/"), Some((r"d:\x\".into(), "")));
        assert_eq!([r"\\srv\share\", "C:", "cl", "č:\\x"].map(split_path), [None, None, None, None]);
        let dir = std::env::temp_dir().join("ostro-launcher-test");
        std::fs::create_dir_all(dir.join("zeta")).unwrap();
        std::fs::write(dir.join("a.PDF"), "").unwrap();
        std::fs::write(dir.join("b.txt"), "").unwrap();
        let at = dir.to_string_lossy().into_owned();
        let names = |f: &str| browse(&at, f).iter().skip(1).map(|r| r.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(""), ["zeta", "a.PDF", "b.txt"]);
        assert_eq!((names("*.pdf"), names("ze")), (vec!["a.PDF".to_string()], vec!["zeta".to_string()]));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn system_commands_and_web() {
        let found = results(&[], &HashMap::new(), &Extra::default(), &[], "shut");
        assert_eq!(found.iter().map(|r| r.kind.clone()).collect::<Vec<_>>(), [Kind::Sys(Sys::Off), Kind::Web]);
        assert!(Sys::Off.risky() && !Sys::Lock.risky());
        assert_eq!(web("a b&č").path, PathBuf::from("https://www.google.com/search?q=a%20b%26%C4%8D"));
        assert_eq!(results(&[], &HashMap::new(), &Extra::default(), &[], "> dir")[0].kind, Kind::Shell);
    }

    #[test]
    fn extra_sources() {
        let extra = Extra {
            windows: vec![(7, "Správa.txt – Notepad".into(), r"C:\w\notepad.exe".into())],
            processes: vec![(1, r"C:\a\chrome.exe".into()), (2, r"C:\a\chrome.exe".into())],
            bookmarks: vec![("Notion".into(), "https://notion.so".into())],
            clips: vec![(5, "Note\npad".into(), "note\npad".into())],
            loaded: (true, true),
        };
        let kinds =
            |q: &str| results(&[], &HashMap::new(), &extra, &[], q).into_iter().map(|r| r.kind).collect::<Vec<_>>();
        assert_eq!(kinds("note"), [Kind::Window(7), Kind::Clip(5), Kind::Web]);
        assert_eq!(kinds("noti"), [Kind::Setting, Kind::Bookmark, Kind::Web]);
        assert_eq!(kinds("kill chr"), [Kind::Kill]);
        assert_eq!((kinds("kill "), kinds("c pad")), (vec![], vec![Kind::Clip(5)]));
        assert_eq!(kinds("2 km to m"), [Kind::Calc, Kind::Web]);
        assert_eq!((saved(" > net use /pass:x"), saved("note")), ("", "note"));
    }

    /// Číta skutočné počty spustení v tomto PC.
    #[test]
    #[ignore]
    fn pc_usage() {
        let mut u: Vec<_> = usage().into_iter().collect();
        u.sort_by_key(|x| std::cmp::Reverse(x.1));
        println!("{:#?}", &u[..u.len().min(15)]);
    }
}
