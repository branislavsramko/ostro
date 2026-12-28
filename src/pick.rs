//! Okná Windows „Uložiť ako“ a „Otvoriť“: súbor sa vyberie v Ostre a cesta sa vloží späť do nich.
//! Do cudzej appky sa nič nevkladá, iba sa vyplní pole a stlačí tlačidlo, ako keby to spravil človek.
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{RDW_ALLCHILDREN, RDW_ERASE, RDW_FRAME, RDW_INVALIDATE, RedrawWindow};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PCWSTR, w};

/// Pole s názvom a potvrdzovacie tlačidlo dialógu.
#[derive(Clone, Copy)]
pub struct Target {
    pub dialog: HWND,
    edit: HWND,
    ok: HWND,
    pub save: bool,
}

fn class(h: HWND) -> String {
    let mut name = [0u16; 32];
    let n = unsafe { GetClassNameW(h, &mut name) } as usize;
    String::from_utf16_lossy(&name[..n])
}

/// `None`, ak to nie je okno na výber súboru. Výber priečinka a staré dialógy sa nechávajú tak.
pub fn find(dialog: HWND) -> Option<Target> {
    if class(dialog) != "#32770" || !unsafe { IsWindowVisible(dialog) }.as_bool() {
        return None;
    }
    let mut kids: Vec<HWND> = Vec::new();
    unsafe extern "system" fn add(h: HWND, into: LPARAM) -> BOOL {
        unsafe { (*(into.0 as *mut Vec<HWND>)).push(h) };
        true.into()
    }
    unsafe { _ = EnumChildWindows(Some(dialog), Some(add), LPARAM(&raw mut kids as isize)) };
    if !kids.iter().any(|&h| class(h) == "DUIViewWndClassName") {
        return None;
    }
    let id = |h| unsafe { GetDlgCtrlID(h) };
    let parent = |h| unsafe { GetParent(h) }.unwrap_or_default();
    // 1001 v „Uložiť ako“, 1148 v „Otvoriť“.
    let edit = kids.iter().copied().find(|&h| {
        class(h) == "Edit" && (id(h) == 1148 || id(h) == 1001 && class(parent(h)) == "ComboBox")
    })?;
    let ok = kids.iter().copied().find(|&h| id(h) == IDOK.0 && parent(h) == dialog)?;
    Some(Target { dialog, edit, ok, save: id(edit) == 1001 })
}

impl Target {
    pub fn alive(&self) -> bool {
        unsafe { IsWindow(Some(self.dialog)) }.as_bool()
    }

    /// Čo je práve v poli s názvom, v „Uložiť ako“ je to navrhnutý názov.
    pub fn name(&self) -> String {
        let mut buf = [0u16; 1024];
        let n = send(self.edit, WM_GETTEXT, buf.len(), buf.as_mut_ptr() as isize).unwrap_or(0);
        String::from_utf16_lossy(&buf[..n.min(buf.len())])
    }

    pub fn show(&self) {
        ghost(self.dialog, false);
    }

    /// Zruší dialóg, akoby ho človek zavrel.
    pub fn cancel(&self) {
        unsafe { _ = PostMessageW(Some(self.dialog), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    }

    /// Vloží text a potvrdí. `false`, keď to Windows nepustí (appka beží ako správca) alebo dialóg zmizol.
    pub fn choose(&self, text: &str, asks: bool) -> bool {
        let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
        if !self.alive() || send(self.edit, WM_SETTEXT, 0, wide.as_ptr() as isize).is_none() || self.name() != text {
            return false;
        }
        // Otázka na prepísanie sa ukáže pri dialógu, musí byť vidno. Inak by dialóg iba bliklo.
        if asks {
            self.show();
        }
        unsafe {
            // Na neaktívnom okne by stlačenie tlačidla nemuselo zabrať.
            let _ = SetForegroundWindow(self.dialog);
            PostMessageW(Some(self.ok), BM_CLICK, WPARAM(0), LPARAM(0)).is_ok()
        }
    }
}

/// Dialóg, ktorý sa práve vytvára a ešte ho nevidno. Prvky nemá, či je na výber súboru, sa ukáže až po zobrazení.
pub fn newborn(h: HWND) -> bool {
    let has = |i, bit: u32| unsafe { GetWindowLongPtrW(h, i) } & bit as isize != 0;
    class(h) == "#32770" && !has(GWL_STYLE, WS_CHILD.0 | WS_VISIBLE.0) && !has(GWL_EXSTYLE, WS_EX_LAYERED.0)
}

pub fn is_ghost(h: HWND) -> bool {
    let (mut alpha, mut how) = (255, LAYERED_WINDOW_ATTRIBUTES_FLAGS(0));
    unsafe { GetLayeredWindowAttributes(h, None, Some(&mut alpha), Some(&mut how)) }.is_ok() && alpha == 0
}

/// Úplne priehľadný dialóg: nevidno ho, ani jeho animáciu, a potvrdenie prijme. `ShowWindow` by ho neprijal.
pub fn ghost(h: HWND, on: bool) {
    unsafe {
        let style = GetWindowLongPtrW(h, GWL_EXSTYLE);
        let layered = WS_EX_LAYERED.0 as isize;
        SetWindowLongPtrW(h, GWL_EXSTYLE, if on { style | layered } else { style & !layered });
        if on {
            _ = SetLayeredWindowAttributes(h, COLORREF(0), 0, LWA_ALPHA);
        } else {
            _ = RedrawWindow(Some(h), None, None, RDW_INVALIDATE | RDW_ERASE | RDW_FRAME | RDW_ALLCHILDREN);
        }
    }
}

fn send(h: HWND, msg: u32, wp: usize, lp: isize) -> Option<usize> {
    let mut r = 0usize;
    let ok = unsafe { SendMessageTimeoutW(h, msg, WPARAM(wp), LPARAM(lp), SMTO_ABORTIFHUNG, 1000, Some(&mut r)) };
    (ok.0 != 0).then_some(r)
}

/// Do poľa s názvom: jeden súbor celou cestou, viac súborov v úvodzovkách.
pub fn text(paths: &[PathBuf]) -> String {
    match paths {
        [one] => one.display().to_string(),
        many => many.iter().map(|p: &PathBuf| format!("\"{}\"", p.display())).collect::<Vec<_>>().join(" "),
    }
}

/// Kam uložiť: priečinok panela a názov. Prázdny alebo cudzí názov (s lomkou) neprejde.
pub fn save_path(dir: &Path, name: &str) -> Option<PathBuf> {
    let name = name.trim();
    let plain = !name.is_empty() && !name.contains(['\\', '/', ':', '"', '*', '?', '<', '>', '|']);
    (plain && name != "." && name != ".." && dir.is_dir()).then(|| dir.join(name))
}

/// Ostrov: otvorí Ostro na výber pre tento dialóg.
pub fn start(dialog: HWND) -> std::io::Result<()> {
    let mut c = std::process::Command::new(std::env::current_exe()?);
    let id = dialog.0 as isize;
    // Najprv schovať, spustenie procesu trvá desiatky ms a dialóg by zatiaľ blikol.
    ghost(dialog, true);
    let mut child = c.args(["--vyber", &id.to_string()]).spawn().inspect_err(|_| ghost(dialog, false))?;
    unsafe { _ = AllowSetForegroundWindow(child.id()) };
    // Po skončení výberu (aj páde) dialóg, ktorý ostal, nesmie byť schovaný.
    std::thread::spawn(move || {
        let _ = child.wait();
        // Potvrdený dialóg sa ešte zatvára.
        std::thread::sleep(std::time::Duration::from_millis(600));
        ghost(HWND(id as *mut _), false);
    });
    Ok(())
}

/// Okno správcu na výber má vlastnú triedu, aby mu ostrov neposielal priečinky na otvorenie.
pub const CLASS: PCWSTR = w!("OstroVyber");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_goes_into_the_name_box() {
        let d = std::env::temp_dir();
        assert_eq!(save_path(&d, " a.txt "), Some(d.join("a.txt")));
        for bad in ["", "..", "a\\b", "c:x", "a*"] {
            assert_eq!(save_path(&d, bad), None, "{bad}");
        }
        assert_eq!(save_path(Path::new("Z:\\nič\\tu"), "a"), None);
        assert_eq!(text(&[PathBuf::from("C:\\a b")]), "C:\\a b");
        assert_eq!(text(&[PathBuf::from("C:\\a"), "C:\\b".into()]), "\"C:\\a\" \"C:\\b\"");
    }
}
