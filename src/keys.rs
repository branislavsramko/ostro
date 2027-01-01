//! Klávesové skratky pre celý počítač: ktoré sú, ako sa volajú a či ich Windows pustí.
use crate::lang::tr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::channel;
use windows::Win32::Foundation::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

/// Ctrl, Alt, Shift a Win ako `MOD_…` a kláves. Nulový kláves = vypnutá.
pub type Key = (u32, u32);

/// Kláves vľavo od jednotky. Jeho kód je v každom rozložení iný a v druhom patrí inému klávesu
/// (v slovenskom dĺžňu, v anglickom apostrofu), preto sa pozná podľa miesta na klávesnici.
pub const CORNER: u32 = 0x100 | CORNER_SCAN;
pub const CORNER_SCAN: u32 = 0x29;
/// Voľný kód bez klávesu. Skratka naň dá Ostru právo prísť do popredia, správa z háku by ho nedala.
const STAND_IN: u32 = 0xE8;

const ALT: u32 = MOD_ALT.0;
const CTRL: u32 = MOD_CONTROL.0;
const SHIFT: u32 = MOD_SHIFT.0;
const WIN: u32 = MOD_WIN.0;

pub const SHOT: usize = 0;
pub const WHOLE: usize = 1;
pub const READ: usize = 2;
pub const TASKS: usize = 3;
pub const FILES: usize = 4;
pub const APPS: usize = 5;
pub const WEB: usize = 6;
pub const MIC: usize = 7;
pub const N: usize = 8;

/// Kľúč v nastaveniach a predvolená skratka. Vyberané tak, aby na slovenskej klávesnici nepísali znak:
/// Ctrl+Alt je to isté ako pravý Alt, takže W, P, X ani C sa nehodia.
pub const KEYS: [(&str, Key); N] = [
    ("key_shot", (0, VK_SNAPSHOT.0 as u32)),
    ("key_screen", (CTRL, VK_SNAPSHOT.0 as u32)),
    ("key_text", (CTRL | ALT, b'I' as u32)),
    ("key_tasks", (CTRL | ALT, b'U' as u32)),
    ("key_files", (CTRL | ALT, b'O' as u32)),
    ("key_apps", (ALT, VK_SPACE.0 as u32)),
    ("key_web", (CTRL | ALT, b'T' as u32)),
    ("key_mic", (CTRL | ALT, b'M' as u32)),
];

pub fn title(i: usize) -> &'static str {
    match i {
        SHOT => tr("Snímka oblasti"),
        WHOLE => tr("Snímka celej obrazovky"),
        READ => tr("Text z obrázka"),
        TASKS => tr("Správca úloh"),
        FILES => tr("Správca súborov"),
        APPS => tr("Spúšťač appiek"),
        WEB => tr("Webový panel"),
        _ => tr("Stlmiť mikrofón"),
    }
}

/// Používateľ si vyberá sám, iba samotné písmeno alebo so Shiftom nie, prestalo by sa dať písať.
pub fn usable((mods, vk): Key) -> bool {
    let k = VIRTUAL_KEY(vk as u16);
    let alone = vk == CORNER || k == VK_SNAPSHOT || k == VK_PAUSE || (VK_F1.0..=VK_F24.0).contains(&k.0);
    let modifier =
        matches!(k, VK_SHIFT | VK_CONTROL | VK_MENU | VK_LWIN | VK_RWIN) || (VK_LSHIFT.0..=VK_RMENU.0).contains(&k.0);
    let system = mods == ALT && matches!(k, VK_F4 | VK_TAB | VK_ESCAPE);
    ((1..255).contains(&vk) || vk == CORNER)
        && mods < 16
        && !modifier
        && !system
        && (alone || mods & (ALT | WIN | CTRL) != 0)
}

/// Ctrl s písmenom je skoro vždy skratka iných appiek, napríklad Ctrl+C.
pub fn common((mods, vk): Key) -> bool {
    mods == CTRL && (b'0' as u32..=b'Z' as u32).contains(&vk)
}

pub fn parse(s: &str) -> Option<Key> {
    if s == "off" {
        return Some((0, 0));
    }
    let (m, k) = s.split_once(',')?;
    Some((m.trim().parse().ok()?, k.trim().parse().ok()?)).filter(|k| usable(*k))
}

pub fn text((m, k): Key) -> String {
    if k == 0 { "off".into() } else { format!("{m},{k}") }
}

/// Ako ju prečíta človek. Vypnutá je prázdna.
pub fn label((mods, vk): Key) -> String {
    let k = VIRTUAL_KEY(vk as u16);
    let last = match k {
        VIRTUAL_KEY(0) => return String::new(),
        _ if vk == CORNER => "`".into(),
        VK_SNAPSHOT => "PrtSc".into(),
        VK_PAUSE => "Pause".into(),
        VK_SPACE => tr("medzerník").into(),
        _ if (VK_F1.0..=VK_F24.0).contains(&k.0) => format!("F{}", k.0 - VK_F1.0 + 1),
        _ if (b'0' as u32..=b'Z' as u32).contains(&vk) => (vk as u8 as char).to_string(),
        _ => unsafe {
            // Šípky a Insert majú rovnaký kód ako číselná klávesnica, odlíši ich vyšší bajt 0xE0.
            let scan = MapVirtualKeyW(vk, MAPVK_VK_TO_VSC_EX);
            let mut buf = [0u16; 40];
            let n = GetKeyNameTextW(((scan & 0xff) << 16 | u32::from(scan > 0xff) << 24) as i32, &mut buf);
            if n > 0 { String::from_utf16_lossy(&buf[..n as usize]) } else { format!("{vk}") }
        },
    };
    let names = [(WIN, "Win"), (CTRL, tr("Ctrl")), (ALT, "Alt"), (SHIFT, "Shift")];
    names.iter().filter(|m| mods & m.0 != 0).map(|m| format!("{}+", m.1)).collect::<String>() + &last
}

/// Ktoré Ctrl, Alt, Shift a Win sú práve stlačené.
pub fn held() -> u32 {
    pressed(|k| unsafe { GetKeyState(k.0 as i32) } < 0)
}

fn pressed(down: impl Fn(VIRTUAL_KEY) -> bool) -> u32 {
    [(ALT, down(VK_MENU)), (CTRL, down(VK_CONTROL)), (SHIFT, down(VK_SHIFT)), (WIN, down(VK_LWIN) || down(VK_RWIN))]
        .iter()
        .filter(|m| m.1)
        .fold(0, |a, m| a | m.0)
}

/// Výstrižky vo Windowse berú PrtSc skôr ako skratky appiek, no `RegisterHotKey` aj tak hlási úspech.
/// Bez hodnoty v registri sú zapnuté.
pub fn snipping(key: Key) -> bool {
    let (mut on, mut n) = (1u32, 4u32);
    let (dir, name) = (w!("Control Panel\\Keyboard"), w!("PrintScreenKeyForSnippingEnabled"));
    let to = Some((&raw mut on).cast());
    key == KEYS[SHOT].1
        && unsafe {
            _ = RegGetValueW(HKEY_CURRENT_USER, dir, name, RRF_RT_REG_DWORD, None, to, Some(&mut n));
            on != 0
        }
}

pub fn release(hwnd: HWND) {
    (0..N).for_each(|i| unsafe { _ = UnregisterHotKey(Some(hwnd), i as i32 + 1) });
    if let Some(t) = HOOK.lock().unwrap().take() {
        unsafe { _ = PostThreadMessageW(t, WM_QUIT, WPARAM(0), LPARAM(0)) };
    }
}

/// Vlákno, ktoré stráži `CORNER`. Beží, iba keď je ten kláves nastavený.
static HOOK: Mutex<Option<u32>> = Mutex::new(None);
/// S ktorými Ctrl, Alt, Shift a Win je `CORNER` skratka, bit na každú kombináciu.
static WANTED: AtomicU32 = AtomicU32::new(0);

/// Vlastné vlákno, lebo cez hák ide každý stlačený kláves a ostrov by ich pri kreslení zdržal.
fn watch_corner() -> bool {
    let (tx, rx) = channel();
    std::thread::spawn(move || unsafe {
        _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(corner), None, 0);
        // Vytvorí rad správ, bez neho by sa koniec nedoručil.
        let mut m = MSG::default();
        _ = PeekMessageW(&mut m, None, 0, 0, PM_NOREMOVE);
        _ = tx.send(hook.is_ok().then(|| GetCurrentThreadId()));
        let Ok(hook) = hook else { return };
        while GetMessageW(&mut m, None, 0, 0).0 > 0 {}
        _ = UnhookWindowsHookEx(hook);
    });
    let id = rx.recv().ok().flatten();
    *HOOK.lock().unwrap() = id;
    id.is_some()
}

extern "system" fn corner(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    static DOWN: AtomicBool = AtomicBool::new(false);
    let k = unsafe { &*(lp.0 as *const KBDLLHOOKSTRUCT) };
    // `VK_PACKET` je vložený znak, v mieste klávesu má svoj kód.
    if code == HC_ACTION as i32 && k.scanCode == CORNER_SCAN && k.vkCode != VK_PACKET.0 as u32 {
        let up = k.flags.contains(LLKHF_UP);
        if up && DOWN.swap(false, Relaxed) || !up && DOWN.load(Relaxed) {
            return LRESULT(1);
        }
        let mods = pressed(|k| unsafe { GetAsyncKeyState(k.0 as i32) } < 0);
        if !up && WANTED.load(Relaxed) & 1 << mods != 0 {
            DOWN.store(true, Relaxed);
            let key = |flags| INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(STAND_IN as u16), dwFlags: flags, ..Default::default() } },
            };
            unsafe { SendInput(&[key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)], size_of::<INPUT>() as i32) };
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, wp, lp) }
}

/// Zaberie skratky a vráti, ktoré už má niekto iný. `WM_HOTKEY` nesie poradie od jednotky.
pub fn hold(hwnd: HWND, keys: &[Key; N]) -> [bool; N] {
    release(hwnd);
    let wanted = keys.iter().filter(|k| k.1 == CORNER).fold(0, |a, k| a | 1 << k.0);
    WANTED.store(wanted, Relaxed);
    let watched = wanted == 0 || watch_corner();
    std::array::from_fn(|i| {
        let (m, k) = keys[i];
        let corner = k == CORNER;
        let k = if corner { STAND_IN } else { k };
        let mods = HOT_KEY_MODIFIERS(m) | MOD_NOREPEAT;
        k != 0 && (unsafe { RegisterHotKey(Some(hwnd), i as i32 + 1, mods, k) }.is_err() || corner && !watched)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_do_not_steal_typing() {
        let k = |c: u8| c as u32;
        assert!(KEYS.iter().all(|d| usable(d.1) && parse(&text(d.1)) == Some(d.1)));
        assert_eq!(parse(&text((0, 0))), Some((0, 0)));
        for bad in
            [(0, k(b'A')), (0, VK_RETURN.0 as u32), (SHIFT, k(b'A')), (ALT, VK_F4.0 as u32), (CTRL | ALT, VK_MENU.0 as u32)]
        {
            assert!(!usable(bad), "{bad:?}");
        }
        assert!(usable((CTRL | SHIFT, k(b'S'))) && usable((0, VK_F9.0 as u32)) && usable((WIN, k(b'Z'))));
        assert!(parse("99,44").is_none() && parse("0,300").is_none() && parse("x").is_none());
        // Kláves pri jednotke ide iba podľa miesta, samotné kódy znakov nie.
        assert_eq!((parse("2,297"), &*label((CTRL, CORNER)), &*label((0, CORNER))), (Some((CTRL, CORNER)), "Ctrl+`", "`"));
        assert!(usable((0, CORNER)) && usable((CTRL, VK_OEM_3.0 as u32)) && parse("2,298").is_none());
        assert!(usable((CTRL, k(b'C'))) && common((CTRL, k(b'C'))) && !common((CTRL, CORNER)));
        assert!(!usable((0, VK_OEM_3.0 as u32)) && !usable((0, VK_OEM_8.0 as u32)));
        assert_eq!(label((CTRL | ALT, k(b'U'))), "Ctrl+Alt+U");
        assert_eq!((label((CTRL, VK_SNAPSHOT.0 as u32)), label((0, 0))), ("Ctrl+PrtSc".into(), String::new()));
    }
}
