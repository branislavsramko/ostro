//! Voliteľný panel úloh: notch pri spodnom okraji namiesto panela Windows. Skutočný panel je iba skrytý, miesto
//! preň ostáva rezervované a do nastavení Windows sa nič nezapisuje.
use crate::apps::{self, App, Helper};
use crate::card::{Action, Ui};
use crate::gfx::*;
use crate::icons::{self, Seg};
use crate::settings::Edge;
use crate::theme::*;
use crate::tray::{self, Tray};
use crate::{mic, shape};
use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::NIN_SELECT;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, GUID, HRESULT, HSTRING, IUnknown, PWSTR, Result, interface, w};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Slot {
    Start,
    App(usize),
    Tray(usize),
    Quick,
    Clock,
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
    Launch(PathBuf),
    Show(isize),
    Close(Vec<isize>),
    Pin(PathBuf),
    Tasks,
    Settings,
    Off,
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
    show_windows_bar(true);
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
fn windows() -> Vec<HWND> {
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

fn title(h: isize) -> String {
    let mut b = [0u16; 200];
    let n = unsafe { GetWindowTextW(HWND(h as _), &mut b) } as usize;
    String::from_utf16_lossy(&b[..n])
}

/// Ku ktorej appke okno patrí: cesta z ponuky Štart, inak jeho súbor.
fn owner(r: Option<&IApplicationResolver>, h: HWND, all: &[App]) -> Option<PathBuf> {
    let same = |a: &Path, b: &Path| a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy());
    let listed = r.and_then(|r| app_id(r, h)).map(|id| apps::by_id(&id));
    if let Some(a) = listed.and_then(|p| all.iter().find(|a| same(&a.path, &p))) {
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

pub fn close(wins: &[isize]) {
    for h in wins {
        let cmd = WPARAM(SC_CLOSE as usize);
        unsafe { _ = PostMessageW(Some(HWND(*h as _)), WM_SYSCOMMAND, cmd, LPARAM(0)) };
    }
}

/// Kalendár má vo Windows 10 inú skratku než v jedenástke.
fn calendar_keys(build: u32) -> &'static [VIRTUAL_KEY] {
    if build >= 22000 { &[VK_LWIN, VK_N] } else { &[VK_LWIN, VK_MENU, VK_D] }
}

/// Číslo zostavy Windows. `GetVersionEx` ho appke bez manifestu zatají.
fn windows_build() -> u32 {
    let (mut b, mut n) = ([0u16; 16], 32u32);
    let key = w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion");
    let to = Some(b.as_mut_ptr().cast());
    unsafe { _ = RegGetValueW(HKEY_LOCAL_MACHINE, key, w!("CurrentBuild"), RRF_RT_REG_SZ, None, to, Some(&mut n)) };
    String::from_utf16_lossy(&b).trim_end_matches('\0').parse().unwrap_or(0)
}

/// Štart, rýchle nastavenia a notifikácie otvára Windows sám, stačia ich skratky.
fn press(keys: &[VIRTUAL_KEY]) {
    let key = |k: &VIRTUAL_KEY, flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: *k, dwFlags: flags, ..Default::default() } },
    };
    let down = keys.iter().map(|k| key(k, KEYBD_EVENT_FLAGS(0)));
    let all: Vec<_> = down.chain(keys.iter().rev().map(|k| key(k, KEYEVENTF_KEYUP))).collect();
    unsafe { SendInput(&all, size_of::<INPUT>() as i32) };
}

// --- Panel ---

const H: f32 = 48.0;
/// Oblúky, ktorými panel prechádza do okraja obrazovky.
const SIDE: f32 = 12.0;
const PAD: f32 = 8.0;
const APP: f32 = 44.0;
const TRAY: f32 = 28.0;
const CLOCK: f32 = 72.0;

type Loaded = Arc<Mutex<Vec<(PathBuf, Option<Vec<u8>>)>>>;

pub struct Bar {
    hwnd: HWND,
    surf: Surface,
    k: f32,
    mon: RECT,
    ui: Ui,
    pub dirty: bool,
    view: HWND,
    message: u32,
    tip: HWND,
    hook: HWINEVENTHOOK,
    resolver: Option<IApplicationResolver>,
    tray: Tray,
    icons: Vec<tray::Icon>,
    icon_pics: Vec<(Arc<tray::Pixels>, ID2D1Bitmap1)>,
    items: Vec<Item>,
    front: isize,
    /// Okná, ktoré si pýtajú pozornosť.
    flash: Vec<isize>,
    pics: HashMap<PathBuf, Option<ID2D1Bitmap1>>,
    loaded: Loaded,
    /// Koniec tohto procesu vráti panel Windows. Skončí, keď sa mu zavrie vstup.
    _guard: Child,
}

impl Bar {
    pub fn new(g: &Gfx, view: HWND, message: u32, mon: &RECT, k: f32) -> Result<Self> {
        if tray::real().is_none() {
            return Err(E_FAIL.into());
        }
        let mut c = Command::new(std::env::current_exe()?);
        c.arg("--straz").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
        let guard = c.creation_flags(CREATE_NO_WINDOW.0).spawn()?;
        unsafe {
            let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP;
            let inst: HINSTANCE = GetModuleHandleW(None)?.into();
            let (class, name) = (w!("OstroWidget"), w!("Ostro – panel úloh"));
            let hwnd = CreateWindowExW(ex, class, name, WS_POPUP, 0, 0, 8, 8, None, None, Some(inst), None)?;
            let surf = Surface::new(g, hwnd, 8, 8).inspect_err(|_| _ = DestroyWindow(hwnd))?;
            let _ = RegisterShellHookWindow(view);
            Ok(Self {
                hwnd,
                surf,
                k,
                mon: *mon,
                ui: Ui::default(),
                dirty: true,
                view,
                message,
                tip: tooltip(hwnd, inst),
                hook: hide(),
                resolver: CoCreateInstance(&RESOLVER, None, CLSCTX_INPROC_SERVER).ok(),
                tray: Tray::start(view, message),
                icons: Vec::new(),
                icon_pics: Vec::new(),
                items: Vec::new(),
                front: 0,
                flash: Vec::new(),
                pics: HashMap::new(),
                loaded: Default::default(),
                _guard: guard,
            })
        }
    }

    pub fn owns(&self, hwnd: HWND) -> bool {
        self.hwnd == hwnd
    }

    /// Prieskumník sa reštartoval a ukázal svoj panel.
    pub fn explorer_restarted(&mut self) {
        unsafe { _ = UnhookWinEvent(self.hook) };
        self.hook = hide();
    }

    pub fn place(&mut self, mon: &RECT, k: f32) {
        (self.mon, self.k, self.dirty) = (*mon, k, true);
    }

    pub fn show(&self, on: bool) {
        unsafe { _ = ShowWindow(self.hwnd, if on { SW_SHOWNOACTIVATE } else { SW_HIDE }) };
    }

    /// Po reštarte ovládača grafiky.
    pub fn new_graphics(&mut self, g: &Gfx) -> Result<()> {
        self.pics.clear();
        self.icon_pics.clear();
        self.surf = Surface::new(g, self.hwnd, 8, 8)?;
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
    pub fn refresh(&mut self, all: &[App]) {
        let front = unsafe { GetForegroundWindow() }.0 as isize;
        let wins: Vec<_> = windows()
            .into_iter()
            .filter_map(|h| Some((h.0 as isize, owner(self.resolver.as_ref(), h, all)?)))
            .collect();
        let pins: Vec<_> = all.iter().filter(|a| a.pinned).map(|a| (a.path.clone(), a.name.clone())).collect();
        let mut items = arrange(&self.items, &pins, &wins);
        for i in items.iter_mut().filter(|i| i.name.is_empty()) {
            let listed = all.iter().find(|a| a.path == i.path).map(|a| a.name.clone());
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
        let p = self.surf.painter(g);
        for (path, px) in self.loaded.lock().unwrap().drain(..) {
            if let Some(seen) = self.pics.get_mut(&path) {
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

    fn under(&self, m: (f32, f32)) -> Option<Slot> {
        match self.ui.under(m)?.a {
            Action::Bar(s) => Some(s),
            _ => None,
        }
    }

    pub fn hover(&mut self, m: Option<(f32, f32)>) {
        let before = self.ui.mouse.and_then(|m| self.under(m));
        if m.is_some() && self.ui.mouse.is_none() {
            let mut t = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            unsafe { _ = TrackMouseEvent(&mut t) };
        }
        self.ui.mouse = m;
        let now = m.and_then(|m| self.under(m));
        if now != before {
            self.dirty = true;
            self.describe(now);
        }
    }

    fn describe(&self, s: Option<Slot>) {
        let text = match s {
            None => String::new(),
            Some(Slot::Start) => "Štart".into(),
            Some(Slot::Quick) => "Rýchle nastavenia".into(),
            Some(Slot::Clock) => "Kalendár a notifikácie".into(),
            Some(Slot::Tray(i)) => self.icons.get(i).map(|i| i.tip.clone()).unwrap_or_default(),
            Some(Slot::App(i)) => self.items.get(i).map_or(String::new(), |i| match i.wins[..] {
                [h] => title(h),
                _ => i.name.clone(),
            }),
        };
        let text = HSTRING::from(text);
        let t = tool(self.hwnd, &text);
        unsafe {
            SendMessageW(self.tip, TTM_POP, None, None);
            SendMessageW(self.tip, TTM_UPDATETIPTEXTW, None, Some(LPARAM(&raw const t as isize)));
        }
    }

    /// Popisok patrí nad panel, inak by zakryl susedné ikony. Vráti, či ho treba nechať tam.
    pub fn place_tip(&self, n: &NMHDR) -> bool {
        if n.hwndFrom != self.tip || n.code != TTN_SHOW {
            return false;
        }
        let (mut t, mut p) = (RECT::default(), POINT::default());
        unsafe {
            _ = GetWindowRect(self.tip, &mut t);
            _ = GetCursorPos(&mut p);
            let (w, h) = (t.right - t.left, t.bottom - t.top);
            let x = (p.x - w / 2).min(self.mon.right - w).max(self.mon.left);
            let y = self.mon.bottom - ((H + 6.0) * self.k) as i32 - h;
            SetWindowPos(self.tip, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE).is_ok()
        }
    }

    pub fn double_click(&self, m: (f32, f32)) {
        if let Some(Slot::Tray(i)) = self.under(m)
            && let Some(i) = self.icons.get(i)
        {
            i.click(&[WM_LBUTTONDBLCLK]);
        }
    }

    /// Klik. Ak má otvoriť ponuku, vráti jej položky.
    pub fn click(&self, m: (f32, f32), left: bool) -> Menu {
        match (self.under(m), left) {
            (Some(Slot::Start), true) => press(&[VK_LWIN]),
            (Some(Slot::Start), false) => press(&[VK_LWIN, VK_X]),
            (Some(Slot::Quick), _) => press(&[VK_LWIN, VK_A]),
            (Some(Slot::Clock), _) => press(calendar_keys(windows_build())),
            (Some(Slot::Tray(i)), _) => {
                if let Some(i) = self.icons.get(i) {
                    i.click(if left {
                        &[WM_LBUTTONDOWN, WM_LBUTTONUP, NIN_SELECT]
                    } else {
                        &[WM_RBUTTONDOWN, WM_RBUTTONUP, WM_CONTEXTMENU]
                    });
                }
            }
            (Some(Slot::App(i)), left) => {
                let Some(i) = self.items.get(i) else { return Vec::new() };
                match (left, &i.wins[..]) {
                    (true, []) => apps::launch(i.path.clone()),
                    (true, [h]) => toggle(*h, self.front),
                    (true, many) => return many.iter().map(|h| (Pick::Show(*h), title(*h))).collect(),
                    (false, _) => return app_menu(i),
                }
            }
            (None, true) => {}
            (None, false) => {
                return vec![
                    (Pick::Tasks, "Správca úloh".into()),
                    (Pick::Settings, "Nastavenia Ostra".into()),
                    (Pick::Line, String::new()),
                    (Pick::Off, "Vrátiť panel Windows".into()),
                ];
            }
        }
        Vec::new()
    }

    // --- Kreslenie ---

    pub fn render(&mut self, g: &Gfx, th: &Theme, battery: Option<(u8, bool)>) -> Result<()> {
        self.dirty = false;
        let quick = if battery.is_some() { 84.0 } else { 40.0 };
        let icons = if self.icons.is_empty() { 0.0 } else { self.icons.len() as f32 * TRAY + PAD };
        let rest = 2.0 * PAD + APP + icons + PAD + quick + CLOCK;
        let room = (self.mon.right - self.mon.left) as f32 / self.k - 2.0 * SIDE - rest;
        let cell = cell(room, self.items.len());
        let w = rest + cell * self.items.len() as f32;
        let (pw, ph) = (((w + 2.0 * SIDE) * self.k).ceil() as i32, (H * self.k).round() as i32);
        let x = self.mon.left + (self.mon.right - self.mon.left - pw) / 2;
        self.surf.resize(pw as u32, ph as u32)?;
        unsafe { _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), x, self.mon.bottom - ph, pw, ph, SWP_NOACTIVATE) };

        self.ui.hits.clear();
        self.ui.at = (0.0, 0.0, self.k);
        let p = self.surf.begin(g);
        p.place(0.0, 0.0, self.k);
        // Horný notch prevrátený hore nohami.
        let up = |s: Seg| match s {
            Seg::Move(x, y) => Seg::Move(x, H - y),
            Seg::Line(x, y) => Seg::Line(x, H - y),
            Seg::Curve([a, b, c, d, e, f]) => Seg::Curve([a, H - b, c, H - d, e, H - f]),
            Seg::Close => Seg::Close,
        };
        let segs: Vec<_> = shape(rect(SIDE, 0.0, w, H), 16.0, SIDE, Some(Edge::Top)).into_iter().map(up).collect();
        let geo = g.path(&segs, true)?;
        let bg = if th.glass { fade(th.bg, 0.82) } else { th.bg };
        unsafe {
            p.dc.FillGeometry(&geo, p.ink(bg), None);
            p.dc.DrawGeometry(&geo, p.ink(fade(WHITE, 0.1)), 1.0, None);
        }

        let ui = &mut self.ui;
        let x = Cell::new(SIDE + PAD);
        let spot = |ui: &mut Ui, w: f32, s: Slot| {
            let r = rect(x.replace(x.get() + w), 4.0, w, H - 8.0);
            (r, ui.hot(rect(r.left, 0.0, w, H), Action::Bar(s)))
        };
        let glow =
            |r: Rect, a: f32| p.fill(Rect { left: r.left + 1.0, right: r.right - 1.0, ..r }, 10.0, fade(WHITE, a));

        let (r, hot) = spot(ui, APP, Slot::Start);
        glow(r, if hot { 0.12 } else { 0.0 });
        p.icon(icons::GRID, r.left + APP / 2.0, H / 2.0, 22.0, 1.9, WHITE);

        for (i, item) in self.items.iter().enumerate() {
            let (r, hot) = spot(ui, cell, Slot::App(i));
            let (front, calls) = (item.wins.contains(&self.front), item.wins.iter().any(|h| self.flash.contains(h)));
            if calls {
                p.fill(r, 10.0, fade(crate::day::ORANGE, 0.35));
            }
            glow(r, if front { 0.16 } else { 0.0 } + if hot { 0.1 } else { 0.0 });
            let (cx, size) = ((r.left + r.right) / 2.0, (cell - 12.0).min(26.0));
            let at = rect(cx - size / 2.0, 22.5 - size / 2.0, size, size);
            match self.pics.get(&item.path) {
                Some(Some(b)) => p.small_image(b, at),
                _ => {
                    p.fill(at, 7.0, fade(WHITE, 0.14));
                    let first: String = item.name.chars().take(1).collect();
                    p.text(&first, at, Font::Semibold, 14.0, Align::Center, WHITE);
                }
            }
            if !item.wins.is_empty() {
                let w = if front { 16.0 } else { 6.0 };
                p.fill(rect(cx - w / 2.0, 39.5, w, 3.0), 1.5, fade(WHITE, if front { 1.0 } else { 0.5 }));
            }
        }

        if !self.icons.is_empty() {
            x.set(x.get() + PAD);
        }
        for (i, icon) in self.icons.iter().enumerate() {
            let (r, hot) = spot(ui, TRAY, Slot::Tray(i));
            glow(r, if hot { 0.12 } else { 0.0 });
            let pic = icon.px.as_ref().and_then(|px| self.icon_pics.iter().find(|x| Arc::ptr_eq(&x.0, px)));
            if let Some((_, b)) = pic {
                p.small_image(b, rect(r.left + 6.0, H / 2.0 - 8.0, 16.0, 16.0));
            }
        }
        x.set(x.get() + PAD);

        let (r, hot) = spot(ui, quick, Slot::Quick);
        glow(r, if hot { 0.12 } else { 0.0 });
        p.icon(icons::SLIDERS, r.left + 20.0, H / 2.0, 19.0, 1.7, fade(WHITE, 0.9));
        if let Some((percent, plugged)) = battery {
            let c = if percent <= 15 && !plugged { crate::panels::RED } else { fade(WHITE, 0.9) };
            if plugged {
                p.icon(icons::BOLT, r.left + 41.0, H / 2.0, 13.0, 0.0, c);
            }
            let text = rect(r.left + 36.0, H / 2.0 - 10.0, 42.0, 20.0);
            p.text(&format!("{percent} %"), text, Font::Regular, 12.5, Align::Right, c);
        }

        let (r, hot) = spot(ui, CLOCK, Slot::Clock);
        glow(r, if hot { 0.12 } else { 0.0 });
        let t = unsafe { GetLocalTime() };
        let line = |y: f32| rect(r.left, y, CLOCK, 17.0);
        let clock = format!("{}:{:02}", t.wHour, t.wMinute);
        p.text(&clock, line(7.0), Font::Semibold, 13.5, Align::Center, WHITE);
        let date = format!("{}. {}. {}", t.wDay, t.wMonth, t.wYear);
        p.text(&date, line(24.0), Font::Regular, 11.5, Align::Center, fade(WHITE, 0.7));
        self.surf.end(0)
    }
}

impl Drop for Bar {
    fn drop(&mut self) {
        unsafe {
            let _ = UnhookWinEvent(self.hook);
            let _ = DeregisterShellHookWindow(self.view);
            let _ = DestroyWindow(self.hwnd);
        }
        show_windows_bar(true);
    }
}

/// Šírka jednej appky. Pri mnohých sa zúžia, aby sa zmestili všetky.
fn cell(room: f32, n: usize) -> f32 {
    (room / n.max(1) as f32).clamp(20.0, APP)
}

fn app_menu(i: &Item) -> Menu {
    let mut m: Menu = i.wins.iter().map(|h| (Pick::Show(*h), title(*h))).collect();
    if !m.is_empty() {
        m.push((Pick::Line, String::new()));
    }
    m.push((Pick::Launch(i.path.clone()), if m.is_empty() { i.name.clone() } else { format!("Spustiť {}", i.name) }));
    if apps::is_app(&i.path) {
        let t = if i.pinned { "Odopnúť" } else { "Pripnúť" };
        m.push((Pick::Pin(i.path.clone()), t.into()));
    }
    if !i.wins.is_empty() {
        let t = if i.wins.len() == 1 { "Zavrieť okno" } else { "Zavrieť všetky okná" };
        m.push((Pick::Close(i.wins.clone()), t.into()));
    }
    m
}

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
mod tests {
    use super::*;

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
    fn many_apps_fit() {
        assert_eq!(cell(1000.0, 5), APP);
        assert_eq!(cell(900.0, 30), 30.0);
        assert_eq!(cell(-50.0, 0), 20.0);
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
