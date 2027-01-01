//! História schránky. Číta sa na vlastnom vlákne, lebo appka, ktorá kopírovala, môže odpovedať pomaly.
use crate::lang::{tf, tr};
use crate::picture;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::{DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE};
use windows::Win32::UI::Shell::{DROPFILES, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, w};

const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
pub const CF_HDROP: u32 = 15;
const MSG_WRITE: u32 = WM_APP + 1;

/// Dlhší text ani väčší obrázok sa neukladá, skrátený by sa vložil poškodený.
const MAX_TEXT: usize = 2 << 20;
const MAX_IMAGE: usize = 200 << 20;
const KEEP: usize = 50;
const KEEP_IMAGES: usize = 20;
const KEEP_TEXT: usize = 4 << 20;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Text,
    Link,
    Image,
    Files,
}

#[derive(Clone)]
pub enum Data {
    Text(Arc<str>),
    Image(PathBuf),
    Files(Vec<PathBuf>),
}

#[derive(Clone)]
pub struct Clip {
    /// Čas vzniku v milisekundách, zároveň názov súboru.
    pub id: u64,
    /// Kedy sa položka naposledy skopírovala.
    pub at: u64,
    key: u64,
    pub kind: Kind,
    pub data: Data,
    pub preview: String,
    pub note: String,
    pub pinned: bool,
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

pub fn count(n: usize) -> String {
    match n {
        1 => tr("1 súbor").into(),
        2..=4 => tf("{} súbory", &[&n]),
        _ => tf("{} súborov", &[&n]),
    }
}

pub fn name(p: &Path) -> String {
    p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned()
}

fn is_link(s: &str) -> bool {
    let s = s.trim();
    let rest = s.strip_prefix("https://").or(s.strip_prefix("http://"));
    rest.is_some_and(|r| !r.is_empty() && !r.contains(char::is_whitespace))
}

impl Clip {
    /// Text, v ktorom sa hľadá, malými písmenami. Obrázok nemá čo hľadať okrem popisu.
    pub fn hay(&self) -> String {
        match &self.data {
            Data::Text(s) => s.to_lowercase(),
            Data::Files(f) => f.iter().map(|p| name(p)).collect::<Vec<_>>().join("\n").to_lowercase(),
            Data::Image(_) => self.preview.to_lowercase(),
        }
    }

    fn new(id: u64, key: u64, kind: Kind, data: Data, preview: String, note: String) -> Self {
        Self { id, at: id, key, kind, data, preview, note, pinned: false }
    }

    fn text(id: u64, s: &str) -> Self {
        let kind = if is_link(s) { Kind::Link } else { Kind::Text };
        let note = if kind == Kind::Link {
            s.trim().split('/').nth(2).unwrap_or_default().into()
        } else {
            let n = s.chars().count();
            format!(
                "{n} {}",
                if n == 1 {
                    "znak"
                } else if n < 5 {
                    "znaky"
                } else {
                    "znakov"
                }
            )
        };
        let preview = s.trim().chars().take(260).collect();
        Self::new(id, hash(&s), kind, Data::Text(s.into()), preview, note)
    }

    fn files(id: u64, f: Vec<PathBuf>) -> Self {
        let names: Vec<_> = f.iter().take(4).map(|p| name(p)).collect();
        let folder = f[0].parent().map(name).unwrap_or_default();
        Self::new(id, hash(&f), Kind::Files, Data::Files(f), names.join(", "), folder)
    }

    fn image(id: u64, key: u64, path: PathBuf, (w, h): (u32, u32)) -> Self {
        Self::new(id, key, Kind::Image, Data::Image(path), String::new(), format!("{w} × {h}"))
    }
}

fn hash(v: &impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

/// Uložené položky, najnovšia prvá. Na disku sú iba pripnuté a obrázky aktuálneho behu.
pub struct Clips {
    dir: PathBuf,
    pub items: Vec<Clip>,
}

impl Clips {
    pub fn load(dir: PathBuf) -> Self {
        let mut items = Vec::new();
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let (path, file) = (e.path(), e.file_name().to_string_lossy().into_owned());
            let Some((id, ext)) = file.split_once('.') else { continue };
            let Ok(id) = id.parse::<u64>() else { continue };
            let clip = match ext {
                "tmp.png" => {
                    // Nepripnutý obrázok z minulého behu.
                    let _ = std::fs::remove_file(path);
                    None
                }
                "txt" => std::fs::read_to_string(path).ok().map(|s| Clip::text(id, &s)),
                "list" => std::fs::read_to_string(path)
                    .ok()
                    .map(|s| s.lines().map(PathBuf::from).collect::<Vec<_>>())
                    .filter(|f| !f.is_empty())
                    .map(|f| Clip::files(id, f)),
                "png" => png_size(&path).map(|s| Clip::image(id, id, path, s)),
                _ => None,
            };
            items.extend(clip.map(|c| Clip { pinned: true, ..c }));
        }
        items.sort_by_key(|c| std::cmp::Reverse(c.id));
        Self { dir, items }
    }

    pub fn add(&mut self, new: Clip) {
        if let Some(i) = self.items.iter().position(|c| c.key == new.key && c.kind == new.kind) {
            let mut old = self.items.remove(i);
            old.at = new.at;
            if let Data::Image(p) = &new.data {
                let _ = std::fs::remove_file(p);
            }
            self.items.insert(0, old);
        } else {
            self.items.insert(0, new);
        }
        let (mut n, mut images, mut text) = (0, 0, 0);
        self.retain(|c| {
            if c.pinned {
                return true;
            }
            n += 1;
            match &c.data {
                Data::Text(s) => text += s.len(),
                Data::Image(_) => images += 1,
                Data::Files(_) => {}
            }
            n <= KEEP && images <= KEEP_IMAGES && text <= KEEP_TEXT
        });
    }

    fn retain(&mut self, mut keep: impl FnMut(&Clip) -> bool) {
        let dir = &self.dir;
        self.items.retain(|c| {
            let keep = keep(c);
            if !keep {
                match &c.data {
                    Data::Image(p) => _ = std::fs::remove_file(p),
                    _ if c.pinned => _ = std::fs::remove_file(file(dir, c)),
                    _ => {}
                }
            }
            keep
        });
    }

    pub fn remove(&mut self, id: u64) {
        self.retain(|c| c.id != id);
    }

    /// Pripnuté ostávajú.
    pub fn clear(&mut self) {
        self.retain(|c| c.pinned);
    }

    pub fn toggle_pin(&mut self, id: u64) -> io::Result<()> {
        let Some(c) = self.items.iter_mut().find(|c| c.id == id) else { return Ok(()) };
        std::fs::create_dir_all(&self.dir)?;
        let at = file(&self.dir, c);
        match &mut c.data {
            Data::Image(p) => {
                let to = if c.pinned { at.with_extension("tmp.png") } else { at };
                std::fs::rename(&p, &to)?;
                *p = to;
            }
            _ if c.pinned => std::fs::remove_file(at)?,
            Data::Text(s) => std::fs::write(at, s.as_bytes())?,
            Data::Files(f) => std::fs::write(at, f.iter().map(|p| p.to_string_lossy() + "\n").collect::<String>())?,
        }
        c.pinned = !c.pinned;
        Ok(())
    }
}

fn file(dir: &Path, c: &Clip) -> PathBuf {
    dir.join(match c.data {
        Data::Text(_) => format!("{}.txt", c.id),
        Data::Image(_) => format!("{}.png", c.id),
        Data::Files(_) => format!("{}.list", c.id),
    })
}

fn png_size(path: &Path) -> Option<(u32, u32)> {
    picture::size(&picture::from_file(&picture::factory().ok()?, path).ok()?, picture::MAX_SIDE).ok()
}

/// Spojenie s vláknom schránky.
pub struct Clipboard {
    hwnd: isize,
    inbox: Arc<Mutex<Vec<Clip>>>,
}

impl Clipboard {
    /// Bez `listen` sa nič nezaznamenáva, len sa dá kopírovať z pripnutých.
    pub fn start(dir: PathBuf, listen: bool, notify: HWND, message: u32) -> Option<Self> {
        let inbox = Arc::new(Mutex::new(Vec::new()));
        let (out, to) = (inbox.clone(), notify.0 as isize);
        let (tx, rx) = channel();
        std::thread::Builder::new()
            .stack_size(256 << 10)
            .spawn(move || unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                let style = Default::default();
                let made = CreateWindowExW(
                    style,
                    w!("STATIC"),
                    None,
                    WS_POPUP,
                    0,
                    0,
                    0,
                    0,
                    Some(HWND_MESSAGE),
                    None,
                    None,
                    None,
                );
                let _ = tx.send(made.as_ref().map(|h| h.0 as isize).ok());
                let Ok(hwnd) = made else { return };
                if listen && let Err(e) = AddClipboardFormatListener(hwnd) {
                    eprintln!("schránka: {e:?}");
                }
                let mut m = MSG::default();
                while GetMessageW(&mut m, None, 0, 0).as_bool() {
                    match m.message {
                        WM_CLIPBOARDUPDATE => {
                            // Niektoré appky zapíšu schránku viackrát po sebe, stačí posledný stav.
                            std::thread::sleep(Duration::from_millis(40));
                            while PeekMessageW(&mut m, None, WM_CLIPBOARDUPDATE, WM_CLIPBOARDUPDATE, PM_REMOVE)
                                .as_bool()
                            {}
                            if let Some(c) = read(hwnd, &dir) {
                                out.lock().unwrap().push(c);
                                let _ = PostMessageW(Some(HWND(to as _)), message, WPARAM(0), LPARAM(0));
                            }
                        }
                        MSG_WRITE => {
                            let data = Box::from_raw(m.wParam.0 as *mut Data);
                            if let Err(e) = write(hwnd, &data) {
                                eprintln!("zápis do schránky: {e:?}");
                            }
                        }
                        _ => _ = DispatchMessageW(&m),
                    }
                }
                let _ = DestroyWindow(hwnd);
            })
            .ok()?;
        Some(Self { hwnd: rx.recv().ok()??, inbox })
    }

    pub fn take(&self) -> Vec<Clip> {
        std::mem::take(&mut self.inbox.lock().unwrap())
    }

    pub fn copy(&self, d: &Data) {
        unsafe {
            let b = Box::into_raw(Box::new(d.clone()));
            if PostMessageW(Some(HWND(self.hwnd as _)), MSG_WRITE, WPARAM(b as usize), LPARAM(0)).is_err() {
                drop(Box::from_raw(b));
            }
        }
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe { _ = PostMessageW(Some(HWND(self.hwnd as _)), WM_QUIT, WPARAM(0), LPARAM(0)) };
    }
}

/// Otvorená schránka. Naraz ju môže mať iba jedna appka, preto sa skúša viackrát.
struct Opened;

impl Opened {
    fn new(hwnd: HWND) -> Result<Self> {
        for _ in 0..15 {
            if unsafe { OpenClipboard(Some(hwnd)) }.is_ok() {
                return Ok(Self);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Err(windows::core::Error::from_thread())
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        unsafe { _ = CloseClipboard() };
    }
}

fn format(name: PCWSTR) -> u32 {
    unsafe { RegisterClipboardFormatW(name) }
}

fn has(f: u32) -> bool {
    unsafe { IsClipboardFormatAvailable(f).is_ok() }
}

fn bytes(f: u32, max: usize) -> Option<Vec<u8>> {
    unsafe {
        let h = HGLOBAL(GetClipboardData(f).ok()?.0);
        let n = GlobalSize(h);
        if n == 0 || n > max {
            return None;
        }
        let p = GlobalLock(h);
        if p.is_null() {
            return None;
        }
        let v = std::slice::from_raw_parts(p.cast::<u8>(), n).to_vec();
        let _ = GlobalUnlock(h);
        Some(v)
    }
}

/// Správcovia hesiel takto označia obsah, ktorý sa nemá ukladať do histórie.
fn is_private() -> bool {
    has(format(w!("ExcludeClipboardContentFromMonitorProcessing")))
        || has(format(w!("Clipboard Viewer Ignore")))
        || bytes(format(w!("CanIncludeInClipboardHistory")), 64).is_some_and(|b| b.iter().take(4).all(|x| *x == 0))
}

/// Text z otvorenej schránky.
fn text() -> Option<String> {
    let b = bytes(CF_UNICODETEXT, MAX_TEXT)?;
    let u: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).take_while(|c| *c != 0).collect();
    Some(String::from_utf16_lossy(&u))
}

/// Prvý riadok textu v schránke, na vloženie do poľa.
pub fn to_paste(hwnd: HWND) -> String {
    unsafe {
        if OpenClipboard(Some(hwnd)).is_err() {
            return String::new();
        }
        let s = text().unwrap_or_default();
        let _ = CloseClipboard();
        s.trim_start().lines().next().unwrap_or_default().trim_end().into()
    }
}

pub fn paths(drop: HDROP) -> Vec<PathBuf> {
    unsafe {
        (0..DragQueryFileW(drop, u32::MAX, None))
            .map(|i| {
                let mut buf = vec![0; DragQueryFileW(drop, i, None) as usize + 1];
                let n = DragQueryFileW(drop, i, Some(&mut buf)) as usize;
                PathBuf::from(std::ffi::OsString::from_wide(&buf[..n]))
            })
            .filter(|p| !p.as_os_str().is_empty())
            .collect()
    }
}

fn read(hwnd: HWND, dir: &Path) -> Option<Clip> {
    let id = now();
    let (image, is_png) = {
        let _open = Opened::new(hwnd).ok()?;
        // Vlastný zápis späť do schránky už v histórii je.
        if unsafe { GetClipboardOwner() } == Ok(hwnd) || is_private() {
            return None;
        }
        if has(CF_HDROP) {
            let f = paths(HDROP(unsafe { GetClipboardData(CF_HDROP) }.ok()?.0));
            return (!f.is_empty()).then(|| Clip::files(id, f));
        }
        if has(CF_UNICODETEXT) {
            let s = text()?;
            if !s.trim().is_empty() {
                return Some(Clip::text(id, &s));
            }
        }
        let png = format(w!("PNG"));
        match bytes(png, MAX_IMAGE) {
            Some(b) => (b, true),
            None => (bytes(CF_DIB, MAX_IMAGE)?, false),
        }
    };
    let key = hash(&image);
    let path = dir.join(format!("{id}.tmp.png"));
    let store = || -> Result<(u32, u32)> {
        std::fs::create_dir_all(dir)?;
        let wic = picture::factory()?;
        let file = if is_png { image } else { picture::dib_to_bmp(&image).ok_or(E_INVALIDARG)? };
        picture::from_bytes(&wic, &file, |f| {
            let size = picture::size(f, picture::MAX_SIDE)?;
            if is_png {
                std::fs::write(&path, &file)?
            } else {
                picture::save_png(&wic, f, &path)?
            }
            Ok(size)
        })
    };
    match store() {
        Ok(size) => Some(Clip::image(id, key, path, size)),
        Err(e) => {
            eprintln!("obrázok zo schránky: {e:?}");
            let _ = std::fs::remove_file(path);
            None
        }
    }
}

fn put(f: u32, data: &[u8]) -> Result<()> {
    unsafe {
        let h = GlobalAlloc(GMEM_MOVEABLE, data.len())?;
        let p = GlobalLock(h);
        if p.is_null() {
            let e = windows::core::Error::from_thread();
            let _ = GlobalFree(Some(h));
            return Err(e);
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), p.cast(), data.len());
        let _ = GlobalUnlock(h);
        // Po úspechu pamäť patrí Windowsu.
        SetClipboardData(f, Some(HANDLE(h.0))).inspect_err(|_| _ = GlobalFree(Some(h)))?;
        Ok(())
    }
}

pub fn copy_text(hwnd: HWND, s: &str) -> Result<()> {
    write(hwnd, &Data::Text(s.into()))
}

pub fn copy_image(hwnd: HWND, png: &[u8], dib: &[u8]) -> Result<()> {
    store(hwnd, &[(format(w!("PNG")), png.into()), (CF_DIB, dib.into())])
}

/// Podľa tohto Prieskumník aj ostatní vedia, či sa súbory po vložení majú presunúť.
fn effect() -> u32 {
    format(w!("Preferred DropEffect"))
}

pub fn copy_files(hwnd: HWND, files: &[PathBuf], cut: bool) -> Result<()> {
    let how = if cut { DROPEFFECT_MOVE } else { DROPEFFECT_COPY | DROPEFFECT_LINK };
    store(hwnd, &[(CF_HDROP, hdrop(files)), (effect(), how.0.to_le_bytes().into())])
}

/// Súbory v schránke a či sa majú presunúť.
pub fn files(hwnd: HWND) -> Option<(Vec<PathBuf>, bool)> {
    let _open = Opened::new(hwnd).ok()?;
    let f = paths(HDROP(unsafe { GetClipboardData(CF_HDROP) }.ok()?.0));
    let how = bytes(effect(), 64).and_then(|b| Some(u32::from_le_bytes(*b.first_chunk()?)));
    Some((f, how.is_some_and(|h| h & DROPEFFECT_MOVE.0 != 0)))
}

pub fn clear(hwnd: HWND) {
    if let Ok(_open) = Opened::new(hwnd) {
        unsafe { _ = EmptyClipboard() };
    }
}

fn hdrop(f: &[PathBuf]) -> Vec<u8> {
    let head = DROPFILES { pFiles: size_of::<DROPFILES>() as u32, fWide: true.into(), ..Default::default() };
    let head = unsafe { std::slice::from_raw_parts((&raw const head).cast::<u8>(), size_of::<DROPFILES>()) };
    let names = f.iter().flat_map(|p| p.as_os_str().encode_wide().chain([0])).chain([0]);
    head.iter().copied().chain(names.flat_map(u16::to_le_bytes)).collect()
}

fn write(hwnd: HWND, d: &Data) -> Result<()> {
    let list: Vec<(u32, Vec<u8>)> = match d {
        Data::Text(s) => vec![(CF_UNICODETEXT, s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect())],
        Data::Files(f) => vec![(CF_HDROP, hdrop(f))],
        Data::Image(p) => {
            let wic = picture::factory()?;
            let dib = picture::to_dib(&wic, &picture::from_file(&wic, p)?)?;
            vec![(format(w!("PNG")), std::fs::read(p)?), (CF_DIB, dib)]
        }
    };
    store(hwnd, &list)
}

fn store(hwnd: HWND, list: &[(u32, Vec<u8>)]) -> Result<()> {
    let _open = Opened::new(hwnd)?;
    unsafe { EmptyClipboard()? };
    list.iter().try_for_each(|(f, b)| put(*f, b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::StationsAndDesktops::*;

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ostro-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn links_and_labels() {
        let k = |s| Clip::text(1, s).kind;
        assert_eq!(
            (k("https://example.com/a"), k("pozri https://a.sk"), k("https://")),
            (Kind::Link, Kind::Text, Kind::Text)
        );
        assert_eq!(Clip::text(1, " https://example.com/a?b ").note, "example.com");
        assert_eq!([1, 3, 5].map(count), ["1 súbor", "3 súbory", "5 súborov"]);
    }

    #[test]
    fn pins_survive_restart_and_the_rest_does_not() {
        let d = folder("pin");
        let mut c = Clips::load(d.clone());
        std::fs::write(d.join("3.tmp.png"), b"x").unwrap();
        c.add(Clip::text(1, "prvý\r\nriadok"));
        c.add(Clip::text(2, "druhý"));
        c.add(Clip::files(4, vec!["C:\\a\\á.txt".into(), "C:\\b".into()]));
        c.toggle_pin(1).unwrap();
        c.toggle_pin(4).unwrap();
        let back = Clips::load(d.clone());
        assert_eq!(back.items.iter().map(|c| (c.id, c.pinned)).collect::<Vec<_>>(), [(4, true), (1, true)]);
        assert!(matches!(&back.items[1].data, Data::Text(s) if &**s == "prvý\r\nriadok"));
        assert!(!d.join("3.tmp.png").exists());
        c.clear();
        assert_eq!(c.items.len(), 2);
        c.toggle_pin(1).unwrap();
        c.remove(4);
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0);
        std::fs::remove_dir(d).unwrap();
    }

    #[test]
    fn repeats_move_up_and_old_ones_fall_off() {
        let mut c = Clips { dir: folder("limit"), items: vec![] };
        for i in 0..KEEP as u64 + 5 {
            c.add(Clip::text(i, &format!("text {i}")));
        }
        assert_eq!((c.items.len(), c.items.last().unwrap().id), (KEEP, 5));
        c.add(Clip::text(999, "text 10"));
        assert_eq!((c.items.len(), c.items[0].id, c.items[0].at), (KEEP, 10, 999));
        std::fs::remove_dir(&c.dir).unwrap();
    }

    /// Beží vo vlastnej stanici okien, ktorá má vlastnú schránku. Schránky používateľa sa nedotkne.
    #[test]
    fn clipboard_roundtrip() {
        std::thread::spawn(|| unsafe {
            let ws = CreateWindowStationW(None, 0, 0x37f, None).unwrap();
            let old = GetProcessWindowStation().unwrap();
            SetProcessWindowStation(ws).unwrap();
            let desk = CreateDesktopW(w!("skuska"), None, None, Default::default(), 0x1ff, None).unwrap();
            SetThreadDesktop(desk).unwrap();
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let make = || {
                CreateWindowExW(
                    Default::default(),
                    w!("STATIC"),
                    None,
                    WS_POPUP,
                    0,
                    0,
                    0,
                    0,
                    Some(HWND_MESSAGE),
                    None,
                    None,
                    None,
                )
                .unwrap()
            };
            let (a, b, d) = (make(), make(), folder("roundtrip"));
            write(a, &Data::Text("Žltý kôň 🐎".into())).unwrap();
            assert!(read(a, &d).is_none(), "vlastný zápis sa nezaznamená");
            assert!(matches!(read(b, &d).unwrap().data, Data::Text(s) if &*s == "Žltý kôň 🐎"));

            let files = vec![PathBuf::from("C:\\á\\b.txt"), PathBuf::from("D:\\c")];
            write(a, &Data::Files(files.clone())).unwrap();
            assert!(matches!(read(b, &d).unwrap().data, Data::Files(f) if f == files));
            // Bez údaja o presune sa súbory iba kopírujú.
            assert_eq!(super::files(b), Some((files.clone(), false)));
            for cut in [true, false] {
                copy_files(a, &files, cut).unwrap();
                assert_eq!(super::files(b), Some((files.clone(), cut)));
            }
            clear(b);
            assert_eq!(super::files(a), None);

            let mut dib = Vec::new();
            for v in [40u32, 3, 2, 1 | 24 << 16, 0, 24, 0, 0, 0, 0] {
                dib.extend(v.to_le_bytes());
            }
            dib.extend([9; 24]);
            {
                let _o = Opened::new(a).unwrap();
                EmptyClipboard().unwrap();
                put(CF_DIB, &dib).unwrap();
            }
            let c = read(b, &d).unwrap();
            assert_eq!(c.note, "3 × 2");
            write(a, &c.data).unwrap();
            assert_eq!(read(b, &d).unwrap().note, "3 × 2");

            {
                let _o = Opened::new(a).unwrap();
                put(format(w!("ExcludeClipboardContentFromMonitorProcessing")), &[0]).unwrap();
            }
            assert!(read(b, &d).is_none(), "heslo zo správcu hesiel sa nezaznamená");
            std::fs::remove_dir_all(d).unwrap();
            SetProcessWindowStation(old).unwrap();
        })
        .join()
        .unwrap();
    }
}
