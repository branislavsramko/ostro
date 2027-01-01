//! Voliteľný panel úloh: dock, ktorý pláva pri spodnom okraji nad oknami namiesto panela Windows. Skutočný panel je iba
//! skrytý a má zapnuté automatické skrývanie, aby jeho miesto dostali okná. Po skončení sa vráti pôvodné nastavenie.
use crate::anim::Spring;
use crate::apps::{self, Apps, Helper};
use crate::card::{Action, Ui};
use crate::gfx::*;
use crate::icons;
use crate::lang::tr;
use crate::mic;
use crate::settings::{self, Dock, Side, Style};
use crate::theme::*;
use crate::tray::{self, Tray};
use std::cell::Cell;
use std::collections::HashMap;
use std::f32::consts::{PI, TAU};
use std::ffi::c_void;
use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::time::Instant;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::{
    CombineRgn, CreateRectRgn, DeleteObject, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    RGN_OR, SetWindowRgn,
};
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::Common::IObjectArray;
use windows::Win32::UI::Shell::{
    ABM_GETSTATE, ABM_SETSTATE, ABS_AUTOHIDE, ADLT_RECENT, APPBARDATA, ApplicationDocumentLists,
    IApplicationDocumentLists, IShellItem, IShellItem2, SHAppBarMessage, SHCreateItemFromParsingName,
    SHEmptyRecycleBinW, SHQUERYRBINFO, SHQueryRecycleBinW, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, GUID, HRESULT, HSTRING, IUnknown, PCSTR, PWSTR, Result, interface, w};

mod islands;
mod tile;
/// Za Apple dockom sa zmenil obraz, sklo treba prekresliť.
pub const MSG_GLASS: u32 = WM_APP + 40;
/// Medzera medzi dockom a okrajom obrazovky.
const LIFT: f32 = 8.0;
/// Miesto nad ikonou pod myšou na menovku.
const LABEL: f32 = 45.0;
/// Výška ostrovčeka.
const ISLE: f32 = 56.0;

pub use islands::{Info, Isle, TRAIL, code_in, memory};

const BIN: &str = "shell:RecycleBinFolder";

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Slot {
    Trash,
    Isle(Isle),
    App(usize),
    /// Náhľad okna a jeho krížik, poradie v `Item::wins`.
    Win(usize),
    Shut(usize),
}

/// Jedna ikona appky a jej okná.
#[derive(Clone, PartialEq, Debug)]
pub struct Item {
    pub path: PathBuf,
    pub name: String,
    pub pinned: bool,
    pub wins: Vec<isize>,
}

/// Položka ponuky na pravý klik.
pub enum Pick {
    Line,
    /// Nadpis, nedá sa naň kliknúť.
    Head,
    Launch(PathBuf),
    /// Nedávny súbor, otvorí sa presne on.
    Open(PathBuf),
    Admin(PathBuf),
    /// Ukáže súbor appky v jeho priečinku.
    Reveal(PathBuf),
    Show(isize),
    Close(Vec<isize>),
    /// Pridať na dock alebo z neho odobrať.
    Pin(PathBuf, bool),
    /// Otvorí Spúšťač, tam sa dá pripnúť hocijaká appka.
    Add,
    Tasks,
    Settings,
    Off,
    /// Vysypať Kôš, Windows sa predtým opýta.
    Empty,
}

pub type Menu = Vec<(Pick, String)>;

// --- Panel Windows ---

fn show_windows_bar(on: bool) {
    if let Some(h) = tray::real() {
        unsafe { _ = ShowWindowAsync(h, if on { SW_SHOWNA } else { SW_HIDE }) };
    }
}

/// Telo `ostro.exe --straz`: čaká, kým Ostro skončí, a vráti panel Windows, aj keby Ostro spadlo.
pub fn guard() {
    let _ = io::copy(&mut io::stdin(), &mut io::sink());
    enlarge(None, HWND::default());
    show_windows_bar(true);
    give_back_space();
    crate::banners::give_back();
}

/// Súbor existuje, kým má panel Windows automatické skrývanie zapnuté od Ostra. Prežije aj vypnutie počítača.
const MARK: &str = "panel-windows.txt";

/// Miesto panela Windows dostanú okná, dock leží nad nimi. Uvoľniť ho musí sám Prieskumník: keď pracovnú plochu zmení
/// niekto iný, vracia ju späť a maximalizované okná medzitým skáču.
pub fn free_space() {
    let state = bar_state(ABM_GETSTATE, 0);
    if state & ABS_AUTOHIDE == 0 {
        // Bez značky by sa pôvodné nastavenie nedalo vrátiť.
        match settings::write(MARK, "") {
            Ok(()) => _ = bar_state(ABM_SETSTATE, state | ABS_AUTOHIDE),
            Err(e) => eprintln!("panel Windows: {e}"),
        }
    }
}

/// Vráti panelu Windows miesto, ak mu ho vzalo Ostro.
pub fn give_back_space() {
    let mark = settings::dir().join(MARK);
    if mark.exists() {
        bar_state(ABM_SETSTATE, bar_state(ABM_GETSTATE, 0) & !ABS_AUTOHIDE);
        let _ = std::fs::remove_file(mark);
    }
}

fn bar_state(what: u32, state: u32) -> u32 {
    let mut d = APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        hWnd: tray::real().unwrap_or_default(),
        lParam: LPARAM(state as isize),
        ..Default::default()
    };
    unsafe { SHAppBarMessage(what, &mut d) as u32 }
}

/// Prieskumník svoj panel občas sám ukáže, napríklad po zmene rozlíšenia.
extern "system" fn shown(_: HWINEVENTHOOK, _: u32, hwnd: HWND, object: i32, _: i32, _: u32, _: u32) {
    if object == OBJID_WINDOW.0 && Some(hwnd) == tray::real() {
        show_windows_bar(false);
    }
}

/// Skryje panel Windows a stráži, aby skrytý ostal.
fn hide() -> HWINEVENTHOOK {
    show_windows_bar(false);
    free_space();
    let mut pid = 0;
    unsafe {
        let thread = tray::real().map_or(0, |h| GetWindowThreadProcessId(h, Some(&mut pid)));
        SetWinEventHook(EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW, None, Some(shown), pid, thread, WINEVENT_OUTOFCONTEXT)
    }
}

// --- Okná ---

/// Neverejné rozhranie, ktorým panel Windows priraďuje okná k appkám. Keď chýba, stačí cesta k súboru.
#[interface("de25675a-72de-44b4-9373-05170450c140")]
unsafe trait IApplicationResolver: IUnknown {
    fn for_shortcut(&self) -> HRESULT;
    fn for_shortcut_object(&self) -> HRESULT;
    fn for_window(&self, h: HWND, id: *mut PWSTR, a: *mut BOOL, b: *mut BOOL, c: *mut BOOL) -> HRESULT;
}

const RESOLVER: GUID = GUID::from_u128(0x660b90c8_73a9_4b58_8cae_355b7f55341b);

fn app_id(r: &IApplicationResolver, h: HWND) -> Option<String> {
    let mut id = PWSTR::null();
    let none = std::ptr::null_mut();
    unsafe {
        r.for_window(h, &mut id, none, none, none).ok().ok()?;
        let s = id.to_string().ok();
        CoTaskMemFree(Some(id.0 as *const c_void));
        s
    }
}

/// Okná, ktoré patria do panela úloh, ako ich vyberá Windows.
pub(crate) fn windows() -> Vec<HWND> {
    unsafe extern "system" fn one(h: HWND, out: LPARAM) -> BOOL {
        unsafe {
            let ex = WINDOW_EX_STYLE(GetWindowLongPtrW(h, GWL_EXSTYLE) as u32);
            let owned = GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid());
            let plain = !owned && !ex.contains(WS_EX_TOOLWINDOW) && !ex.contains(WS_EX_NOACTIVATE);
            let mut cloaked = 0u32;
            if IsWindowVisible(h).as_bool() && (plain || ex.contains(WS_EX_APPWINDOW)) && GetWindowTextLengthW(h) > 0 {
                // Uspaté appky zo Storu a okná na inej virtuálnej ploche.
                let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4);
                if cloaked == 0 {
                    (*(out.0 as *mut Vec<HWND>)).push(h);
                }
            }
        }
        true.into()
    }
    let mut out = Vec::new();
    unsafe { _ = EnumWindows(Some(one), LPARAM(&raw mut out as isize)) };
    out
}

pub(crate) fn title(h: isize) -> String {
    let mut b = [0u16; 200];
    let n = unsafe { GetWindowTextW(HWND(h as _), &mut b) } as usize;
    String::from_utf16_lossy(&b[..n])
}

/// Ku ktorej appke okno patrí: cesta z ponuky Štart alebo z panela Windows, inak jeho súbor.
fn owner(r: Option<&IApplicationResolver>, h: HWND, apps: &Apps) -> Option<PathBuf> {
    // Správca beží ako ostro.exe aj ako Ostro-subory.exe, v docku má byť iba raz.
    if crate::manager::running() == Some(h)
        && let Some(p) = apps.manager_path()
    {
        return Some(p.into());
    }
    if let Some(a) = r.and_then(|r| app_id(r, h)).and_then(|id| apps.by_window(&id)) {
        return Some(a.path.clone());
    }
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    mic::process_path(pid).ok().map(Into::into)
}

/// Pripnuté sú prvé, ostatné si držia miesto podľa toho, kedy sa otvorili.
fn arrange(old: &[Item], pins: &[(PathBuf, String)], wins: &[(isize, PathBuf)]) -> Vec<Item> {
    let mut out: Vec<Item> = pins
        .iter()
        .map(|(path, name)| Item { path: path.clone(), name: name.clone(), pinned: true, wins: Vec::new() })
        .collect();
    let before = old.iter().map(|i| &i.path).chain(wins.iter().map(|w| &w.1));
    for path in before {
        if !out.iter().any(|i| i.path == *path) {
            out.push(Item { path: path.clone(), name: String::new(), pinned: false, wins: Vec::new() });
        }
    }
    for i in &mut out {
        let mine = |h: &isize| wins.iter().any(|w| w.0 == *h && w.1 == i.path);
        i.wins = old.iter().flat_map(|o| &o.wins).copied().filter(mine).collect();
        let new: Vec<_> = wins.iter().filter(|w| w.1 == i.path && !i.wins.contains(&w.0)).map(|w| w.0).collect();
        // Windows vymenúva okná od najvyššieho, najnovšie teda patrí na koniec.
        i.wins.extend(new.into_iter().rev());
    }
    out.retain(|i| i.pinned || !i.wins.is_empty());
    out
}

/// Klik na appku s jedným oknom: ukáže ho, a ak už je vpredu, skryje.
fn toggle(h: isize, front: isize) {
    let w = HWND(h as _);
    if h == front && !unsafe { IsIconic(w) }.as_bool() {
        unsafe { _ = ShowWindowAsync(w, SW_MINIMIZE) };
    } else {
        raise(h);
    }
}

pub fn raise(h: isize) {
    let w = HWND(h as _);
    unsafe {
        if IsIconic(w).as_bool() {
            let _ = ShowWindowAsync(w, SW_RESTORE);
        }
        let _ = SetForegroundWindow(w);
    }
}

/// Či je vpredu ponuka Štart alebo hľadanie z nej.
fn start_open() -> bool {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid)) };
    mic::process_path(pid).is_ok_and(|p| is_start(&p))
}

fn is_start(exe: &str) -> bool {
    let name = exe.rsplit('\\').next().unwrap_or_default();
    ["SearchHost.exe", "StartMenuExperienceHost.exe"].iter().any(|n| name.eq_ignore_ascii_case(n))
}

pub fn empty_bin() {
    // Okno s otázkou patrí Windowsu a drží vlákno, kým neodpovieš.
    std::thread::spawn(|| unsafe { _ = SHEmptyRecycleBinW(None, None, 0) });
}

pub fn close(wins: &[isize]) {
    for h in wins {
        let cmd = WPARAM(SC_CLOSE as usize);
        unsafe { _ = PostMessageW(Some(HWND(*h as _)), WM_SYSCOMMAND, cmd, LPARAM(0)) };
    }
}

/// Kalendár má vo Windows 10 inú skratku než v jedenástke.
pub fn calendar_keys(build: u32) -> &'static [VIRTUAL_KEY] {
    if build >= 22000 { &[VK_LWIN, VK_N] } else { &[VK_LWIN, VK_MENU, VK_D] }
}

/// Číslo zostavy Windows. `GetVersionEx` ho appke bez manifestu zatají.
pub fn windows_build() -> u32 {
    let (mut b, mut n) = ([0u16; 16], 32u32);
    let key = w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion");
    let to = Some(b.as_mut_ptr().cast());
    unsafe { _ = RegGetValueW(HKEY_LOCAL_MACHINE, key, w!("CurrentBuild"), RRF_RT_REG_SZ, None, to, Some(&mut n)) };
    String::from_utf16_lossy(&b).trim_end_matches('\0').parse().unwrap_or(0)
}

/// Štart, rýchle nastavenia a notifikácie otvára Windows sám, stačia ich skratky.
pub fn press(keys: &[VIRTUAL_KEY]) {
    let key = |k: &VIRTUAL_KEY, flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: *k, dwFlags: flags, ..Default::default() } },
    };
    let down = keys.iter().map(|k| key(k, KEYBD_EVENT_FLAGS(0)));
    let all: Vec<_> = down.chain(keys.iter().rev().map(|k| key(k, KEYEVENTF_KEYUP))).collect();
    unsafe { SendInput(&all, size_of::<INPUT>() as i32) };
}

// --- Panel ---

/// Rozmery radu ikon podľa schváleného návrhu: výška docku, políčko appky, ikona v ňom a jej spodok zhora.
const H: f32 = 61.0;
const PAD: f32 = 7.0;
const APP: f32 = 48.0;
const ICON: f32 = 40.0;
const FLOOR: f32 = H - 12.0;
/// Koľko pixelov skrytého docku ostane pri okraji, aby ho myš vedela vytiahnuť.
const STRIP: i32 = 2;
/// Náhľady okien: jedno políčko, obrázok v ňom a koľko radov sa najviac ukáže.
const TILE: (f32, f32) = (212.0, 156.0);
const SHOT: (f32, f32) = (196.0, 112.0);
const ROWS: usize = 3;
/// Časovač, ktorý náhľad po chvíli ukáže alebo zavrie.
pub const T_PEEK: usize = 18;
/// Časovač, po ktorom sa okno pod náhľadom ukáže vo svojej veľkosti.
pub const T_BIG: usize = 19;
/// Časovač, ktorý pozrie, či v Koši niečo je.
pub const T_BIN: usize = 23;

fn bin_full() -> bool {
    let mut info = SHQUERYRBINFO { cbSize: size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
    unsafe { SHQueryRecycleBinW(None, &mut info) }.is_ok() && info.i64NumItems > 0
}

/// Miesto pre oddeľovač v Apple docku.
const SEP: f32 = 5.0;
/// O koľko Apple dock nechá ikonu poskočiť pri spustení a ako dlho skáče.
const HOP: f32 = 14.0;
const HOPPING: f32 = 1.8;

/// Obdĺžnik v docku: `u` pozdĺž neho, `v` od okraja obrazovky. `t` je hĺbka okna.
fn across(side: Side, t: f32, (u0, u1): (f32, f32), (v0, v1): (f32, f32)) -> Rect {
    match side {
        Side::Bottom => Rect { left: u0, top: t - v1, right: u1, bottom: t - v0 },
        Side::Left => Rect { left: v0, top: u0, right: v1, bottom: u1 },
        Side::Right => Rect { left: t - v1, top: u0, right: t - v0, bottom: u1 },
    }
}

/// Ukáže okno na jeho mieste a ostatné spriehľadní, `None` všetko vráti. Okná sa pritom nehýbu ani neaktivujú.
/// Robí to Windows neverejnou funkciou, ktorú volá aj jeho panel úloh. Keď chýba, nestane sa nič.
fn enlarge(win: Option<HWND>, above: HWND) {
    type Activate = unsafe extern "system" fn(BOOL, HWND, HWND, u32, *const RECT) -> HRESULT;
    const ORDINAL: usize = 113;
    const TASKBAR_THUMBNAIL: u32 = 3;
    unsafe {
        let Ok(dwm) = GetModuleHandleW(w!("dwmapi.dll")) else { return };
        let Some(f) = GetProcAddress(dwm, PCSTR(ORDINAL as *const u8)) else { return };
        let f: Activate = std::mem::transmute(f);
        let r = f(win.is_some().into(), win.unwrap_or_default(), above, TASKBAR_THUMBNAIL, std::ptr::null());
        if r.is_err() {
            eprintln!("veľký náhľad: {r:?}");
        }
    }
}

type Loaded = Arc<Mutex<Vec<(PathBuf, Option<Vec<u8>>)>>>;

/// Okno s popiskom, buď dock, alebo okienko so skrytými ikonami.
struct Pane {
    hwnd: HWND,
    surf: Surface,
    tip: HWND,
}

impl Pane {
    fn new(g: &Gfx) -> Result<Self> {
        unsafe {
            let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP;
            let inst: HINSTANCE = GetModuleHandleW(None)?.into();
            let (class, name) = (w!("OstroWidget"), w!("Ostro – panel úloh"));
            let hwnd = CreateWindowExW(ex, class, name, WS_POPUP, 0, 0, 8, 8, None, None, Some(inst), None)?;
            let surf = Surface::new(g, hwnd, 8, 8).inspect_err(|_| _ = DestroyWindow(hwnd))?;
            // Dock aj náhľady ostanú viditeľné, keď Windows ostatné okná spriehľadní.
            let stay = BOOL(1);
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_EXCLUDED_FROM_PEEK, (&raw const stay).cast(), 4);
            Ok(Self { hwnd, surf, tip: tooltip(hwnd, inst) })
        }
    }

    fn describe(&self, text: &HSTRING) {
        let t = tool(self.hwnd, text);
        unsafe {
            SendMessageW(self.tip, TTM_POP, None, None);
            SendMessageW(self.tip, TTM_UPDATETIPTEXTW, None, Some(LPARAM(&raw const t as isize)));
        }
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        unsafe { _ = DestroyWindow(self.hwnd) };
    }
}

/// Živé náhľady okien jednej appky. Kreslí ich Windows, Ostro obsah okien nečíta.
struct Peek {
    pane: Pane,
    app: PathBuf,
    /// Ľavý horný roh voči docku v pixeloch.
    at: (f32, f32),
    /// Okno a jeho náhľad, `None` ak ho Windows nedá.
    shots: Vec<(isize, Option<Shot>)>,
}

struct Shot(isize);

impl Drop for Shot {
    fn drop(&mut self) {
        unsafe { _ = DwmUnregisterThumbnail(self.0) };
    }
}

pub struct Bar {
    /// V Koši niečo je.
    full: bool,
    main: Pane,
    peek: Option<Peek>,
    /// Appka, ktorej náhľad má byť vidno, keď dobehne časovač.
    goal: Option<PathBuf>,
    /// Okno, ktoré je práve ukázané vo svojej veľkosti.
    big: Option<isize>,
    /// Ľavý horný roh docku na obrazovke a okienka voči nemu, v pixeloch.
    at: (i32, i32),
    /// Zväčšenie ikon 0..1 a miesto myši, okolo ktorého rastú.
    mag: Spring,
    mag_x: f32,
    /// 1 = dock vidno, 0 = je skrytý za okrajom.
    out: Spring,
    look: Dock,
    /// Časti okna docku, ktoré chytajú myš.
    region: Vec<[i32; 4]>,
    /// Myš je v okienku nad dockom.
    over_peek: bool,
    /// Appka, ktorej ikona práve skáče.
    hop: Option<(PathBuf, Instant)>,
    info: Info,
    /// Živé sklo pod Apple dockom a výrez obrazovky, ktorý sníma.
    glass: Option<(RECT, crate::glass::Glass)>,
    panel: Option<islands::Panel>,
    /// Panel, ktorý sa má otvoriť pri najbližšom kreslení.
    wanted: Option<Isle>,
    /// Naposledy skopírovaný kód, aby bolo vidno, že klik zabral.
    copied: Option<String>,
    k: f32,
    mon: RECT,
    ui: Ui,
    pub dirty: bool,
    view: HWND,
    message: u32,
    hook: HWINEVENTHOOK,
    resolver: Option<IApplicationResolver>,
    tray: Tray,
    icons: Vec<tray::Icon>,
    icon_pics: Vec<(Arc<tray::Pixels>, ID2D1Bitmap1)>,
    items: Vec<Item>,
    front: isize,
    /// Okná, ktoré si pýtajú pozornosť.
    flash: Vec<isize>,
    /// Tie isté ikony na štvorcoch pre Apple dock.
    /// Štvorce Apple docku, pre tmavý a svetlý režim.
    tiles: HashMap<PathBuf, [ID2D1Bitmap1; 2]>,
    pics: HashMap<PathBuf, Option<ID2D1Bitmap1>>,
    loaded: Loaded,
    /// Koniec tohto procesu vráti panel Windows. Skončí, keď sa mu zavrie vstup.
    _guard: Child,
}

impl Bar {
    pub fn new(g: &Gfx, view: HWND, message: u32, mon: &RECT, dpi: f32, look: Dock) -> Result<Self> {
        if tray::real().is_none() {
            return Err(E_FAIL.into());
        }
        let mut c = Command::new(std::env::current_exe()?);
        c.arg("--straz").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
        let guard = c.creation_flags(CREATE_NO_WINDOW.0).spawn()?;
        let main = Pane::new(g)?;
        unsafe {
            let _ = RegisterShellHookWindow(view);
            SetTimer(Some(view), T_BIN, 2000, None);
            Ok(Self {
                main,
                peek: None,
                goal: None,
                big: None,
                at: (0, 0),
                mag: Spring::new(0.0, 0.22, 1.0),
                mag_x: 0.0,
                out: Spring::new(1.0, 0.3, 1.0),
                look,
                region: Vec::new(),
                over_peek: false,
                hop: None,
                info: Info::default(),
                glass: None,
                panel: None,
                wanted: None,
                copied: None,
                k: dpi * look.size,
                mon: *mon,
                ui: Ui::default(),
                dirty: true,
                view,
                message,
                hook: hide(),
                full: bin_full(),
                resolver: CoCreateInstance(&RESOLVER, None, CLSCTX_INPROC_SERVER).ok(),
                tray: Tray::start(view, message),
                icons: Vec::new(),
                icon_pics: Vec::new(),
                items: Vec::new(),
                front: 0,
                flash: Vec::new(),
                tiles: HashMap::new(),
                pics: HashMap::new(),
                loaded: Default::default(),
                _guard: guard,
            })
        }
    }

    pub fn owns(&self, hwnd: HWND) -> bool {
        self.main.hwnd == hwnd || self.in_peek(hwnd) || self.in_panel(hwnd)
    }

    fn in_peek(&self, hwnd: HWND) -> bool {
        self.peek.as_ref().is_some_and(|p| p.pane.hwnd == hwnd)
    }

    pub fn busy(&self) -> bool {
        self.dirty || self.mag.moving() || self.out.moving() || self.hop.is_some()
    }

    /// Bez animácií vo Windows sa ikony nezväčšujú a skrytý dock sa ukáže naraz.
    pub fn step(&mut self, dt: f32, still: bool) {
        let was = (self.mag.x, self.out.x);
        let held = self.peek.is_some() || self.panel.is_some() || self.ui.mouse.is_some();
        self.out.target = (!self.look.hide || held) as u8 as f32;
        if self.hop.as_ref().is_some_and(|h| still || h.1.elapsed().as_secs_f32() > HOPPING) {
            self.hop = None;
            self.dirty = true;
        }
        self.dirty |= self.hop.is_some();
        if still {
            self.mag.snap(0.0);
            self.out.snap(self.out.target);
        } else {
            self.mag.step(dt);
            self.out.step(dt);
        }
        self.dirty |= (self.mag.x, self.out.x) != was;
    }

    /// Miesto okolo docku, do ktorého sa zväčšené ikony roztiahnu: po bokoch a hore.
    fn spare(&self) -> (f32, f32) {
        spare(self.look.zoom)
    }

    /// Prieskumník sa reštartoval a ukázal svoj panel.
    pub fn explorer_restarted(&mut self) {
        unsafe { _ = UnhookWinEvent(self.hook) };
        self.hook = hide();
    }

    pub fn place(&mut self, mon: &RECT, dpi: f32, look: Dock) {
        if look.style != self.look.style {
            self.end_peek();
            self.panel = None;
            self.mag.snap(0.0);
        }
        (self.mon, self.k, self.look, self.dirty) = (*mon, dpi * look.size, look, true);
    }

    pub fn show(&mut self, on: bool) {
        self.end_peek();
        self.panel = None;
        self.drop_glass();
        unsafe { _ = ShowWindow(self.main.hwnd, if on { SW_SHOWNOACTIVATE } else { SW_HIDE }) };
    }

    /// Po reštarte ovládača grafiky.
    pub fn new_graphics(&mut self, g: &Gfx) -> Result<()> {
        self.pics.clear();
        self.icon_pics.clear();
        self.end_peek();
        self.panel = None;
        self.drop_glass();
        self.main.surf.detach();
        self.main.surf = Surface::new(g, self.main.hwnd, 8, 8)?;
        self.dirty = true;
        Ok(())
    }

    /// Správa Windows o oknách. Vráti, či treba zoznam prečítať znova.
    pub fn shell(&mut self, code: u32, hwnd: isize) -> bool {
        match code {
            // Blikanie. To isté bez najvyššieho bitu je iba nový názov okna.
            _ if code == HSHELL_REDRAW | HSHELL_HIGHBIT => {
                if hwnd != self.front && !self.flash.contains(&hwnd) {
                    self.flash.push(hwnd);
                    self.dirty = true;
                }
                false
            }
            HSHELL_REDRAW | HSHELL_GETMINRECT | HSHELL_LANGUAGE => false,
            _ => true,
        }
    }

    /// Okná, pripnuté appky a ich ikony. Volá sa iba keď Windows ohlási zmenu.
    pub fn refresh(&mut self, apps: &Apps) {
        let front = unsafe { GetForegroundWindow() };
        let front = if self.owns(front) { self.front } else { front.0 as isize };
        let wins: Vec<_> = windows()
            .into_iter()
            .filter_map(|h| Some((h.0 as isize, owner(self.resolver.as_ref(), h, apps)?)))
            .collect();
        let pins: Vec<_> = apps.dock().map(|a| (a.path.clone(), a.name.clone())).collect();
        let mut items = arrange(&self.items, &pins, &wins);
        for i in items.iter_mut().filter(|i| i.name.is_empty()) {
            let listed = apps.taskbar.iter().chain(&apps.all).find(|a| a.path == i.path).map(|a| a.name.clone());
            i.name = listed.unwrap_or_else(|| mic::app_name(&i.path.to_string_lossy()));
        }
        self.flash.retain(|h| *h != front && wins.iter().any(|w| w.0 == *h));
        if (&items, front) != (&self.items, self.front) {
            (self.items, self.front, self.dirty) = (items, front, true);
        }
        self.load_icons();
    }

    fn load_icons(&mut self) {
        let new: Vec<_> = self.items.iter().map(|i| &i.path).filter(|p| !self.pics.contains_key(*p)).cloned().collect();
        self.pics.retain(|p, _| self.items.iter().any(|i| i.path == *p));
        self.tiles.retain(|p, _| self.pics.contains_key(p));
        if new.is_empty() {
            return;
        }
        self.pics.extend(new.iter().map(|p| (p.clone(), None)));
        let (out, to, message) = (self.loaded.clone(), self.view.0 as isize, self.message);
        std::thread::spawn(move || {
            let Ok(mut h) = Helper::start() else { return };
            let found: Vec<_> = new.into_iter().map(|p| (h.icon(&p), p)).map(|(px, p)| (p, px)).collect();
            out.lock().unwrap().extend(found);
            unsafe { _ = PostMessageW(Some(HWND(to as _)), message, WPARAM(0), LPARAM(0)) };
        });
    }

    /// Prišli obrázky appiek alebo zmena ikon pri hodinách.
    pub fn collect(&mut self, g: &Gfx) {
        let p = self.main.surf.painter(g);
        for (path, px) in self.loaded.lock().unwrap().drain(..) {
            if let Some(seen) = self.pics.get_mut(&path) {
                let side = apps::ICON;
                let square = |night| p.bitmap(side, side, &tile::tile(px.as_ref()?, side as usize, night)).ok();
                if let Some((dark, light)) = square(true).zip(square(false)) {
                    self.tiles.insert(path.clone(), [dark, light]);
                }
                *seen = px.and_then(|px| p.bitmap(apps::ICON, apps::ICON, &px).ok());
            }
        }
        self.icons = self.tray.shown();
        self.icon_pics.retain(|(px, _)| self.icons.iter().any(|i| i.px.as_ref().is_some_and(|x| Arc::ptr_eq(x, px))));
        for px in self.icons.iter().filter_map(|i| i.px.as_ref()) {
            if !self.icon_pics.iter().any(|(x, _)| Arc::ptr_eq(x, px))
                && let Ok(b) = p.bitmap(px.0, px.1, &px.2)
            {
                self.icon_pics.push((px.clone(), b));
            }
        }
        self.dirty = true;
    }

    // --- Myš ---

    /// Bez skla sa dock znova dá odfotiť.
    fn drop_glass(&mut self) {
        if self.glass.take().is_some() {
            unsafe { _ = SetWindowDisplayAffinity(self.main.hwnd, WDA_NONE) };
            self.dirty = true;
        }
    }

    /// Kôš má iba Apple dock.
    pub fn check_bin(&mut self) {
        if self.look.style == Style::Apple {
            let full = bin_full();
            self.dirty |= full != self.full;
            self.full = full;
        }
    }

    /// Sklo nakreslilo nový obraz spoza docku.
    pub fn glass_moved(&mut self) {
        if let Some((_, g)) = &self.glass {
            g.seen();
            self.dirty = true;
        }
    }

    /// Spustí sklo pre okno na tomto mieste. Vyžaduje grafickú kartu, inak ostane dock priesvitný.
    fn start_glass(&mut self, g: &Gfx, area: RECT) {
        let hwnd = self.main.hwnd;
        let mon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        unsafe { _ = GetMonitorInfoW(mon, &mut info) };
        let m = info.rcMonitor;
        let r = RECT { left: area.left - m.left, top: area.top - m.top, right: area.right - m.left, bottom: area.bottom - m.top };
        if self.glass.as_ref().is_some_and(|x| x.0 == r) {
            return;
        }
        self.glass = None;
        // Dock nesmie snímať sám seba, sklo ho preto skrýva aj pred snímkami obrazovky.
        if !g.glass || unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) }.is_err() {
            return;
        }
        match crate::glass::Glass::new(g, &self.main.surf.painter(g).dc.clone(), mon, r, self.view, MSG_GLASS) {
            Ok(mut x) => {
                x.matte = true;
                self.glass = Some((r, x));
            }
            Err(e) => {
                eprintln!("sklo docku: {e:?}");
                unsafe { _ = SetWindowDisplayAffinity(hwnd, WDA_NONE) };
            }
        }
    }

    fn side(&self) -> Side {
        if self.look.style == Style::Apple { self.look.side } else { Side::Bottom }
    }

    /// Hĺbka okna docku.
    fn depth(&self) -> f32 {
        match self.look.style {
            Style::Islands => ISLE + LIFT + 16.0,
            _ => H + LIFT + self.spare().1 + LABEL,
        }
    }

    /// Miesto myši pozdĺž docku a jej vzdialenosť od okraja obrazovky.
    fn point(&self, m: (f32, f32)) -> (f32, f32) {
        let (x, y) = (m.0 / self.k, m.1 / self.k);
        match self.side() {
            Side::Bottom => (x, self.depth() - y),
            Side::Left => (y, x),
            Side::Right => (y, self.depth() - x),
        }
    }

    /// Miesto v okne docku, aj keď je myš v okienku nad ním.
    fn local(&self, hwnd: HWND, m: (f32, f32)) -> (f32, f32) {
        let at = match &self.peek {
            _ if hwnd == self.main.hwnd => (0.0, 0.0),
            Some(p) if p.pane.hwnd == hwnd => p.at,
            _ => self.panel.as_ref().filter(|p| p.pane.hwnd == hwnd).map_or((0.0, 0.0), |p| p.at),
        };
        (m.0 + at.0, m.1 + at.1)
    }

    fn under(&self, m: (f32, f32)) -> Option<Slot> {
        match self.ui.under(m)?.a {
            Action::Bar(s) => Some(s),
            _ => None,
        }
    }

    pub fn hover(&mut self, hwnd: HWND, m: Option<(f32, f32)>) {
        let before = self.ui.mouse.and_then(|m| self.under(m));
        if m.is_some() {
            let mut t = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            unsafe { _ = TrackMouseEvent(&mut t) };
        }
        // Prázdne miesto nad dockom už k nemu nepatrí, okno ho drží iba pre zväčšené ikony.
        let (side, _) = self.spare();
        let peek = m.is_some() && (self.in_peek(hwnd) || self.in_panel(hwnd));
        let m = m.map(|m| self.local(hwnd, m)).filter(|m| peek || self.point(*m).1 <= H + LIFT || self.under(*m).is_some());
        self.ui.mouse = m;
        self.over_peek = peek;
        let now = m.and_then(|m| self.under(m));
        let near = m.filter(|_| !peek).map(|m| self.point(m).0 - side);
        self.mag.target = (near.is_some() && self.look.style != Style::Islands) as u8 as f32;
        if let Some(x) = near.filter(|x| *x != self.mag_x) {
            (self.mag_x, self.dirty) = (x, true);
        }
        // Panel ostrovčeka sa zavrie chvíľu po tom, čo z neho aj z docku odídeš.
        if self.panel.is_some() && self.ui.mouse.is_none() {
            unsafe { SetTimer(Some(self.view), T_PEEK, 700, None) };
        }
        if now != before {
            self.dirty = true;
            self.describe(now);
            match self.window(now) {
                // Prvé okno až po chvíli, ďalšie hneď.
                Some(_) if self.big.is_none() => unsafe { _ = SetTimer(Some(self.view), T_BIG, 350, None) },
                win => self.set_big(win),
            }
        }
        let app = match now {
            _ if peek => self.peek.as_ref().map(|p| p.app.clone()),
            Some(Slot::App(i)) if self.panel.is_none() => {
                self.items.get(i).filter(|i| !i.wins.is_empty()).map(|i| i.path.clone())
            }
            _ => None,
        };
        if app != self.goal {
            // Pri prelete myšou sa náhľad neukáže a cestou z ikony k nemu nezmizne.
            let ms = match (&self.peek, &app) {
                (None, _) => 400,
                (_, None) => 250,
                _ => 120,
            };
            self.goal = app;
            unsafe { SetTimer(Some(self.view), T_PEEK, ms, None) };
        }
    }

    // --- Služby Windows v ostrove ---

    /// Ikony pri hodinách: obrázok a popis, v poradí pre `tray_click`.
    pub fn tray(&self) -> Vec<(Option<ID2D1Bitmap1>, &str)> {
        let pic = |i: &tray::Icon| {
            let px = i.px.as_ref()?;
            self.icon_pics.iter().find(|x| Arc::ptr_eq(&x.0, px)).map(|x| x.1.clone())
        };
        self.icons.iter().map(|i| (pic(i), i.name())).collect()
    }

    pub fn tray_count(&self) -> usize {
        self.icons.len()
    }

    pub fn tray_click(&self, n: usize, msgs: &[u32]) {
        if let Some(i) = self.icons.get(n) {
            i.click(msgs);
        }
    }

    /// Appky, ktoré sa prihlásili, kým bol prvý Prieskumník, sa prihlásia znova.
    pub fn ask_tray(&self) {
        self.tray.ask();
    }

    // --- Náhľady okien ---

    /// Dobehol časovač: ukáže náhľady appky pod myšou, alebo ich zavrie.
    pub fn peek(&mut self, g: &Gfx) -> Result<()> {
        unsafe { _ = KillTimer(Some(self.view), T_PEEK) };
        if self.panel.is_some() && self.ui.mouse.is_none() {
            self.panel = None;
            self.dirty = true;
        }
        let Some(app) = self.goal.clone() else {
            self.end_peek();
            return Ok(());
        };
        if self.peek.as_ref().is_none_or(|p| p.app != app) {
            self.end_peek();
            self.peek = Some(Peek { pane: Pane::new(g)?, app, at: (0.0, 0.0), shots: Vec::new() });
        }
        self.dirty = true;
        Ok(())
    }

    /// Okno, ktorého náhľad je na tomto mieste.
    fn window(&self, s: Option<Slot>) -> Option<isize> {
        let (Some(Slot::Win(n) | Slot::Shut(n)), Some(p)) = (s, &self.peek) else { return None };
        self.items.iter().find(|i| i.path == p.app)?.wins.get(n).copied()
    }

    /// Dobehol časovač: okno pod náhľadom ukáže vo svojej veľkosti.
    pub fn show_big(&mut self) {
        self.set_big(self.window(self.ui.mouse.and_then(|m| self.under(m))));
    }

    fn set_big(&mut self, win: Option<isize>) {
        unsafe { _ = KillTimer(Some(self.view), T_BIG) };
        if win != self.big {
            self.big = win;
            // Náhľady ležia nad dockom, takto teda ostane vidno oboje.
            enlarge(win.map(|h| HWND(h as _)), self.main.hwnd);
        }
    }

    fn end_peek(&mut self) {
        self.set_big(None);
        unsafe { _ = KillTimer(Some(self.view), T_PEEK) };
        self.dirty |= self.peek.take().is_some();
        // Zrušené okno odchod myši neohlási a skrývaný dock by ostal vysunutý.
        if self.over_peek && self.panel.is_none() {
            self.over_peek = false;
            (self.ui.mouse, self.goal, self.mag.target) = (None, None, 0.0);
        }
    }

    fn describe(&self, s: Option<Slot>) {
        // Dock dole má vlastné menovky, ostrovčeky nie.
        let own = self.look.style != Style::Islands && self.side() == Side::Bottom;
        let text = match s.filter(|_| !own) {
            None => String::new(),
            Some(Slot::Trash) => tr("Kôš").into(),
            Some(Slot::Isle(_)) => String::new(),
            // Pri otvorenej appke popisok nahradia náhľady okien.
            Some(Slot::App(i)) => {
                self.items.get(i).filter(|i| i.wins.is_empty()).map_or(String::new(), |i| i.name.clone())
            }
            Some(Slot::Win(_) | Slot::Shut(_)) => String::new(),
        };
        self.main.describe(&HSTRING::from(&text));
    }

    /// Popisok patrí nad okno, inak by zakryl susedné ikony. Vráti, či ho treba nechať tam.
    pub fn place_tip(&self, n: &NMHDR) -> bool {
        let pane = &self.main;
        if pane.tip != n.hwndFrom || n.code != TTN_SHOW {
            return false;
        }
        let (mut t, mut w, mut p) = (RECT::default(), RECT::default(), POINT::default());
        unsafe {
            _ = GetWindowRect(pane.tip, &mut t);
            _ = GetWindowRect(pane.hwnd, &mut w);
            _ = GetCursorPos(&mut p);
            let gap = (4.0 * self.k) as i32;
            let (tw, th) = (t.right - t.left, t.bottom - t.top);
            let (x, y) = match self.side() {
                Side::Bottom => ((p.x - tw / 2).min(self.mon.right - tw).max(self.mon.left), w.top - gap - th),
                Side::Left => (w.right + gap, p.y - th / 2),
                Side::Right => (w.left - gap - tw, p.y - th / 2),
            };
            SetWindowPos(pane.tip, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE).is_ok()
        }
    }

    /// Klik. Ak má otvoriť ponuku, vráti jej položky.
    pub fn click(&mut self, hwnd: HWND, m: (f32, f32), left: bool) -> Menu {
        let slot = self.under(self.local(hwnd, m));
        // Otvorený Štart drží popredie a žiadne okno cez neho nepustí, najprv ho treba zavrieť.
        if start_open() {
            press(&[VK_LWIN]);
        }
        if let Some(h) = self.window(slot) {
            if left && matches!(slot, Some(Slot::Shut(_))) {
                self.set_big(None);
                close(&[h]);
            } else if left {
                self.end_peek();
                raise(h);
            }
            return Vec::new();
        }
        if hwnd == self.main.hwnd && !matches!(slot, Some(Slot::Isle(_))) {
            self.dirty |= self.panel.take().is_some();
        }
        let many = matches!(slot, Some(Slot::App(i)) if self.items.get(i).is_some_and(|i| i.wins.len() > 1));
        if hwnd == self.main.hwnd && !(left && many) {
            self.end_peek();
        }
        match (slot, left) {
            (Some(Slot::Win(_) | Slot::Shut(_)), _) => {}
            // Medzery medzi náhľadmi.
            (None, _) if hwnd != self.main.hwnd => {}
            (Some(Slot::Trash), true) => apps::launch(BIN.into()),
            (Some(Slot::Trash), false) => {
                return vec![
                    (Pick::Launch(BIN.into()), tr("Otvoriť").into()),
                    (Pick::Line, String::new()),
                    (Pick::Empty, tr("Vysypať Kôš").into()),
                ];
            }
            (Some(Slot::Isle(i)), true) => self.isle(i),
            (Some(Slot::Isle(_)), false) => {}
            (Some(Slot::App(i)), left) => {
                let Some(i) = self.items.get(i) else { return Vec::new() };
                match (left, &i.wins[..]) {
                    (true, []) => {
                        if self.look.style == Style::Apple {
                            self.hop = Some((i.path.clone(), Instant::now()));
                            self.dirty = true;
                        }
                        apps::launch(i.path.clone());
                    }
                    (true, [h]) => toggle(*h, self.front),
                    (true, _) => {
                        self.goal = Some(i.path.clone());
                        unsafe { SetTimer(Some(self.view), T_PEEK, 1, None) };
                    }
                    (false, _) => {
                        let id = app_id_of(i, self.resolver.as_ref());
                        return app_menu(i, id.map_or(Vec::new(), |id| recent(&id)), target(&i.path));
                    }
                }
            }
            (None, true) => {}
            (None, false) => {
                return vec![
                    (Pick::Add, tr("Pridať appku…").into()),
                    (Pick::Tasks, tr("Správca úloh").into()),
                    (Pick::Settings, tr("Nastavenia Ostra").into()),
                    (Pick::Line, String::new()),
                    (Pick::Off, tr("Vrátiť panel Windows").into()),
                ];
            }
        }
        Vec::new()
    }

    // --- Kreslenie ---

    /// Nastaví, ktoré časti okna chytajú myš. Zvyšok prepúšťa kliknutia oknám pod ním.
    fn set_region(&mut self, parts: Vec<[i32; 4]>) {
        if self.region == parts {
            return;
        }
        unsafe {
            let all = CreateRectRgn(0, 0, 0, 0);
            for [l, t, r, b] in &parts {
                let one = CreateRectRgn(*l, *t, *r, *b);
                CombineRgn(Some(all), Some(all), Some(one), RGN_OR);
                _ = DeleteObject(one.into());
            }
            SetWindowRgn(self.main.hwnd, Some(all), false);
        }
        self.region = parts;
    }

    pub fn render(&mut self, g: &Gfx, th: &Theme, info: Info) -> Result<()> {
        self.dirty = false;
        self.info = info;
        if self.look.style == Style::Islands {
            self.render_islands(g, th)?;
        } else {
            self.render_row(g, th)?;
        }
        self.render_peek(g, th)?;
        self.render_panel(g, th)
    }

    /// Apple a terajší dock: jeden rad ikon.
    fn render_row(&mut self, g: &Gfx, th: &Theme) -> Result<()> {
        let apple = self.look.style == Style::Apple;
        let edge = self.side();
        let (side, _) = self.spare();
                let k = self.k;
        let n = self.items.len();
        // Apple oddelí otvorené nepripnuté appky a na konci má Kôš.
        let split = self.items.iter().position(|i| !i.pinned).filter(|&i| apple && i > 0);
        let rest = 2.0 * PAD + SEP * (split.is_some() as u8 + apple as u8) as f32;
        let cells = n + apple as usize;
        let long = match edge {
            Side::Bottom => self.mon.right - self.mon.left,
            _ => self.mon.bottom - self.mon.top,
        };
        let cell = cell(long as f32 / k - 2.0 * side - rest, cells, APP);
        let w = rest + cell * cells as f32;
        let t = self.depth();
        let (main, deep) = (((w + 2.0 * side) * k).ceil() as i32, (t * k).round() as i32);
        let m = self.mon;
        let (pw, ph) = if edge == Side::Bottom { (main, deep) } else { (deep, main) };
        self.at = match edge {
            Side::Bottom => (m.left + (m.right - m.left - pw) / 2, m.bottom - ph),
            Side::Left => (m.left, m.top + (m.bottom - m.top - ph) / 2),
            Side::Right => (m.right - pw, m.top + (m.bottom - m.top - ph) / 2),
        };
        self.main.surf.resize(pw as u32, ph as u32)?;
        if apple {
            self.start_glass(g, RECT { left: self.at.0, top: self.at.1, right: self.at.0 + pw, bottom: self.at.1 + ph });
        } else {
            self.drop_glass();
        }
        let big = self.mag.x > 0.0 || self.mag.target > 0.0 || self.hop.is_some();
                unsafe {
            _ = SetWindowPos(self.main.hwnd, Some(HWND_TOPMOST), self.at.0, self.at.1, pw, ph, SWP_NOACTIVATE);
        }
        // Miesto pre zväčšené ikony leží nad oknami appiek, v pokoji nesmie brať ich kliknutia. Skrytý dock takisto.
        let from_edge = match () {
            _ if self.out.x <= 0.0 && self.out.target <= 0.0 => STRIP,
            _ if big => deep,
            // O kúsok viac, aby región neorezal tieň nad dockom.
            _ => ((H + LIFT + 10.0) * k) as i32,
        };
        self.set_region(vec![match edge {
            Side::Bottom => [0, ph - from_edge, pw, ph],
            Side::Left => [0, 0, from_edge, ph],
            Side::Right => [pw - from_edge, 0, pw, ph],
        }]);

        self.ui.hits.clear();
        self.ui.at = (0.0, 0.0, k);
        let p = self.main.surf.begin(g);
        p.place(0.0, 0.0, k);
        // Apple zväčšuje celé políčka podľa návrhu a dock sa rozťahuje zo stredu, terajší drží bod pod myšou.
        let starts: Vec<f32> = (0..cells)
            .map(|i| {
                let seps = split.is_some_and(|s| i >= s) as u8 + (apple && i == n) as u8;
                PAD + cell * i as f32 + SEP * seps as f32
            })
            .collect();
        let zoom = self.look.zoom * self.mag.x;
        let grown = grown(&starts, cell, self.mag_x, zoom);
        let total: f32 = grown.iter().sum();
        let go = |x: f32| {
            let before: f32 = starts.iter().zip(&grown).map(|(from, g)| g * ((x - from) / cell).clamp(0.0, 1.0)).sum();
            x + side - total / 2.0 + before
        };
        // Skrytý dock je odsunutý za okraj.
        let off = LIFT + (H + LIFT) * (self.out.x - 1.0);
        let at = |u: (f32, f32), v: (f32, f32)| across(edge, t, u, (v.0 + off, v.1 + off));
        let body = at((go(0.0), go(w)), (0.0, H));
        let scaled = |r: Rect| Rect { left: r.left * k, top: r.top * k, right: r.right * k, bottom: r.bottom * k };
        let lens = self.glass.as_mut().map(|x| &mut x.1);
        frosted(&p, body, scaled(body), 22.0 * th.round, k, th, self.look.light, !apple, lens)?;
        p.place(0.0, 0.0, k);

        let ui = &mut self.ui;
        let x = Cell::new(PAD);
        // Ikona rastie od okraja dovnútra. Jej horný kus trčí z docku, aj ten má reagovať.
        let icon = |ui: &mut Ui, w: f32, s: Slot, hop: f32| {
            let (from, to) = (x.get(), x.get() + w);
            x.set(to);
            let (a, b) = (go(from), go(to));
            // Aj medzera pod Apple dockom až po okraj obrazovky patrí ikone.
            ui.hot(at((a, b), (-LIFT, H)), Action::Bar(s));
            // Medzera medzi ikonami ostáva rovnaká, rastie iba ikona.
            let size = (b - a - 4.0) / 1.1;
            let floor = H - FLOOR;
            ui.hot(at(((a + b - size) / 2.0, (a + b + size) / 2.0), (floor, floor + size)), Action::Bar(s));
            (at(((a + b - size) / 2.0, (a + b + size) / 2.0), (floor + hop, floor + hop + size)), (a + b) / 2.0)
        };
        let line = || {
            let u = go(x.get() + SEP / 2.0);
            x.set(x.get() + SEP);
            p.fill(at((u - 0.5, u + 0.5), (13.3, 50.7)), 0.0, fade(WHITE, 0.14));
        };

        for (i, item) in self.items.iter().enumerate() {
            if split == Some(i) {
                line();
            }
            let hop = self.hop.as_ref().filter(|h| h.0 == item.path && item.wins.is_empty());
            let hop = hop.map_or(0.0, |h| HOP * (h.1.elapsed().as_secs_f32() * PI / 0.6).sin().abs());
            let (r, mid) = icon(ui, cell, Slot::App(i), hop);
            let (front, calls) = (item.wins.contains(&self.front), item.wins.iter().any(|h| self.flash.contains(h)));
            match self.tiles.get(&item.path).filter(|_| apple).map(|t| &t[usize::from(self.look.light)]) {
                Some(b) => p.small_image(b, r),
                None => app_icon(&p, self.pics.get(&item.path), &item.name, r),
            }
            let dot = at((mid, mid), (5.0, 5.0));
            // Appka v popredí má farebnú bodku.
            let color = if front { accent(th, self.look.light) } else { fade(WHITE, 0.85) };
            if calls {
                p.circle(dot.left, dot.top, 2.4, crate::day::ORANGE);
            } else if self.look.dots && !item.wins.is_empty() {
                p.circle(dot.left, dot.top, 2.0, color);
            }
        }
        if apple {
            line();
            let (r, _) = icon(ui, cell, Slot::Trash, 0.0);
            let size = r.right - r.left;
            let (cx, cy) = (r.left + size / 2.0, r.top + size / 2.0);
            // Sklenený kôš: priesvitné telo, veko a rebrá. Návrh ho má v políčku o desatinu väčšom než ikona.
            let size = size * 1.1;
            // Biely kôš ostáva biely aj v svetlom režime.
            p.wear(None);
            p.icon(icons::BIN, cx, cy, size, 0.0, rgba(0xffffff, 0.69));
            p.icon(icons::BIN, cx, cy, size, 0.75, rgb(0xffffff));
            p.icon(icons::BIN_LID, cx, cy, size, 0.0, rgb(0xd9dce6));
            p.icon(icons::BIN_LID, cx, cy, size, 0.75, rgb(0xffffff));
            p.icon(icons::BIN_RIBS, cx, cy, size, 0.8, rgb(0x7d8294));
            if self.full {
                // Pokrčený papier trčí z koša.
                p.icon(icons::PAPER, cx, cy, size, 0.0, rgb(0xfbfbfd));
                p.icon(icons::PAPER_FOLDS, cx, cy, size, 0.6, rgb(0x9aa0b4));
            }
            p.wear(Some(th));
        }

        // Menovka nad ikonou pod myšou. Pri zvislom docku ostáva popisok Windows.
        let name = match ui.mouse.and_then(|m| ui.hits.iter().rev().find(|h| inside(h.r, (m.0 / k, m.1 / k)))) {
            Some(h) if edge == Side::Bottom && self.peek.is_none() => match h.a {
                Action::Bar(s @ Slot::App(i)) => self.items.get(i).map(|x| (s, x.name.as_str())),
                Action::Bar(s @ Slot::Trash) => Some((s, tr("Kôš"))),
                _ => None,
            },
            _ => None,
        };
        if let Some((slot, name)) = name {
            // Posledný obdĺžnik ikony je samotný obrázok, prvý celé políčko.
            if let Some(r) = ui.hits.iter().rfind(|h| h.a == Action::Bar(slot)).map(|h| h.r) {
                let width = p.width(name, Font::Regular, 12.5) + 22.0;
                let x = ((r.left + r.right - width) / 2.0).min(main as f32 / k - width - 2.0).max(2.0);
                let tag = rect(x, (r.top - 43.0).max(1.0), width, 27.0);
                p.wear(None);
                let solid = match self.look.light {
                    light if !default_look(th, light) => th.bg,
                    true => rgb(0xf7f6fa),
                    false => rgb(0x201e29),
                };
                p.fill(tag, ROUND_S * th.round, fade(solid, 0.92));
                p.wear(Some(th));
                p.stroke(tag, ROUND_S * th.round, 1.0, fade(WHITE, 0.14));
                p.text(name, tag, Font::Regular, 12.5, Align::Center, WHITE);
            }
        }

        // Kým sa ikony hýbu, čaká sa na obrazovku, inak by sa kreslilo bez prestávky.
        self.main.surf.end((big || self.out.moving()) as u32)
    }

    fn render_peek(&mut self, g: &Gfx, th: &Theme) -> Result<()> {
        let edge = self.side();
        let depth = match self.look.style {
            Style::Islands => self.depth(),
            _ => H + LIFT + self.spare().1,
        };
        let Self { peek: Some(peek), ui, items, pics, mon, k, at, .. } = self else { return Ok(()) };
        let k = *k;
        let Some((n, item)) = items.iter().enumerate().find(|(_, i)| i.path == peek.app && !i.wins.is_empty()) else {
            self.end_peek();
            return Ok(());
        };
        // Stred ikony, nad ktorou náhľady stoja.
        let icon = ui.hits.iter().find(|h| h.a == Action::Bar(Slot::App(n))).map_or((0.0, 0.0), |h| {
            ((h.r.left + h.r.right) / 2.0 * k, (h.r.top + h.r.bottom) / 2.0 * k)
        });
        let (cols, rows) = tiles(((mon.right - mon.left) as f32 / k - 2.0 * PAD) / TILE.0, item.wins.len());
        let (w, h) = (cols as f32 * TILE.0 + PAD, rows as f32 * TILE.1 + PAD);
        let (pw, ph) = ((w * k).ceil() as i32, (h * k).ceil() as i32);
        let away = ((depth + 4.0) * k) as i32;
        let along_x = (at.0 + icon.0 as i32 - pw / 2).min(mon.right - pw).max(mon.left);
        let along_y = (at.1 + icon.1 as i32 - ph / 2).min(mon.bottom - ph).max(mon.top);
        let (x, y) = match edge {
            Side::Bottom => (along_x, mon.bottom - away - ph),
            Side::Left => (mon.left + away, along_y),
            Side::Right => (mon.right - away - pw, along_y),
        };
        peek.at = ((x - at.0) as f32, (y - at.1) as f32);
        ui.at = (peek.at.0, peek.at.1, k);
        peek.pane.surf.resize(pw as u32, ph as u32)?;
        peek.shots.retain(|s| item.wins.contains(&s.0));
        let p = peek.pane.surf.begin(g);
        p.place(0.0, 0.0, k);
        glass(&p, rect(0.0, 0.0, w, h), ROUND_L, th, 0.98);
        for (i, &win) in item.wins.iter().take(cols * rows).enumerate() {
            let (left, top) = (PAD / 2.0 + (i % cols) as f32 * TILE.0, PAD / 2.0 + (i / cols) as f32 * TILE.1);
            let tile = rect(left + 2.0, top + 2.0, TILE.0 - 4.0, TILE.1 - 4.0);
            let hot = ui.hot(rect(left, top, TILE.0, TILE.1), Action::Bar(Slot::Win(i)));
            let round = ROUND_M * th.round;
            p.fill(tile, round, fade(WHITE, if hot { 0.11 } else { 0.05 }));
            if hot {
                p.stroke(tile, round, 1.5, th.accent);
            }
            if let Some(Some(b)) = pics.get(&item.path) {
                p.small_image(b, rect(left + 9.0, top + 9.0, 16.0, 16.0));
            }
            let name = rect(left + 31.0, top + 7.0, TILE.0 - 66.0, 20.0);
            p.text(&title(win), name, Font::Semibold, 12.5, Align::Left, fade(WHITE, 0.92));
            let shut = rect(left + TILE.0 - 32.0, top + 5.0, 24.0, 24.0);
            let over = ui.hot(shut, Action::Bar(Slot::Shut(i)));
            if over {
                p.fill(shut, ROUND_S, fade(crate::panels::RED, 0.9));
            }
            let ink = fade(WHITE, if hot { 0.95 } else { 0.4 });
            p.icon(icons::CLOSE, shut.left + 12.0, shut.top + 12.0, 13.0, 2.2, ink);

            if !peek.shots.iter().any(|s| s.0 == win) {
                let shot = unsafe { DwmRegisterThumbnail(peek.pane.hwnd, HWND(win as _)) };
                peek.shots.push((win, shot.ok().map(Shot)));
            }
            let place = rect(left + 8.0, top + 36.0, SHOT.0, SHOT.1);
            let shot = peek.shots.iter().find(|s| s.0 == win).and_then(|s| s.1.as_ref());
            let shown = shot.is_some_and(|s| s.place(place, k).is_ok());
            if !shown && let Some(Some(b)) = pics.get(&item.path) {
                let (cx, cy) = (place.left + SHOT.0 / 2.0, place.top + SHOT.1 / 2.0);
                p.small_image(b, rect(cx - 24.0, cy - 24.0, 48.0, 48.0));
            }
        }
        peek.pane.surf.end(0)?;
        let show = SWP_NOACTIVATE | SWP_SHOWWINDOW;
        unsafe { SetWindowPos(peek.pane.hwnd, Some(HWND_TOPMOST), x, y, pw, ph, show) }
    }
}

impl Drop for Bar {
    fn drop(&mut self) {
        self.end_peek();
        unsafe {
            let _ = UnhookWinEvent(self.hook);
            let _ = DeregisterShellHookWindow(self.view);
            let _ = KillTimer(Some(self.view), T_BIN);
        }
        show_windows_bar(true);
    }
}

impl Shot {
    /// Umiestni náhľad do stredu `r` tak, aby sa zmestil celý.
    fn place(&self, r: Rect, k: f32) -> Result<()> {
        let size = unsafe { DwmQueryThumbnailSourceSize(self.0) }?;
        if size.cx <= 0 || size.cy <= 0 {
            return Err(E_FAIL.into());
        }
        let (w, h) = fit((size.cx as f32, size.cy as f32), ((r.right - r.left) * k, (r.bottom - r.top) * k));
        let (x, y) = (((r.left + r.right) * k - w) / 2.0, ((r.top + r.bottom) * k - h) / 2.0);
        let t = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE,
            rcDestination: RECT { left: x as i32, top: y as i32, right: (x + w) as i32, bottom: (y + h) as i32 },
            fVisible: true.into(),
            ..Default::default()
        };
        unsafe { DwmUpdateThumbnailProperties(self.0, &t) }
    }
}

/// Zmenší rozmer do rámca so zachovaním pomeru strán. Malé okno nezväčšuje.
fn fit((w, h): (f32, f32), (max_w, max_h): (f32, f32)) -> (f32, f32) {
    let s = (max_w / w).min(max_h / h).min(1.0);
    (w * s, h * s)
}

/// Stĺpce a rady náhľadov, keď sa vedľa seba zmestí `room`.
/// shortcut: pri viac ako `ROWS` radoch sa zvyšné okná neukážu, sú v ponuke na pravý klik.
fn tiles(room: f32, n: usize) -> (usize, usize) {
    let cols = (room as usize).clamp(1, n.max(1));
    (cols, n.div_ceil(cols).clamp(1, ROWS))
}

/// Koľko miesta naviac potrebujú ikony zväčšené o `zoom`: po bokoch a hore.
/// Koľko miesta naviac potrebuje dock po bokoch (zväčšenie narastie najviac o `zoom * 114` bodov, a tieň) a hore.
fn spare(zoom: f32) -> (f32, f32) {
    ((zoom * 57.0 + 1.0).max(28.0), (ICON * (1.0 + zoom) - FLOOR + 2.0).max(0.0))
}

/// O koľko narastie každé políčko Apple docku, keď je myš na `m`: ako v návrhu `cos`, dosah 2,6 ikony.
fn grown(starts: &[f32], cell: f32, m: f32, zoom: f32) -> Vec<f32> {
    let icon = cell - 4.0;
    let bump = |from: &f32| (((from + cell / 2.0 - m).abs() / (icon * 2.6)).min(1.0) * PI).cos() / 2.0 + 0.5;
    starts.iter().map(|from| icon * zoom * bump(from)).collect()
}

/// Ikona appky, kým nepríde, tak prvé písmeno.
fn app_icon(p: &Painter, pic: Option<&Option<ID2D1Bitmap1>>, name: &str, r: Rect) {
    match pic {
        Some(Some(b)) => p.small_image(b, r),
        _ => {
            p.fill(r, (r.right - r.left) * 0.23, fade(WHITE, 0.14));
            let first: String = name.chars().take(1).collect();
            p.text(&first, r, Font::Semibold, 15.0, Align::Center, WHITE);
        }
    }
}

fn inside(r: Rect, (x, y): (f32, f32)) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn rgba(hex: u32, a: f32) -> crate::gfx::Color {
    fade(rgb(hex), a)
}

/// Farby návrhu platia pre predvolenú tému, iné témy a vlastné farby majú svoje.
fn default_look(th: &Theme, light: bool) -> bool {
    th.id == "black" && (light || th.edge.is_none())
}

pub(crate) fn accent(th: &Theme, light: bool) -> crate::gfx::Color {
    if default_look(th, light) { rgb(0x8b7cf6) } else { th.accent }
}

/// Plocha docku podľa návrhu: mäkký tieň, matné sklo, nádych farby, tenký okraj a svetlá horná hrana. `solid` je
/// terajší dock, takmer nepriehľadný a bez okraja. `px` je to isté ako `r` v pixeloch.
#[allow(clippy::too_many_arguments)]
fn frosted(
    p: &Painter,
    r: Rect,
    px: Rect,
    radius: f32,
    k: f32,
    th: &Theme,
    light: bool,
    solid: bool,
    lens: Option<&mut crate::glass::Glass>,
) -> Result<()> {
    p.wear(None);
    let grown = |d: f32, down: f32| Rect { left: r.left - d, top: r.top - d + down, right: r.right + d, bottom: r.bottom + d + down };
    // Tieň iba okolo plochy, pod sklom by ho zašedil.
    for i in 1..=26 {
        let d = i as f32;
        p.stroke(grown(d - 0.5, d * 0.45), radius + d, 1.2, rgba(0, 0.085 * (1.0 - d / 27.0).powi(2)));
    }
    let mut drawn = Ok(false);
    if let Some(lens) = lens {
        let lens_shape = p.g.path(&crate::shape(px, radius * k, 0.0, None), true)?;
        p.place(0.0, 0.0, 1.0);
        p.clip(&lens_shape, || drawn = lens.draw(p, px, radius * k, None, k).map(|()| true));
        p.place(0.0, 0.0, k);
    }
    let tint = match () {
        _ if light && default_look(th, light) => rgb(if solid { 0xf7f6fa } else { 0xf4f2f8 }),
        _ if default_look(th, light) => rgb(if solid { 0x201e29 } else { 0x1d1b26 }),
        _ => th.bg,
    };
    // Bez skla je dock hustejší, aby pod ním neprekážal text okien.
    let thick = match () {
        _ if solid => 0.92,
        _ if drawn? => 0.72,
        _ => 0.9,
    };
    p.fill(r, radius, fade(tint, thick * th.alpha));
    let inner = |d: f32| Rect { left: r.left + d, top: r.top + d, right: r.right - d, bottom: r.bottom - d };
    p.wear(Some(th));
    if !solid {
        p.stroke(inner(0.5), radius - 0.5, 1.0, fade(WHITE, 0.14));
        p.wear(None);
        p.crop(Rect { bottom: r.top + radius * 0.6, ..r }, || p.stroke(inner(1.5), radius - 1.5, 1.0, fade(WHITE, 0.18)));
        p.wear(Some(th));
    }
    Ok(())
}

/// Priesvitný podklad s okrajom.
pub(crate) fn glass(p: &Painter, r: Rect, radius: f32, th: &Theme, alpha: f32) {
    let radius = radius * th.round;
    p.fill(r, radius, fade(th.bg, alpha));
    p.border(r, radius, th, 0.18);
    p.wear(Some(th));
}

/// Šírka jednej appky. Pri mnohých sa zúžia, aby sa zmestili všetky.
fn cell(room: f32, n: usize, most: f32) -> f32 {
    (room / n.max(1) as f32).clamp(20.0, most)
}

/// Appky z ponuky Štart majú ID v ceste, ostatným ho povie okno.
fn app_id_of(i: &Item, r: Option<&IApplicationResolver>) -> Option<String> {
    let listed = i.path.to_str().and_then(|p| p.strip_prefix("shell:AppsFolder\\")).map(String::from);
    listed.or_else(|| app_id(r?, HWND(*i.wins.first()? as _)))
}

/// Nedávne súbory appky, tie isté, čo ukazuje panel Windows.
fn recent(id: &str) -> Vec<PathBuf> {
    let read = || -> Result<Vec<PathBuf>> {
        unsafe {
            let list: IApplicationDocumentLists =
                CoCreateInstance(&ApplicationDocumentLists, None, CLSCTX_INPROC_SERVER)?;
            list.SetAppID(&HSTRING::from(id))?;
            let all: IObjectArray = list.GetList(ADLT_RECENT, RECENT)?;
            Ok((0..all.GetCount()?.min(RECENT))
                .filter_map(|n| {
                    let name = all.GetAt::<IShellItem>(n).ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
                    let path = name.to_string().ok();
                    CoTaskMemFree(Some(name.0 as *const c_void));
                    path.map(PathBuf::from)
                })
                .collect())
        }
    };
    read().unwrap_or_default()
}

/// Súbor, ktorý appka spúšťa. Appky zo Storu ho nemajú.
fn target(p: &Path) -> Option<PathBuf> {
    // PKEY_Link_TargetParsingPath
    const TARGET: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0xb9b4b3fc_2b51_4a42_b5d8_324146afcf25), pid: 2 };
    if p.is_file() {
        return Some(p.into());
    }
    unsafe {
        let item: IShellItem2 = SHCreateItemFromParsingName(&HSTRING::from(p), None).ok()?;
        let s = item.GetString(&TARGET).ok()?;
        let path = s.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(s.0 as *const c_void));
        path.filter(|p| p.is_file())
    }
}

/// Ako vo Windows: nedávne, appka, pripnutie a zatvorenie.
fn app_menu(i: &Item, recent: Vec<PathBuf>, file: Option<PathBuf>) -> Menu {
    let mut m = Menu::new();
    // Jedno okno otvorí aj klik na ikonu.
    if i.wins.len() > 1 {
        m.extend(i.wins.iter().map(|h| (Pick::Show(*h), title(*h))));
        m.push((Pick::Line, String::new()));
    }
    if !recent.is_empty() {
        m.push((Pick::Head, tr("Nedávne").into()));
        for p in recent {
            let name = p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().chars().take(60).collect();
            m.push((Pick::Open(p), name));
        }
        m.push((Pick::Line, String::new()));
    }
    m.push((Pick::Launch(i.path.clone()), i.name.clone()));
    if let Some(file) = file {
        m.push((Pick::Admin(i.path.clone()), tr("Spustiť ako správca").into()));
        m.push((Pick::Reveal(file), tr("Otvoriť umiestnenie súboru").into()));
    }
    let t = if i.pinned { tr("Odobrať z docku") } else { tr("Pridať na dock") };
    m.push((Pick::Pin(i.path.clone(), !i.pinned), t.into()));
    if !i.wins.is_empty() {
        let t = if i.wins.len() == 1 { tr("Zavrieť okno") } else { tr("Zavrieť všetky okná") };
        m.push((Pick::Line, String::new()));
        m.push((Pick::Close(i.wins.clone()), t.into()));
    }
    m
}

const RECENT: u32 = 8;

// --- Popisky ---

fn tool(hwnd: HWND, text: &HSTRING) -> TTTOOLINFOW {
    TTTOOLINFOW {
        // Bez posledného poľa: staršia verzia knižnice, ktorú appka bez manifestu dostane, ho nepozná.
        cbSize: std::mem::offset_of!(TTTOOLINFOW, lpReserved) as u32,
        uFlags: TTF_IDISHWND | TTF_SUBCLASS,
        hwnd,
        uId: hwnd.0 as usize,
        lpszText: PWSTR(text.as_ptr().cast_mut()),
        ..Default::default()
    }
}

fn tooltip(hwnd: HWND, inst: HINSTANCE) -> HWND {
    unsafe {
        let what = INITCOMMONCONTROLSEX { dwSize: 8, dwICC: ICC_BAR_CLASSES };
        let _ = InitCommonControlsEx(&what);
        let style = WS_POPUP | WINDOW_STYLE(TTS_ALWAYSTIP | TTS_NOPREFIX);
        let tip = CreateWindowExW(
            WS_EX_TOPMOST,
            TOOLTIPS_CLASSW,
            None,
            style,
            0,
            0,
            0,
            0,
            Some(hwnd),
            None,
            Some(inst),
            None,
        )
        .unwrap_or_default();
        let (none, t) = (HSTRING::new(), tool(hwnd, &HSTRING::new()));
        let t = TTTOOLINFOW { lpszText: PWSTR(none.as_ptr().cast_mut()), ..t };
        SendMessageW(tip, TTM_ADDTOOLW, None, Some(LPARAM(&raw const t as isize)));
        // Šírka zapne aj viac riadkov, niektoré ikony ich v popise majú.
        SendMessageW(tip, TTM_SETMAXTIPWIDTH, None, Some(LPARAM(600)));
        SendMessageW(tip, TTM_SETTIPBKCOLOR, Some(WPARAM(0x1c1a1a)), None);
        SendMessageW(tip, TTM_SETTIPTEXTCOLOR, Some(WPARAM(0xf0f0f0)), None);
        tip
    }
}

#[cfg(test)]
/// Odfotí kus obrazovky do dočasného priečinka.
pub(crate) fn shoot(wic: &windows::Win32::Graphics::Imaging::IWICImagingFactory, name: &str, r: RECT) {
    use windows::Win32::Graphics::Gdi::*;
    unsafe {
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let (from, to) = (GetDC(None), CreateCompatibleDC(None));
        let info = BITMAPINFOHEADER {
            biSize: 40,
            biWidth: w,
            biHeight: h,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let head = BITMAPINFO { bmiHeader: info, ..Default::default() };
        let bmp = CreateDIBSection(Some(to), &head, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
        let old = SelectObject(to, bmp.into());
        BitBlt(to, 0, 0, w, h, Some(from), r.left, r.top, SRCCOPY).unwrap();
        let _ = GdiFlush();
        let mut dib = std::slice::from_raw_parts((&raw const info).cast::<u8>(), 40).to_vec();
        let px = std::slice::from_raw_parts(bits.cast::<u8>(), (w * h * 4) as usize);
        dib.extend(px.chunks(4).flat_map(|c| [c[0], c[1], c[2], 255]));
        SelectObject(to, old);
        let _ = (DeleteObject(bmp.into()), DeleteDC(to), ReleaseDC(None, from));
        let file = std::env::temp_dir().join(format!("ostro-dock-{name}.png"));
        let bmp = crate::picture::dib_to_bmp(&dib).unwrap();
        crate::picture::from_bytes(wic, &bmp, |f| crate::picture::save_png(wic, f, &file)).unwrap();
        println!("{}", file.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_is_recognised() {
        assert!(is_start(r"C:\Windows\SystemApps\X\SearchHost.exe"));
        assert!(!is_start(r"C:\Windows\explorer.exe"));
    }

    /// Skutočné nedávne súbory a cesty appiek z tohto PC.
    #[test]
    #[ignore]
    fn pc_dock_menu_reads_windows() {
        unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        for a in crate::apps::start_menu().expect("ponuka Štart") {
            let id = a.path.to_str().and_then(|p| p.strip_prefix("shell:AppsFolder\\"));
            let (n, file) = (id.map_or(0, |id| recent(id).len()), target(&a.path));
            if n > 0 || a.name.contains("Code") {
                println!("{}: {n} nedávnych, {file:?}", a.name);
            }
        }
    }

    #[test]
    fn calendar_by_windows_version() {
        assert!(windows_build() >= 10240, "zostava sa dá prečítať");
        assert_eq!(calendar_keys(19045).len(), 3);
        assert_eq!(calendar_keys(22000).len(), 2);
    }

    #[test]
    fn apps_keep_their_place() {
        let pin = [(PathBuf::from("mail"), "Mail".to_string())];
        let w = |h, p: &str| (h, PathBuf::from(p));
        let names =
            |l: &[Item]| l.iter().map(|i| (i.path.to_string_lossy().into_owned(), i.wins.clone())).collect::<Vec<_>>();
        let one = arrange(&[], &pin, &[w(2, "web"), w(1, "web"), w(3, "hra")]);
        let want = |l: &[(&str, &[isize])]| l.iter().map(|x| (x.0.to_string(), x.1.to_vec())).collect::<Vec<_>>();
        assert_eq!(names(&one), want(&[("mail", &[]), ("web", &[1, 2]), ("hra", &[3])]));
        // Iné poradie okien na obrazovke ikony neprehádže, zatvorená appka zmizne, pripnutá ostane.
        let two = arrange(&one, &pin, &[w(5, "foto"), w(1, "web"), w(4, "mail"), w(2, "web")]);
        assert_eq!(names(&two), want(&[("mail", &[4]), ("web", &[1, 2]), ("foto", &[5])]));
        assert_eq!(names(&arrange(&two, &pin, &[])), want(&[("mail", &[])]));
    }

    #[test]
    fn previews_fit() {
        assert_eq!(fit((1920.0, 1080.0), (192.0, 192.0)), (192.0, 108.0));
        assert_eq!(fit((500.0, 1000.0), (200.0, 100.0)), (50.0, 100.0));
        assert_eq!(fit((80.0, 40.0), (200.0, 100.0)), (80.0, 40.0));
        assert_eq!([1, 6, 7, 40].map(|n| tiles(6.9, n)), [(1, 1), (6, 1), (6, 2), (6, ROWS)]);
        assert_eq!((tiles(0.4, 2), tiles(5.0, 0)), ((1, 2), (1, 1)));
    }

    #[test]
    fn many_apps_fit() {
        assert_eq!(cell(1000.0, 5, APP), APP);
        assert_eq!(cell(900.0, 30, APP), 30.0);
        assert_eq!(cell(-50.0, 0, APP), 20.0);
    }

    #[test]
    fn apple_icons_grow_like_the_mockup() {
        let starts: Vec<f32> = (0..9).map(|i| 7.0 + 48.0 * i as f32).collect();
        let g = grown(&starts, 48.0, 7.0 + 48.0 * 4.5, 0.7);
        assert!((g[4] - 44.0 * 0.7).abs() < 0.01 && (g[3] - g[5]).abs() < 0.01);
        assert!(g[3] > g[2] && g[1] == 0.0 && g.iter().sum::<f32>() <= 0.7 * 114.0);
    }

    /// Na chvíľu ukáže dock hore na obrazovke a odfotí ho do dočasného priečinka. Panela Windows sa nedotkne.
    #[test]
    #[ignore]
    fn pc_dock_preview() {
        use windows::Win32::UI::HiDpi::*;
        extern "system" fn plain(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            unsafe { DefWindowProcW(h, m, w, l) }
        }
        unsafe {
            _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let class = WNDCLASSW { lpfnWndProc: Some(plain), lpszClassName: w!("OstroWidget"), ..Default::default() };
            RegisterClassW(&class);
            let (g, k) = (Gfx::new(false).unwrap(), GetDpiForSystem() as f32 / 96.0);
            let main = Pane::new(&g).unwrap();
            let p = main.surf.painter(&g);
            let files =
                ["explorer.exe", "regedit.exe", "System32\\mspaint.exe", "System32\\Taskmgr.exe", "notepad.exe"];
            let paths: Vec<_> = files.iter().map(|f| PathBuf::from(r"C:\Windows").join(f)).collect();
            let pic = |f: &PathBuf| p.bitmap(apps::ICON, apps::ICON, &apps::icon(f).ok()?).ok();
            let pics: HashMap<_, _> = paths.iter().map(|f| (f.clone(), pic(f))).collect();
            let square = |f: &PathBuf| {
                let px = apps::icon(f).ok()?;
                let one = |night| p.bitmap(apps::ICON, apps::ICON, &tile::tile(&px, apps::ICON as usize, night)).ok();
                Some([one(true)?, one(false)?])
            };
            let tiles: HashMap<_, _> = paths.iter().filter_map(|f| Some((f.clone(), square(f)?))).collect();
            let items = paths.iter().enumerate().map(|(i, f)| Item {
                path: f.clone(),
                name: "Appka".into(),
                pinned: true,
                wins: if i < 4 { vec![i as isize + 1] } else { Vec::new() },
            });
            let mon = RECT { left: 0, top: 0, right: GetSystemMetrics(SM_CXSCREEN), bottom: (500.0 * k) as i32 };
            // Pustenie by ukázalo panel Windows, preto sa zahodí bez upratania.
            let mut b = std::mem::ManuallyDrop::new(Bar {
                main,
                peek: None,
                goal: None,
                big: None,
                at: (0, 0),
                mag: Spring::new(0.0, 0.22, 1.0),
                mag_x: 0.0,
                out: Spring::new(1.0, 0.3, 1.0),
                look: Dock::default(),
                region: Vec::new(),
                over_peek: false,
                hop: None,
                info: Info::default(), glass: None, full: false,
                panel: None,
                wanted: None,
                copied: None,
                k,
                mon,
                ui: Ui::default(),
                dirty: true,
                view: HWND::default(),
                message: 0,
                hook: HWINEVENTHOOK::default(),
                resolver: None,
                tray: Tray::default(),
                icons: Vec::new(),
                icon_pics: Vec::new(),
                items: items.collect(),
                front: 1,
                flash: vec![3],
                tiles,
                pics,
                loaded: Default::default(),
                _guard: Command::new("cmd").args(["/c", "exit"]).spawn().unwrap(),
            });
            let wic = crate::picture::factory().unwrap();
            let plain = Dock::default();
            let large = Dock { size: 1.3, zoom: 1.0, hide: true, dots: false, ..plain };
            let mut own = settings::Settings::default();
            (own.skin.looks[0].on, own.skin.looks[0].colors[0], own.skin.looks[0].colors[2]) = (true, [0.1, 0.05, 0.95], [0.6, 0.5, 0.15]);
            (own.skin.looks[0].edge, own.skin.looks[0].round) = (3.0, 0.5);
            for (name, mag, look, th) in [
                ("pokoj", 0.0, plain, THEMES[0]),
                ("mys", 1.0, plain, THEMES[0]),
                ("velky", 1.0, large, THEMES[0]),
                ("farby", 0.0, plain, own.theme()),
            ] {
                (b.look, b.k) = (look, k * look.size);
                let (k, (side, _)) = (b.k, b.spare());
                b.mag.snap(mag);
                b.mag_x = PAD + APP * 2.5;
                b.render(&g, &th, Info::default()).unwrap();
                b.show(true);
                std::thread::sleep(std::time::Duration::from_millis(250));
                // Miesto nad dockom chytá myš, iba kým sú ikony zväčšené.
                let above = POINT { x: b.at.0 + ((side + b.mag_x) * k) as i32, y: b.at.1 + 3 };
                assert_eq!(WindowFromPoint(above) == b.main.hwnd, mag > 0.0, "{name}");
                assert_eq!(WindowFromPoint(POINT { y: mon.bottom - 20, ..above }), b.main.hwnd, "{name}");

                let h = (260.0 * k) as i32;
                let mut wr = RECT::default();
                GetWindowRect(b.main.hwnd, &mut wr).unwrap();
                let r = RECT { left: wr.left, top: mon.bottom - h, right: wr.right, bottom: mon.bottom };
                shoot(&wic, name, r);
            }
            // Nové typy docku.
            b.items[3].pinned = false;
            b.items[4].pinned = false;
            b.items[4].wins = vec![9];
            let info = || Info {
                cpu: Some(0.41),
                trail: (0..TRAIL).map(|i| 0.3 + 0.25 * (i as f32 * 0.7).sin()).collect(),
                ram: 0.84,
                sky: Some((17.0, icons::SUN, rgb(0xf6c453))),
                muted: Some(false),
                code: Some("482913".into()),
                now: crate::plan::now(),
            };
            let apple = Dock { style: Style::Apple, ..plain };
            let islands = Dock { style: Style::Islands, ..plain };
            let mut light = settings::Settings::default();
            light.skin.light = true;
            b.mag_x = PAD + APP * 1.5;
            for (name, mag, look, th) in [
                ("apple", 0.0, apple, THEMES[0]),
                ("apple-kos", 0.0, apple, THEMES[0]),
                ("apple-mys", 1.0, apple, THEMES[0]),
                ("apple-svetly", 0.0, Dock { light: true, ..apple }, light.theme()),
                ("apple-vlavo", 1.0, Dock { side: Side::Left, ..apple }, THEMES[0]),
                ("apple-vpravo", 0.0, Dock { side: Side::Right, ..apple }, THEMES[0]),
                ("ostrovy", 0.0, islands, THEMES[0]),
                ("ostrovy-spojene", 0.0, Dock { join: true, ..islands }, THEMES[0]),
                ("ostrovy-svetle", 0.0, Dock { light: true, ..islands }, light.theme()),
            ] {
                b.look = look;
                b.full = name == "apple-kos";
                b.mag.snap(mag);
                // Menovka pod myšou: bod v strede druhej ikony.
                b.render(&g, &th, info()).unwrap();
                b.ui.mouse = (name == "apple-mys").then(|| {
                    let hit = b.ui.hits.iter().rfind(|h| h.a == Action::Bar(Slot::App(1))).unwrap().r;
                    ((hit.left + hit.right) / 2.0 * b.k, (hit.top + hit.bottom) / 2.0 * b.k)
                });
                b.render(&g, &th, info()).unwrap();
                b.show(true);
                std::thread::sleep(std::time::Duration::from_millis(250));
                let mut wr = RECT::default();
                GetWindowRect(b.main.hwnd, &mut wr).unwrap();
                if look.side == Side::Bottom {
                    wr.top = mon.bottom - (150.0 * k) as i32;
                }
                shoot(&wic, name, wr);
            }
            b.look = islands;
            b.view = b.main.hwnd;
            for (kind, name) in [(Isle::Mem, "panel-pamat"), (Isle::Disk, "panel-disky"), (Isle::Cpu, "panel-procesor")] {
                b.isle(kind);
                b.render(&g, &THEMES[0], info()).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(1100));
                b.measure();
                b.render(&g, &THEMES[0], info()).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(250));
                let mut wr = RECT::default();
                GetWindowRect(b.panel.as_ref().unwrap().pane.hwnd, &mut wr).unwrap();
                shoot(&wic, name, wr);
            }
            (b.panel, b.look) = (None, plain);
            // Náhľady skutočných okien nad prvou appkou.
            (b.look, b.k) = (plain, k);
            b.items[0].wins = windows().into_iter().map(|h| h.0 as isize).collect();
            (b.goal, b.view) = (Some(b.items[0].path.clone()), b.main.hwnd);
            b.mag.snap(0.0);
            b.peek(&g).unwrap();
            b.render(&g, &THEMES[0], Info::default()).unwrap();
            let peek = b.peek.as_ref().unwrap();
            println!(
                "okná: {}, náhľady: {:?}",
                b.items[0].wins.len(),
                peek.shots.iter().map(|s| s.1.is_some()).collect::<Vec<_>>()
            );
            let (dock, inside) = (b.main.hwnd, peek.pane.hwnd);
            std::thread::sleep(std::time::Duration::from_millis(400));
            let mut r = RECT::default();
            GetWindowRect(inside, &mut r).unwrap();
            shoot(&wic, "nahlady", r);
            // Myš na druhom náhľade ukáže jeho okno, prechod na prvý ho vymení a odchod všetko vráti.
            let screen = RECT { right: mon.right, bottom: GetSystemMetrics(SM_CYSCREEN), ..Default::default() };
            let wait = || std::thread::sleep(std::time::Duration::from_millis(700));
            let wins = b.items[0].wins.clone();
            for (n, name) in [(wins.len() - 1, "velke-a"), (0, "velke-b")] {
                b.hover(inside, Some(((TILE.0 * (n as f32 + 0.5)) * k, 60.0 * k)));
                b.show_big();
                assert_eq!(b.big, Some(wins[n]));
                wait();
                shoot(&wic, name, screen);
            }
            b.hover(inside, None);
            assert_eq!(b.big, None);
            wait();
            shoot(&wic, "velke-koniec", screen);
            // Z ikony do náhľadu a von: medzitým ostane, potom sa zavrie.
            b.hover(inside, Some((20.0, 20.0)));
            assert_eq!(b.ui.mouse.map(|m| b.under(m)), Some(Some(Slot::Win(0))));
            assert!(b.goal.is_some() && b.mag.target == 0.0);
            b.hover(inside, None);
            b.peek(&g).unwrap();
            assert!(b.peek.is_none() && b.goal.is_none());
            b.hover(dock, None);
            b.look = large;
            // Skrytému docku ostane iba prúžok pri okraji.
            b.mag.snap(0.0);
            b.out.snap(0.0);
            b.render(&g, &THEMES[0], Info::default()).unwrap();
            let x = mon.right / 2;
            assert_eq!(WindowFromPoint(POINT { x, y: mon.bottom - 1 }), b.main.hwnd);
            assert_ne!(WindowFromPoint(POINT { x, y: mon.bottom - 6 }), b.main.hwnd);
            // Myš na prúžku dock vytiahne, bez nej sa znova skryje.
            let mut settle = |m: Option<(f32, f32)>| {
                let dock = b.main.hwnd;
                b.hover(dock, m);
                (0..200).for_each(|_| b.step(0.01, false));
                b.render(&g, &THEMES[0], Info::default()).unwrap();
                (b.out.x, b.mag.x)
            };
            let edge = (settle(None), settle(Some((200.0, 1e3))), settle(None));
            assert_eq!(edge, ((0.0, 0.0), (1.0, 1.0), (0.0, 0.0)));
            b.show(false);
        }
    }

    /// Iba číta okná.
    #[test]
    #[ignore]
    fn pc_windows() {
        unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let r: Result<IApplicationResolver> = unsafe { CoCreateInstance(&RESOLVER, None, CLSCTX_INPROC_SERVER) };
        println!("{:?}", r.as_ref().map(|_| ()));
        let t = std::time::Instant::now();
        let l: Vec<_> = windows()
            .into_iter()
            .map(|h| {
                (title(h.0 as isize).chars().take(30).collect::<String>(), r.as_ref().ok().and_then(|r| app_id(r, h)))
            })
            .collect();
        println!("{:?} {l:#?}", t.elapsed());
    }
}
