//! Polica na súbory: zoznam odkazov, náhľady a ťahanie myšou cez OLE.
use crate::apps::Helper;
use crate::clips::{CF_HDROP, now, paths};
use crate::gfx::Painter;
use crate::{apps, picture, settings, web, with};
use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::Win32::System::Com::*;
use windows::Win32::System::Ole::*;
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::core::{GUID, HSTRING, Interface, Ref, Result, implement};

// --- Polica ---

/// Súbory ostávajú tam, kde sú, polica si pamätá iba cesty.
pub struct Shelf {
    pub items: Vec<PathBuf>,
}

fn list() -> PathBuf {
    settings::dir().join("polica.txt")
}

/// Priečinok na kópie súborov, ktoré by inak zmizli.
fn store() -> PathBuf {
    settings::dir().join("polica")
}

impl Shelf {
    pub fn load() -> Self {
        let text = std::fs::read_to_string(list()).unwrap_or_default();
        Self { items: text.lines().filter(|l| !l.is_empty()).map(PathBuf::from).collect() }
    }

    fn save(&self) -> io::Result<()> {
        std::fs::create_dir_all(settings::dir())?;
        let tmp = list().with_extension("tmp");
        std::fs::write(&tmp, self.items.iter().map(|p| p.to_string_lossy() + "\n").collect::<String>())?;
        std::fs::rename(tmp, list())
    }

    pub fn add(&mut self, new: Vec<PathBuf>) -> io::Result<()> {
        for p in new.into_iter().rev() {
            let p = keep(p);
            self.items.retain(|x| *x != p);
            self.items.insert(0, p);
        }
        self.save()
    }

    pub fn remove(&mut self, i: usize) -> io::Result<()> {
        if i < self.items.len() {
            forget(&self.items.remove(i));
        }
        self.save()
    }

    pub fn clear(&mut self) -> io::Result<()> {
        self.items.drain(..).for_each(|p| forget(&p));
        self.save()
    }
}

/// Archivátory pri ťahaní rozbalia súbor do Temp a hneď po pustení ho zmažú, preto sa odtiaľ kopíruje.
// shortcut: celé priečinky z Temp sa nekopírujú, doplniť, ak ich niekto bude ťahať z archívu.
fn keep(p: PathBuf) -> PathBuf {
    if !p.is_file() || !is_temp(&p) {
        return p;
    }
    let to = store().join(now().to_string());
    let copy = || -> io::Result<PathBuf> {
        std::fs::create_dir_all(&to)?;
        let to = to.join(p.file_name().unwrap_or_default());
        std::fs::copy(&p, &to)?;
        Ok(to)
    };
    copy().unwrap_or_else(|e| {
        eprintln!("kópia na policu: {e}");
        p.clone()
    })
}

pub fn is_temp(p: &Path) -> bool {
    let real = |p: &Path| p.canonicalize().unwrap_or(p.into());
    real(p).starts_with(real(&std::env::temp_dir()))
}

/// Maže iba vlastnú kópiu. Súborov používateľa sa polica nikdy nedotkne.
fn forget(p: &Path) {
    if let Some(dir) = p.parent()
        && dir.parent() == Some(&store())
    {
        let _ = std::fs::remove_file(p);
        let _ = std::fs::remove_dir(dir);
    }
}

// --- Náhľady ---

/// Rozmer náhľadu v pixeloch.
pub const THUMB: (u32, u32) = (240, 188);
/// Naraz je vidno najviac 15 náhľadov, jeden má 180 kB.
const MAX_THUMBS: usize = 40;
/// Pred cestou k exe: chceme jeho ikonu, nie náhľad súboru. Ako cesta vo Windows existovať nemôže.
pub const ICON_OF: &str = "ikona:";

#[derive(Clone)]
pub enum Seen {
    Loading,
    Missing,
    Folder,
    Plain,
    Picture(ID2D1Bitmap1),
}

enum Found {
    Missing,
    Folder,
    Plain,
    Picture((u32, u32), Vec<u8>),
}

/// Disk sa číta na vlákne na pozadí, odpojený sieťový disk by inak zastavil celý ostrov.
/// Vlákno existuje iba kým je čo ukazovať, s ním skončí aj pomocný proces s ikonami.
pub struct Thumbs {
    tx: RefCell<Option<Sender<PathBuf>>>,
    notify: (HWND, u32),
    found: Arc<Mutex<Vec<(PathBuf, Found)>>>,
    seen: RefCell<HashMap<PathBuf, Seen>>,
}

impl Thumbs {
    pub fn start(notify: HWND, message: u32) -> Self {
        Self { tx: Default::default(), notify: (notify, message), found: Default::default(), seen: Default::default() }
    }

    fn worker(&self) -> Sender<PathBuf> {
        let (tx, rx) = channel::<PathBuf>();
        let (out, to, message) = (self.found.clone(), self.notify.0.0 as isize, self.notify.1);
        std::thread::Builder::new()
            .stack_size(256 << 10)
            .spawn(move || {
                unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
                let mut helper = None;
                for p in rx {
                    let f = match p.to_str().and_then(|s| s.strip_prefix(ICON_OF)) {
                        Some(exe) => app_icon(&mut helper, Path::new(exe)),
                        None if apps::is_app(&p) => app_icon(&mut helper, &p),
                        None => look(&p),
                    };
                    out.lock().unwrap().push((p, f));
                    unsafe { _ = PostMessageW(Some(HWND(to as _)), message, WPARAM(0), LPARAM(0)) };
                }
                unsafe { CoUninitialize() };
            })
            .expect("vlákno náhľadov");
        tx
    }

    pub fn get(&self, p: &Path) -> Seen {
        if let Some(s) = self.seen.borrow().get(p) {
            return s.clone();
        }
        let mut seen = self.seen.borrow_mut();
        if seen.len() >= MAX_THUMBS {
            // Náhľady vyradených obrázkov by sa pri otvorenej karte hromadili.
            seen.clear();
        }
        seen.insert(p.into(), Seen::Loading);
        let _ = self.tx.borrow_mut().get_or_insert_with(|| self.worker()).send(p.into());
        Seen::Loading
    }

    pub fn collect(&self, p: &Painter) {
        for (path, f) in self.found.lock().unwrap().drain(..) {
            let s = match f {
                Found::Missing => Seen::Missing,
                Found::Folder => Seen::Folder,
                Found::Plain => Seen::Plain,
                Found::Picture((w, h), px) => p.bitmap(w, h, &px).map_or(Seen::Plain, Seen::Picture),
            };
            self.seen.borrow_mut().insert(path, s);
        }
    }

    pub fn clear(&self) {
        self.seen.borrow_mut().clear();
        self.tx.take();
    }
}

pub fn ext(p: &Path) -> String {
    p.extension().unwrap_or_default().to_string_lossy().to_uppercase()
}

fn app_icon(helper: &mut Option<Helper>, p: &Path) -> Found {
    if helper.is_none() {
        *helper = Helper::start().ok();
    }
    let px = helper.as_mut().and_then(|h| h.icon(p));
    px.map_or(Found::Plain, |px| Found::Picture((apps::ICON, apps::ICON), px))
}

fn look(p: &Path) -> Found {
    match std::fs::metadata(p) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Found::Missing,
        Ok(m) if m.is_dir() => return Found::Folder,
        _ => {}
    }
    if !matches!(ext(p).as_str(), "PNG" | "JPG" | "JPEG" | "GIF" | "BMP" | "WEBP" | "TIF" | "TIFF" | "ICO" | "HEIC") {
        return Found::Plain;
    }
    let size = if p.starts_with(web::icons_dir()) { (apps::ICON, apps::ICON) } else { THUMB };
    let pic = || {
        let wic = picture::factory()?;
        picture::cover(&wic, &picture::from_file(&wic, p)?, size.0, size.1, picture::MAX_SIDE)
    };
    pic().map_or(Found::Plain, |px| Found::Picture(size, px))
}

// --- Ťahanie ---

const HDROP_FORMAT: FORMATETC = FORMATETC {
    cfFormat: CF_HDROP as u16,
    ptd: std::ptr::null_mut(),
    dwAspect: DVASPECT_CONTENT.0,
    lindex: -1,
    tymed: TYMED_HGLOBAL.0 as u32,
};

#[implement(IDropTarget)]
struct Target {
    /// Ťahajú sa súbory a nejde o vlastný súbor z police.
    ok: AtomicBool,
}

/// Ponúka kopírovanie, nikdy presun: po presune by zdrojová appka súbor zmazala.
fn answer(ok: bool, effect: *mut DROPEFFECT) {
    unsafe {
        let allowed = *effect;
        *effect = match () {
            _ if ok && allowed.contains(DROPEFFECT_COPY) => DROPEFFECT_COPY,
            _ if ok && allowed.contains(DROPEFFECT_LINK) => DROPEFFECT_LINK,
            _ => DROPEFFECT_NONE,
        }
    }
}

impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(
        &self,
        data: Ref<IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        let files = has_files(data.as_ref());
        self.ok.store(files && with(|a| a.drag_enter()).unwrap_or(false), Relaxed);
        answer(self.ok.load(Relaxed), effect);
        Ok(())
    }

    fn DragOver(&self, _: MODIFIERKEYS_FLAGS, _: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        answer(self.ok.load(Relaxed), effect);
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        with(|a| a.drag_leave());
        Ok(())
    }

    fn Drop(&self, data: Ref<IDataObject>, _: MODIFIERKEYS_FLAGS, _: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        answer(self.ok.load(Relaxed), effect);
        let mut files = Vec::new();
        if self.ok.load(Relaxed)
            && let Some(d) = data.as_ref()
        {
            files = unpack(d).unwrap_or_default();
        }
        with(|a| a.dropped(files));
        Ok(())
    }
}

pub fn accept(hwnd: HWND) -> Result<()> {
    let t: IDropTarget = Target { ok: AtomicBool::new(false) }.into();
    unsafe { RegisterDragDrop(hwnd, &t) }
}

/// Súbory tak, ako ich ponúka Prieskumník: na ťahanie alebo ponuku na pravý klik.
pub fn handler<T: Interface>(files: &[PathBuf], kind: &GUID) -> Result<T> {
    unsafe {
        let mut ids = Vec::new();
        for f in files {
            let mut id = std::ptr::null_mut();
            // Súbor mohol medzitým zmiznúť, ostatné sa dajú ťahať ďalej.
            let Ok(f) = crate::shell::exact(f) else { continue };
            if SHParseDisplayName(&HSTRING::from(f.as_path()), None, &mut id, 0, None).is_ok() {
                ids.push(id.cast_const());
            }
        }
        // SHCreateDataObject by neponúkol zoznam ciest, ktorý väčšina appiek čaká.
        let data = SHCreateShellItemArrayFromIDLists(&ids).and_then(|a| a.BindToHandler(None, kind));
        ids.iter().for_each(|id| ILFree(Some(*id)));
        data
    }
}

pub fn has_files(d: Option<&IDataObject>) -> bool {
    d.is_some_and(|d| unsafe { d.QueryGetData(&HDROP_FORMAT) } == S_OK)
}

/// Zoznam súborov z ťahaného obsahu.
pub fn unpack(d: &IDataObject) -> Result<Vec<PathBuf>> {
    unsafe {
        let mut m = d.GetData(&HDROP_FORMAT)?;
        let files = paths(HDROP(m.u.hGlobal.0));
        ReleaseStgMedium(&mut m);
        Ok(files)
    }
}

/// Ťahanie von. Vráti sa až po pustení, dovtedy správy vybavuje Windows.
pub fn drag(hwnd: HWND, files: &[PathBuf], how: DROPEFFECT) -> Result<()> {
    if files.is_empty() {
        return Ok(());
    }
    unsafe { SHDoDragDrop(Some(hwnd), &handler::<IDataObject>(files, &BHID_DataObject)?, None, how)? };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shelf_never_deletes_user_files() {
        let f = std::env::temp_dir().join(format!("ostro-test-{}.bin", std::process::id()));
        std::fs::write(&f, b"x").unwrap();
        forget(&f);
        assert!(f.exists());
        std::fs::remove_file(f).unwrap();
        forget(Path::new("C:\\"));
    }

    #[test]
    fn dragged_out_files_arrive() {
        unsafe { _ = OleInitialize(None) };
        // Z rôznych priečinkov, tretí neexistuje.
        let win = PathBuf::from(std::env::var("windir").unwrap());
        let files = [win.join("explorer.exe"), win.join("System32"), win.join("nie je.txt")];
        let got = unpack(&handler(&files, &BHID_DataObject).unwrap()).unwrap();
        // Windows vráti skutočnú veľkosť písmen v ceste.
        assert!(
            got.len() == 2 && got.iter().zip(&files).all(|(a, b)| a.as_os_str().eq_ignore_ascii_case(b)),
            "{got:?}"
        );
    }

    #[test]
    fn drop_offers_copy_never_move() {
        let ask = |ok, allowed| {
            let mut e = allowed;
            answer(ok, &mut e);
            e
        };
        assert_eq!(ask(true, DROPEFFECT_COPY | DROPEFFECT_MOVE), DROPEFFECT_COPY);
        assert_eq!(ask(true, DROPEFFECT_MOVE), DROPEFFECT_NONE);
        assert_eq!(ask(true, DROPEFFECT_MOVE | DROPEFFECT_LINK), DROPEFFECT_LINK);
        assert_eq!(ask(false, DROPEFFECT_COPY), DROPEFFECT_NONE);
    }
}
