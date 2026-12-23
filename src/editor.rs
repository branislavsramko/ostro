//! Úprava textového súboru priamo v náhľade: natívny RichEdit (výber, schránka, Späť) vo vlastnom okne nad správcom
//! a uloženie v tom istom kódovaní. Do okna správcu sa vložiť nedá, kreslí sa cez DirectComposition a prekryl by ho.
use crate::find::decode;
use crate::jobs::{long, why};
use crate::lang::tr;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::{CP_ACP, WideCharToMultiByte};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::Storage::FileSystem::{REPLACE_FILE_FLAGS, ReplaceFileW};
use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::Win32::UI::Controls::RichEdit::*;
use windows::Win32::UI::Controls::SetWindowTheme;
use windows::Win32::UI::Input::KeyboardAndMouse::{SetActiveWindow, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, Result, w};

const EM_GETMODIFY: u32 = 0x00B8;
const EM_SETMODIFY: u32 = 0x00B9;
const EM_LINESCROLL: u32 = 0x00B6;
const EM_GETFIRSTVISIBLELINE: u32 = 0x00CE;
const EM_EMPTYUNDOBUFFER: u32 = 0x00CD;
const EM_SETSEL: u32 = 0x00B1;
const EM_SETTABSTOPS: u32 = 0x00CB;
const EM_CHARFROMPOS: u32 = 0x00D7;

/// Ako je súbor zapísaný, aby sa uložil rovnako.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Format {
    code: Code,
    crlf: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Code {
    Utf8,
    Utf8Bom,
    Le,
    Be,
    Ansi,
}

/// Text s riadkami ukončenými `\n`. `None`, keď by sa uložením bez zmeny nezapísali tie isté bajty.
pub fn read(b: &[u8]) -> Option<(String, Format)> {
    let head = [b.first(), b.get(1)].map(|x| x.copied().unwrap_or(0));
    let code = match head {
        [0xff, 0xfe] => Code::Le,
        [0xfe, 0xff] => Code::Be,
        _ if b.starts_with(&[0xef, 0xbb, 0xbf]) => Code::Utf8Bom,
        _ if std::str::from_utf8(b).is_ok() => Code::Utf8,
        _ => Code::Ansi,
    };
    let raw = decode(b, head, true);
    let raw = std::str::from_utf8(&raw).ok()?;
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let format = Format { code, crlf: raw.contains("\r\n") };
    let text = raw.replace("\r\n", "\n");
    (!text.contains(['\0', '\r']) && write(&text, format) == b).then_some((text, format))
}

pub fn write(text: &str, f: Format) -> Vec<u8> {
    let text = if f.crlf { text.replace('\n', "\r\n") } else { text.into() };
    let wide = |bom: [u8; 2], to: fn(u16) -> [u8; 2]| bom.into_iter().chain(text.encode_utf16().flat_map(to)).collect();
    match f.code {
        Code::Utf8 => text.into_bytes(),
        Code::Utf8Bom => [&[0xef, 0xbb, 0xbf], text.as_bytes()].concat(),
        Code::Le => wide([0xff, 0xfe], u16::to_le_bytes),
        Code::Be => wide([0xfe, 0xff], u16::to_be_bytes),
        Code::Ansi => {
            let u: Vec<u16> = text.encode_utf16().collect();
            // Znak, ktorý v kódovaní nie je, sa zmení na `?`. To zachytí kontrola po zakódovaní v `save`.
            let n = unsafe { WideCharToMultiByte(CP_ACP, 0, &u, None, None, None) };
            let mut out = vec![0; n.max(0) as usize];
            unsafe { WideCharToMultiByte(CP_ACP, 0, &u, Some(&mut out), None, None) };
            out
        }
    }
}

/// Nový obsah najprv vedľa a potom naraz na miesto starého, pri páde nezostane polovica súboru.
fn replace(path: &Path, data: &[u8]) -> std::result::Result<(), String> {
    let path = std::fs::canonicalize(long(path)).map_err(|e| why(&e))?;
    let mut tmp = path.clone().into_os_string();
    tmp.push(".ostro~");
    let tmp = PathBuf::from(tmp);
    let mut f = std::fs::File::create_new(&tmp).map_err(|e| why(&e))?;
    let done = std::io::Write::write_all(&mut f, data).and_then(|_| f.sync_all()).map_err(|e| why(&e));
    drop(f);
    let done = done.and_then(|_| {
        let (to, from) = (HSTRING::from(path.as_path()), HSTRING::from(tmp.as_path()));
        // Ponechá práva a vlastnosti pôvodného súboru.
        unsafe { ReplaceFileW(&to, &from, PCWSTR::null(), REPLACE_FILE_FLAGS(0), None, None) }.map_err(|e| e.message())
    });
    if done.is_err() {
        _ = std::fs::remove_file(&tmp);
    }
    done
}

pub struct Editor {
    pub hwnd: HWND,
    path: PathBuf,
    format: Format,
    /// Čo je v súbore, keď ho odvtedy nikto iný nezmenil.
    disk: Vec<u8>,
    /// Čo sa o súbore hovorí v hlavičke náhľadu.
    pub say: &'static str,
    /// Na neuložené zmeny sa už upozornilo, ďalší pokus ich zahodí.
    pub warned: bool,
    /// Na zmenu súboru zvonka sa už upozornilo, ďalšie uloženie ho prepíše.
    force: bool,
}

impl Drop for Editor {
    fn drop(&mut self) {
        unsafe { _ = DestroyWindow(self.hwnd) };
    }
}

fn send(h: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    unsafe { SendMessageW(h, msg, Some(WPARAM(wp)), Some(LPARAM(lp))).0 }
}

fn rgb(c: D2D1_COLOR_F) -> COLORREF {
    let b = |x: f32| (x * 255.0).round() as u32;
    COLORREF(b(c.r) | b(c.g) << 8 | b(c.b) << 16)
}

/// Text z ovládacieho prvku s riadkami ukončenými `\n`.
fn text_of(h: HWND) -> String {
    let ask = GETTEXTLENGTHEX { flags: GTL_USECRLF | GTL_NUMCHARS | GTL_PRECISE, codepage: 1200 };
    let n = send(h, EM_GETTEXTLENGTHEX, &raw const ask as usize, 0).max(0) as usize;
    let mut u = vec![0u16; n + 1];
    let get = GETTEXTEX { cb: (u.len() * 2) as u32, flags: GT_USECRLF, codepage: 1200, ..Default::default() };
    let n = send(h, EM_GETTEXTEX, &raw const get as usize, u.as_mut_ptr() as isize).max(0) as usize;
    String::from_utf16_lossy(&u[..n.min(u.len())]).replace("\r\n", "\n")
}

impl Editor {
    /// Skryté okno s obsahom súboru. Chyba je veta pre človeka.
    pub fn open(owner: HWND, path: &Path, limit: u64) -> std::result::Result<Self, String> {
        let no = || tr("Tento súbor sa tu nedá upraviť bez poškodenia, F4 ho otvorí v editore").to_string();
        let size = std::fs::metadata(long(path)).map_err(|e| why(&e))?.len();
        if size > limit {
            return Err(no());
        }
        let disk = std::fs::read(long(path)).map_err(|e| why(&e))?;
        let (text, format) = read(&disk).ok_or_else(no)?;
        let hwnd = window(owner).map_err(|e| e.message())?;
        let e = Self { hwnd, path: path.into(), format, disk, say: "", warned: false, force: false };
        send(hwnd, EM_SETTEXTMODE, TM_PLAINTEXT.0 as usize, 0);
        send(hwnd, EM_EXLIMITTEXT, 0, 16 << 20);
        let how = SETTEXTEX { flags: ST_DEFAULT, codepage: 1200 };
        let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
        send(hwnd, EM_SETTEXTEX, &raw const how as usize, wide.as_ptr() as isize);
        // Ovládací prvok nesmie nič potichu zmeniť.
        if text_of(hwnd) != text {
            return Err(no());
        }
        send(hwnd, EM_EMPTYUNDOBUFFER, 0, 0);
        send(hwnd, EM_SETMODIFY, 0, 0);
        Ok(e)
    }

    pub fn wear(&self, bg: D2D1_COLOR_F, ink: D2D1_COLOR_F, points: f32) {
        send(self.hwnd, EM_SETBKGNDCOLOR, 0, rgb(bg).0 as isize);
        let mut f = CHARFORMAT2W::default();
        f.Base.cbSize = size_of::<CHARFORMAT2W>() as u32;
        f.Base.dwMask = CFM_FACE | CFM_SIZE | CFM_COLOR;
        f.Base.dwEffects = CFE_EFFECTS(0);
        f.Base.yHeight = (points * 20.0).round() as i32;
        f.Base.crTextColor = rgb(ink);
        for (to, c) in f.Base.szFaceName.iter_mut().zip("Cascadia Mono".encode_utf16()) {
            *to = c;
        }
        let modified = self.modified();
        send(self.hwnd, EM_SETCHARFORMAT, SCF_ALL as usize, &raw const f as isize);
        // Tabulátor po štyroch znakoch ako v náhľade, jednotka je štvrtina znaku.
        let tab = 16u32;
        send(self.hwnd, EM_SETTABSTOPS, 1, &raw const tab as isize);
        send(self.hwnd, EM_EMPTYUNDOBUFFER, 0, 0);
        send(self.hwnd, EM_SETMODIFY, modified as usize, 0);
        let dark = 0.3 * bg.r + 0.59 * bg.g + 0.11 * bg.b < 0.5;
        unsafe { _ = SetWindowTheme(self.hwnd, if dark { w!("DarkMode_Explorer") } else { w!("Explorer") }, None) };
    }

    /// Položí okno na miesto v okne správcu (v jeho súradniciach) a ukáže ho, alebo ho skryje.
    pub fn place(&self, owner: HWND, at: Option<(i32, i32, i32, i32)>) {
        unsafe {
            let Some((x, y, w, h)) = at else {
                _ = ShowWindow(self.hwnd, SW_HIDE);
                return;
            };
            let mut p = POINT { x, y };
            _ = ClientToScreen(owner, &mut p);
            _ = SetWindowPos(self.hwnd, None, p.x, p.y, w, h, SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
    }

    /// Ukáže od riadka `top` a kurzor dá na bod okna `at`, ak sa kliklo.
    pub fn enter(&self, top: usize, at: Option<(i32, i32)>) {
        unsafe {
            _ = SetActiveWindow(self.hwnd);
            _ = SetFocus(Some(self.hwnd));
        }
        // Riadok súboru môže byť zalomený na viac riadkov okna, preto cez polohu znaka.
        let start: usize = text_of(self.hwnd).split('\n').take(top).map(|l| l.encode_utf16().count() + 1).sum();
        let line = send(self.hwnd, EM_EXLINEFROMCHAR, 0, start as isize);
        send(self.hwnd, EM_LINESCROLL, 0, line - send(self.hwnd, EM_GETFIRSTVISIBLELINE, 0, 0));
        let caret = at.map_or(start as isize, |(x, y)| {
            let p = POINTL { x, y };
            send(self.hwnd, EM_CHARFROMPOS, 0, &raw const p as isize)
        });
        send(self.hwnd, EM_SETSEL, caret as usize, caret);
    }

    pub fn modified(&self) -> bool {
        send(self.hwnd, EM_GETMODIFY, 0, 0) != 0
    }

    pub fn save(&mut self) {
        match self.try_save() {
            Ok(()) => self.say = tr("Uložené · Esc späť"),
            Err(why) => {
                eprintln!("uloženie: {why}");
                self.say = if self.force {
                    tr("Súbor sa medzitým zmenil, ďalším Ctrl+S sa prepíše")
                } else {
                    tr("Nepodarilo sa uložiť")
                };
            }
        }
    }

    fn try_save(&mut self) -> std::result::Result<(), String> {
        let text = text_of(self.hwnd);
        let data = write(&text, self.format);
        // Staré kódovanie nové znaky nemusí poznať, vtedy sa súbor zapíše ako UTF-8.
        let (data, format) = match read(&data) {
            Some((back, _)) if back == text => (data, self.format),
            _ => {
                let format = Format { code: Code::Utf8, ..self.format };
                (write(&text, format), format)
            }
        };
        let now = std::fs::read(long(&self.path)).map_err(|e| why(&e))?;
        if now != self.disk && !std::mem::replace(&mut self.force, true) {
            return Err("zmenené zvonka".into());
        }
        replace(&self.path, &data)?;
        (self.disk, self.format, self.force, self.warned) = (data, format, false, false);
        send(self.hwnd, EM_SETMODIFY, 0, 0);
        Ok(())
    }
}

fn window(owner: HWND) -> Result<HWND> {
    unsafe {
        LoadLibraryExW(w!("msftedit.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)?;
        let style = WS_POPUP | WS_VSCROLL | WINDOW_STYLE((ES_MULTILINE | ES_NOHIDESEL | ES_WANTRETURN) as u32);
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("RICHEDIT50W"),
            None,
            style,
            0,
            0,
            10,
            10,
            Some(owner),
            None,
            None,
            None,
        )
    }
}

/// Ponuka pod pravým tlačidlom, RichEdit vlastnú nemá. Volá sa, keď správca nie je požičaný.
pub fn menu(h: HWND, at: POINT) {
    unsafe {
        let Ok(m) = CreatePopupMenu() else { return };
        let items =
            [(WM_UNDO, tr("Vrátiť")), (WM_CUT, tr("Vystrihnúť")), (WM_COPY, tr("Kopírovať")), (WM_PASTE, tr("Vložiť"))];
        for (id, name) in items {
            _ = AppendMenuW(m, MF_STRING, id as usize, &HSTRING::from(name));
        }
        _ = AppendMenuW(m, MF_STRING, EM_SETSEL as usize, &HSTRING::from(tr("Označiť všetko")));
        let pick = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, at.x, at.y, None, h, None).0 as u32;
        _ = DestroyMenu(m);
        match pick {
            0 => {}
            EM_SETSEL => _ = send(h, EM_SETSEL, 0, -1),
            id => _ = send(h, id, 0, 0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saving_without_a_change_keeps_every_byte() {
        for b in [
            &b"a\r\nb\r\n"[..],
            b"a\nb",
            b"\xef\xbb\xbfahoj \xc4\x8d\r\n",
            b"\xff\xfea\0\r\0\n\0",
            b"\xfe\xff\0a\0\n",
            b"\t x\n\n",
            b"",
        ] {
            let (text, f) = read(b).unwrap();
            assert!(!text.contains('\r'));
            assert_eq!(write(&text, f), b);
        }
        // Zmiešané konce riadkov, starý Mac a binárny súbor by sa uložením zmenili.
        for b in [&b"a\r\nb\n"[..], b"a\rb", b"a\0b"] {
            assert!(read(b).is_none(), "{b:?}");
        }
    }

    #[test]
    fn a_file_is_replaced_whole() {
        let p = std::env::temp_dir().join(format!("ostro-editor-{}.txt", std::process::id()));
        std::fs::write(&p, "old").unwrap();
        replace(&p, b"new").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"new");
        std::fs::remove_file(&p).unwrap();
    }
}
