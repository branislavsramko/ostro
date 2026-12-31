//! Spúšťač: zoznam appiek z ponuky Štart, hľadanie a pripnuté.
use crate::lang::tr;
use crate::{mic, settings};
use std::io::{self, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{GUID, HRESULT, HSTRING, IUnknown, PWSTR, Result, interface, w};

#[derive(Clone, PartialEq, Debug)]
pub struct App {
    /// Identifikátor vo Windows, podľa neho sa k appke priradia jej okná.
    pub id: String,
    pub name: String,
    /// `shell:AppsFolder\…`, rovnaká pre klasické appky aj pre appky zo Storu.
    pub path: PathBuf,
    pub pinned: bool,
}

const FOLDER: &str = "shell:AppsFolder\\";

/// Cesta appky podľa jej identifikátora vo Windows.
pub fn by_id(id: &str) -> PathBuf {
    format!("{FOLDER}{id}").into()
}

pub fn is_app(p: &Path) -> bool {
    p.to_str().is_some_and(|s| s.starts_with(FOLDER))
}

fn pins_file() -> PathBuf {
    settings::dir().join("spustac.txt")
}

/// Appky pripnuté na paneli Windows, ktoré používateľ z docku odobral.
const HIDDEN: &str = "dock-skryte.txt";

fn lines<'a>(paths: impl Iterator<Item = &'a PathBuf>) -> String {
    paths.map(|p| p.to_string_lossy() + "\n").collect()
}

/// Windows ho zvýši pri každej zmene pripnutých appiek.
fn pins_version() -> u32 {
    let (mut n, mut size) = (0u32, 4u32);
    let key = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Taskband");
    let (name, out) = (w!("FavoritesChanges"), Some((&raw mut n).cast()));
    unsafe { _ = RegGetValueW(HKEY_CURRENT_USER, key, name, RRF_RT_REG_DWORD, None, out, Some(&mut size)) };
    n
}

/// Program, ktorý nie je v ponuke Štart.
fn plain(path: PathBuf) -> App {
    App { id: String::new(), name: mic::app_name(&path.to_string_lossy()), path, pinned: false }
}

pub struct Apps {
    pub all: Vec<App>,
    /// Čo sa práve zobrazuje, indexy do `all`.
    pub shown: Vec<usize>,
    pub query: String,
    /// Pripnuté na paneli Windows. Dock ich preberá, meniť ich Windows iným appkám nedovolí.
    pub taskbar: Vec<App>,
    /// Správca súborov, na docku je predvolene prvý.
    manager: Option<App>,
    hidden: Vec<PathBuf>,
    version: u32,
    loaded: Arc<Mutex<Option<Lists>>>,
}

/// Ponuka Štart a pripnuté na paneli Windows, ak sa ich podarilo prečítať.
type Lists = (Vec<App>, Option<Vec<App>>);

impl Apps {
    pub fn new() -> Self {
        Self {
            all: Vec::new(),
            shown: Vec::new(),
            query: String::new(),
            taskbar: Vec::new(),
            manager: None,
            hidden: settings::read(HIDDEN).lines().map(Into::into).collect(),
            version: 0,
            loaded: Default::default(),
        }
    }

    /// Zoznam sa číta pri každom otvorení stránky, medzitým mohla pribudnúť appka.
    pub fn load(&mut self, notify: HWND, message: u32) {
        self.version = pins_version();
        let (name, path) = ("Ostro Súbory".into(), crate::install::manager());
        self.manager = Some(App { id: String::new(), name, path, pinned: false });
        let (out, hwnd) = (self.loaded.clone(), notify.0 as isize);
        std::thread::spawn(move || {
            let list = |b: Vec<u8>| from_text(&String::from_utf8_lossy(&b));
            let read = Helper::start().and_then(|mut h| Ok((list(h.ask(LIST)?), h.ask(PINNED)?)));
            match read {
                // Prázdna odpoveď je chyba, prázdny zoznam má aspoň koniec riadka.
                Ok((all, pins)) => *out.lock().unwrap() = Some((all, (!pins.is_empty()).then(|| list(pins)))),
                Err(e) => eprintln!("zoznam appiek: {e}"),
            }
            unsafe { _ = PostMessageW(Some(HWND(hwnd as _)), message, WPARAM(0), LPARAM(0)) };
        });
    }

    pub fn collect(&mut self) {
        let Some((mut new, taskbar)) = self.loaded.lock().unwrap().take() else { return };
        let pins = std::fs::read_to_string(pins_file()).unwrap_or_default();
        for a in &mut new {
            a.pinned = pins.lines().any(|p| Path::new(p) == a.path);
        }
        // Z docku sa dá pripnúť aj program, ktorý v ponuke Štart nie je.
        let extra = pins.lines().map(PathBuf::from).filter(|p| !is_app(p) && p.is_file());
        new.extend(extra.map(|p| App { pinned: true, ..plain(p) }));
        self.all = new;
        if let Some(t) = taskbar {
            self.taskbar = t;
            // Keď ju Windows odopne a používateľ znova pripne, má sa ukázať.
            let before = self.hidden.len();
            let manager = self.manager.as_ref().map(|a| &a.path);
            self.hidden.retain(|p| Some(p) == manager || self.taskbar.iter().any(|a| a.path == *p));
            if self.hidden.len() != before {
                self.save_hidden().unwrap_or_else(|e| eprintln!("dock: {e}"));
            }
        }
        self.filter();
    }

    pub fn filter(&mut self) {
        let q = self.query.trim();
        let mut found: Vec<_> = self
            .all
            .iter()
            .enumerate()
            .filter_map(|(i, a)| Some((if q.is_empty() { 1 } else { rank(&a.name, q)? }, !a.pinned, i)))
            .collect();
        found.sort();
        self.shown = found.into_iter().map(|f| f.2).collect();
    }

    pub fn toggle_pin(&mut self, i: usize) -> std::io::Result<()> {
        let Some(a) = self.all.get_mut(i) else { return Ok(()) };
        a.pinned = !a.pinned;
        self.filter();
        std::fs::create_dir_all(settings::dir())?;
        std::fs::write(pins_file(), lines(self.all.iter().filter(|a| a.pinned).map(|a| &a.path)))
    }

    // --- Dock ---

    /// Zmenili sa medzitým pripnuté appky na paneli Windows?
    pub fn outdated(&self) -> bool {
        self.version != pins_version()
    }

    pub fn manager_path(&self) -> Option<&Path> {
        self.manager.as_ref().map(|a| a.path.as_path())
    }

    /// Appky na docku: najprv správca súborov, potom tie z panela Windows v rovnakom poradí, za nimi pripnuté v Spúšťači.
    pub fn dock(&self) -> impl Iterator<Item = &App> {
        let own = |a: &App| self.all.iter().any(|b| b.pinned && b.path == a.path);
        let listed = self.taskbar.iter().filter(move |a| own(a) || !self.hidden.contains(&a.path));
        let rest = listed.chain(self.all.iter().filter(|a| a.pinned && !self.on_taskbar(&a.path)));
        let first = self.manager.iter().filter(|a| !self.hidden.contains(&a.path));
        // Ten istý správca pripnutý z ponuky Štart alebo na paneli Windows by bol na docku dvakrát.
        let twice = |a: &App| self.manager.as_ref().is_some_and(|m| m.path == a.path || m.name == a.name);
        first.chain(rest.filter(move |a| !twice(a)))
    }

    fn on_taskbar(&self, p: &Path) -> bool {
        self.taskbar.iter().any(|a| a.path == p)
    }

    /// Pridá appku na dock alebo ju z neho odoberie. Panel Windows ostane, ako bol.
    pub fn dock_pin(&mut self, p: &Path, on: bool) -> io::Result<()> {
        let listed = self.on_taskbar(p);
        self.hidden.retain(|h| h != p);
        if self.manager_path() == Some(p) {
            if !on {
                self.hidden.push(p.into());
            }
            return self.save_hidden();
        }
        if listed && !on {
            self.hidden.push(p.into());
        }
        self.save_hidden()?;
        let mut at = self.all.iter().position(|a| a.path == p);
        if at.is_none() && on && !listed {
            self.all.push(plain(p.into()));
            at = Some(self.all.len() - 1);
        }
        match at {
            Some(i) if self.all[i].pinned != on && !(on && listed) => self.toggle_pin(i),
            _ => Ok(()),
        }
    }

    fn save_hidden(&self) -> io::Result<()> {
        settings::write(HIDDEN, &lines(self.hidden.iter()))
    }

    /// Ku ktorej appke patrí okno s týmto identifikátorom.
    pub fn by_window(&self, id: &str) -> Option<&App> {
        let list = || self.taskbar.iter().chain(&self.all).filter(|a| !a.id.is_empty());
        let same = |a: &&App| a.id.eq_ignore_ascii_case(id);
        // Prehliadač s viacerými profilmi má okná „Chrome.UserData.Profile1“, patria k appke „Chrome“.
        let part = |a: &&App| {
            id.get(..a.id.len()).is_some_and(|s| s.eq_ignore_ascii_case(&a.id)) && id[a.id.len()..].starts_with('.')
        };
        list().find(same).or_else(|| list().filter(part).max_by_key(|a| a.id.len()))
    }
}

// --- Pomocný proces ---

/// Ponuka Štart a ikony zaberú Prieskumníku v pamäti desiatky MB, ktoré už nevráti.
/// Preto ich číta druhé Ostro (`--appky`), ktoré beží iba kým je spúšťač otvorený.
pub struct Helper(Child);

const LIST: &str = "zoznam";
const PINNED: &str = "pripnute";
const MAX_REPLY: usize = 8 << 20;

impl Helper {
    pub fn start() -> io::Result<Self> {
        let mut c = Command::new(std::env::current_exe()?);
        c.arg("--appky").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        c.creation_flags(CREATE_NO_WINDOW.0).spawn().map(Self)
    }

    /// Otázka je riadok, odpoveď má pred sebou dĺžku.
    fn ask(&mut self, q: &str) -> io::Result<Vec<u8>> {
        let (Some(i), Some(o)) = (&mut self.0.stdin, &mut self.0.stdout) else {
            return Err(io::ErrorKind::BrokenPipe.into());
        };
        i.write_all(format!("{q}\n").as_bytes())?;
        let mut n = [0; 4];
        o.read_exact(&mut n)?;
        let n = u32::from_le_bytes(n) as usize;
        if n > MAX_REPLY {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut b = vec![0; n];
        o.read_exact(&mut b)?;
        Ok(b)
    }

    /// Ikona ako BGRA `ICON`×`ICON`.
    pub fn icon(&mut self, p: &Path) -> Option<Vec<u8>> {
        self.ask(p.to_str()?).ok().filter(|b| b.len() == (ICON * ICON * 4) as usize)
    }
}

/// Telo pomocného procesu. Skončí, keď Ostro zavrie rúru, aj keby spadlo.
pub fn serve() {
    unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let mut out = io::stdout().lock();
    for q in io::stdin().lines().map_while(io::Result::ok) {
        let b = match q.as_str() {
            LIST => to_text(&start_menu().unwrap_or_default()),
            PINNED => pinned().map(|l| [to_text(&l), b"\n".into()].concat()).unwrap_or_default(),
            _ => icon(Path::new(&q)).unwrap_or_default(),
        };
        if out.write_all(&(b.len() as u32).to_le_bytes()).and(out.write_all(&b)).and(out.flush()).is_err() {
            return;
        }
    }
}

fn to_text(list: &[App]) -> Vec<u8> {
    let line = |a: &App| format!("{}\t{}\t{}\n", a.path.display(), a.id, a.name.replace(['\t', '\n'], " "));
    list.iter().map(line).collect::<String>().into_bytes()
}

fn from_text(s: &str) -> Vec<App> {
    let app = |l: &str| {
        let (path, rest) = l.split_once('\t')?;
        let (id, name) = rest.split_once('\t')?;
        Some(App { id: id.into(), name: name.into(), path: path.into(), pinned: false })
    };
    s.lines().filter_map(app).collect()
}

/// Bez rozdielu veľkosti písmen a diakritiky: „nas“ nájde „Nástroj“. Začiatok slova má prednosť.
pub(crate) fn rank(name: &str, q: &str) -> Option<u8> {
    let (n, q): (Vec<u16>, Vec<u16>) = (name.encode_utf16().collect(), q.encode_utf16().collect());
    let flags = FIND_FROMSTART | (NORM_IGNORECASE | NORM_IGNORENONSPACE).0;
    let mut from = 0;
    let mut best = None;
    while from < n.len() {
        // Neutrálny jazyk: v slovenčine by „c“ nenašlo „ch“.
        let i = unsafe { FindNLSStringEx(w!(""), flags, &n[from..], &q, None, None, None, LPARAM(0)) };
        if i < 0 {
            break;
        }
        let at = from + i as usize;
        if at == 0 {
            return Some(0);
        }
        best = if n[at - 1] == b' ' as u16 { Some(1) } else { best.or(Some(2)) };
        from = at + 1;
    }
    best
}

/// V ponuke Štart sú aj odkazy na weby, návody a odinštalovanie, tie do spúšťača nepatria.
fn wanted(name: &str, id: &str) -> bool {
    let (name, id) = (name.to_lowercase(), id.to_lowercase());
    let doc = [".txt", ".url", ".pdf", ".chm", ".html", ".htm", ".rtf", ".md"].iter().any(|e| id.ends_with(e));
    !doc && !id.contains("://") && !["uninstall", "odinštal"].iter().any(|w| name.starts_with(w))
}

fn text(p: PWSTR) -> String {
    unsafe {
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0.cast()));
        s
    }
}

pub(crate) fn start_menu() -> Result<Vec<App>> {
    unsafe {
        let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
        let items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
        let mut out = Vec::new();
        loop {
            let mut one = [None];
            let _ = items.Next(&mut one, None);
            let [Some(item)] = one else { break };
            let (Ok(name), Ok(id)) =
                (item.GetDisplayName(SIGDN_NORMALDISPLAY), item.GetDisplayName(SIGDN_PARENTRELATIVEPARSING))
            else {
                continue;
            };
            let (name, id) = (text(name), text(id));
            if wanted(&name, &id) {
                out.push(App { path: by_id(&id), id, name, pinned: false });
            }
        }
        out.sort_by_cached_key(|a| a.name.to_lowercase());
        Ok(out)
    }
}

// --- Pripnuté na paneli Windows ---

/// Neverejné rozhranie, z ktorého si pripnuté appky číta panel Windows. Zmeny cez neho Windows 11 iným appkám ticho
/// ignoruje, preto má dock vlastné úpravy.
#[interface("0dd79ae2-d156-45d4-9eeb-3b549769e940")]
unsafe trait IPinnedList3: IUnknown {
    fn all(&self, out: *mut Option<IEnumFullIDList>) -> HRESULT;
    fn pinnable_info(&self) -> HRESULT;
    fn is_pinnable(&self) -> HRESULT;
    fn resolve(&self) -> HRESULT;
    fn legacy_modify(&self) -> HRESULT;
    fn change_count(&self) -> HRESULT;
    fn is_pinned(&self) -> HRESULT;
    fn pinned_item(&self) -> HRESULT;
    fn id_of(&self, item: *const ITEMIDLIST, id: *mut PWSTR) -> HRESULT;
}

const PINNED_LIST: GUID = GUID::from_u128(0x90aa3a4e_1cba_4233_b8bb_535773d48449);

fn pinned() -> Result<Vec<App>> {
    unsafe {
        let list: IPinnedList3 = CoCreateInstance(&PINNED_LIST, None, CLSCTX_INPROC_SERVER)?;
        let mut items = None;
        list.all(&mut items).ok()?;
        let items = items.ok_or(E_FAIL)?;
        let mut out = Vec::new();
        loop {
            let mut one = [std::ptr::null_mut()];
            let _ = items.Next(&mut one, None);
            let [item] = one;
            if item.is_null() {
                return Ok(out);
            }
            let mut id = PWSTR::null();
            let _ = list.id_of(item, &mut id);
            let id = if id.is_null() { String::new() } else { text(id) };
            let name = |kind| SHGetNameFromIDList(item, kind).map(text);
            let (name, link) = (name(SIGDN_NORMALDISPLAY), name(SIGDN_DESKTOPABSOLUTEPARSING));
            ILFree(Some(item));
            // Pripnutý program alebo profil prehliadača nemusí byť v ponuke Štart, vtedy sa spúšťa jeho odkaz.
            let listed = !id.is_empty()
                && SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(by_id(&id).as_path()), None).is_ok();
            let path = if listed { Ok(by_id(&id)) } else { link.map(PathBuf::from) };
            if let (Ok(name), Ok(path)) = (name, path) {
                out.push(App { id, name, path, pinned: false });
            }
        }
    }
}

// shortcut: pri 175 % mierke a zväčšení nad 1,3 sa 128 px ešte mierne naťahuje; potom brať veľkosť podľa mierky.
pub const ICON: u32 = 128;

/// Ikona ako BGRA s vynásobenou priehľadnosťou.
pub fn icon(p: &Path) -> Result<Vec<u8>> {
    // Správca súborov je ten istý .exe ako Ostro, shell by mu dal ikonu Ostra.
    if p == crate::install::manager() {
        let wic = crate::picture::factory()?;
        let png = crate::ico_image(crate::FILES_ICO, 256);
        return crate::picture::from_bytes(&wic, png, |f| crate::picture::cover(&wic, f, ICON, ICON, 256));
    }
    unsafe {
        let item: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(p), None)?;
        let side = ICON as i32;
        let bmp = item.GetImage(SIZE { cx: side, cy: side }, SIIGBF_ICONONLY | SIIGBF_RESIZETOFIT)?;
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: side,
                // Záporná výška = riadky zhora nadol.
                biHeight: -side,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut px = vec![0u8; (ICON * ICON * 4) as usize];
        let dc = CreateCompatibleDC(None);
        let n = GetDIBits(dc, bmp, 0, ICON, Some(px.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);
        let _ = DeleteDC(dc);
        let _ = DeleteObject(bmp.into());
        if n == side { Ok(px) } else { Err(E_FAIL.into()) }
    }
}

/// Náhľad obsahu z vyrovnávacej pamäte Windows: šírka, výška a BGRA body.
pub fn thumbnail(p: &Path, side: i32) -> Result<(u32, u32, Vec<u8>)> {
    unsafe {
        let item: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(p), None)?;
        let bmp = item.GetImage(SIZE { cx: side, cy: side }, SIIGBF_THUMBNAILONLY | SIIGBF_RESIZETOFIT)?;
        let mut b = BITMAP::default();
        let read = GetObjectW(bmp.into(), size_of::<BITMAP>() as i32, Some((&raw mut b).cast()));
        let (w, h) = (b.bmWidth, b.bmHeight.abs());
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let fits = read != 0 && (1..=1024).contains(&w) && (1..=1024).contains(&h);
        let mut px = vec![0u8; if fits { (w * h * 4) as usize } else { 0 }];
        let dc = CreateCompatibleDC(None);
        let n = if fits {
            GetDIBits(dc, bmp, 0, h as u32, Some(px.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS)
        } else {
            0
        };
        let _ = DeleteDC(dc);
        let _ = DeleteObject(bmp.into());
        if n != h || !fits {
            return Err(E_FAIL.into());
        }
        // Náhľad bez priehľadnosti má alfu nulovú a bol by neviditeľný.
        if px.chunks(4).all(|c| c[3] == 0) {
            px.chunks_mut(4).for_each(|c| c[3] = 255);
        }
        Ok((w as u32, h as u32, px))
    }
}

pub fn system_dir() -> PathBuf {
    let mut dir = [0u16; 260];
    let n = unsafe { windows::Win32::System::SystemInformation::GetSystemDirectoryW(Some(&mut dir)) } as usize;
    String::from_utf16_lossy(&dir[..n]).into()
}

/// Obyčajné `launch` by pri súbore bez prípony mohlo spustiť `.exe` vedľa neho.
pub fn open_file(p: PathBuf) {
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if p.is_file() {
            let _ = crate::shell::execute(&p, windows::core::PCWSTR::null(), 0);
        }
        CoUninitialize();
    });
}

/// Spúšťa sa na vlastnom vlákne, pomalá appka by inak zastavila ostrov.
pub fn launch(p: PathBuf) {
    // Bez samostatnej appky je správca súborov tento program, spustený znova by otvoril nastavenia.
    if std::env::current_exe().is_ok_and(|e| e == p) {
        return crate::manager::open("").unwrap_or_else(|e| eprintln!("správca súborov: {e}"));
    }
    // Kôš patrí do správcu súborov, Windows by ho otvoril v Prieskumníkovi.
    if crate::bin::is(&p) {
        return crate::manager::open(crate::bin::PATH).unwrap_or_else(|e| eprintln!("správca súborov: {e}"));
    }
    // Sloveso `open` obíde predvolený správca a priečinok by otvoril Prieskumník.
    if p.is_dir()
        && let Some(path) = p.to_str()
    {
        return crate::manager::open(path).unwrap_or_else(|e| eprintln!("správca súborov: {e}"));
    }
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let r = ShellExecuteW(None, w!("open"), &HSTRING::from(p.as_path()), None, None, SW_SHOWNORMAL);
        if r.0 as usize <= 32 {
            let t = HSTRING::from(tr("Appku sa nepodarilo spustiť. Možno je už odinštalovaná."));
            MessageBoxW(None, &t, w!("Ostro"), MB_ICONWARNING | MB_SETFOREGROUND);
        }
        CoUninitialize();
    });
}

pub fn launch_admin(p: PathBuf) {
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        // Odmietnutie v okne UAC nie je chyba, nič sa nehlási.
        ShellExecuteW(None, w!("runas"), &HSTRING::from(p.as_path()), None, None, SW_SHOWNORMAL);
        CoUninitialize();
    });
}

/// Prieskumník s označeným súborom.
pub fn reveal(file: &Path) {
    let explorer = system_dir().with_file_name("explorer.exe");
    let arg = format!("/select,\"{}\"", file.display());
    let _ = std::process::Command::new(explorer).raw_arg(arg).spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manager_is_first_until_removed() {
        let app = |n: &str| App { id: n.into(), name: n.into(), path: n.into(), pinned: false };
        let mut a = Apps::new();
        (a.taskbar, a.hidden) = (vec![app("Mail"), app("Ostro Súbory")], Vec::new());
        a.manager = Some(app("Ostro Súbory"));
        let names = |a: &Apps| a.dock().map(|a| a.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&a), ["Ostro Súbory", "Mail"]);
        a.hidden.push("Ostro Súbory".into());
        assert_eq!(names(&a), ["Mail"]);
    }

    #[test]
    fn task_manager_is_in_system_dir() {
        assert!(system_dir().is_absolute() && system_dir().join("taskmgr.exe").is_file());
    }

    #[test]
    fn search() {
        assert_eq!(rank("Nástroj na výstrižky", "nas"), Some(0));
        assert_eq!(rank("Nástroj na výstrižky", "VYS"), Some(1));
        assert_eq!(rank("Google Chrome", "c"), Some(1));
        assert_eq!(rank("Visual Studio Code", "udio"), Some(2));
        assert_eq!(rank("Discord", "xyz"), None);
        let app = |n: &str, pinned| App { id: n.into(), name: n.into(), path: n.into(), pinned };
        let mut a = Apps::new();
        a.all = vec![app("Kód", false), app("Discord", false), app("Studio Kod", true)];
        a.filter();
        assert_eq!(a.shown, [2, 0, 1], "pripnuté sú prvé");
        a.query = "kod".into();
        a.filter();
        assert_eq!(a.shown, [0, 2]);
    }

    #[test]
    fn junk_is_left_out() {
        assert!(wanted("Discord", "com.squirrel.Discord.Discord"));
        assert!(!wanted("Acer Legal", "https://www.acer.com/legal"));
        assert!(!wanted("Čítaj", "{6D80}\\App\\README.txt"));
        assert!(!wanted("Uninstall App", "x.exe"));
    }

    #[test]
    fn dock_follows_taskbar() {
        let app = |n: &str, pinned| App { id: n.into(), name: n.into(), path: n.into(), pinned };
        let mut a = Apps { hidden: Vec::new(), ..Apps::new() };
        a.all = vec![app("Brave", false), app("Hra", true), app("Kod", true)];
        a.taskbar = vec![app("Kod", false), app("Brave", false), app("Mail", false)];
        let names = |a: &Apps| a.dock().map(|a| a.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&a), ["Kod", "Brave", "Mail", "Hra"]);
        a.hidden = vec!["Brave".into(), "Kod".into()];
        assert_eq!(names(&a), ["Kod", "Mail", "Hra"], "pripnutá v Spúšťači má prednosť");
    }

    /// Zapisuje do údajov Ostra, preto sa spúšťa s `APPDATA` v dočasnom priečinku.
    #[test]
    #[ignore]
    fn pc_dock_pins_are_kept() {
        assert!(settings::dir().starts_with(std::env::temp_dir()), "nastav APPDATA");
        let app = |n: &str| App { id: n.into(), name: n.into(), path: by_id(n), pinned: false };
        let exe = std::env::current_exe().unwrap();
        let mut a = Apps::new();
        // Každý krok sa prečíta z disku nanovo, ako po reštarte.
        let mut step = |p: &Path, on: bool, taskbar: &[&str]| {
            a.dock_pin(p, on).unwrap();
            a = Apps::new();
            let list = |l: &[&str]| l.iter().map(|n| app(n)).collect::<Vec<_>>();
            *a.loaded.lock().unwrap() = Some((list(&["Brave", "Hra", "Kod"]), Some(list(taskbar))));
            a.collect();
            a.dock().map(|a| a.path.clone()).collect::<Vec<_>>()
        };
        let (brave, hra, kod) = (by_id("Brave"), by_id("Hra"), by_id("Kod"));
        let win = ["Kod", "Brave"];
        assert_eq!(step(&hra, true, &win), [&kod, &brave, &hra].map(Clone::clone));
        assert_eq!(step(&brave, false, &win), [&kod, &hra].map(Clone::clone));
        assert_eq!(step(&exe, true, &win), [&kod, &hra, &exe].map(Clone::clone));
        assert_eq!(step(&brave, true, &win), [&kod, &brave, &hra, &exe].map(Clone::clone));
        assert_eq!(step(&exe, false, &win), [&kod, &brave, &hra].map(Clone::clone));
        // Odobratá z docku sa ukáže, keď ju používateľ vo Windows odopne a znova pripne.
        assert_eq!(step(&kod, false, &["Brave"]), [&brave, &hra].map(Clone::clone));
        assert_eq!(step(&hra, false, &win), [&kod, &brave].map(Clone::clone));
    }

    #[test]
    fn windows_find_their_app() {
        let app = |n: &str| App { id: n.into(), name: n.into(), path: n.into(), pinned: false };
        let mut a = Apps::new();
        a.all = vec![app(""), app("Chrome"), app("Chrome._crx_a.UserData.Profile1")];
        let find = |id| a.by_window(id).map(|a| a.id.as_str());
        assert_eq!(find("chrome"), Some("Chrome"));
        assert_eq!(find("Chrome.UserData.Profile1"), Some("Chrome"));
        assert_eq!(find("Chrome._crx_a.UserData.Profile1"), Some("Chrome._crx_a.UserData.Profile1"));
        assert_eq!((find("Chromex"), find("Žaba")), (None, None));
    }

    /// Iba číta, čo je pripnuté na paneli Windows.
    #[test]
    #[ignore]
    fn pc_pinned() {
        unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let l = pinned().unwrap();
        println!("{} {l:#?}", pins_version());
        assert!(l.iter().all(|a| icon(&a.path).is_ok()));
    }

    #[test]
    #[ignore]
    fn pc_icon_speed() {
        for mode in [COINIT_MULTITHREADED, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, COINIT_APARTMENTTHREADED] {
            std::thread::spawn(move || {
                unsafe { _ = CoInitializeEx(None, mode) };
                let list = start_menu().unwrap();
                let t = std::time::Instant::now();
                let ms: Vec<_> = list[..24]
                    .iter()
                    .map(|a| {
                        let t = std::time::Instant::now();
                        _ = icon(&a.path);
                        t.elapsed().as_millis()
                    })
                    .collect();
                println!("{mode:?} {:?} {ms:?}", t.elapsed());
            })
            .join()
            .unwrap();
        }
    }

    #[test]
    fn start_menu_has_apps_with_icons() {
        unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let list = start_menu().unwrap();
        assert!(list.len() > 5 && list.iter().all(|a| is_app(&a.path) && !a.name.is_empty()));
        assert_eq!(from_text(&String::from_utf8(to_text(&list)).unwrap()), list);
        assert!(icon(&list[0].path).unwrap().iter().any(|b| *b != 0));
    }
}
