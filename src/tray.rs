//! Ikony pri hodinách. Windows ich iným appkám nevydá, preto sa Ostro postaví pred panel úloh: appky hľadajú
//! okno `Shell_TrayWnd`, nájdu naše, a to si správu prečíta a pošle ďalej Prieskumníkovi.
use crate::{mic, picture};
use std::cell::RefCell;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Imaging::IWICImagingFactory;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, w};

const CLASS: PCWSTR = w!("Shell_TrayWnd");
/// Začiatok každej správy o ikone, posiela ho `shell32`.
const SIGNATURE: u32 = 0x3475_3423;

pub type Pixels = (u32, u32, Vec<u8>);

#[derive(Clone, PartialEq, Debug)]
pub struct Icon {
    hwnd: isize,
    id: u32,
    guid: Option<[u8; 16]>,
    /// Súbor appky, podľa neho majú ikony stále poradie.
    app: String,
    /// Správa, ktorú appka čaká pri kliknutí, a verzia jej tvaru.
    call: u32,
    version: u32,
    hidden: bool,
    tip: String,
    pub px: Option<Arc<Pixels>>,
}

impl Icon {
    /// Staré ikony zvuku, siete a batérie. Windows 11 ich už neukazuje, nahradili ich rýchle nastavenia.
    fn system(&self) -> bool {
        let rest = [0xae, 0x20, 0x78, 0xe3, 0x23, 0x29, 0x42, 0x82, 0xc1, 0xe4, 0x1c, 0xb6, 0x7d, 0x5b, 0x9c];
        self.guid.is_some_and(|g| matches!(g[0], 0x73..=0x75) && g[1..] == rest)
    }

    /// Popis od appky, bez neho názov jej súboru.
    pub fn name(&self) -> &str {
        let file = || std::path::Path::new(&self.app).file_stem().and_then(|s| s.to_str()).unwrap_or_default();
        if self.tip.trim().is_empty() { file() } else { &self.tip }
    }

    /// Pošle appke kliknutie tak, ako by ho poslal panel úloh.
    pub fn click(&self, msgs: &[u32]) {
        let hwnd = HWND(self.hwnd as _);
        unsafe {
            // Bez tohto by sa ponuka appky otvorila pod oknami a nedala sa zavrieť.
            let _ = AllowSetForegroundWindow(process(hwnd));
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            for &m in msgs.iter().filter(|m| self.version >= 3 || !matches!(**m, NIN_SELECT | WM_CONTEXTMENU)) {
                let (wp, lp) = args(self.version, self.id, m, p);
                let _ = SendNotifyMessageW(hwnd, self.call, wp, lp);
            }
        }
    }
}

/// Od verzie 4 je v správe aj miesto na obrazovke.
fn args(version: u32, id: u32, m: u32, p: POINT) -> (WPARAM, LPARAM) {
    if version >= 4 {
        let at = (p.x as u32 & 0xffff) | (p.y as u32) << 16;
        (WPARAM(at as usize), LPARAM((m & 0xffff | id << 16) as i32 as isize))
    } else {
        (WPARAM(id as usize), LPARAM(m as isize))
    }
}

/// Zapíše správu `Shell_NotifyIcon` do zoznamu a vráti, či je čo prekresliť. Dáta posiela hocijaká appka.
fn apply(list: &mut Vec<Icon>, b: &[u8], load: impl FnOnce(isize) -> Option<Pixels>) -> bool {
    let at = |o: usize| b.get(o..o + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()));
    if at(0) != SIGNATURE {
        return false;
    }
    let (what, hwnd, id) = (NOTIFY_ICON_MESSAGE(at(4)), at(12) as i32 as isize, at(16));
    let flags = NOTIFY_ICON_DATA_FLAGS(at(20));
    let has = |f: NOTIFY_ICON_DATA_FLAGS| flags.0 & f.0 != 0;
    let guid = b.get(944..960).filter(|_| has(NIF_GUID)).map(|g| g.try_into().unwrap());
    let i = list.iter().position(|x| if guid.is_some() { x.guid == guid } else { (x.hwnd, x.id) == (hwnd, id) });
    match what {
        NIM_ADD | NIM_MODIFY => {}
        NIM_DELETE => return i.map(|i| list.remove(i)).is_some(),
        NIM_SETVERSION => {
            if let Some(i) = i {
                list[i].version = at(808);
            }
            return false;
        }
        _ => return false,
    }
    let old = i.map(|i| list[i].clone());
    let fresh = || {
        let app = mic::process_path(process(HWND(hwnd as _))).unwrap_or_default();
        Icon { hwnd, id, guid, app, call: 0, version: 0, hidden: false, tip: String::new(), px: None }
    };
    // Po reštarte panela sa appka hlási znova, verziu vtedy pošle ešte raz.
    let mut new = old.clone().filter(|_| what == NIM_MODIFY).unwrap_or_else(fresh);
    if has(NIF_MESSAGE) {
        // Pod WM_USER sú príkazy Windows, napríklad WM_SYSCOMMAND. Klik by ich poslal oknu, ktoré si odosielateľ vybral.
        new.call = Some(at(24)).filter(|c| *c >= WM_USER).unwrap_or(WM_NULL);
    }
    if has(NIF_TIP) {
        let text: Vec<u16> =
            b.get(32..288).unwrap_or_default().chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        new.tip = String::from_utf16_lossy(text.split(|c| *c == 0).next().unwrap_or_default());
    }
    if has(NIF_STATE) && at(292) & NIS_HIDDEN.0 != 0 {
        new.hidden = at(288) & NIS_HIDDEN.0 != 0;
    }
    if has(NIF_ICON) {
        let px = load(at(28) as i32 as isize).map(Arc::new);
        // Niektoré appky posielajú tú istú ikonu stále dookola.
        let same = old.as_ref().and_then(|o| o.px.clone()).filter(|o| Some(o) == px.as_ref());
        new.px = same.or(px);
    }
    if old.as_ref() == Some(&new) {
        return false;
    }
    match i {
        Some(i) => list[i] = new,
        None => list.push(new),
    }
    true
}

fn process(h: HWND) -> u32 {
    let mut p = 0;
    unsafe { GetWindowThreadProcessId(h, Some(&mut p)) };
    p
}

/// Panel úloh Prieskumníka, nie naše okno s rovnakým menom.
pub fn real() -> Option<HWND> {
    let explorer = process(unsafe { GetShellWindow() });
    let mut h = None;
    loop {
        h = unsafe { FindWindowExW(None, h, CLASS, None) }.ok();
        if process(h?) == explorer {
            return h;
        }
    }
}

struct Catch {
    list: Arc<Mutex<Vec<Icon>>>,
    wic: IWICImagingFactory,
    notify: (HWND, u32),
}

thread_local!(static CATCH: RefCell<Option<Catch>> = const { RefCell::new(None) });

/// Okno je na vlastnom vlákne, aby pomalý ostrov nezdržal cudzie appky.
#[derive(Default)]
pub struct Tray {
    hwnd: isize,
    list: Arc<Mutex<Vec<Icon>>>,
}

impl Tray {
    pub fn start(notify: HWND, message: u32) -> Self {
        let list = Arc::<Mutex<Vec<Icon>>>::default();
        let (out, to, (tx, rx)) = (list.clone(), notify.0 as isize, channel());
        std::thread::spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let made = picture::factory().and_then(|wic| {
                CATCH.set(Some(Catch { list: out, wic, notify: (HWND(to as _), message) }));
                window()
            });
            let _ = tx.send(made.as_ref().map_or(0, |h| h.0 as isize));
            if let Err(e) = made {
                return eprintln!("ikony pri hodinách: {e:?}");
            }
            // Appky sa po tejto správe prihlásia znova, ako po reštarte Prieskumníka.
            let hello = RegisterWindowMessageW(w!("TaskbarCreated"));
            let _ = SendNotifyMessageW(HWND_BROADCAST, hello, WPARAM(0), LPARAM(0));
            let mut m = MSG::default();
            while GetMessageW(&mut m, None, 0, 0).as_bool() {
                DispatchMessageW(&m);
            }
        });
        Self { hwnd: rx.recv().unwrap_or(0), list }
    }

    /// Vyzve appky, aby ikony ohlásili znova. Ostro samo tú správu nedostane, inak by reštartovalo tapetu.
    pub fn ask(&self) {
        extern "system" fn tell(h: HWND, hello: LPARAM) -> windows::core::BOOL {
            if process(h) != std::process::id() {
                unsafe { _ = SendNotifyMessageW(h, hello.0 as u32, WPARAM(0), LPARAM(0)) };
            }
            true.into()
        }
        first(HWND(self.hwnd as _));
        unsafe {
            let hello = RegisterWindowMessageW(w!("TaskbarCreated"));
            _ = EnumWindows(Some(tell), LPARAM(hello as isize));
        }
    }

    pub fn shown(&self) -> Vec<Icon> {
        let list = self.list.lock().unwrap();
        let mut out: Vec<_> = list.iter().filter(|i| !i.hidden && !i.system() && i.px.is_some()).cloned().collect();
        out.sort_by(|a, b| (&a.app, a.id).cmp(&(&b.app, b.id)));
        out
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        unsafe { _ = PostMessageW(Some(HWND(self.hwnd as _)), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    }
}

fn window() -> Result<HWND> {
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        // Pri opakovanom zapnutí už trieda existuje.
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(catcher),
            hInstance: inst,
            lpszClassName: CLASS,
            ..Default::default()
        });
        // Rovnaké miesto ako skutočný panel, niektoré appky podľa neho otvárajú svoje okienko.
        let mut r = RECT::default();
        let _ = real().map(|h| GetWindowRect(h, &mut r));
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let hwnd = CreateWindowExW(ex, CLASS, None, WS_POPUP, r.left, r.top, w, h, None, None, Some(inst), None)?;
        // Ikony majú aj appky s nižšími právami, Prieskumník im správu dovoľuje tiež.
        let _ = ChangeWindowMessageFilterEx(hwnd, WM_COPYDATA, MSGFLT_ALLOW, None);
        first(hwnd);
        SetTimer(Some(hwnd), 1, 2000, None);
        Ok(hwnd)
    }
}

/// Appky berú prvé okno v poradí, Prieskumník si ho občas zoberie späť.
fn first(hwnd: HWND) {
    unsafe {
        if FindWindowW(CLASS, None).ok() != Some(hwnd) {
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }
}

fn change(f: impl FnOnce(&mut Vec<Icon>, &IWICImagingFactory) -> bool) {
    CATCH.with_borrow(|c| {
        if let Some(c) = c
            && f(&mut c.list.lock().unwrap(), &c.wic)
        {
            unsafe { _ = PostMessageW(Some(c.notify.0), c.notify.1, WPARAM(0), LPARAM(0)) };
        }
    });
}

extern "system" fn catcher(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_COPYDATA | WM_COMMAND | WM_SYSCOMMAND | WM_USER..WM_APP => unsafe {
            let mut adding = false;
            if msg == WM_COPYDATA
                && let Some(d) = (lp.0 as *const COPYDATASTRUCT).as_ref()
                && d.dwData == 1
                && !d.lpData.is_null()
            {
                let b = std::slice::from_raw_parts(d.lpData as *const u8, d.cbData as usize);
                adding = b.get(4..8) == Some(&NIM_ADD.0.to_le_bytes());
                // Ikona patrí odosielateľovi a platí iba počas tohto volania.
                change(|l, wic| apply(l, b, |i| picture::from_icon(wic, HICON(i as _)).ok()));
            }
            let r = real().map_or(LRESULT(0), |h| SendMessageW(h, msg, Some(wp), Some(lp)));
            // Prieskumník druhé pridanie tej istej ikony odmietne, appka by to brala ako chybu.
            return if adding { LRESULT(1) } else { r };
        },
        WM_TIMER => {
            first(hwnd);
            change(|l, _| {
                let n = l.len();
                l.retain(|i| unsafe { IsWindow(Some(HWND(i.hwnd as _))) }.as_bool());
                l.len() != n
            });
            return LRESULT(0);
        }
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(what: NOTIFY_ICON_MESSAGE, id: u32, flags: u32, tip: &str) -> Vec<u8> {
        let mut b = vec![0u8; 964];
        let mut put = |o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        put(0, SIGNATURE);
        put(4, what.0);
        put(12, 77);
        put(16, id);
        put(20, flags);
        put(24, 0x8001);
        put(28, 5);
        put(808, 4);
        for (i, c) in tip.encode_utf16().enumerate() {
            b[32 + 2 * i..34 + 2 * i].copy_from_slice(&c.to_le_bytes());
        }
        b
    }

    #[test]
    fn icons_come_and_go() {
        let mut l = Vec::new();
        let px = |h: isize| Some((1, 1, vec![h as u8; 4]));
        assert!(apply(&mut l, &data(NIM_ADD, 1, 7, "Čau"), px));
        assert_eq!((l[0].tip.as_str(), l[0].call, l[0].px.as_ref().unwrap().2[0]), ("Čau", 0x8001, 5));
        assert!(!apply(&mut l, &data(NIM_MODIFY, 1, 7, "Čau"), px), "rovnaká ikona sa neprekresľuje");
        assert!(!apply(&mut l, &data(NIM_SETVERSION, 1, 0, ""), px));
        assert!(apply(&mut l, &data(NIM_MODIFY, 1, 4, "Iné"), px));
        assert_eq!((l[0].version, l[0].tip.as_str(), l[0].px.is_some()), (4, "Iné", true));
        assert!(apply(&mut l, &data(NIM_ADD, 2, 3, ""), px));
        assert!(!apply(&mut l, &data(NIM_DELETE, 3, 0, ""), px));
        assert!(apply(&mut l, &data(NIM_DELETE, 1, 0, ""), px));
        assert_eq!((l.len(), l[0].id), (1, 2));
        let mut b = data(NIM_MODIFY, 2, 8, "");
        (b[288], b[292]) = (1, 1);
        assert!(apply(&mut l, &b, px) && l[0].hidden);
    }

    #[test]
    fn garbage_is_ignored() {
        let mut l = Vec::new();
        assert!(!apply(&mut l, &[], |_| None));
        assert!(!apply(&mut l, &[7; 964], |_| None));
        // Skrátená správa nesmie čítať za svoj koniec.
        assert!(apply(&mut l, &data(NIM_ADD, 1, 0x27, "x")[..40], |_| None));
        assert_eq!(l[0].tip, "");
        let mut b = data(NIM_MODIFY, 1, 1, "");
        b[24..28].copy_from_slice(&WM_SYSCOMMAND.to_le_bytes());
        apply(&mut l, &b, |_| None);
        assert_eq!(l[0].call, WM_NULL, "klik nesmie poslať príkaz Windows");
    }

    /// Na tri sekundy sa postaví pred panel Windows a vypíše, čo mu appky poslali. Panel ostane vidno.
    #[test]
    #[ignore]
    fn pc_tray_icons() {
        let t = Tray::start(HWND::default(), WM_NULL);
        std::thread::sleep(std::time::Duration::from_secs(3));
        for i in t.list.lock().unwrap().iter() {
            let px = i.px.as_ref().map(|p| (p.0, p.1));
            println!("{} {:x?} v{} skrytá {} {px:?} {:?}", i.id, i.guid, i.version, i.hidden, i.tip);
        }
    }

    #[test]
    fn click_shapes() {
        let p = POINT { x: -2, y: 3 };
        assert_eq!(args(0, 9, WM_LBUTTONUP, p), (WPARAM(9), LPARAM(WM_LBUTTONUP as isize)));
        assert_eq!(args(4, 9, WM_LBUTTONUP, p), (WPARAM(0x0003_fffe), LPARAM(9 << 16 | WM_LBUTTONUP as isize)));
    }
}
