//! Čo vie iba Windows: Kôš, zmeny s právami správcu a ponuka na pravý klik.
use crate::files;
use crate::lang::tr;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
use windows::Win32::System::Com::*;
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, HRESULT, HSTRING, Interface, PCWSTR, PSTR, Ref, Result, implement};

/// Cesta bez `\\?\`, takú pozná Prieskumník a človek.
pub fn plain(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix("\\\\?\\UNC\\") {
        return format!("\\\\{rest}").into();
    }
    s.strip_prefix("\\\\?\\").map_or_else(|| p.into(), Into::into)
}

/// Cesta, pod ktorou Windows nájde naozaj tento súbor. Bodku a medzeru na konci názvu, aj priečinka uprostred,
/// by zahodil a vzal by iný.
pub fn exact(p: &Path) -> Result<PathBuf> {
    let p = plain(p);
    if p.iter().any(|n| n != ".." && n.to_string_lossy().ends_with(['.', ' '])) {
        return Err(Error::new(E_INVALIDARG, tr("Názov sa končí bodkou alebo medzerou, Windows by vzal iný súbor")));
    }
    Ok(p)
}

fn item(p: &Path) -> Result<IShellItem> {
    unsafe { SHCreateItemFromParsingName(&HSTRING::from(exact(p)?.as_path()), None) }
}

/// Spustí presne tento súbor. Pri obyčajnej ceste by Windows namiesto `faktura` spustil `faktura.exe` vedľa.
pub fn execute(p: &Path, verb: PCWSTR, flags: u32) -> Result<()> {
    unsafe {
        let id = SHGetIDListFromObject(&item(p)?)?;
        let dir = HSTRING::from(plain(p.parent().unwrap_or(p)).as_path());
        let mut e = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOASYNC | SEE_MASK_IDLIST | flags,
            lpVerb: verb,
            lpIDList: id.cast(),
            lpDirectory: PCWSTR(dir.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        let r = ShellExecuteExW(&mut e);
        ILFree(Some(id));
        r
    }
}

fn path(i: Ref<IShellItem>) -> Option<PathBuf> {
    unsafe {
        let s = i.as_ref()?.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING).ok()?;
        let path = s.to_string().ok();
        CoTaskMemFree(Some(s.0.cast()));
        path.map(Into::into)
    }
}

/// Ako dopadla jedna položka.
#[derive(Clone, Debug, PartialEq)]
pub enum Fate {
    /// Windows sa k nej nedostal.
    Untouched,
    /// Hotovo a kde je teraz, pri mazaní do Koša miesto v Koši.
    Done(PathBuf),
    /// Tento disk Kôš nemá alebo sa do neho nezmestí. Nič sa s ňou nestalo.
    NoBin,
    Failed(Error),
}

/// Volá sa pred každou položkou, `false` = skončiť.
pub type Go = Arc<dyn Fn() -> bool + Send + Sync>;

/// Každá položka má vlastný záznam, poradie ani zápis cesty tak netreba hádať.
#[implement(IFileOperationProgressSink)]
struct Sink {
    fate: Arc<Mutex<Fate>>,
    bin: bool,
    /// Trvalo mazaný súbor. Priečinok musí byť prázdny, Windows by zmazal aj to, čo doň medzitým pribudlo.
    erase: Option<PathBuf>,
    go: Go,
}

impl Sink {
    fn end(&self, hr: HRESULT, new: Ref<IShellItem>) -> Result<()> {
        *self.fate.lock().unwrap() =
            if hr.is_ok() { Fate::Done(path(new).unwrap_or_default()) } else { Fate::Failed(hr.into()) };
        Ok(())
    }
}

type Item<'a> = Ref<'a, IShellItem>;

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for Sink_Impl {
    fn StartOperations(&self) -> Result<()> {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> Result<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Item, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostRenameItem(&self, _: u32, _: Item, _: &PCWSTR, hr: HRESULT, new: Item) -> Result<()> {
        self.end(hr, new)
    }
    fn PreMoveItem(&self, _: u32, _: Item, _: Item, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostMoveItem(&self, _: u32, _: Item, _: Item, _: &PCWSTR, hr: HRESULT, new: Item) -> Result<()> {
        self.end(hr, new)
    }
    fn PreCopyItem(&self, _: u32, _: Item, _: Item, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostCopyItem(&self, _: u32, _: Item, _: Item, _: &PCWSTR, hr: HRESULT, new: Item) -> Result<()> {
        self.end(hr, new)
    }
    fn PreDeleteItem(&self, flags: u32, _: Item) -> Result<()> {
        if !(self.go)() {
            return Err(E_ABORT.into());
        }
        if self.erase.as_deref().is_some_and(is_full) {
            *self.fate.lock().unwrap() = Fate::Failed(E_ABORT.into());
            return Err(E_ABORT.into());
        }
        // Bez Koša by Windows mazal natrvalo a neopýtal by sa.
        if self.bin && flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 {
            *self.fate.lock().unwrap() = Fate::NoBin;
            return Err(E_ABORT.into());
        }
        Ok(())
    }
    fn PostDeleteItem(&self, _: u32, _: Item, hr: HRESULT, new: Item) -> Result<()> {
        if *self.fate.lock().unwrap() == Fate::NoBin { Ok(()) } else { self.end(hr, new) }
    }
    fn PreNewItem(&self, _: u32, _: Item, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostNewItem(&self, _: u32, _: Item, _: &PCWSTR, _: &PCWSTR, _: u32, hr: HRESULT, new: Item) -> Result<()> {
        self.end(hr, new)
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> Result<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> Result<()> {
        Ok(())
    }
}

/// Priečinok, v ktorom niečo je. Odkaz naň nie je. Čo sa nedá zistiť, radšej platí za plné.
fn is_full(p: &Path) -> bool {
    match p.symlink_metadata() {
        Ok(m) => m.is_dir() && std::fs::read_dir(p).map_or(true, |mut d| d.next().is_some()),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

fn operation(owner: HWND, flags: FILEOPERATION_FLAGS) -> Result<IFileOperation> {
    unsafe {
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        op.SetOperationFlags(flags)?;
        if !owner.is_invalid() {
            op.SetOwnerWindow(owner)?;
        }
        Ok(op)
    }
}

/// Presunie do Koša. Čo sa tam nedá dať, ostane na mieste. `go` sa volá pred každou položkou.
pub fn recycle(owner: HWND, files: &[PathBuf], go: Go) -> Vec<Fate> {
    let fates: Vec<_> = files.iter().map(|_| Arc::new(Mutex::new(Fate::Untouched))).collect();
    let stopped = Arc::new(AtomicBool::new(false));
    let ask = {
        let stopped = stopped.clone();
        Arc::new(move || {
            let on = go();
            stopped.store(!on, Relaxed);
            on
        })
    };
    // Položka, ktorá do Koša nemôže, zastaví celú dávku. Ostatné idú v ďalšej.
    loop {
        let left: Vec<usize> = (0..files.len()).filter(|&i| *fates[i].lock().unwrap() == Fate::Untouched).collect();
        if left.is_empty() || stopped.load(Relaxed) {
            break;
        }
        let run = || unsafe {
            let how = FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI | FOFX_SHOWELEVATIONPROMPT;
            let op = operation(owner, how)?;
            let mut any = false;
            for &i in &left {
                match item(&files[i]) {
                    Ok(it) => {
                        let s: IFileOperationProgressSink =
                            Sink { fate: fates[i].clone(), bin: true, erase: None, go: ask.clone() }.into();
                        op.DeleteItem(&it, &s)?;
                        any = true;
                    }
                    Err(e) if e.code() == E_INVALIDARG => *fates[i].lock().unwrap() = Fate::NoBin,
                    Err(e) => *fates[i].lock().unwrap() = Fate::Failed(e),
                }
            }
            if any { op.PerformOperations() } else { Ok(()) }
        };
        let r = run();
        let still = left.iter().filter(|&&i| *fates[i].lock().unwrap() == Fate::Untouched).count();
        if still == left.len() {
            // Nič sa nepohlo, druhý pokus by dopadol rovnako.
            if !stopped.load(Relaxed) {
                let e = r.err().unwrap_or(E_FAIL.into());
                left.iter().for_each(|&i| *fates[i].lock().unwrap() = Fate::Failed(e.clone()));
            }
            break;
        }
    }
    fates.into_iter().map(|f| f.lock().unwrap().clone()).collect()
}

/// Zmena, na ktorú nestačia práva používateľa.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Deed {
    Copy,
    Move,
    Erase,
    /// Nový priečinok, dôležitý je iba cieľ.
    Folder,
}

/// Spraví zmeny cez Windows, ten si vypýta potvrdenie správcu a sám sa opýta na prepísanie.
pub fn as_admin(owner: HWND, all: &[(Deed, PathBuf, PathBuf)]) -> Vec<Fate> {
    let fates: Vec<_> = all.iter().map(|_| Arc::new(Mutex::new(Fate::Untouched))).collect();
    // Mazanie už človek potvrdil. Spolu s kopírovaním by „áno na všetko“ potvrdilo aj prepisovanie.
    for erase in [false, true] {
        let run = || unsafe {
            let ask = if erase { FOF_NOCONFIRMATION } else { FOF_NOCONFIRMMKDIR };
            let op = operation(owner, ask | FOFX_SHOWELEVATIONPROMPT)?;
            let mut any = false;
            for (i, (deed, src, dst)) in all.iter().enumerate().filter(|x| (x.1.0 == Deed::Erase) == erase) {
                let add = || {
                    let erase = erase.then(|| src.clone());
                    let s: IFileOperationProgressSink =
                        Sink { fate: fates[i].clone(), bin: false, erase, go: Arc::new(|| true) }.into();
                    let dir = || item(dst.parent().unwrap_or(dst));
                    let name = HSTRING::from(dst.file_name().unwrap_or_default());
                    match deed {
                        Deed::Copy => op.CopyItem(&item(src)?, &dir()?, &name, &s),
                        Deed::Move => op.MoveItem(&item(src)?, &dir()?, &name, &s),
                        Deed::Erase => op.DeleteItem(&item(src)?, &s),
                        Deed::Folder => op.NewItem(&dir()?, FILE_ATTRIBUTE_DIRECTORY.0, &name, None, &s),
                    }
                };
                match add() {
                    Ok(()) => any = true,
                    Err(e) => *fates[i].lock().unwrap() = Fate::Failed(e),
                }
            }
            if any { op.PerformOperations() } else { Ok(()) }
        };
        if let Err(e) = run() {
            eprintln!("zmena cez Windows: {e:?}");
        }
    }
    fates.into_iter().map(|f| f.lock().unwrap().clone()).collect()
}

// --- Ponuka na pravý klik ---

thread_local! {
    /// Otvorená ponuka, jej vnorené časti kreslia rozšírenia Prieskumníka.
    static OPEN: RefCell<Option<IContextMenu>> = const { RefCell::new(None) };
}

/// Čo si človek v ponuke vybral.
pub enum Pick {
    Nothing,
    /// Vlastná položka.
    Own,
    /// Príkaz, ktorý si správca súborov spraví sám.
    Verb(&'static str),
}

const FIRST: u32 = 100;
/// Tieto príkazy idú cez vlastnú frontu, inak by sa nedali vrátiť cez Ctrl+Z.
const OURS: [&str; 5] = ["cut", "copy", "paste", "delete", "rename"];

/// Prvá ponuka Windows po spustení trvá sekundy, kým sa načítajú rozšírenia Prieskumníka. Preto sa raz
/// pripraví nanečisto na vlastnom vlákne, kým človek číta našu ponuku.
pub fn warm(picked: Vec<PathBuf>) {
    static DONE: AtomicBool = AtomicBool::new(false);
    if picked.is_empty() || DONE.swap(true, Relaxed) {
        return;
    }
    std::thread::spawn(move || unsafe {
        _ = OleInitialize(None);
        if let Ok(cm) = files::handler::<IContextMenu>(&picked, &BHID_SFUIObject)
            && let Ok(menu) = CreatePopupMenu()
        {
            _ = cm.QueryContextMenu(menu, 0, FIRST, 0x7fff, CMF_NORMAL);
            _ = DestroyMenu(menu);
        }
        OleUninitialize();
    });
}

/// Ponuka Windows pre súbory, alebo pre prázdne miesto v priečinku, keď je zoznam prázdny.
/// Vráti sa až po výbere, dovtedy správy vybavuje Windows. Volať mimo `with`.
pub fn menu(hwnd: HWND, at: POINT, dir: &Path, picked: &[PathBuf], own: Option<&str>, more: bool) -> Result<Pick> {
    unsafe {
        let cm: IContextMenu = if picked.is_empty() {
            item(dir)?.BindToHandler(None, &BHID_SFViewObject)?
        } else {
            files::handler(picked, &BHID_SFUIObject)?
        };
        let menu = CreatePopupMenu()?;
        let how = CMF_NORMAL | CMF_CANRENAME | if more { CMF_EXTENDEDVERBS } else { 0 };
        cm.QueryContextMenu(menu, 0, FIRST, 0x7fff, how).ok()?;
        if let Some(name) = own {
            InsertMenuW(menu, 0, MF_BYPOSITION | MF_STRING, 1, &HSTRING::from(name))?;
            InsertMenuW(menu, 1, MF_BYPOSITION | MF_SEPARATOR, 0, None)?;
        }
        let _ = SetForegroundWindow(hwnd);
        OPEN.set(Some(cm.clone()));
        let flags = TPM_RETURNCMD.0 | TPM_RIGHTBUTTON.0;
        let id = TrackPopupMenuEx(menu, flags, at.x, at.y, hwnd, None).0 as u32;
        OPEN.set(None);
        let folder = matches!(picked, [p] if p.is_dir());
        let r = pick(&cm, hwnd, at, dir, folder, id);
        let _ = DestroyMenu(menu);
        r
    }
}

unsafe fn pick(cm: &IContextMenu, hwnd: HWND, at: POINT, dir: &Path, folder: bool, id: u32) -> Result<Pick> {
    if id < FIRST {
        return Ok(if id == 0 { Pick::Nothing } else { Pick::Own });
    }
    let n = (id - FIRST) as usize;
    let mut verb = [0u16; 64];
    // Rozšírenie, ktoré názov príkazu nepozná, môže nechať pole prázdne aj vrátiť chybu.
    let known = unsafe { cm.GetCommandString(n, GCS_VERBW, None, PSTR(verb.as_mut_ptr().cast()), 64) }.is_ok();
    let end = verb.iter().position(|c| *c == 0).unwrap_or(0);
    let name = String::from_utf16_lossy(&verb[..end]);
    // Priečinok sa otvorí v tomto okne, nie v Prieskumníkovi.
    if known && folder && name.eq_ignore_ascii_case("open") {
        return Ok(Pick::Verb("open"));
    }
    if known && let Some(v) = OURS.iter().find(|v| v.eq_ignore_ascii_case(&name)) {
        return Ok(Pick::Verb(v));
    }
    const UNICODE: u32 = 0x4000;
    let (a, w) = (n as *const u8, n as *const u16);
    let dir = HSTRING::from(plain(dir).as_path());
    let c = CMINVOKECOMMANDINFOEX {
        cbSize: size_of::<CMINVOKECOMMANDINFOEX>() as u32,
        fMask: UNICODE | CMIC_MASK_PTINVOKE,
        hwnd,
        lpVerb: windows::core::PCSTR(a),
        lpVerbW: PCWSTR(w),
        lpDirectoryW: PCWSTR(dir.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ptInvoke: at,
        ..Default::default()
    };
    unsafe { cm.InvokeCommand((&raw const c).cast())? };
    Ok(Pick::Nothing)
}

/// Správy pre vnorené ponuky, napríklad Otvoriť v programe. `None` = nepatria ponuke.
pub fn menu_message(msg: u32, wp: WPARAM, lp: LPARAM) -> Option<isize> {
    if !matches!(msg, WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR) {
        return None;
    }
    let cm = OPEN.with_borrow(|m| m.clone())?;
    let mut r = LRESULT(0);
    unsafe {
        match cm.cast::<IContextMenu3>() {
            Ok(m) => m.HandleMenuMsg2(msg, wp, lp, Some(&mut r)).ok()?,
            Err(_) => cm.cast::<IContextMenu2>().ok()?.HandleMenuMsg(msg, wp, lp).ok()?,
        }
    }
    Some(r.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_counts_as_full() {
        let d = std::env::temp_dir();
        assert!(is_full(&d) && !is_full(&std::env::current_exe().unwrap()) && !is_full(&d.join("ostro-nie-je")));
        // Neplatný názov: chyba, ktorá nehovorí, že tam nič nie je.
        assert!(is_full(&d.join("ostro|?")));
    }

    #[test]
    fn names_windows_would_change_are_refused() {
        for p in ["C:\\a.\\b.txt", "C:\\a \\b.txt", "C:\\a\\b.txt.", "\\\\?\\C:\\a.\\b", "\\\\s\\d\\a \\b"] {
            assert_eq!(exact(Path::new(p)).unwrap_err().code(), E_INVALIDARG, "{p}");
        }
        for p in ["C:\\", "C:\\.a\\b c.d", "C:\\a\\..\\b", "\\\\s\\d\\a"] {
            assert_eq!(exact(Path::new(p)).unwrap(), Path::new(p));
        }
    }

    #[test]
    fn paths_without_prefix() {
        let p = |s: &str| plain(Path::new(s)).to_string_lossy().into_owned();
        assert_eq!(p("\\\\?\\C:\\a"), "C:\\a");
        assert_eq!(p("\\\\?\\UNC\\nas\\foto"), "\\\\nas\\foto");
        assert_eq!((p("\\\\nas\\foto"), p("D:\\")), ("\\\\nas\\foto".into(), "D:\\".into()));
        assert!(item(Path::new("C:\\Windows.")).is_err());
    }
}
