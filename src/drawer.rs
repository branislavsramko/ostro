//! Panel s webom pod ostrovom. Beží v druhom Ostre (`--web`), takže WebView2 zaberá pamäť, iba kým je otvorený.
use crate::card::{Action, Ui};
use crate::gfx::*;
use crate::lang::{tf, tr};
use crate::settings::{self, Settings};
use crate::theme::*;
use crate::{apps, icons, web};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::io::Write;
use std::mem::transmute;
use std::path::PathBuf;
use std::sync::Mutex;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Error, GUID, HRESULT, HSTRING, IUnknown, Interface, PCWSTR, PWSTR, Result, s, w};

/// Výška lišty s tlačidlami.
const BAR: f32 = 42.0;
const MSG_GO: u32 = WM_APP + 1;
const T_POPUP: usize = 1;

/// Adresa, ktorú poslal ostrov.
static GO: Mutex<Option<String>> = Mutex::new(None);

thread_local!(static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) });

fn with<T>(f: impl FnOnce(&mut Panel) -> T) -> Option<T> {
    PANEL.with(|a| a.try_borrow_mut().ok()?.as_mut().map(f))
}

// --- WebView2 ---
// Rozhrania sú zapísané iba číslami metód, ktoré panel volá (poradie vo WebView2.h). Zverejnené rozhranie sa už nemení.

/// Číslo metódy, ktorou sa prihlasuje odber, a identifikátor odpovede.
type Event = (usize, u128);

const CREATE_CONTROLLER: usize = 3;
const GOT_ENVIRONMENT: u128 = 0x4e8a3389_c9d8_4bd2_b6b5_124fee6cc14d;
const GOT_CONTROLLER: u128 = 0x6c4819f3_c9b7_4260_8127_c9f5bde7f68c;

const SHOW: usize = 4;
const BOUNDS: usize = 6;
const FOCUS: usize = 12;
const MOVED: usize = 23;
const CLOSE: usize = 24;
const GET_WEB: usize = 25;

const GET_SOURCE: usize = 4;
const NAVIGATE: usize = 5;
const ON_START: Event = (7, 0x9adbe429_f36d_432b_9ddc_f8881fbd76e3);
const ON_CONTENT: Event = (9, 0x364471e7_f2be_4910_bdba_d72077d51c4b);
const ON_SOURCE: Event = (11, 0x3c067f9f_5388_4772_8b48_79f7ef1ab37c);
const ON_HISTORY: Event = (13, 0xc79a420c_efd9_4058_9295_3e8b4bcab645);
const ON_DONE: Event = (15, 0xd33a35bf_1c49_4f98_93ab_006e0533fe1c);
const ON_CRASH: Event = (25, 0x79e0aea4_990b_42d9_aa1d_0fcc2e5bc7f1);
const RELOAD: usize = 31;
const GET_PROCESS: usize = 37;
const CAN_GO_BACK: usize = 38;
const GO_BACK: usize = 40;
const STOP: usize = 43;
const ON_WINDOW: Event = (44, 0xd4c185fe_c81c_4989_97af_2d3fa7ab5651);
const ON_TITLE: Event = (46, 0xf5f2b923_953e_4042_9f95_f3a118e1afd4);
const GET_TITLE: usize = 48;

/// `ICoreWebView2_15`, iba kvôli ikonám stránok.
const WEB_15: GUID = GUID::from_u128(0x517b2d1d_7dae_4a66_a4f4_10352ffb9518);
const ON_ICON: Event = (109, 0x2913da94_833d_4de0_8dca_900fc524a1a4);
const GET_ICON: usize = 112;
const GOT_ICON: u128 = 0xa2508329_7da8_49d7_8c05_fa125e4aee8d;

macro_rules! call {
    ($o:expr, $slot:expr $(, $v:expr => $t:ty)*) => {{
        let o = $o.as_raw();
        #[allow(clippy::macro_metavars_in_unsafe)]
        unsafe {
            let f = *(*o.cast::<*const usize>()).add($slot);
            transmute::<usize, unsafe extern "system" fn(*mut c_void $(, $t)*) -> HRESULT>(f)(o $(, $v)*)
        }
    }};
}

/// Všetky odpovede a udalosti WebView2 majú jednu metódu s dvoma parametrami a líšia sa iba identifikátorom.
/// Makro `implement` by pre každú potrebovalo vlastné rozhranie.
#[repr(C)]
struct Callback {
    table: &'static Table,
    count: Cell<u32>,
    id: GUID,
    f: Box<dyn Fn(usize, *mut c_void)>,
}

#[repr(C)]
struct Table {
    query: unsafe extern "system" fn(*const Callback, *const GUID, *mut *const c_void) -> HRESULT,
    add: unsafe extern "system" fn(*const Callback) -> u32,
    release: unsafe extern "system" fn(*mut Callback) -> u32,
    invoke: unsafe extern "system" fn(*const Callback, usize, *mut c_void) -> HRESULT,
}

/// WebView2 ich volá iba na vlákne, ktoré ho vytvorilo, preto stačí obyčajné počítadlo.
static TABLE: Table = Table { query, add, release, invoke };

unsafe extern "system" fn query(me: *const Callback, id: *const GUID, out: *mut *const c_void) -> HRESULT {
    unsafe {
        let known = *id == (*me).id || *id == IUnknown::IID;
        *out = if known { me.cast() } else { std::ptr::null() };
        if !known {
            return E_NOINTERFACE;
        }
        add(me);
    }
    S_OK
}

unsafe extern "system" fn add(me: *const Callback) -> u32 {
    let c = unsafe { &(*me).count };
    c.set(c.get() + 1);
    c.get()
}

unsafe extern "system" fn release(me: *mut Callback) -> u32 {
    unsafe {
        let n = (*me).count.get() - 1;
        (*me).count.set(n);
        if n == 0 {
            drop(Box::from_raw(me));
        }
        n
    }
}

unsafe extern "system" fn invoke(me: *const Callback, a: usize, b: *mut c_void) -> HRESULT {
    // Odpoveď môže zahodiť posledný odkaz na seba, dovtedy ju drží tento.
    let _me = unsafe {
        add(me);
        IUnknown::from_raw(me as _)
    };
    unsafe { ((*me).f)(a, b) };
    S_OK
}

fn callback(id: u128, f: impl Fn(usize, *mut c_void) + 'static) -> IUnknown {
    let me = Callback { table: &TABLE, count: Cell::new(1), id: GUID::from_u128(id), f: Box::new(f) };
    unsafe { IUnknown::from_raw(Box::into_raw(Box::new(me)).cast()) }
}

/// Požičaný ukazovateľ z udalosti. Prázdny znamená chybu.
fn object(p: *mut c_void) -> Option<IUnknown> {
    unsafe { IUnknown::from_raw_borrowed(&p).cloned() }
}

fn on(web: &IUnknown, (slot, id): Event, f: impl Fn(Option<IUnknown>) + 'static) {
    // Niektoré udalosti, napríklad nový názov, argument nemajú.
    let h = callback(id, move |_, args| f(object(args)));
    let mut token = 0i64;
    let _ = call!(web, slot, h.as_raw() => *mut c_void, &mut token => *mut i64);
}

fn string(o: &IUnknown, slot: usize) -> String {
    let mut s = PWSTR::null();
    let _ = call!(o, slot, &mut s => *mut PWSTR);
    if s.is_null() {
        return String::new();
    }
    unsafe {
        let t = s.to_string().unwrap_or_default();
        CoTaskMemFree(Some(s.0.cast()));
        t
    }
}

fn flag(o: &IUnknown, slot: usize) -> bool {
    let mut b = BOOL(0);
    let _ = call!(o, slot, &mut b => *mut BOOL);
    b.as_bool()
}

fn navigate(web: &IUnknown, url: &str) {
    let _ = call!(web, NAVIGATE, PCWSTR(HSTRING::from(url).as_ptr()) => PCWSTR);
}

/// Priečinok s nainštalovaným WebView2, zapisuje ho tam jeho aktualizátor.
fn runtime() -> Option<PathBuf> {
    const KEYS: [(HKEY, PCWSTR); 2] = [
        (
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\WOW6432Node\\Microsoft\\EdgeUpdate\\ClientState\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"),
        ),
        (HKEY_CURRENT_USER, w!("SOFTWARE\\Microsoft\\EdgeUpdate\\ClientState\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}")),
    ];
    KEYS.iter().find_map(|(root, key)| {
        let (mut b, mut n) = ([0u16; 520], 1040u32);
        let to = Some(b.as_mut_ptr().cast());
        unsafe { RegGetValueW(*root, *key, w!("EBWebView"), RRF_RT_REG_SZ, None, to, Some(&mut n)) }.ok().ok()?;
        let dll = PathBuf::from(String::from_utf16_lossy(&b[..(n as usize / 2).saturating_sub(1)]))
            .join("EBWebView\\x64\\EmbeddedBrowserWebView.dll");
        dll.is_file().then_some(dll)
    })
}

/// To isté, čo robí WebView2Loader.dll od Microsoftu, bez toho, aby ho bolo treba pribaliť.
fn create(hwnd: HWND, url: String) -> Result<()> {
    let missing = || Error::new(E_FAIL, tr("Chýba WebView2 Runtime od Microsoftu, bez neho sa panel nedá otvoriť."));
    let dll = runtime().ok_or_else(missing)?;
    let data = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("Ostro\\web");
    type Create = unsafe extern "system" fn(bool, i32, PCWSTR, *mut c_void, *mut c_void) -> HRESULT;
    let ready = callback(GOT_CONTROLLER, move |hr, ctl| match object(ctl) {
        Some(c) => ready(hwnd, c, &url),
        None => failed(HRESULT(hr as i32)),
    });
    let env = callback(GOT_ENVIRONMENT, move |hr, env| match object(env) {
        Some(e) => {
            let hr = call!(e, CREATE_CONTROLLER, hwnd => HWND, ready.as_raw() => *mut c_void);
            if hr.is_err() {
                failed(hr)
            }
        }
        None => failed(HRESULT(hr as i32)),
    });
    unsafe {
        let m = LoadLibraryExW(&HSTRING::from(dll.as_path()), None, LOAD_WITH_ALTERED_SEARCH_PATH)?;
        let f = GetProcAddress(m, s!("CreateWebViewEnvironmentWithOptionsInternal")).ok_or_else(Error::from_thread)?;
        let f: Create = transmute(f);
        // 0 = verzia nainštalovaná vo Windows.
        let data = HSTRING::from(data.as_path());
        f(true, 0, PCWSTR(data.as_ptr()), std::ptr::null_mut(), env.as_raw()).ok()
    }
}

fn failed(hr: HRESULT) {
    with(|p| {
        p.note = tf("Web sa nepodarilo otvoriť. {}", &[&Error::from(hr).message()]);
        p.paint();
    });
}

/// WebView2 je pripravený.
fn ready(hwnd: HWND, ctl: IUnknown, url: &str) {
    let mut raw = std::ptr::null_mut();
    let hr = call!(ctl, GET_WEB, &mut raw => *mut *mut c_void);
    if raw.is_null() {
        return failed(hr);
    }
    let web = unsafe { IUnknown::from_raw(raw) };
    on(&web, ON_SOURCE, |_| sync());
    on(&web, ON_TITLE, |_| sync());
    on(&web, ON_HISTORY, |_| sync());
    on(&web, ON_START, |_| loading(true));
    on(&web, ON_CONTENT, |_| show());
    on(&web, ON_DONE, |_| {
        show();
        loading(false);
    });
    on(&web, ON_WINDOW, new_window);
    on(&web, ON_CRASH, move |args| {
        let mut kind = -1;
        if let Some(a) = args {
            let _ = call!(a, 3, &mut kind => *mut i32);
        }
        // 0 = spadol celý prehliadač. Pri páde jednej stránky pomôže obnovenie.
        if kind == 0 {
            unsafe { _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
    });
    let mut r = RECT::default();
    unsafe { _ = GetClientRect(hwnd, &mut r) };
    let bar = with(|p| {
        p.ctl = Some(ctl.clone());
        p.web = Some(web.clone());
        p.bar()
    });
    r.top = bar.unwrap_or(0);
    let _ = call!(ctl, BOUNDS, r => RECT);
    // Kým nie je čo ukázať, zakrývalo by lištu prázdne biele okno.
    let _ = call!(ctl, SHOW, BOOL(0) => BOOL);
    if let Some(w) = icons_of(&web) {
        on(&w, ON_ICON, |_| save_icon());
    }
    navigate(&web, url);
}

fn icons_of(web: &IUnknown) -> Option<IUnknown> {
    let mut p = std::ptr::null_mut();
    unsafe {
        let _ = web.query(&WEB_15, &mut p);
        (!p.is_null()).then(|| IUnknown::from_raw(p))
    }
}

/// Odkaz do nového okna sa otvorí v paneli. Vlastné okno dostane iba také, ktoré si určilo veľkosť,
/// zvyčajne prihlásenie. Čo si stránka otvára sama bez kliknutia, sa neotvorí.
fn new_window(args: Option<IUnknown>) {
    const URI: usize = 3;
    const HANDLED: usize = 6;
    const BY_USER: usize = 8;
    const FEATURES: usize = 10;
    const HAS_SIZE: usize = 4;
    let Some(args) = &args else { return };
    let user = flag(args, BY_USER);
    let mut f = std::ptr::null_mut();
    let _ = call!(args, FEATURES, &mut f => *mut *mut c_void);
    let sized = !f.is_null() && flag(&unsafe { IUnknown::from_raw(f) }, HAS_SIZE);
    if user && sized {
        with(|p| unsafe { SetTimer(Some(p.hwnd), T_POPUP, 150, None) });
        return;
    }
    let _ = call!(args, HANDLED, BOOL(1) => BOOL);
    let url = string(args, URI);
    if let Some(web) = with(|p| p.web.clone()).flatten().filter(|_| user && web::is_web(&url)) {
        navigate(&web, &url);
    }
}

/// Panel je nad všetkými oknami, prihlasovacie okno by sa pod ním stratilo.
fn raise_popup(hwnd: HWND) {
    let mut ours = 0u32;
    if let Some(w) = with(|p| p.web.clone()).flatten() {
        let _ = call!(w, GET_PROCESS, &mut ours => *mut u32);
    }
    unsafe {
        let next = |after| FindWindowExW(None, after, w!("Chrome_WidgetWin_1"), None).ok();
        let mut top = next(None);
        while let Some(w) = top {
            let mut pid = 0;
            GetWindowThreadProcessId(w, Some(&mut pid));
            if pid == ours && IsWindowVisible(w).as_bool() {
                let _ = KillTimer(Some(hwnd), T_POPUP);
                let _ = SetWindowPos(w, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
                return;
            }
            top = next(Some(w));
        }
    }
}

fn show() {
    if let Some(c) = with(|p| if p.shown { None } else { p.ctl.clone() }).flatten() {
        let _ = call!(c, SHOW, BOOL(1) => BOOL);
        with(|p| {
            p.shown = true;
            p.paint();
        });
        focus(&c);
    }
}

fn focus(ctl: &IUnknown) {
    let _ = call!(ctl, FOCUS, 0 => i32);
}

fn loading(now: bool) {
    with(|p| {
        p.loading = now;
        p.paint();
    });
}

/// Nová adresa, názov alebo história.
fn sync() {
    let Some(web) = with(|p| p.web.clone()).flatten() else { return };
    let (url, title, back) = (string(&web, GET_SOURCE), string(&web, GET_TITLE), flag(&web, CAN_GO_BACK));
    with(|p| {
        if p.url != url && web::is_web(&url) {
            tell(&url);
        }
        (p.url, p.title, p.back) = (url, title, back);
        p.paint();
    });
}

/// Ostrovu povie, kde panel je. Ostrov si zároveň nanovo prečíta pripnuté stránky.
fn tell(url: &str) {
    let mut o = std::io::stdout();
    let _ = writeln!(o, "{url}").and_then(|_| o.flush());
}

/// Ikony sa ukladajú iba pre pripnuté stránky, aby na disku neostával zoznam navštívených.
fn save_icon() {
    let Some((web, url)) = with(|p| p.web.clone().map(|w| (w, p.url.clone()))).flatten() else { return };
    let Some(web) = icons_of(&web).filter(|_| web::load().iter().any(|s| web::host(&s.url) == web::host(&url))) else {
        return;
    };
    let got = callback(GOT_ICON, move |_, s| {
        let Some(s) = object(s).and_then(|s| s.cast::<IStream>().ok()) else { return };
        let mut all = Vec::new();
        let mut b = [0u8; 8192];
        while all.len() < 1 << 20 {
            let mut n = 0;
            let _ = unsafe { s.Read(b.as_mut_ptr().cast(), b.len() as u32, Some(&mut n)) };
            if n == 0 {
                break;
            }
            all.extend_from_slice(&b[..n as usize]);
        }
        if !all.is_empty() {
            let _ = std::fs::create_dir_all(web::icons_dir());
            let _ = std::fs::write(web::icon_file(&url), all);
        }
    });
    // 0 = PNG
    let _ = call!(web, GET_ICON, 0 => i32, got.as_raw() => *mut c_void);
}

// --- Okno ---

struct Panel {
    g: Gfx,
    surf: Surface,
    ui: Ui,
    hwnd: HWND,
    /// Okno ostrova, panel ostáva vždy pod ním.
    island: HWND,
    k: f32,
    size: (f32, f32),
    theme: Theme,
    ctl: Option<IUnknown>,
    web: Option<IUnknown>,
    shown: bool,
    loading: bool,
    url: String,
    title: String,
    back: bool,
    note: String,
}

impl Panel {
    fn bar(&self) -> i32 {
        (BAR * self.k).round() as i32
    }

    fn paint(&mut self) {
        let (w, h) = self.size;
        self.ui.hits.clear();
        self.ui.at = (0.0, 0.0, self.k);
        let p = self.surf.begin(&self.g);
        p.place(0.0, 0.0, self.k);
        let ui = &mut self.ui;
        // Pod lištou je okno WebView2, tam musí ostať priehľadné miesto.
        p.fill(rect(0.0, 0.0, w, if self.shown { BAR } else { h }), 0.0, self.theme.bg);
        p.wear(Some(&self.theme));
        let pinned = web::load().iter().any(|s| s.url == self.url);
        let gold = rgb(0xf0c04a);
        let load = if self.loading { icons::CLOSE } else { icons::RELOAD };
        for (icon, x, a, on, c) in [
            (icons::LEFT, 26.0, Action::WebBack, self.back, WHITE),
            (load, 62.0, Action::WebReload, self.web.is_some(), WHITE),
            (icons::PIN, w - 98.0, Action::WebPin, web::is_web(&self.url), if pinned { gold } else { WHITE }),
            (icons::OPEN, w - 62.0, Action::WebBrowser, web::is_web(&self.url), WHITE),
            (icons::CLOSE, w - 26.0, Action::WebClose, true, WHITE),
        ] {
            let r = rect(x - 16.0, 5.0, 32.0, 32.0);
            let hot = on && ui.hot(r, a);
            p.fill(r, 10.0, fade(WHITE, if hot { 0.16 } else { 0.0 }));
            let full = a == Action::WebPin && pinned;
            p.icon(icon, x, 21.0, 17.0, if full { 0.0 } else { 2.0 }, fade(c, if on { 0.9 } else { 0.25 }));
        }
        // Názov si určuje stránka sama, preto je prvá a výraznejšia adresa. Skracuje sa zľava, koniec prezradí majiteľa.
        let (x, room) = (94.0, w - 98.0 - 26.0 - 94.0);
        let mark = if self.url.starts_with("http://") { tr("Nezabezpečené") } else { "" };
        let mw = if mark.is_empty() { 0.0 } else { p.width(mark, Font::Semibold, 13.0) + 10.0 };
        p.text(mark, rect(x, 2.0, mw, 38.0), Font::Semibold, 13.0, Align::Left, rgb(0xe0913a));
        let host = elide(web::host(&self.url), |s| p.width(s, Font::Semibold, 13.5) <= room - mw);
        let hw = p.width(&host, Font::Semibold, 13.5);
        p.text(&host, rect(x + mw, 2.0, hw + 2.0, 38.0), Font::Semibold, 13.5, Align::Left, WHITE);
        let left = room - mw - hw - 12.0;
        if left > 30.0 {
            let r = rect(x + mw + hw + 12.0, 2.0, left, 38.0);
            p.text(&self.title, r, Font::Regular, 13.0, Align::Left, fade(WHITE, 0.5));
        }
        if !self.shown {
            let t = if self.note.is_empty() { tr("Načítavam…") } else { &self.note };
            let r = rect(40.0, h / 2.0 - 30.0, w - 80.0, 60.0);
            p.text(t, r, Font::Regular, 16.0, Align::Center, fade(WHITE, 0.6));
        }
        if let Err(e) = self.surf.end(0) {
            eprintln!("panel: {e:?}");
        }
    }
}

/// Skráti adresu zľava, kým sa nezmestí.
fn elide(host: &str, fits: impl Fn(&str) -> bool) -> String {
    if fits(host) {
        return host.into();
    }
    let ends = host.char_indices().skip(1).map(|(i, _)| format!("…{}", &host[i..]));
    ends.into_iter().find(|s| fits(s)).unwrap_or_default()
}

fn act(a: Action) {
    let Some((hwnd, web, url, title, busy)) =
        with(|p| (p.hwnd, p.web.clone(), p.url.clone(), p.title.clone(), p.loading))
    else {
        return;
    };
    match (a, web) {
        (Action::WebBack, Some(w)) => _ = call!(w, GO_BACK),
        (Action::WebReload, Some(w)) => _ = call!(w, if busy { STOP } else { RELOAD }),
        (Action::WebPin, _) => {
            if let Err(e) = web::toggle(&url, &title) {
                let t = HSTRING::from(tf("Stránku sa nepodarilo pripnúť: {}", &[&e]));
                unsafe { MessageBoxW(Some(hwnd), &t, w!("Ostro"), MB_ICONWARNING) };
            }
            save_icon();
            tell(&url);
            with(|p| p.paint());
        }
        (Action::WebBrowser, _) => apps::launch(url.into()),
        (Action::WebClose, _) => unsafe { _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) },
        _ => {}
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let ctl = || with(|p| p.ctl.clone()).flatten();
    match msg {
        WM_WINDOWPOSCHANGING => {
            let at = unsafe { &mut *(lp.0 as *mut WINDOWPOS) };
            if let Some(i) = with(|p| p.island) {
                at.hwndInsertAfter = i;
            }
        }
        WM_MOUSEMOVE | WM_MOUSELEAVE => {
            let now = (msg == WM_MOUSEMOVE).then(|| crate::mouse(lp));
            with(|p| {
                let over = |ui: &Ui| ui.mouse.and_then(|m| ui.under(m).map(|h| h.a));
                let before = over(&p.ui);
                if p.ui.mouse.is_none() && now.is_some() {
                    let mut t = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    unsafe { _ = TrackMouseEvent(&mut t) };
                }
                p.ui.mouse = now;
                if over(&p.ui) != before {
                    p.paint();
                }
            });
        }
        WM_LBUTTONUP => {
            if let Some(a) = with(|p| p.ui.under(crate::mouse(lp)).map(|h| h.a)).flatten() {
                act(a);
            }
        }
        WM_SETFOCUS => {
            if let Some(c) = ctl() {
                focus(&c);
            }
        }
        WM_MOVE => {
            if let Some(c) = ctl() {
                let _ = call!(c, MOVED);
            }
        }
        WM_TIMER => raise_popup(hwnd),
        MSG_GO => {
            let url = GO.lock().unwrap().take();
            if let (Some(u), Some(w)) = (url, with(|p| p.web.clone()).flatten()) {
                navigate(&w, &u);
            }
            unsafe { _ = SetForegroundWindow(hwnd) };
        }
        WM_CLOSE => {
            if let Some(c) = with(|p| (p.web.take(), p.ctl.take()).1).flatten() {
                let _ = call!(c, CLOSE);
            }
            unsafe { _ = DestroyWindow(hwnd) };
        }
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}

/// Telo procesu: adresa, okno ostrova a miesto na obrazovke.
pub fn serve(args: &[String]) {
    let n: Vec<isize> = args.iter().skip(1).filter_map(|a| a.parse().ok()).collect();
    let (Some(url), [island, l, t, r, b]) = (args.first().filter(|u| web::is_web(&u.to_lowercase())), n.as_slice())
    else {
        return;
    };
    let r = RECT { left: *l as i32, top: *t as i32, right: *r as i32, bottom: *b as i32 };
    if let Err(e) = run(url, HWND(*island as _), r) {
        let t = HSTRING::from(tf("Panel s webom sa nedá otvoriť. {}", &[&e.message()]));
        unsafe { MessageBoxW(None, &t, w!("Ostro"), MB_ICONWARNING | MB_SETFOREGROUND) };
    }
}

fn run(url: &str, island: HWND, r: RECT) -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = w!("OstroWeb");
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: class,
            ..Default::default()
        });
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP;
        let style = WS_POPUP | WS_CLIPCHILDREN;
        let hwnd =
            CreateWindowExW(ex, class, w!("Ostro – web"), style, r.left, r.top, w, h, None, None, Some(inst), None)?;
        let (round, dark) = (DWMWCP_ROUND, BOOL(1));
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, (&raw const round).cast(), 4);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, (&raw const dark).cast(), 4);
        let k = GetDpiForWindow(hwnd) as f32 / 96.0;
        let g = Gfx::new(false)?;
        PANEL.set(Some(Panel {
            surf: Surface::new(&g, hwnd, w as u32, h as u32)?,
            g,
            ui: Ui::default(),
            hwnd,
            island,
            k,
            size: (w as f32 / k, h as f32 / k),
            theme: Settings::load().theme_of(crate::settings::WEB),
            ctl: None,
            web: None,
            shown: false,
            loading: true,
            url: url.into(),
            title: String::new(),
            back: false,
            note: String::new(),
        }));
        with(|p| p.paint());

        let to = hwnd.0 as isize;
        std::thread::spawn(move || {
            let tell = |m| _ = PostMessageW(Some(HWND(to as _)), m, WPARAM(0), LPARAM(0));
            for l in std::io::stdin().lines().map_while(std::io::Result::ok) {
                *GO.lock().unwrap() = Some(l);
                tell(MSG_GO);
            }
            // Ostrov panel zavrel alebo skončil. Zaseknutý prehliadač nesmie ostať visieť.
            tell(WM_CLOSE);
            std::thread::sleep(std::time::Duration::from_secs(3));
            std::process::exit(0);
        });

        if let Err(e) = create(hwnd, url.into()) {
            with(|p| {
                p.note = e.message();
                p.paint();
            });
        }
        // Vysunie sa spod ostrova.
        let flags = SWP_NOSIZE | SWP_SHOWWINDOW;
        let steps = if settings::animations() { 12 } else { 1 };
        for i in 1..=steps {
            let left = (1.0 - i as f32 / steps as f32).powi(3);
            SetWindowPos(hwnd, None, r.left, r.top - (left * 36.0 * k) as i32, 0, 0, flags)?;
            let _ = DwmFlush();
        }
        let _ = SetForegroundWindow(hwnd);

        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        PANEL.take();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_host_keeps_its_end() {
        assert_eq!(elide("banka.sk", |s| s.chars().count() <= 8), "banka.sk");
        assert_eq!(elide("moja-banka.sk.zly.example", |s| s.chars().count() <= 12), "…zly.example");
    }
}
