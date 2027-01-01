//! Práca so súbormi bez okna: fronta, kopírovanie, presun, mazanie a čo treba na vrátenie.
//! Fronta ide po jednej úlohe. Keby išli naraz, zmazanie by predbehlo kópiu, ktorá na súbor ešte len čaká.
use crate::archive::{self, Item, Reader, Writer};
use crate::find::decode;
use crate::lang::{tf, tr};
use crate::remote;
use crate::rename::low;
use crate::shell::{self, Deed, Fate, plain};
use crate::sums::{self, SHA256, Sum};
use std::collections::{HashMap, VecDeque};
use std::ffi::{OsStr, OsString};
use std::fs::{self, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use windows::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows::Wdk::Storage::FileSystem::{
    FILE_OPEN_REPARSE_POINT, FILE_RENAME_INFORMATION, FILE_SYNCHRONOUS_IO_NONALERT, FileRenameInformation, NtOpenFile,
    NtSetInformationFile,
};
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::IO::IO_STATUS_BLOCK;
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::Win32::System::Power::{ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::core::{HSTRING, PWSTR};

#[path = "jobs_far.rs"]
mod far;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum What {
    Copy,
    Move,
    /// Presun na mieste, iba sa inak volá.
    Rename,
    /// Do Koša.
    Bin,
    /// Natrvalo.
    Erase,
    /// Z archívu, zdroj je celý archív alebo cesta v ňom.
    Unpack,
    /// Do nového archívu, cieľ je pri všetkých rovnaký.
    Pack,
    /// Kópia tam, kde sa priečinky líšia. S prepísaním človek súhlasil naraz.
    Sync,
    /// Súčty súborov do jedného nového súboru.
    Sum,
    /// Cieľ je napísaný súčet. Prázdny = zdroj je súbor so súčtami.
    Check,
    /// Na časti po toľkoto bajtov, cieľ je názov bez čísla.
    Split(u64),
    /// Zdroj je tiež názov bez čísla.
    Join,
}

impl What {
    /// Zdroj po tejto úlohe na svojom mieste neostane.
    pub fn takes(self) -> bool {
        matches!(self, Self::Move | Self::Rename | Self::Bin | Self::Erase)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub what: What,
    /// Odkiaľ a presne kam. Pri mazaní je druhá cesta prázdna.
    pub pairs: Vec<(PathBuf, PathBuf)>,
    /// Vracia predošlú úlohu, sama sa už vrátiť nedá.
    pub undo: bool,
    /// Pri synchronizácii ku každému páru, čo bolo v cieli pri porovnaní. Iba to sa smie prepísať bez otázky.
    pub seen: Vec<Option<Side>>,
}

impl Job {
    /// Celý disk sa preniesť nedá, taký sa vynechá.
    pub fn into_dir(what: What, files: &[PathBuf], dir: &Path) -> Self {
        let one = |p: &PathBuf| Some((p.clone(), dir.join(p.file_name()?)));
        Self { what, pairs: files.iter().filter_map(one).collect(), undo: false, seen: vec![] }
    }

    /// Týka sa servera.
    pub fn far(&self) -> bool {
        self.pairs.iter().any(|p| remote::is(&p.0) || remote::is(&p.1))
    }

    pub fn remove(what: What, files: &[PathBuf]) -> Self {
        let whole = |p: &&PathBuf| p.file_name().is_some();
        Self {
            what,
            pairs: files.iter().filter(whole).map(|p| (p.clone(), PathBuf::new())).collect(),
            undo: false,
            seen: vec![],
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Side {
    pub size: u64,
    pub time: u64,
    pub dir: bool,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Question {
    /// V cieli už taký názov je. Priečinok a súbor sa navzájom prepísať nedajú.
    Exists {
        path: PathBuf,
        new: Side,
        old: Side,
    },
    Trouble {
        path: PathBuf,
        why: String,
    },
    /// Súbor v archíve chce heslo, `again` = zadané nesedelo.
    Password {
        path: PathBuf,
        again: bool,
    },
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Answer {
    Over,
    /// Prepísať, iba ak je nový súbor novší.
    Newer,
    Both,
    Skip,
    Retry,
    Stop,
}

/// Rýchlosť vyhladená za posledné sekundy.
#[derive(Clone, Copy, Debug)]
struct Pace {
    at: Instant,
    from: u64,
    rate: f64,
}

impl Pace {
    fn new(from: u64) -> Self {
        Self { at: Instant::now(), from, rate: 0.0 }
    }

    fn step(&mut self, now: u64) {
        let dt = self.at.elapsed().as_secs_f64();
        if dt > 0.4 {
            let rate = now.saturating_sub(self.from) as f64 / dt;
            self.rate = if self.rate == 0.0 { rate } else { self.rate * 0.7 + rate * 0.3 };
            (self.at, self.from) = (Instant::now(), now);
        }
    }
}

#[derive(Clone, Debug)]
pub struct Progress {
    pub what: What,
    pub undo: bool,
    pub since: Instant,
    /// Čo sa práve robí.
    pub name: String,
    pub files: u64,
    pub files_all: u64,
    pub bytes: u64,
    pub bytes_all: u64,
    /// Zisťuje sa, koľko toho je.
    pub counting: bool,
    /// Archív nepovedal, aký veľký je obsah. Percentá by boli vymyslené.
    pub no_size: bool,
    pace: (Pace, Pace),
}

/// Aj prázdny súbor niečo trvá, do odhadu sa ráta ako toľkoto bajtov.
const PER_FILE: u64 = 64 << 10;

impl Progress {
    fn new(what: What, undo: bool) -> Self {
        let pace = (Pace::new(0), Pace::new(0));
        let (files, files_all, bytes, bytes_all) = Default::default();
        let (since, name) = (Instant::now(), String::new());
        Self { what, undo, since, name, files, files_all, bytes, bytes_all, counting: false, no_size: false, pace }
    }

    fn work(&self) -> u64 {
        self.bytes + self.files * PER_FILE
    }

    /// Hotová časť 0..1, `None`, kým sa počíta alebo sa zistiť nedá.
    pub fn part(&self) -> Option<f32> {
        let all = self.bytes_all + self.files_all * PER_FILE;
        (!self.counting && !self.no_size && all > 0).then(|| (self.work() as f64 / all as f64).min(1.0) as f32)
    }

    /// Bajty za sekundu.
    pub fn speed(&self) -> u64 {
        self.pace.0.rate as u64
    }

    /// Zvyšné sekundy, na začiatku sa ešte odhadnúť nedajú.
    pub fn left(&self) -> Option<f32> {
        let all = self.bytes_all + self.files_all * PER_FILE;
        let rate = self.pace.1.rate;
        (!self.counting && !self.no_size && rate > 0.0).then(|| (all.saturating_sub(self.work()) as f64 / rate) as f32)
    }
}

/// Ako úloha dopadla.
pub struct Done {
    pub what: What,
    pub undo: bool,
    pub count: usize,
    pub skipped: usize,
    pub stopped: bool,
    /// Úloha, ktorá všetko vráti.
    pub back: Option<Job>,
    /// Kde je a kde bolo, čo sa premenovalo alebo vrátilo. Výsledky hľadania idú s tým.
    pub renamed: Vec<(PathBuf, PathBuf)>,
    /// Čo sa do Koša nedalo dať, na trvalé zmazanie treba súhlas.
    pub no_bin: Vec<PathBuf>,
}

#[derive(Default)]
struct State {
    waiting: VecDeque<(u64, Job)>,
    /// Čo sa práve presúva alebo maže.
    held: Vec<PathBuf>,
    now: Option<(u64, Progress)>,
    next: u64,
    alive: bool,
    paused: bool,
    stop: bool,
    ask: Option<(u64, Question)>,
    answer: Option<(Answer, bool)>,
    done: Vec<Done>,
    told: Option<Instant>,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    /// Okno, ktoré sa má prekresliť, a správa preň. 0 = žiadne, iba v testoch.
    to: (isize, u32),
}

/// Čo treba nakresliť.
#[derive(Clone, Default)]
pub struct View {
    pub now: Option<Progress>,
    pub waiting: usize,
    pub paused: bool,
    pub ask: Option<(u64, Question)>,
}

#[derive(Clone)]
pub struct Queue(Arc<Shared>);

impl Queue {
    pub fn new(to: HWND, message: u32) -> Self {
        let (state, changed) = Default::default();
        Self(Arc::new(Shared { state, changed, to: (to.0 as isize, message) }))
    }

    /// Vlákno žije, iba kým je čo robiť.
    pub fn add(&self, job: Job) -> u64 {
        let mut s = self.0.lock();
        s.next += 1;
        let id = s.next;
        s.waiting.push_back((id, job));
        if !std::mem::replace(&mut s.alive, true) {
            let q = self.0.clone();
            std::thread::spawn(move || work(&q));
        }
        id
    }

    pub fn has(&self, id: u64) -> bool {
        let s = self.0.lock();
        s.now.as_ref().is_some_and(|n| n.0 == id) || s.waiting.iter().any(|w| w.0 == id)
    }

    pub fn busy(&self) -> bool {
        self.0.lock().alive
    }

    /// Priečinok, ktorý sa má presunúť alebo zmazať, alebo leží v takom. Sledovanie zmien ho nesmie držať otvorený.
    pub fn holds(&self, dir: &Path) -> bool {
        let low = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
        let (s, dir) = (self.0.lock(), low(dir));
        let next = s.waiting.iter().filter(|w| w.1.what.takes()).flat_map(|w| &w.1.pairs);
        next.map(|p| plain(&p.0)).chain(s.held.iter().cloned()).any(|h| dir.starts_with(low(&h)))
    }

    pub fn view(&self) -> View {
        let s = self.0.lock();
        View {
            now: s.now.as_ref().map(|n| n.1.clone()),
            waiting: s.waiting.len(),
            paused: s.paused,
            ask: s.ask.clone(),
        }
    }

    pub fn done(&self) -> Vec<Done> {
        std::mem::take(&mut self.0.lock().done)
    }

    pub fn pause(&self, on: bool) {
        self.0.lock().paused = on;
        self.0.changed.notify_all();
    }

    /// Zastaví úlohu, ktorá práve beží. Čo je hotové, ostane hotové.
    pub fn stop(&self) {
        let mut s = self.0.lock();
        s.stop = s.now.is_some();
        self.0.changed.notify_all();
    }

    /// `all` platí pre všetky ďalšie otázky tohto druhu v úlohe.
    pub fn answer(&self, id: u64, a: Answer, all: bool) {
        let mut s = self.0.lock();
        if s.ask.as_ref().is_some_and(|q| q.0 == id) {
            s.answer = Some((a, all));
            self.0.changed.notify_all();
        }
    }
}

/// Človek úlohu zrušil.
#[derive(Debug)]
struct Stop;
type Step<T> = Result<T, Stop>;

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn tell(&self) {
        if self.to.0 != 0 {
            unsafe { _ = PostMessageW(Some(HWND(self.to.0 as _)), self.to.1, WPARAM(0), LPARAM(0)) };
        }
    }

    /// Zmení priebeh, okno sa o tom dozvie najviac desaťkrát za sekundu.
    fn step(&self, f: impl FnOnce(&mut Progress)) {
        let mut s = self.lock();
        let Some((_, p)) = &mut s.now else { return };
        f(p);
        let (bytes, work) = (p.bytes, p.work());
        p.pace.0.step(bytes);
        p.pace.1.step(work);
        if s.told.is_none_or(|t| t.elapsed() > Duration::from_millis(100)) {
            s.told = Some(Instant::now());
            drop(s);
            self.tell();
        }
    }

    /// Tu sa čaká, kým je pauza, a tu sa úloha zruší.
    fn gate(&self) -> Step<()> {
        let mut s = self.lock();
        if s.paused && !s.stop {
            while s.paused && !s.stop {
                s = self.changed.wait(s).unwrap();
            }
            if let Some((_, p)) = &mut s.now {
                (p.pace.0, p.pace.1) = (Pace::new(p.bytes), Pace::new(p.work()));
            }
        }
        if s.stop { Err(Stop) } else { Ok(()) }
    }

    fn ask(&self, q: Question) -> Step<(Answer, bool)> {
        let mut s = self.lock();
        s.next += 1;
        s.ask = Some((s.next, q));
        s.answer = None;
        self.tell();
        while s.answer.is_none() && !s.stop {
            s = self.changed.wait(s).unwrap();
        }
        s.ask = None;
        let a = s.answer.take().filter(|a| !s.stop && a.0 != Answer::Stop).ok_or(Stop);
        if let Some((_, p)) = &mut s.now {
            (p.pace.0, p.pace.1) = (Pace::new(p.bytes), Pace::new(p.work()));
        }
        drop(s);
        self.tell();
        a
    }
}

fn work(q: &Arc<Shared>) {
    unsafe {
        let _ = OleInitialize(None);
        // Počítač nesmie zaspať uprostred kopírovania.
        SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED);
    }
    loop {
        let mut s = q.lock();
        s.stop = false;
        let Some((id, job)) = s.waiting.pop_front() else {
            s.alive = false;
            break;
        };
        s.now = Some((id, Progress::new(job.what, job.undo)));
        if job.what.takes() {
            s.held = job.pairs.iter().map(|p| plain(&p.0)).collect();
        }
        drop(s);
        q.tell();
        let done = Run::new(q.clone(), &job).run();
        let mut s = q.lock();
        s.now = None;
        s.held.clear();
        s.done.push(done);
        drop(s);
        q.tell();
    }
    q.tell();
    unsafe {
        SetThreadExecutionState(ES_CONTINUOUS);
        OleUninitialize();
    }
}

// --- Jednotlivé kroky ---

/// Cesta, ktorú Windows neupravuje: bez hranice 260 znakov a bez odstránenia bodky alebo medzery na konci názvu.
/// Bez toho by zmazanie súboru `a.` zmazalo súbor `a`.
pub fn long(p: &Path) -> PathBuf {
    let p: PathBuf = p.components().collect();
    let s = p.to_string_lossy();
    if p.as_os_str().is_empty() || s.starts_with("\\\\?\\") || s.starts_with("\\\\.\\") {
        return p;
    }
    let mut out = OsString::from(if s.starts_with("\\\\") { "\\\\?\\UNC\\" } else { "\\\\?\\" });
    match p.to_str().and_then(|s| s.strip_prefix("\\\\")) {
        Some(rest) => out.push(rest),
        None => out.push(&p),
    }
    out.into()
}

/// Dôvod slovami Windows, bez čísla chyby.
pub fn why(e: &io::Error) -> String {
    let known = e.raw_os_error().map(|c| windows::core::Error::from(WIN32_ERROR(c as u32).to_hresult()).message());
    known.filter(|m| !m.is_empty()).unwrap_or_else(|| e.to_string())
}

fn code(e: &io::Error) -> WIN32_ERROR {
    WIN32_ERROR(e.raw_os_error().unwrap_or(0) as u32)
}

fn exists(e: &io::Error) -> bool {
    matches!(code(e), ERROR_ALREADY_EXISTS | ERROR_FILE_EXISTS)
}

fn denied(e: &io::Error) -> bool {
    matches!(code(e), ERROR_ACCESS_DENIED | ERROR_ELEVATION_REQUIRED | ERROR_PRIVILEGE_NOT_HELD)
}

fn from_windows(e: windows::core::Error) -> io::Error {
    let c = e.code().0 as u32;
    if c >> 16 == 0x8007 { io::Error::from_raw_os_error(c as i32 & 0xffff) } else { io::Error::other(e.message()) }
}

/// Premenuje alebo presunie v rámci disku. Bez `over` nikdy nič neprepíše, ani keby súbor v cieli vznikol práve teraz.
fn rename(from: &Path, to: &Path, over: bool) -> io::Result<()> {
    let how = if over { MOVEFILE_REPLACE_EXISTING } else { MOVE_FILE_FLAGS(0) };
    if over {
        unlock(to);
    }
    unsafe { MoveFileExW(&HSTRING::from(from), &HSTRING::from(to), how) }.map_err(from_windows)
}

/// Súbor iba na čítanie by sa nedal prepísať ani zmazať.
fn unlock(p: &Path) {
    if let Ok(m) = fs::symlink_metadata(p)
        && m.file_attributes() & FILE_ATTRIBUTE_READONLY.0 != 0
    {
        let a = FILE_FLAGS_AND_ATTRIBUTES(m.file_attributes() & !FILE_ATTRIBUTE_READONLY.0);
        unsafe { _ = SetFileAttributesW(&HSTRING::from(p), a) };
    }
}

/// Otvorí priečinok tak, že ho ani nič nad ním nejde premenovať ani vymeniť, kým sa drží. `None`, keď on
/// alebo niečo nad ním (po mazaný priečinok) už priečinkom nie je: cez odkaz by sa mazalo inde.
fn hold(tops: &[PathBuf], dir: &Path) -> Option<fs::File> {
    let f = OpenOptions::new()
        .access_mode(FILE_LIST_DIRECTORY.0 | FILE_TRAVERSE.0)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(dir)
        .ok()?;
    let top = tops.iter().find(|t| dir.starts_with(t))?;
    let above = dir.ancestors().skip(1).take_while(|a| a.starts_with(top));
    let real = |m: io::Result<Metadata>| m.is_ok_and(|m| m.is_dir());
    (real(f.metadata()) && above.into_iter().all(|a| real(fs::symlink_metadata(a)))).then_some(f)
}

/// Otvorí súbor alebo odkaz priamo v držanom priečinku, bez cesty, na zmazanie alebo presun.
fn open_in(dir: &fs::File, name: &OsStr) -> io::Result<OwnedHandle> {
    let mut wide: Vec<u16> = name.encode_wide().collect();
    let bytes = (wide.len() * 2) as u16;
    let name = UNICODE_STRING { Length: bytes, MaximumLength: bytes, Buffer: PWSTR(wide.as_mut_ptr()) };
    let what = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: HANDLE(dir.as_raw_handle()),
        ObjectName: &name,
        ..Default::default()
    };
    let (mut h, mut state) = (HANDLE::default(), IO_STATUS_BLOCK::default());
    let share = FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0;
    let open = FILE_OPEN_REPARSE_POINT.0 | FILE_SYNCHRONOUS_IO_NONALERT.0;
    unsafe {
        NtOpenFile(&mut h, DELETE.0 | SYNCHRONIZE.0, &what, &mut state, share, open).ok().map_err(from_windows)?;
        Ok(OwnedHandle::from_raw_handle(h.0))
    }
}

/// Zmaže bez cesty: priečinok, ktorý sa po vyprázdnení zmení na odkaz, tak nemá kam zaviesť.
/// Súbor iba na čítanie zlyhá a ostane postupnému mazaniu.
fn remove_in(dir: &fs::File, name: &OsStr) -> io::Result<()> {
    let f = open_in(dir, name)?;
    let gone = FILE_DISPOSITION_INFO { DeleteFile: true.into() };
    let (h, data) = (HANDLE(f.as_raw_handle()), (&raw const gone).cast());
    unsafe { SetFileInformationByHandle(h, FileDispositionInfo, data, size_of_val(&gone) as u32) }.map_err(from_windows)
}

/// Presunie z držaného priečinka do druhého držaného, opäť bez cesty. Nikdy nič neprepíše.
fn move_in(from: &fs::File, to: &fs::File, name: &OsStr) -> io::Result<()> {
    let f = open_in(from, name)?;
    let wide: Vec<u16> = name.encode_wide().collect();
    let at = std::mem::offset_of!(FILE_RENAME_INFORMATION, FileName);
    let all = (at + wide.len() * 2).max(size_of::<FILE_RENAME_INFORMATION>());
    // Po ôsmich bajtoch, nech je štruktúra zarovnaná.
    let mut buf = vec![0u64; all.div_ceil(8)];
    let info = buf.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
    let mut state = IO_STATUS_BLOCK::default();
    unsafe {
        (*info).RootDirectory = HANDLE(to.as_raw_handle());
        (*info).FileNameLength = (wide.len() * 2) as u32;
        let dst = buf.as_mut_ptr().cast::<u8>().add(at).cast::<u16>();
        std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
        let h = HANDLE(f.as_raw_handle());
        NtSetInformationFile(h, &mut state, info.cast(), all as u32, FileRenameInformation).ok().map_err(from_windows)
    }
}

/// Zmaže súbor alebo odkaz, nikdy nie priečinok s obsahom.
fn remove(p: &Path, m: &Metadata) -> io::Result<()> {
    if m.file_attributes() & FILE_ATTRIBUTE_READONLY.0 != 0 {
        unlock(p);
    }
    // Odkaz na priečinok sa maže ako priečinok.
    let dir = m.file_attributes() & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
    if dir { fs::remove_dir(p) } else { fs::remove_file(p) }
}

/// Vráti sa, až keď disk všetko zapísal.
fn sync(p: &Path) -> io::Result<()> {
    let attr = fs::symlink_metadata(p)?.file_attributes();
    unlock(p);
    OpenOptions::new().write(true).open(p)?.sync_all()?;
    unsafe { SetFileAttributesW(&HSTRING::from(p), FILE_FLAGS_AND_ATTRIBUTES(attr)) }.map_err(from_windows)
}

fn is_link(m: &Metadata) -> bool {
    m.file_type().is_symlink()
}

fn side(m: &Metadata) -> Side {
    Side { size: if m.is_dir() { 0 } else { m.file_size() }, time: m.last_write_time(), dir: m.is_dir() }
}

fn same_place(a: &Path, b: &Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// Sériové číslo disku, na ktorom cesta je alebo bude.
fn disk(p: &Path) -> Option<u32> {
    let p = p.ancestors().find(|a| a.exists())?;
    let (mut root, mut serial) = ([0u16; 1024], 0);
    unsafe {
        GetVolumePathNameW(&HSTRING::from(p), &mut root).ok()?;
        let root = windows::core::PCWSTR(root.as_ptr());
        GetVolumeInformationW(root, None, Some(&mut serial), None, None, None).ok()?;
    }
    Some(serial)
}

pub fn same_disk(a: &Path, b: &Path) -> bool {
    !remote::is(a) && !remote::is(b) && disk(a) == disk(b)
}

/// `same_disk` pre veľa položiek. Zisťovanie disku trvá milisekundy, pre dvojicu priečinkov preto stačí raz.
/// Odkaz a pripojený disk môžu ležať inde než priečinok, v ktorom sú, tie sa zisťujú každý zvlášť.
fn same_disk_as(seen: &mut HashMap<(PathBuf, PathBuf), bool>, src: &Path, dst: &Path) -> bool {
    let link = fs::symlink_metadata(src).is_ok_and(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0);
    match (src.parent(), dst.parent()) {
        (Some(a), Some(b)) if !link => *seen.entry((a.into(), b.into())).or_insert_with(|| same_disk(a, b)),
        _ => same_disk(src, dst),
    }
}

/// Najbližší priečinok, v ktorom sú všetky. Prázdny, keď sú na rôznych diskoch.
pub fn common<'a>(files: impl Iterator<Item = &'a PathBuf> + Clone) -> PathBuf {
    let mut root = files.clone().next().and_then(|p| p.parent()).unwrap_or(Path::new("")).to_path_buf();
    while !files.clone().all(|p| p.starts_with(&root)) && root.pop() {}
    root
}

/// Priečinok by sa kopíroval sám do seba donekonečna.
pub fn inside(dir: &Path, of: &Path) -> bool {
    let real = |p: &Path| p.ancestors().find_map(|a| a.canonicalize().ok());
    of.is_dir() && real(dir).zip(of.canonicalize().ok()).is_some_and(|(d, o)| d.starts_with(o))
}

/// Prvý voľný názov: `správa (2).txt`.
fn free_name(p: &Path) -> PathBuf {
    let (dir, name) = (p.parent().unwrap_or(p), p.file_name().unwrap_or_default().to_string_lossy().into_owned());
    // Pri priečinku bodka neoddeľuje príponu.
    let cut = if p.is_dir() { None } else { name.rfind('.').filter(|i| *i > 0) };
    let (stem, ext) = name.split_at(cut.unwrap_or(name.len()));
    let mut all = (2..).map(|n| dir.join(format!("{stem} ({n}){ext}")));
    let taken = |p: &PathBuf| match remote::is(p) {
        true => matches!(remote::stat(p), Ok(Some(_))),
        false => fs::symlink_metadata(p).is_ok(),
    };
    all.find(|p| !taken(p)).expect("voľný názov")
}

/// Názov, ktorý vo Windows funguje. `Err` je dôvod, prečo nie.
pub fn valid_name(s: &str) -> Result<String, String> {
    // Medzeru a bodku na konci zahodí aj Prieskumník, súbor by sa inak nedal otvoriť.
    let s = s.trim_start().trim_end_matches(['.', ' ']);
    let stem = s.split('.').next().unwrap_or_default().trim_end().to_uppercase();
    let port = stem.strip_prefix("COM").or(stem.strip_prefix("LPT"));
    let port = port.is_some_and(|n| n.chars().count() == 1 && "123456789¹²³".contains(n));
    match () {
        _ if s.is_empty() => Err(tr("Názov nemôže byť prázdny").into()),
        _ if s.contains(BAD) || s.contains(char::is_control) => {
            Err(tf("Názov nesmie obsahovať tieto znaky: {}", &[&BAD.map(String::from).join(" ")]))
        }
        _ if port || ["CON", "PRN", "AUX", "NUL"].contains(&&*stem) => {
            Err(tr("Tento názov si Windows necháva pre seba").into())
        }
        _ => Ok(s.into()),
    }
}

/// Takto sa začína názov súboru, na ktorom sa ešte pracuje.
pub const TEMP: &str = "~ostro-";

const BAD: [char; 9] = ['\\', '/', ':', '*', '?', '"', '<', '>', '|'];

/// Číta priamo z disku, vyrovnávacia pamäť by ukázala aj to, čo sa na disk nedostalo.
fn uncached(p: &Path) -> io::Result<fs::File> {
    let open = |how: u32| OpenOptions::new().read(true).custom_flags(how).open(p);
    // Niektoré sieťové disky priame čítanie nevedia.
    open(FILE_FLAG_NO_BUFFERING.0 | FILE_FLAG_SEQUENTIAL_SCAN.0).or_else(|_| open(FILE_FLAG_SEQUENTIAL_SCAN.0))
}

const BLOCK: usize = 1 << 20;

/// Priame čítanie potrebuje pamäť zarovnanú na sektor.
#[repr(align(4096))]
#[derive(Clone, Copy)]
struct Page(#[allow(dead_code)] [u8; 4096]);

fn block() -> Vec<Page> {
    vec![Page([0; 4096]); BLOCK / 4096]
}

fn bytes(b: &mut [Page]) -> &mut [u8] {
    unsafe { std::slice::from_raw_parts_mut(b.as_mut_ptr().cast(), size_of_val(b)) }
}

/// Naplní blok, kratší je iba na konci súboru.
fn fill(f: &mut fs::File, b: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < b.len() {
        match f.read(&mut b[n..])? {
            0 => break,
            // Neúplný sektor môže byť iba posledný, ďalšie priame čítanie by už nebolo zarovnané.
            r if r % 4096 != 0 => return Ok(n + r),
            r => n += r,
        }
    }
    Ok(n)
}

/// Čo dostane `CopyFileExW` na priebeh.
struct Carried<'a> {
    q: &'a Shared,
    from: u64,
}

unsafe extern "system" fn on_copy(
    _: i64,
    done: i64,
    _: i64,
    _: i64,
    _: u32,
    _: LPPROGRESS_ROUTINE_CALLBACK_REASON,
    _: HANDLE,
    _: HANDLE,
    data: *const core::ffi::c_void,
) -> COPYPROGRESSROUTINE_PROGRESS {
    let c = unsafe { &*data.cast::<Carried>() };
    c.q.step(|p| p.bytes = c.from + done as u64);
    // Kým je pauza, kopírovanie stojí tu.
    if c.q.gate().is_ok() { PROGRESS_CONTINUE } else { PROGRESS_CANCEL }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum How {
    New,
    /// Priečinok do rovnakého priečinka, vnútri sa rozhoduje znova.
    Merge,
    Over,
}

/// Ako pokračovať v archíve po jednej položke.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Then {
    Go,
    /// Skúsiť ju znova, archív sa otvorí odznova.
    Again,
    /// Vynechať ju. Po chybe sa z otvoreného archívu už čítať nedá.
    Reopen,
}

/// Koľko súborov je v novom, alebo na ktorom a prečo sa skončilo.
type Made = Result<usize, (PathBuf, String)>;

struct Run<'a> {
    q: Arc<Shared>,
    job: &'a Job,
    /// Pri presune kde to je a kde to bolo, pri kopírovaní čo pribudlo.
    back: Vec<(PathBuf, PathBuf)>,
    /// Na čo treba správcu, spraví sa naraz na konci.
    denied: Vec<(Deed, PathBuf, PathBuf)>,
    /// Overené kópie, ktorých originály sa ešte nezmazali.
    verified: Vec<(PathBuf, PathBuf)>,
    clash: Option<Answer>,
    /// Súbor v cieli, na ktorého prepísanie už človek privolil.
    seen: Option<(PathBuf, Side)>,
    /// Chyby už iba preskakovať.
    pass: bool,
    count: usize,
    skipped: usize,
    no_bin: Vec<PathBuf>,
    temp: u32,
    blocks: Option<(Vec<Page>, Vec<Page>)>,
    /// Priečinky vytvorené pri rozbaľovaní a ich čas. Dostanú ho až na konci, zápis súborov by ho zmenil.
    dirs: HashMap<PathBuf, u64>,
    /// Heslo človek nepozná, zamknuté súbory už iba preskakovať.
    no_key: bool,
}

impl<'a> Run<'a> {
    fn new(q: Arc<Shared>, job: &'a Job) -> Self {
        let (back, denied, verified, no_bin) = Default::default();
        let (pass, count, skipped, temp, blocks) = Default::default();
        let (dirs, no_key, clash, seen) = Default::default();
        Self { q, job, back, denied, verified, clash, seen, pass, count, skipped, no_bin, temp, blocks, dirs, no_key }
    }

    fn run(mut self) -> Done {
        let r = match self.job.what {
            _ if self.job.far() => self.far(),
            What::Copy | What::Move | What::Rename | What::Sync => {
                let r = self.transfer();
                // Aj po zastavení: čo je overené, je presunuté.
                self.let_go().and(r)
            }
            What::Bin => self.recycle(),
            What::Erase => self.erase_all(),
            What::Unpack => {
                let r = self.unpack();
                self.dirs.iter().filter(|d| *d.1 > 0).for_each(|(d, t)| dir_time(d, archive::moment(*t)));
                r
            }
            What::Pack => self.pack(),
            What::Sum => self.sum(),
            What::Check => self.check(),
            What::Split(size) => self.split(size),
            What::Join => self.join(),
        };
        // Zmazané priamo z Koša: jeho záznam už nemá k čomu patriť.
        if self.job.what == What::Erase {
            let gone = self.job.pairs.iter().filter(|p| fs::symlink_metadata(&p.0).is_err());
            gone.for_each(|p| forget_binned(&p.0));
        }
        let stopped = r.is_err();
        if !stopped {
            self.finish_as_admin();
        }
        let (what, undo) = (self.job.what, self.job.undo);
        let renamed = if undo || what == What::Rename { self.back.clone() } else { Vec::new() };
        let back = match what {
            _ if undo || self.back.is_empty() => None,
            _ if !what.takes() => {
                // Čo leží v novom priečinku, zmizne spolu s ním. V archíve môžu byť súbory priečinka rozhádzané.
                self.back.sort();
                let mut new: Vec<PathBuf> = Vec::new();
                for (p, _) in self.back {
                    if !new.last().is_some_and(|l| p.starts_with(l)) {
                        new.push(p);
                    }
                }
                Some(Job { undo: true, ..Job::remove(What::Bin, &new) })
            }
            _ => {
                // Od posledného kroku, premenovania mohli na seba nadväzovať.
                self.back.reverse();
                Some(Job { what: What::Move, pairs: self.back, undo: true, seen: vec![] })
            }
        };
        Done { what, undo, count: self.count, skipped: self.skipped, stopped, back, renamed, no_bin: self.no_bin }
    }

    fn moves(&self) -> bool {
        matches!(self.job.what, What::Move | What::Rename)
    }

    fn name(&self, p: &Path) {
        let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        self.q.step(|s| s.name = name);
    }

    /// Opýta sa, čo s chybou. `true` = skúsiť znova. Čo chce správcu, sa odloží na koniec.
    fn trouble(&mut self, deed: Deed, src: &Path, dst: &Path, e: &io::Error) -> Step<bool> {
        self.q.gate()?;
        if denied(e) && self.q.to.0 != 0 {
            self.denied.push((deed, src.into(), dst.into()));
            return Ok(false);
        }
        self.refuse(src, why(e))
    }

    fn refuse(&mut self, path: &Path, why: String) -> Step<bool> {
        if !self.pass {
            match self.q.ask(Question::Trouble { path: plain(path), why })? {
                (Answer::Retry, _) => return Ok(true),
                (_, all) => self.pass = all,
            }
        }
        self.skipped += 1;
        Ok(false)
    }

    // --- Kopírovanie a presun ---

    fn transfer(&mut self) -> Step<()> {
        let mut far = Vec::new();
        let mut disks = HashMap::new();
        for (i, (src, dst)) in self.job.pairs.iter().enumerate() {
            let (src, dst) = (long(src), long(dst));
            self.q.gate()?;
            self.name(&src);
            if inside(dst.parent().unwrap_or(&dst), &src) {
                self.refuse(&src, tr("Priečinok sa nedá vložiť sám do seba").into())?;
                continue;
            }
            if !self.make_parent(&src, &dst)? {
                continue;
            }
            let near = if self.moves() && same_disk_as(&mut disks, &src, &dst) { self.near(&src, &dst)? } else { None };
            match near {
                Some(done) => {
                    // Dočasný názov je iba medzikrok premenovania.
                    let ours = dst.file_name().is_some_and(|n| n.to_string_lossy().starts_with(TEMP));
                    self.count += usize::from(done && !ours);
                }
                None => far.push((src, dst, self.job.seen.get(i).copied().flatten())),
            }
        }
        self.measure_all(far.iter().map(|p| &p.0))?;
        for (src, dst, seen) in far {
            self.seen = seen.map(|s| (dst.clone(), s));
            self.count += usize::from(self.carry(&src, &dst)?);
            if self.job.undo {
                // Vracia sa aj na rôzne disky, zápis treba potvrdiť na každom.
                self.let_go()?;
            }
        }
        Ok(())
    }

    fn make_parent(&mut self, src: &Path, dst: &Path) -> Step<bool> {
        let Some(dir) = dst.parent() else { return Ok(false) };
        loop {
            match fs::create_dir_all(dir) {
                Ok(()) => return Ok(true),
                Err(e) if denied(&e) && self.q.to.0 != 0 => {
                    self.denied.push((Deed::Folder, PathBuf::new(), dir.into()));
                    let deed = if self.moves() { Deed::Move } else { Deed::Copy };
                    self.denied.push((deed, src.into(), dst.into()));
                    return Ok(false);
                }
                Err(e) => {
                    if !self.refuse(dir, why(&e))? {
                        return Ok(false);
                    }
                }
            }
        }
    }

    /// Kam položka naozaj pôjde. `None` = preskočiť. Pýta sa iba na to, čo už v cieli je.
    fn settle(&mut self, src: &Path, dst: &Path) -> Step<Option<(PathBuf, How)>> {
        let (Ok(new), Ok(old)) = (fs::symlink_metadata(src), fs::symlink_metadata(dst)) else {
            // Ak chýba zdroj, povie to až samotná operácia.
            return Ok(Some((dst.into(), How::New)));
        };
        if same_place(src, dst) {
            // Mení sa iba veľkosť písmen v názve. Odkaz a to, kam vedie, je tiež jedno miesto, ale dva názvy.
            if self.moves() && src != dst && low(src) == low(dst) {
                return Ok(Some((dst.into(), How::New)));
            }
            // Pri presune na to isté miesto by zmazanie originálu zmazalo aj „kópiu“.
            return Ok((!self.moves()).then(|| (free_name(dst), How::New)));
        }
        if new.is_dir() && fs::metadata(dst).is_ok_and(|m| m.is_dir()) {
            return Ok(Some((dst.into(), How::Merge)));
        }
        self.clash(dst, side(&new), side(&old))
    }

    /// V cieli už niečo je. Prepíše sa to, iba ak to človek povie.
    fn clash(&mut self, dst: &Path, new: Side, old: Side) -> Step<Option<(PathBuf, How)>> {
        let files = !new.dir && !old.dir;
        let fits = |a: &Answer| files || !matches!(a, Answer::Over | Answer::Newer);
        let known = self.seen.as_ref().is_some_and(|(p, s)| p == dst && *s == old);
        let a = match self.clash.filter(fits) {
            _ if known && files => Answer::Over,
            Some(a) => a,
            None => {
                let (a, all) = self.q.ask(Question::Exists { path: plain(dst), new, old })?;
                if all {
                    self.clash = Some(a);
                }
                a
            }
        };
        // FAT ukladá čas po dvoch sekundách.
        let newer = new.time > old.time + 20_000_000;
        Ok(match a {
            Answer::Over if files => Some((dst.into(), How::Over)),
            Answer::Newer if files && newer => Some((dst.into(), How::Over)),
            Answer::Both => Some((free_name(dst), How::New)),
            _ => {
                self.skipped += 1;
                None
            }
        })
    }

    fn children(&mut self, dir: &Path) -> Step<Option<Vec<OsString>>> {
        loop {
            let all = fs::read_dir(dir).and_then(|d| d.map(|e| e.map(|e| e.file_name())).collect());
            match all {
                Ok(all) => return Ok(Some(all)),
                Err(e) => {
                    if !self.refuse(dir, why(&e))? {
                        return Ok(None);
                    }
                }
            }
        }
    }

    /// Presun premenovaním. `None` = cieľ je na inom disku, treba kopírovať.
    fn near(&mut self, src: &Path, dst: &Path) -> Step<Option<bool>> {
        self.q.gate()?;
        let Some((to, how)) = self.settle(src, dst)? else { return Ok(Some(false)) };
        if how == How::Merge {
            self.glide(src, &to)?;
            let Some(names) = self.children(src)? else { return Ok(Some(false)) };
            let mut all = true;
            for n in names {
                let (src, dst) = (src.join(&n), to.join(&n));
                all &= match self.near(&src, &dst)? {
                    Some(done) => done,
                    None => self.carry(&src, &dst)?,
                };
            }
            return Ok(Some(all && self.drop_dir(src)?));
        }
        loop {
            match rename(src, &to, how == How::Over) {
                Ok(()) => {
                    forget_binned(src);
                    self.back.push((to, src.into()));
                    return Ok(Some(true));
                }
                Err(e) if code(&e) == ERROR_NOT_SAME_DEVICE => return Ok(None),
                // Názov v cieli medzitým obsadil niekto iný. To isté miesto by sa skúšalo donekonečna.
                Err(e)
                    if exists(&e) && how == How::New && fs::symlink_metadata(&to).is_ok() && !same_place(src, &to) =>
                {
                    return self.near(src, &to);
                }
                Err(e) => {
                    if !self.trouble(Deed::Move, src, &to, &e)? {
                        return Ok(Some(false));
                    }
                }
            }
        }
    }

    /// Pri spájaní priečinkov presunie súbory, ktorých názov je v cieli voľný, jedným vláknom na priečinok.
    /// Nič neprepíše. Zhody názvov, odkazy, nové priečinky a chyby ostanú na postupný presun, ten sa opýta.
    /// V jednom priečinku naraz viac vlákien nepracuje, Windows by ich tam radil za sebou a bolo by to pomalšie.
    fn glide(&mut self, src: &Path, dst: &Path) -> Step<()> {
        let real = |p: &Path| fs::symlink_metadata(p).is_ok_and(|m| m.is_dir());
        let mut dirs = vec![(src.to_path_buf(), dst.to_path_buf())];
        let mut at = 0;
        while at < dirs.len() {
            self.q.gate()?;
            let (from, to) = dirs[at].clone();
            for e in fs::read_dir(&from).into_iter().flatten().flatten() {
                if e.file_type().is_ok_and(|t| t.is_dir()) && real(&to.join(e.file_name())) {
                    dirs.push((e.path(), to.join(e.file_name())));
                }
            }
            at += 1;
        }
        let n = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8).min(dirs.len());
        if n < 2 {
            return Ok(());
        }
        let (q, next) = (&self.q, AtomicUsize::new(0));
        let (tops, ends) = ([src.to_path_buf()], [dst.to_path_buf()]);
        let worker = || {
            let mut moved = Vec::new();
            while let Some((from, to)) = dirs.get(next.fetch_add(1, SeqCst)) {
                // Ani jeden z dvoch priečinkov sa medzitým nesmie vymeniť za odkaz.
                let (Some(a_dir), Some(b_dir)) = (hold(&tops, from), hold(&ends, to)) else { continue };
                for e in fs::read_dir(from).into_iter().flatten().flatten() {
                    if q.gate().is_err() {
                        return moved;
                    }
                    let (a, b) = (e.path(), to.join(e.file_name()));
                    if e.file_type().is_ok_and(|t| t.is_file()) && move_in(&a_dir, &b_dir, &e.file_name()).is_ok() {
                        forget_binned(&a);
                        moved.push((b, a));
                    }
                }
            }
            moved
        };
        let moved: Vec<_> = std::thread::scope(|s| {
            let all: Vec<_> = (0..n).map(|_| s.spawn(worker)).collect();
            all.into_iter().flat_map(|t| t.join().expect("presun")).collect()
        });
        // Aj po zastavení: čo sa presunulo, sa musí dať vrátiť.
        self.back.extend(moved);
        self.q.gate()
    }

    /// Skopíruje, pri presune na iný disk kópiu overí a až potom zmaže originál. Vráti, či sa preniesla celá.
    fn carry(&mut self, src: &Path, dst: &Path) -> Step<bool> {
        self.q.gate()?;
        let m = loop {
            match fs::symlink_metadata(src) {
                Ok(m) => break m,
                Err(e) => {
                    if !self.trouble(Deed::Copy, src, dst, &e)? {
                        return Ok(false);
                    }
                }
            }
        };
        if is_link(&m) {
            // shortcut: odkazy v priečinkoch sa nekopírujú, doplniť, keď bude treba (potrebujú práva správcu).
            self.refuse(src, tr("Je to odkaz na iné miesto, ten sa kopírovať nedá").into())?;
            return Ok(false);
        }
        let Some((to, how)) = self.settle(src, dst)? else {
            if m.is_file() {
                self.passed(m.len());
            }
            return Ok(false);
        };
        if m.is_file() {
            return self.file(src, &to, how, m.len());
        }
        if how == How::New {
            loop {
                match fs::create_dir(&to) {
                    Ok(()) => break,
                    Err(e) if exists(&e) => return self.carry(src, &to),
                    Err(e) => {
                        if !self.trouble(Deed::Copy, src, &to, &e)? {
                            return Ok(false);
                        }
                    }
                }
            }
        }
        let mark = self.back.len();
        if how == How::New && !self.moves() {
            self.back.push((to.clone(), PathBuf::new()));
        }
        let mut all = true;
        match self.children(src)? {
            Some(names) => {
                for n in names {
                    all &= self.carry(&src.join(&n), &to.join(&n))?;
                }
            }
            None => all = false,
        }
        if how == How::New {
            like(&to, &m);
        }
        if self.moves() && all {
            all = self.let_go()? && self.drop_dir(src)?;
            if all && how == How::New {
                self.back.truncate(mark);
                self.back.push((to, src.into()));
            }
        }
        Ok(all)
    }

    /// Súbor sa píše pod dočasným názvom, nedokončený sa tak nikdy netvári ako celý a pôvodný sa neprepíše skôr.
    fn file(&mut self, src: &Path, dst: &Path, how: How, size: u64) -> Step<bool> {
        self.name(src);
        loop {
            let tmp = self.temp_name(dst);
            let from = self.bytes_done();
            let mut r = self.copy(src, &tmp, from);
            if r.is_ok() && self.moves() {
                r = self.verify(src, &tmp, from + size);
            }
            let r = r.and_then(|_| rename(&tmp, dst, how == How::Over));
            let Err(e) = r else { break };
            unlock(&tmp);
            let _ = fs::remove_file(&tmp);
            self.q.step(|p| p.bytes = from);
            self.q.gate()?;
            if exists(&e) && how == How::New && fs::symlink_metadata(dst).is_ok() {
                return self.carry(src, dst);
            }
            if !self.trouble(Deed::Copy, src, dst, &e)? {
                self.passed(size);
                return Ok(false);
            }
        }
        self.q.step(|p| p.files += 1);
        if !self.moves() {
            if how == How::New {
                self.back.push((dst.into(), PathBuf::new()));
            }
            return Ok(true);
        }
        self.verified.push((dst.into(), src.into()));
        if self.verified.len() >= 256 { self.let_go() } else { Ok(true) }
    }

    fn temp_name(&mut self, dst: &Path) -> PathBuf {
        self.temp += 1;
        dst.with_file_name(format!("{TEMP}{:x}-{}.tmp", std::process::id(), self.temp))
    }

    fn bytes_done(&self) -> u64 {
        self.q.lock().now.as_ref().map_or(0, |n| n.1.bytes)
    }

    /// Zmaže originály overených kópií. Najprv sa disk uistí, že ich má naozaj zapísané, výpadok prúdu by inak vzal oboje.
    /// Uistenie trvá aj 20 ms a platí pre celý disk, preto je jedno za dávku.
    fn let_go(&mut self) -> Step<bool> {
        let Some((last, src)) = self.verified.last().cloned() else { return Ok(true) };
        let all = std::mem::take(&mut self.verified);
        while let Err(e) = sync(&last) {
            if !self.refuse(&src, why(&e))? {
                return Ok(false);
            }
        }
        let mut gone = true;
        for (dst, src) in all {
            loop {
                unlock(&src);
                match fs::remove_file(&src) {
                    Ok(()) => break self.back.push((dst, src)),
                    Err(e) => {
                        if !self.trouble(Deed::Erase, &src, &dst, &e)? {
                            break gone = false;
                        }
                    }
                }
            }
        }
        Ok(gone)
    }

    /// `CopyFileExW` prenesie aj čas, atribúty a skryté časti súboru a dá sa pozastaviť medzi blokmi.
    fn copy(&self, src: &Path, dst: &Path, from: u64) -> io::Result<()> {
        let c = Carried { q: &self.q, from };
        let data = Some((&raw const c).cast());
        let (a, b) = (HSTRING::from(src), HSTRING::from(dst));
        unsafe { CopyFileExW(&a, &b, Some(on_copy), data, None, COPY_FILE_FAIL_IF_EXISTS) }.map_err(from_windows)
    }

    /// Porovná kópiu s originálom bajt po bajte. Priame čítanie si zápis kópie na disk vynúti samo.
    fn verify(&mut self, src: &Path, copy: &Path, from: u64) -> io::Result<()> {
        let (mut a, mut b) = (fs::File::open(src)?, uncached(copy)?);
        let (x, y) = self.blocks.get_or_insert_with(|| (block(), block()));
        let (x, y) = (bytes(x), bytes(y));
        let mut at = from;
        loop {
            let (n, m) = (fill(&mut a, x)?, fill(&mut b, y)?);
            if x[..n] != y[..m] {
                return Err(io::Error::other(tr("Kópia sa nezhoduje s originálom")));
            }
            at += n as u64;
            self.q.step(|p| p.bytes = at);
            if self.q.gate().is_err() {
                return Err(io::Error::from(io::ErrorKind::Interrupted));
            }
            if n < x.len() {
                return Ok(());
            }
        }
    }

    /// Preskočený súbor sa už neurobí, do priebehu sa započíta ako hotový.
    fn passed(&self, size: u64) {
        let size = size * if self.moves() { 2 } else { 1 };
        self.q.step(|p| (p.files, p.bytes) = (p.files + 1, p.bytes + size));
    }

    /// Zmaže iba prázdny priečinok. Čo v ňom medzitým pribudlo, ostane.
    fn drop_dir(&mut self, dir: &Path) -> Step<bool> {
        loop {
            unlock(dir);
            match fs::remove_dir(dir) {
                Ok(()) => return Ok(true),
                // Čo v ňom ostalo, sa už ohlásilo alebo medzitým pribudlo.
                Err(e) if self.moves() && code(&e) == ERROR_DIR_NOT_EMPTY => return Ok(false),
                Err(e) => {
                    if !self.trouble(Deed::Erase, dir, dir, &e)? {
                        return Ok(false);
                    }
                }
            }
        }
    }

    fn measure_all<'b>(&self, all: impl Iterator<Item = &'b PathBuf>) -> Step<Vec<PathBuf>> {
        self.q.step(|p| p.counting = true);
        let mut dirs = Vec::new();
        for p in all {
            self.q.gate()?;
            if let Ok(m) = fs::symlink_metadata(p) {
                self.measure_one(p, &m, &mut dirs)?;
            }
        }
        let twice = self.moves();
        self.q.step(|p| {
            p.counting = false;
            p.bytes_all *= if twice { 2 } else { 1 };
            (p.pace.0, p.pace.1) = (Pace::new(0), Pace::new(0));
        });
        Ok(dirs)
    }

    /// Chyby sa neriešia, ohlási ich samotná operácia. Pri mazaní si zapamätá priečinky.
    fn measure_one(&self, p: &Path, m: &Metadata, dirs: &mut Vec<PathBuf>) -> Step<()> {
        if m.is_dir() {
            self.q.gate()?;
            if self.job.what == What::Erase {
                dirs.push(p.into());
            }
            for e in fs::read_dir(p).into_iter().flatten().flatten() {
                if let Ok(m) = e.metadata() {
                    self.measure_one(&e.path(), &m, dirs)?;
                }
            }
        } else if !is_link(m) || self.job.what == What::Erase {
            self.q.step(|s| (s.files_all, s.bytes_all) = (s.files_all + 1, s.bytes_all + m.len()));
        }
        Ok(())
    }

    // --- Archívy ---

    fn unpack(&mut self) -> Step<()> {
        // Každý archív sa číta raz od začiatku, zo súvislého sa jednotlivé súbory inak vybrať nedajú.
        let mut all: Vec<(PathBuf, Vec<(String, PathBuf)>)> = Vec::new();
        for (src, dst) in &self.job.pairs {
            let Some((file, inner)) = archive::split(src) else {
                self.refuse(src, tr("Tento súbor už v archíve nie je").into())?;
                continue;
            };
            let part = (inner, long(dst));
            match all.iter_mut().find(|a| a.0 == file) {
                Some(a) => a.1.push(part),
                None => all.push((file, vec![part])),
            }
        }
        self.q.step(|p| p.counting = true);
        for (file, parts) in &all {
            self.q.gate()?;
            // Prečo sa archív nedá prečítať, povie až samotné rozbaľovanie.
            let Ok(items) = archive::index(file) else {
                self.q.step(|p| p.no_size = true);
                continue;
            };
            for i in items.iter().filter(|i| !i.dir && place(i, parts).is_some()) {
                self.q.step(|p| {
                    (p.files_all, p.bytes_all) = (p.files_all + 1, p.bytes_all + i.size.unwrap_or(0));
                    p.no_size |= i.size.is_none();
                });
            }
        }
        self.start_pace();
        for (file, parts) in &all {
            self.unpack_one(file, parts)?;
        }
        Ok(())
    }

    fn start_pace(&self) {
        self.q.step(|p| {
            p.counting = false;
            (p.pace.0, p.pace.1) = (Pace::new(0), Pace::new(0));
        });
    }

    fn unpack_one(&mut self, file: &Path, parts: &[(String, PathBuf)]) -> Step<()> {
        let zone = archive::zone(file);
        // Koľko položiek je vybavených. V archíve sa nedá vrátiť, nový pokus ide od začiatku a tieto preskočí.
        let mut past = 0;
        'open: loop {
            self.q.gate()?;
            let mut r = match Reader::open(file) {
                Ok(r) => r,
                Err(e) if self.refuse(file, e.clone())? => continue,
                Err(_) => return Ok(()),
            };
            for n in 1.. {
                self.q.gate()?;
                let item = match r.next() {
                    Ok(Some(i)) => i,
                    Ok(None) => return Ok(()),
                    Err(e) if self.refuse(file, e.clone())? => continue 'open,
                    Err(_) => return Ok(()),
                };
                if n <= past {
                    continue;
                }
                if item.path.is_none() && parts.iter().any(|p| p.0.is_empty()) {
                    self.refuse(file, tr("Súbor v archíve chce ísť mimo priečinka, vynechá sa").into())?;
                }
                let then = match place(&item, parts) {
                    Some(to) => self.unpack_item(file, &mut r, &item, &to, zone.as_deref())?,
                    None => Then::Go,
                };
                if then != Then::Again {
                    past = n;
                }
                if then != Then::Go {
                    continue 'open;
                }
            }
        }
    }

    fn unpack_item(&mut self, file: &Path, r: &mut Reader, i: &Item, to: &Path, zone: Option<&[u8]>) -> Step<Then> {
        self.name(to);
        if i.dir {
            if self.folder(to)?
                && let Some(t) = self.dirs.get_mut(to)
            {
                *t = i.time;
            }
            return Ok(Then::Go);
        }
        let size = i.size.unwrap_or(0);
        let shown = file.join(i.path.as_deref().unwrap_or_default());
        if i.link {
            self.refuse(&shown, tr("Je to odkaz na iné miesto, ten sa kopírovať nedá").into())?;
            self.passed(size);
            return Ok(Then::Go);
        }
        if i.locked && !r.zip {
            self.refuse(&shown, archive::no_cipher())?;
            self.passed(size);
            return Ok(Then::Go);
        }
        let key = i.locked;
        if key && self.no_key {
            self.skipped += 1;
            self.passed(size);
            return Ok(Then::Go);
        }
        if key && !archive::has_key() {
            return self.password(&shown, false, size);
        }
        if !to.parent().map_or(Ok(false), |d| self.folder(d))? {
            self.passed(size);
            return Ok(Then::Go);
        }
        let (to, how) = match fs::symlink_metadata(to) {
            Err(_) => (to.to_path_buf(), How::New),
            Ok(old) => match self.clash(to, Side { size, time: i.time, dir: false }, side(&old))? {
                Some(x) => x,
                None => {
                    self.passed(size);
                    return Ok(Then::Go);
                }
            },
        };
        let (tmp, from) = (self.temp_name(&to), self.bytes_done());
        let done = r.save(i, &tmp, zone, |n| {
            self.q.step(|p| p.bytes = from + n);
            self.q.gate().is_ok()
        });
        let disk = |e: io::Error| archive::Fault { text: why(&e), archive: false };
        match done.and_then(|_| rename(&tmp, &to, how == How::Over).map_err(disk)) {
            Ok(()) => {
                self.q.step(|p| p.files += 1);
                self.count += 1;
                if how == How::New {
                    self.back.push((to, PathBuf::new()));
                }
                Ok(Then::Go)
            }
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                self.q.step(|p| p.bytes = from);
                self.q.gate()?;
                if e.archive && key {
                    archive::drop_key();
                    return self.password(&shown, true, size);
                }
                let again = self.refuse(if e.archive { &shown } else { &to }, e.text)?;
                if !again {
                    self.passed(size);
                }
                Ok(if again { Then::Again } else { Then::Reopen })
            }
        }
    }

    /// Heslo si zapamätá okno skôr, než odpovie.
    fn password(&mut self, path: &Path, again: bool, size: u64) -> Step<Then> {
        if self.q.ask(Question::Password { path: plain(path), again })?.0 == Answer::Retry {
            return Ok(Then::Again);
        }
        self.no_key = true;
        self.skipped += 1;
        self.passed(size);
        Ok(Then::Reopen)
    }

    /// Vytvorí priečinok aj s chýbajúcimi nad ním. Čo pribudlo, sa dá vrátiť.
    fn folder(&mut self, dir: &Path) -> Step<bool> {
        if self.dirs.contains_key(dir) || dir.is_dir() {
            return Ok(true);
        }
        if let Some(up) = dir.parent()
            && !self.folder(up)?
        {
            return Ok(false);
        }
        loop {
            match fs::create_dir(dir) {
                Ok(()) => {
                    self.dirs.insert(dir.into(), 0);
                    self.back.push((dir.into(), PathBuf::new()));
                    return Ok(true);
                }
                Err(e) if exists(&e) && dir.is_dir() => return Ok(true),
                Err(e) => {
                    if !self.refuse(dir, why(&e))? {
                        return Ok(false);
                    }
                }
            }
        }
    }

    fn pack(&mut self) -> Step<()> {
        let Some(dst) = self.job.pairs.first().map(|p| long(&p.1)) else { return Ok(()) };
        // Vo výsledkoch hľadania sú súbory z rôznych priečinkov, v archíve ostanú tak isto.
        let root = long(&common(self.job.pairs.iter().map(|p| &p.0)));
        self.q.step(|p| p.counting = true);
        let mut all = Vec::new();
        for (src, _) in &self.job.pairs {
            self.collect(&long(src), &dst, &mut all)?;
        }
        self.start_pace();
        if all.is_empty() {
            return Ok(());
        }
        self.produce(dst, newest(&all), |me, tmp, to| me.write_archive(&all, &root, tmp, to))
    }

    /// Nový súbor. `write` ho zapíše pod dočasným názvom a vráti, koľko súborov spracoval, na miesto ide až celý.
    fn produce(
        &mut self,
        dst: PathBuf,
        new: Side,
        mut write: impl FnMut(&mut Self, &Path, &Path) -> Step<Made>,
    ) -> Step<()> {
        if !dst.parent().map_or(Ok(false), |d| self.folder(d))? {
            return Ok(());
        }
        let (to, how) = match fs::symlink_metadata(&dst) {
            Err(_) => (dst, How::New),
            Ok(old) => match self.clash(&dst, new, side(&old))? {
                Some(x) => x,
                None => return Ok(()),
            },
        };
        loop {
            let (tmp, skipped) = (self.temp_name(&to), self.skipped);
            let r = match write(self, &tmp, &to) {
                Ok(Ok(n)) => rename(&tmp, &to, how == How::Over).map(|_| n).map_err(|e| (to.clone(), why(&e))),
                Ok(Err(e)) => Err(e),
                Err(Stop) => {
                    let _ = fs::remove_file(&tmp);
                    return Err(Stop);
                }
            };
            match r {
                Ok(n) => {
                    self.count = n;
                    if how == How::New {
                        self.back.push((to, PathBuf::new()));
                    }
                    return Ok(());
                }
                Err((path, why)) => {
                    let _ = fs::remove_file(&tmp);
                    self.skipped = skipped;
                    self.q.step(|p| (p.files, p.bytes) = (0, 0));
                    if !self.refuse(&path, why)? {
                        return Ok(());
                    }
                }
            }
        }
    }

    /// Všetko, čo pôjde do archívu. Archív, ktorý sa má prepísať, doň nepatrí.
    fn collect(&mut self, p: &Path, dst: &Path, all: &mut Vec<(PathBuf, Metadata)>) -> Step<()> {
        self.q.gate()?;
        let m = loop {
            match fs::symlink_metadata(p) {
                Ok(m) => break m,
                Err(e) if self.refuse(p, why(&e))? => {}
                Err(_) => return Ok(()),
            }
        };
        if is_link(&m) {
            self.refuse(p, tr("Je to odkaz na iné miesto, ten sa kopírovať nedá").into())?;
            return Ok(());
        }
        let dir = m.is_dir();
        if !dir {
            if low(p) == low(dst) {
                return Ok(());
            }
            self.q.step(|s| (s.files_all, s.bytes_all) = (s.files_all + 1, s.bytes_all + m.len()));
        }
        all.push((p.into(), m));
        if dir {
            for n in self.children(p)?.unwrap_or_default() {
                self.collect(&p.join(n), dst, all)?;
            }
        }
        Ok(())
    }

    /// Vráti počet súborov, alebo čo sa nepodarilo. Rozpísaný súbor sa z archívu odobrať nedá, vtedy treba celý znova.
    fn write_archive(&mut self, all: &[(PathBuf, Metadata)], root: &Path, tmp: &Path, name: &Path) -> Step<Made> {
        let bad = |e: String| (name.to_path_buf(), e);
        let mut w = match Writer::new(tmp, name) {
            Ok(w) => w,
            Err(e) => return Ok(Err(bad(e))),
        };
        let (mut buf, mut count) = (vec![0; 256 << 10], 0);
        for (p, m) in all {
            self.q.gate()?;
            let short = p.strip_prefix(root).unwrap_or(p).to_string_lossy().replace('\\', "/");
            if m.is_dir() {
                if let Err(e) = w.start(&short, None, m.last_write_time()) {
                    return Ok(Err(bad(e)));
                }
                continue;
            }
            self.name(p);
            let from = self.bytes_done();
            let f = loop {
                match fs::File::open(p).and_then(|f| f.metadata().map(|m| (f, m.len(), m.last_write_time()))) {
                    Ok(f) => break Some(f),
                    Err(e) if self.refuse(p, why(&e))? => {}
                    Err(_) => break None,
                }
            };
            let Some((mut f, size, time)) = f else {
                self.passed(m.len());
                continue;
            };
            if let Err(e) = w.start(&short, Some(size), time) {
                return Ok(Err(bad(e)));
            }
            let mut done = 0;
            while done < size {
                let room = buf.len().min((size - done).try_into().unwrap_or(usize::MAX));
                let n = match f.read(&mut buf[..room]) {
                    Ok(0) => return Ok(Err((p.clone(), tr("Súbor sa počas balenia zmenil").into()))),
                    Ok(n) => n,
                    Err(e) => return Ok(Err((p.clone(), why(&e)))),
                };
                if let Err(e) = w.write(&buf[..n]) {
                    return Ok(Err(bad(e)));
                }
                done += n as u64;
                self.q.step(|p| p.bytes = from + done);
                self.q.gate()?;
            }
            if let Err(e) = w.end() {
                return Ok(Err(bad(e)));
            }
            count += 1;
            self.q.step(|p| p.files += 1);
        }
        Ok(w.close().map(|_| count).map_err(bad))
    }

    // --- Súčty a časti ---

    /// Prečíta najviac `room` bajtov, `each` ich zapíše alebo spočíta. Vráti, koľko ich bolo.
    fn pour(
        &self,
        f: &mut fs::File,
        room: u64,
        mut each: impl FnMut(&[u8]) -> io::Result<()>,
    ) -> Step<io::Result<u64>> {
        let (mut buf, from, mut done) = (vec![0; 256 << 10], self.bytes_done(), 0);
        while done < room {
            self.q.gate()?;
            let n = buf.len().min((room - done).try_into().unwrap_or(usize::MAX));
            match f.read(&mut buf[..n]).and_then(|n| each(&buf[..n]).map(|_| n)) {
                Ok(0) => break,
                Ok(n) => done += n as u64,
                Err(e) => return Ok(Err(e)),
            }
            self.q.step(|p| p.bytes = from + done);
        }
        Ok(Ok(done))
    }

    fn digest(&self, p: &Path, kind: usize) -> Step<io::Result<String>> {
        self.name(p);
        let (mut f, mut sum) = match fs::File::open(p).and_then(|f| Ok((f, Sum::new(kind)?))) {
            Ok(x) => x,
            Err(e) => return Ok(Err(e)),
        };
        let r = self.pour(&mut f, u64::MAX, |b| sum.add(b))?;
        Ok(r.and_then(|_| sum.end()).map(|s| sums::hex(&s)))
    }

    /// Súčty v tvare, ktorý číta aj `sha256sum -c`.
    fn sum(&mut self) -> Step<()> {
        let Some(dst) = self.job.pairs.first().map(|p| long(&p.1)) else { return Ok(()) };
        let (kind, root) = (sums::by_ext(&dst).unwrap_or(SHA256), dst.parent().unwrap_or(&dst).to_path_buf());
        self.q.step(|p| p.counting = true);
        let mut all = Vec::new();
        for (src, _) in &self.job.pairs {
            self.collect(&long(src), &dst, &mut all)?;
        }
        self.start_pace();
        all.retain(|f| !f.1.is_dir());
        if all.is_empty() {
            return Ok(());
        }
        self.produce(dst, newest(&all), |me, tmp, to| {
            let (mut text, mut count) = (String::new(), 0);
            for (p, m) in &all {
                let from = me.bytes_done();
                let sum = loop {
                    match me.digest(p, kind)? {
                        Ok(s) => break Some(s),
                        Err(e) => {
                            me.q.step(|p| p.bytes = from);
                            if !me.refuse(p, why(&e))? {
                                break None;
                            }
                        }
                    }
                };
                let Some(sum) = sum else {
                    me.passed(m.len());
                    continue;
                };
                let short = p.strip_prefix(&root).unwrap_or(p).to_string_lossy().replace('\\', "/");
                text += &format!("{sum} *{short}\n");
                count += 1;
                me.q.step(|p| p.files += 1);
            }
            Ok(fs::write(tmp, text).map(|_| count).map_err(|e| (to.into(), why(&e))))
        })
    }

    fn check(&mut self) -> Step<()> {
        let mut all = Vec::new();
        for (file, sum) in &self.job.pairs {
            if !sum.as_os_str().is_empty() {
                all.push((file.clone(), sum.to_string_lossy().into_owned()));
                continue;
            }
            loop {
                let why = match read_sums(file) {
                    Ok(s) if s.is_empty() => tr("V súbore nie sú žiadne kontrolné súčty").into(),
                    Ok(s) => break all.extend(s),
                    Err(e) => why(&e),
                };
                if !self.refuse(file, why)? {
                    break;
                }
            }
        }
        self.measure_all(all.iter().map(|f| &f.0))?;
        for (p, want) in all {
            let from = self.bytes_done();
            loop {
                let kind = sums::by_text(&want).unwrap_or(SHA256);
                let why = match self.digest(&long(&p), kind)? {
                    Ok(s) if s.eq_ignore_ascii_case(&want) => {
                        self.count += 1;
                        break;
                    }
                    Ok(_) => tr("Kontrolný súčet nesedí, súbor je iný alebo poškodený").into(),
                    Err(e) => why(&e),
                };
                if !self.refuse(&p, why)? {
                    break;
                }
                self.q.step(|p| p.bytes = from);
            }
            self.q.step(|p| p.files += 1);
        }
        Ok(())
    }

    /// Časti a k nim súbor so súčtom celku. Nič neprepíše a neúplnú sadu po sebe nenechá.
    fn split(&mut self, size: u64) -> Step<()> {
        let Some((src, dst)) = self.job.pairs.first().map(|p| (long(&p.0), long(&p.1))) else { return Ok(()) };
        self.measure_all(std::iter::once(&src))?;
        if !dst.parent().map_or(Ok(false), |d| self.folder(d))? {
            return Ok(());
        }
        loop {
            let mut made = Vec::new();
            let r = self.write_parts(&src, &dst, size, &mut made);
            if let Ok(Ok(n)) = r {
                self.count = n;
                self.back.extend(made.into_iter().map(|m| (m.1, PathBuf::new())));
                return Ok(());
            }
            for (tmp, to, placed) in made {
                let _ = fs::remove_file(if placed { to } else { tmp });
            }
            self.q.step(|p| (p.files, p.bytes) = (0, 0));
            if let Err((path, why)) = r?
                && !self.refuse(&path, why)?
            {
                return Ok(());
            }
        }
    }

    /// `made` je dočasný názov, správny názov a či ho už súbor má.
    fn write_parts(
        &mut self,
        src: &Path,
        dst: &Path,
        size: u64,
        made: &mut Vec<(PathBuf, PathBuf, bool)>,
    ) -> Step<Made> {
        let bad = |p: &Path, e: io::Error| Ok(Err((p.to_path_buf(), why(&e))));
        let (mut f, all) = match fs::File::open(src).and_then(|f| f.metadata().map(|m| (f, m.len()))) {
            Ok(x) => x,
            Err(e) => return bad(src, e),
        };
        let count = all.div_ceil(size.max(1));
        if count > sums::PARTS {
            return Ok(Err((src.into(), tr("Častí by bolo priveľa, zväčši ich").into())));
        }
        let mut names: Vec<PathBuf> = (1..=count).map(|n| sums::part(dst, n)).collect();
        names.push(sums::beside(dst));
        if let Some(p) = names.iter().find(|p| fs::symlink_metadata(p).is_ok()) {
            return Ok(Err((p.clone(), tr("Taký názov tu už je").into())));
        }
        let mut sum = match Sum::new(SHA256) {
            Ok(s) => s,
            Err(e) => return bad(src, e),
        };
        let zone = archive::zone(src);
        let mut left = all;
        for to in &names[..count as usize] {
            self.name(to);
            let tmp = self.temp_name(to);
            made.push((tmp.clone(), to.clone(), false));
            let mut out = match fs::File::create_new(&tmp) {
                Ok(o) => o,
                Err(e) => return bad(to, e),
            };
            let room = left.min(size);
            match self.pour(&mut f, room, |b| sum.add(b).and_then(|_| out.write_all(b)))? {
                Ok(n) if n == room => left -= n,
                Ok(_) => return Ok(Err((src.into(), tr("Súbor sa medzitým zmenil").into()))),
                Err(e) => return bad(to, e),
            }
            archive::mark(&tmp, zone.as_deref());
        }
        let list = &names[count as usize];
        let tmp = self.temp_name(list);
        made.push((tmp.clone(), list.clone(), false));
        let text = |s: Vec<u8>| format!("{} *{}\n", sums::hex(&s), dst.file_name().unwrap_or_default().display());
        if let Err(e) = sum.end().and_then(|s| fs::write(&tmp, text(s))) {
            return bad(list, e);
        }
        for (tmp, to, placed) in made {
            if let Err(e) = rename(tmp, to, false) {
                return bad(to, e);
            }
            *placed = true;
        }
        self.q.step(|p| p.files += 1);
        Ok(Ok(count as usize))
    }

    /// Ak je pri častiach súčet celku, spojený súbor sa na miesto dostane, iba keď sedí.
    fn join(&mut self) -> Step<()> {
        let Some((src, dst)) = self.job.pairs.first().map(|p| (long(&p.0), long(&p.1))) else { return Ok(()) };
        let parts = loop {
            match sums::parts(&src) {
                Ok(p) => break p,
                Err(why) => {
                    if !self.refuse(&src, why)? {
                        return Ok(());
                    }
                }
            }
        };
        let mut all = Vec::new();
        for p in &parts {
            self.collect(p, &dst, &mut all)?;
        }
        self.start_pace();
        // Bez preskočenej časti by vznikol poškodený súbor.
        if all.len() != parts.len() {
            return Ok(());
        }
        self.produce(dst, newest(&all), |me, tmp, to| {
            let bad = |p: &Path, e: io::Error| Ok(Err((p.to_path_buf(), why(&e))));
            let list = sums::beside(&src);
            let want = match read_sums(&list) {
                Ok(s) => s.into_iter().find(|s| low(&s.0) == low(&src)),
                Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                Err(e) => return bad(&list, e),
            };
            let (mut out, mut sum) = match fs::File::create_new(tmp).and_then(|f| Ok((f, Sum::new(SHA256)?))) {
                Ok(x) => x,
                Err(e) => return bad(to, e),
            };
            for (p, m) in &all {
                me.name(p);
                let r = match fs::File::open(p) {
                    Ok(mut f) => me.pour(&mut f, u64::MAX, |b| sum.add(b).and_then(|_| out.write_all(b)))?,
                    Err(e) => Err(e),
                };
                match r {
                    Ok(n) if n == m.len() => me.q.step(|p| p.files += 1),
                    Ok(_) => return Ok(Err((p.clone(), tr("Súbor sa medzitým zmenil").into()))),
                    Err(e) => return bad(p, e),
                }
            }
            // Stačí jedna časť z internetu, z viacerých platí najprísnejšia. Bez toho by Windows pred súborom nevaroval.
            let zone = parts.iter().filter_map(|p| archive::zone(p)).max_by_key(|z| archive::zone_id(z));
            archive::mark(tmp, zone.as_deref());
            match sum.end() {
                Ok(s) if want.is_none_or(|w| w.1.eq_ignore_ascii_case(&sums::hex(&s))) => Ok(Ok(all.len())),
                Ok(_) => Ok(Err((to.into(), tr("Kontrolný súčet nesedí, niektorá časť je poškodená").into()))),
                Err(e) => bad(to, e),
            }
        })
    }

    // --- Mazanie ---

    fn recycle(&mut self) -> Step<()> {
        let files: Vec<PathBuf> = self.job.pairs.iter().map(|p| p.0.clone()).collect();
        let all = files.len() as u64;
        self.q.step(|p| p.files_all = all);
        let q = self.q.clone();
        let go = move || {
            q.step(|p| p.files = (p.files + 1).min(all));
            q.gate().is_ok()
        };
        let fates = shell::recycle(HWND(self.q.to.0 as _), &files, Arc::new(go));
        for (p, f) in files.into_iter().zip(fates) {
            match f {
                Fate::Done(to) => {
                    self.count += 1;
                    if !to.as_os_str().is_empty() {
                        self.back.push((to, p));
                    }
                }
                Fate::NoBin => self.no_bin.push(p),
                Fate::Failed(e) => {
                    let why = Some(e.message()).filter(|m| !m.is_empty());
                    let why = why.unwrap_or_else(|| tr("Súbor používa iná appka alebo sa nedá zmazať").into());
                    if self.refuse(&p, why)? {
                        let still = self.again(p);
                        self.no_bin.extend(still);
                    }
                }
                Fate::Untouched => {}
            }
        }
        self.q.gate()
    }

    /// Druhý pokus o jeden súbor, vráti ho, ak sa do Koša dať nedá.
    fn again(&mut self, p: PathBuf) -> Option<PathBuf> {
        match shell::recycle(HWND(self.q.to.0 as _), std::slice::from_ref(&p), Arc::new(|| true)).remove(0) {
            Fate::Done(to) => {
                self.count += 1;
                self.back.push((to, p));
            }
            Fate::NoBin => return Some(p),
            _ => self.skipped += 1,
        }
        None
    }

    fn erase_all(&mut self) -> Step<()> {
        let all: Vec<PathBuf> = self.job.pairs.iter().map(|p| long(&p.0)).collect();
        let dirs = self.measure_all(all.iter())?;
        // Pri mazaní na veľkosti nezáleží.
        self.q.step(|p| p.bytes_all = 0);
        self.sweep(&all, &dirs)?;
        for p in &all {
            self.count += usize::from(self.erase(p)?);
        }
        Ok(())
    }

    /// Súbory v priečinkoch zmaže naraz viacerými vláknami, Windows a antivírus ich tak vybavia rýchlejšie.
    /// Čo nejde, nechá tak: `erase` to potom skúsi po jednom a opýta sa.
    fn sweep(&self, tops: &[PathBuf], dirs: &[PathBuf]) -> Step<()> {
        let (q, next) = (&self.q, AtomicUsize::new(0));
        let n = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8).min(dirs.len());
        std::thread::scope(|s| {
            for _ in 0..n {
                s.spawn(|| {
                    while let Some(d) = dirs.get(next.fetch_add(1, SeqCst)) {
                        let Some(held) = hold(tops, d) else { continue };
                        for e in fs::read_dir(d).into_iter().flatten().flatten() {
                            if q.gate().is_err() {
                                return;
                            }
                            let Ok(m) = e.metadata() else { continue };
                            if !m.is_dir() && remove_in(&held, &e.file_name()).is_ok() {
                                q.step(|p| p.files += 1);
                            }
                        }
                    }
                });
            }
        });
        q.gate()
    }

    fn erase(&mut self, p: &Path) -> Step<bool> {
        self.q.gate()?;
        self.name(p);
        loop {
            let m = match fs::symlink_metadata(p) {
                Ok(m) => m,
                Err(e) => {
                    if self.trouble(Deed::Erase, p, p, &e)? {
                        continue;
                    }
                    return Ok(false);
                }
            };
            // Z odkazu sa zmaže iba odkaz, nikdy nie to, kam vedie.
            if m.is_dir() {
                let Some(names) = self.children(p)? else { return Ok(false) };
                let mut all = true;
                for n in names {
                    all &= self.erase(&p.join(n))?;
                }
                return Ok(all && self.drop_dir(p)?);
            }
            match remove(p, &m) {
                Ok(()) => {
                    self.q.step(|p| p.files += 1);
                    return Ok(true);
                }
                Err(e) => {
                    if !self.trouble(Deed::Erase, p, p, &e)? {
                        return Ok(false);
                    }
                }
            }
        }
    }

    // --- Správca ---

    fn finish_as_admin(&mut self) {
        if self.denied.is_empty() {
            return;
        }
        let mut all = std::mem::take(&mut self.denied);
        // Ten istý chýbajúci priečinok môže chcieť viac súborov.
        let mut made: Vec<PathBuf> = Vec::new();
        all.retain(|(deed, _, dst)| {
            let again = *deed == Deed::Folder && made.contains(dst);
            if *deed == Deed::Folder {
                made.push(dst.clone());
            }
            !again
        });
        if self.moves() {
            // Aj tu platí, že originál sa zmaže až po overení kópie.
            for (deed, src, dst) in &mut all {
                if *deed == Deed::Move && !same_disk(src, dst) {
                    *deed = Deed::Copy;
                }
            }
        }
        let fates = shell::as_admin(HWND(self.q.to.0 as _), &all);
        for ((deed, src, _), f) in all.into_iter().zip(fates) {
            let Fate::Done(to) = f else {
                self.skipped += usize::from(deed != Deed::Folder);
                continue;
            };
            let to = long(&to);
            let done = match deed {
                Deed::Copy if self.moves() => self.take_verified(&src, &to),
                _ => true,
            };
            match deed {
                Deed::Folder => continue,
                _ if !done => self.skipped += 1,
                Deed::Erase => {}
                Deed::Copy if !self.moves() => self.back.push((to, PathBuf::new())),
                _ => self.back.push((to, src.clone())),
            }
            let top = self.job.pairs.iter().any(|p| long(&p.0) == src);
            self.count += usize::from(done && top);
        }
    }

    /// Kópiu spravil Windows. Originál sa zmaže, iba kde je kópia rovnaká.
    fn take_verified(&mut self, src: &Path, copy: &Path) -> bool {
        let Ok(m) = fs::symlink_metadata(src) else { return false };
        if !m.is_dir() {
            unlock(src);
            return !is_link(&m) && self.equal(src, copy).unwrap_or(false) && fs::remove_file(src).is_ok();
        }
        let Ok(names) = fs::read_dir(src) else { return false };
        let names: Vec<_> = names.flatten().map(|e| e.file_name()).collect();
        // Všetky, aj keď niektorý nesedí.
        let bad = names.iter().filter(|n| !self.take_verified(&src.join(n), &copy.join(n))).count();
        bad == 0 && fs::remove_dir(src).is_ok()
    }

    /// Kópia v chránenom priečinku sa nedá otvoriť na zápis, preto sa iba prečíta z disku.
    fn equal(&mut self, a: &Path, b: &Path) -> io::Result<bool> {
        let (mut a, mut b) = (fs::File::open(a)?, uncached(b)?);
        let (x, y) = self.blocks.get_or_insert_with(|| (block(), block()));
        let (x, y) = (bytes(x), bytes(y));
        loop {
            let (n, m) = (fill(&mut a, x)?, fill(&mut b, y)?);
            if x[..n] != y[..m] || n < x.len() {
                return Ok(x[..n] == y[..m]);
            }
        }
    }
}

/// Súčty zo súboru, každý so svojou cestou.
fn read_sums(list: &Path) -> io::Result<Vec<(PathBuf, String)>> {
    // Zoznam súčtov má najviac pár megabajtov, omylom vybratý film sa čítať nebude.
    let mut b = Vec::new();
    fs::File::open(long(list))?.take(16 << 20).read_to_end(&mut b)?;
    let head = [b.first().copied().unwrap_or(0), b.get(1).copied().unwrap_or(0)];
    Ok(sums::parse(&String::from_utf8_lossy(&decode(&b, head, true)), list))
}

/// Čo sa o novom súbore povie, ak má niečo prepísať.
fn newest(all: &[(PathBuf, Metadata)]) -> Side {
    let time = all.iter().map(|f| f.1.last_write_time()).max().unwrap_or(0);
    Side { size: all.iter().map(|f| f.1.len()).sum(), time, dir: false }
}

/// Kam položka archívu patrí. `None` = nikto ju nechce, alebo je jej cesta nebezpečná.
fn place(i: &Item, parts: &[(String, PathBuf)]) -> Option<PathBuf> {
    let path = i.path.as_deref()?;
    let one = |(inner, to): &(String, PathBuf)| match archive::under(path, inner)? {
        "" => Some(to.clone()),
        rest => Some(to.join(rest)),
    };
    parts.iter().find_map(one)
}

fn dir_time(dir: &Path, t: std::time::SystemTime) {
    if let Ok(f) = OpenOptions::new().write(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0).open(dir) {
        let _ = f.set_times(fs::FileTimes::new().set_modified(t));
    }
}

/// Nový priečinok dostane čas a atribúty pôvodného, bez nich by stratil aj vlastnú ikonu.
fn like(dir: &Path, m: &Metadata) {
    if let Ok(t) = m.modified() {
        dir_time(dir, t);
    }
    let keep = FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0 | FILE_ATTRIBUTE_READONLY.0;
    let a = m.file_attributes() & keep;
    if a != 0 {
        unsafe { _ = SetFileAttributesW(&HSTRING::from(dir), FILE_FLAGS_AND_ATTRIBUTES(a)) };
    }
}

/// Po vrátení z Koša ostane jeho záznam o súbore, bez neho by Kôš ukazoval niečo, čo v ňom nie je.
fn forget_binned(p: &Path) {
    let in_bin = p.components().any(|c| c.as_os_str().eq_ignore_ascii_case("$Recycle.Bin"));
    if let Some(rest) = p.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_prefix("$R"))
        && in_bin
    {
        let _ = fs::remove_file(p.with_file_name(format!("$I{rest}")));
    }
}

/// Premenovanie alebo nový priečinok, na ktorý sa nečaká vo fronte. `Err` je text pre človeka, prázdny = zrušil to sám.
pub fn quick(owner: HWND, deed: Deed, from: &Path, to: &Path) -> Result<(), String> {
    if remote::is(to) {
        let r = match deed {
            Deed::Folder => remote::with(to, |s, p| s.mkdir(p)),
            _ => remote::rename(from, to, false),
        };
        return r.map_err(|e| why(&e));
    }
    let (a, b) = (long(from), long(to));
    // Bez zmeny názvu by Windows vrátil úspech.
    let r = if deed == Deed::Folder { fs::create_dir(&b) } else { rename(&a, &b, false) };
    match r {
        Ok(()) => Ok(()),
        Err(e) if exists(&e) => Err(tr("Taký názov tu už je").into()),
        Err(e) if denied(&e) && !owner.is_invalid() => unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let f = shell::as_admin(owner, &[(deed, a, b)]).remove(0);
            CoUninitialize();
            if matches!(f, Fate::Done(_)) { Ok(()) } else { Err(String::new()) }
        },
        Err(e) => Err(why(&e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::fs::symlink_dir;

    pub(super) struct Temp(pub(super) PathBuf);

    impl Temp {
        pub(super) fn new(name: &str) -> Self {
            let d = std::env::temp_dir().join(format!("ostro-praca-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&d);
            fs::create_dir_all(&d).unwrap();
            Self(d.canonicalize().map(|p| plain(&p)).unwrap())
        }

        pub(super) fn put(&self, name: &str, text: &str) -> PathBuf {
            let p = self.0.join(name);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, text).unwrap();
            p
        }

        pub(super) fn at(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }

        pub(super) fn get(&self, name: &str) -> Option<String> {
            fs::read_to_string(self.0.join(name)).ok()
        }

        /// Všetko, čo v priečinku je, na porovnanie pred a po.
        pub(super) fn all(&self) -> Vec<String> {
            fn walk(d: &Path, root: &Path, out: &mut Vec<String>) {
                for e in fs::read_dir(d).unwrap().flatten() {
                    out.push(e.path().strip_prefix(root).unwrap().to_string_lossy().into_owned());
                    if e.file_type().unwrap().is_dir() {
                        walk(&e.path(), root, out);
                    }
                }
            }
            let mut v = Vec::new();
            walk(&self.0, &self.0, &mut v);
            v.sort();
            v
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Spustí program a počká naň. Nie cez `Command`, ten by zdedil archívy otvorené v iných testoch a držal ich.
    fn outside(exe: &str, args: &str) -> bool {
        use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
        use windows::Win32::UI::Shell::*;
        let exe = HSTRING::from(crate::apps::system_dir().join(exe).as_path());
        let args = HSTRING::from(args);
        let mut i = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            lpFile: windows::core::PCWSTR(exe.as_ptr()),
            lpParameters: windows::core::PCWSTR(args.as_ptr()),
            ..Default::default()
        };
        let mut code = 1;
        unsafe {
            ShellExecuteExW(&mut i).unwrap();
            WaitForSingleObject(i.hProcess, 20_000);
            GetExitCodeProcess(i.hProcess, &mut code).unwrap();
            CloseHandle(i.hProcess).unwrap();
        }
        code == 0
    }

    pub(super) fn junction(link: &Path, to: &Path) {
        assert!(outside("cmd.exe", &format!("/c mklink /J \"{}\" \"{}\"", link.display(), to.display())));
    }

    /// Spraví úlohu a na otázky odpovedá po poradí.
    pub(super) fn run(job: Job, answers: &[(Answer, bool)]) -> (Done, Vec<Question>) {
        let q = Queue::new(HWND::default(), 0);
        q.add(job);
        let (mut asked, mut answers, from) = (Vec::new(), answers.iter(), Instant::now());
        loop {
            if let Some((id, a)) = q.view().ask
                && asked.last().is_none_or(|l: &(u64, _)| l.0 != id)
            {
                asked.push((id, a));
                let (a, all) = *answers.next().unwrap_or(&(Answer::Stop, false));
                q.answer(id, a, all);
            }
            if let Some(d) = q.done().pop() {
                return (d, asked.into_iter().map(|a| a.1).collect());
            }
            assert!(from.elapsed() < Duration::from_secs(20), "úloha neskončila");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Presun, ktorý sa správa ako na iný disk: skopírovať, overiť, zmazať.
    fn far_move(files: &[PathBuf], to: &Path, answers: &[(Answer, bool)]) -> (Done, bool) {
        let job = Job::into_dir(What::Move, files, to);
        let q = Queue::new(HWND::default(), 0);
        q.0.lock().now = Some((1, Progress::new(What::Move, false)));
        let answers = answers.to_vec();
        let t = {
            let q = q.clone();
            std::thread::spawn(move || {
                for (a, all) in answers {
                    while q.view().ask.is_none() {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    let id = q.view().ask.unwrap().0;
                    q.answer(id, a, all);
                    while q.view().ask.is_some_and(|x| x.0 == id) {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
            })
        };
        let mut r = Run::new(q.0.clone(), &job);
        let mut all = true;
        for (a, b) in &job.pairs {
            all &= r.carry(&long(a), &long(b)).unwrap();
        }
        all &= r.let_go().unwrap();
        let back = std::mem::take(&mut r.back);
        t.join().unwrap();
        let back = Some(Job { what: What::Move, pairs: back, undo: true, seen: vec![] });
        let (count, skipped) = (r.count, r.skipped);
        (
            Done {
                what: What::Move,
                undo: false,
                count,
                skipped,
                stopped: false,
                back,
                renamed: vec![],
                no_bin: vec![],
            },
            all,
        )
    }

    #[test]
    fn copy_keeps_everything_and_undo_takes_it_away() {
        let t = Temp::new("kopia");
        t.put("a/x/1.txt", "jeden");
        t.put("a/prázdny.", "");
        let ro = t.put("a/iba čítať.txt", "r");
        let mut p = fs::metadata(&ro).unwrap().permissions();
        p.set_readonly(true);
        fs::set_permissions(&ro, p).unwrap();
        fs::create_dir(t.at("a/nič")).unwrap();
        fs::write(long(&t.at("a/bodka.")), "s bodkou").unwrap();
        let (d, asked) = run(Job::into_dir(What::Copy, &[t.at("a")], &t.at("b/nový")), &[]);
        assert!(asked.is_empty() && !d.stopped && (d.count, d.skipped) == (1, 0));
        assert_eq!(t.get("b/nový/a/x/1.txt").unwrap(), "jeden");
        assert_eq!(fs::read_to_string(long(&t.at("b/nový/a/bodka."))).unwrap(), "s bodkou");
        assert!(
            t.at("b/nový/a/nič").is_dir()
                && fs::metadata(t.at("b/nový/a/iba čítať.txt")).unwrap().permissions().readonly()
        );
        let time = |p: &str| fs::metadata(t.at(p)).unwrap().modified().unwrap();
        assert_eq!((time("a"), time("a/x/1.txt")), (time("b/nový/a"), time("b/nový/a/x/1.txt")));
        // Vrátenie sa týka iba priečinka, ktorý pribudol, nie každého súboru v ňom.
        let back = d.back.unwrap();
        assert_eq!((back.what, back.pairs.len(), back.undo), (What::Bin, 1, true));
        assert_eq!(plain(&back.pairs[0].0), t.at("b/nový/a"));
        assert!(t.all().iter().all(|n| !n.contains("~ostro")));
    }

    #[test]
    fn nothing_is_overwritten_without_an_answer() {
        let t = Temp::new("otazky");
        for n in ["1", "2", "3", "4", "5"] {
            t.put(&format!("a/{n}.txt"), "nový");
            t.put(&format!("b/{n}.txt"), "pôvodný");
        }
        t.put("a/6.txt", "nový");
        fs::create_dir(t.at("b/6.txt")).unwrap();
        let files: Vec<_> = (1..=6).map(|n| t.at(&format!("a/{n}.txt"))).collect();
        let copy = || Job::into_dir(What::Copy, &files, &t.at("b"));
        let before = t.all();
        let (d, asked) = run(copy(), &[(Answer::Stop, false)]);
        assert!(d.stopped && asked.len() == 1 && d.back.is_none() && t.all() == before);
        assert_eq!(t.get("b/1.txt").unwrap(), "pôvodný");
        let answers = [
            (Answer::Skip, false),
            (Answer::Both, false),
            (Answer::Newer, false),
            (Answer::Over, true),
            (Answer::Over, true),
        ];
        let (d, asked) = run(copy(), &answers);
        // Štvrtá odpoveď platila aj pre piaty súbor, priečinok sa však prepísať nedá a pýta sa znova.
        assert_eq!((asked.len(), d.skipped), (5, 3));
        assert!(matches!(&asked[4], Question::Exists { old, .. } if old.dir));
        let got: Vec<_> = (1..=5).map(|n| t.get(&format!("b/{n}.txt")).unwrap()).collect();
        assert_eq!(got, ["pôvodný", "pôvodný", "pôvodný", "nový", "nový"]);
        assert_eq!(t.get("b/2 (2).txt").unwrap(), "nový");
        assert!(t.at("b/6.txt").is_dir());
        // Prepísané sa vrátiť nedá, do Koša ide iba to, čo pribudlo.
        let back: Vec<_> = d.back.unwrap().pairs.iter().map(|p| plain(&p.0)).collect();
        assert_eq!(back, [t.at("b/2 (2).txt")]);
    }

    #[test]
    fn sync_overwrites_only_what_it_was_given() {
        let t = Temp::new("sync");
        t.put("l/a.txt", "nový");
        t.put("r/a.txt", "starý");
        t.put("l/iba/x.txt", "x");
        t.put("r/iné.txt", "ostane");
        let was = |n: &str| Some(side(&fs::metadata(t.at(n)).unwrap()));
        let seen = vec![was("r/a.txt"), None];
        let pairs = ["a.txt", "iba"].map(|n| (t.at("l").join(n), t.at("r").join(n))).to_vec();
        let (d, asked) = run(Job { what: What::Sync, pairs: pairs.clone(), undo: false, seen: seen.clone() }, &[]);
        assert!(asked.is_empty() && (d.count, d.skipped) == (2, 0));
        assert_eq!((t.get("r/a.txt").unwrap(), t.get("r/iba/x.txt").unwrap()), ("nový".into(), "x".into()));
        assert_eq!((t.get("l/a.txt").unwrap(), t.get("r/iné.txt").unwrap()), ("nový".into(), "ostane".into()));
        // Späť sa dá vziať iba to, čo pribudlo.
        let back: Vec<_> = d.back.unwrap().pairs.iter().map(|p| plain(&p.0)).collect();
        assert_eq!(back, [t.at("r/iba")]);
        // Cieľ sa od porovnania zmenil alebo pribudol, súhlas s prepísaním preň neplatí.
        t.put("r/a.txt", "zmenený po porovnaní");
        let one = |seen| Job { what: What::Sync, pairs: pairs[..1].to_vec(), undo: false, seen };
        for seen in [seen[..1].to_vec(), vec![None]] {
            let (d, asked) = run(one(seen), &[(Answer::Skip, false)]);
            assert!(matches!(asked[..], [Question::Exists { .. }]) && d.skipped == 1);
            assert_eq!(t.get("r/a.txt").unwrap(), "zmenený po porovnaní");
        }
        t.put("l/iba/x.txt", "novší");
        let pairs = vec![(t.at("l/iba"), t.at("r/iba"))];
        let (_, asked) = run(Job { what: What::Sync, pairs, undo: false, seen: vec![] }, &[(Answer::Skip, false)]);
        assert_eq!((asked.len(), t.get("r/iba/x.txt").unwrap()), (1, "x".into()));
    }

    #[test]
    fn sums_find_a_changed_file() {
        let t = Temp::new("sucty");
        t.put("d/a.txt", "abc");
        t.put("d/ž ý/b.txt", "");
        let list = t.at("d/s.sha256");
        let files = [t.at("d/a.txt"), t.at("d/ž ý")];
        let make = || Job {
            what: What::Sum,
            pairs: files.iter().map(|f| (f.clone(), list.clone())).collect(),
            undo: false,
            seen: vec![],
        };
        let (d, asked) = run(make(), &[]);
        assert!(asked.is_empty() && d.count == 2);
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let text = t.get("d/s.sha256").unwrap();
        assert!(text.starts_with(&format!("{abc} *a.txt\n")) && text.contains(" *ž ý/b.txt\n"), "{text}");
        let check = || Job::remove(What::Check, std::slice::from_ref(&list));
        assert_eq!((run(check(), &[]).0.count, run(check(), &[]).1.len()), (2, 0));
        // Existujúci zoznam sa neprepíše bez otázky.
        let (_, asked) = run(make(), &[(Answer::Skip, false)]);
        assert!(matches!(asked[..], [Question::Exists { .. }]) && t.get("d/s.sha256").unwrap() == text);
        t.put("d/a.txt", "abd");
        fs::remove_file(t.at("d/ž ý/b.txt")).unwrap();
        let (d, asked) = run(check(), &[(Answer::Skip, false), (Answer::Skip, false)]);
        assert_eq!((d.count, d.skipped, asked.len()), (0, 2, 2));
        // Súčet vložený z internetu, tu veľkými písmenami.
        let given = |text: &str| {
            let sum = PathBuf::from(abc.to_uppercase());
            run(
                Job { what: What::Check, pairs: vec![(t.put("d/c", text), sum)], undo: false, seen: vec![] },
                &[(Answer::Skip, false)],
            )
            .0
            .count
        };
        assert_eq!((given("abc"), given("abcd")), (1, 0));
    }

    #[test]
    fn parts_join_back_or_not_at_all() {
        let t = Temp::new("casti");
        let whole: String = (0..100_000).map(|i| format!("{i:09}\n")).collect();
        let src = t.put("a/v.bin", &whole);
        let split = || Job {
            what: What::Split(300_000),
            pairs: vec![(src.clone(), t.at("b/v.bin"))],
            undo: false,
            seen: vec![],
        };
        let (d, asked) = run(split(), &[]);
        // Aj priečinok je nový, späť sa berie celý.
        assert_eq!((asked, d.count, d.back.map(|b| b.pairs.len())), (vec![], 4, Some(1)));
        assert_eq!(
            t.all(),
            ["a", "a\\v.bin", "b", "b\\v.bin.001", "b\\v.bin.002", "b\\v.bin.003", "b\\v.bin.004", "b\\v.bin.sha256"]
        );
        // Druhýkrát by prepísal hotové časti.
        let before = t.all();
        assert!(run(split(), &[(Answer::Skip, false)]).0.skipped == 1 && t.all() == before);
        let join =
            |to: &str| Job { what: What::Join, pairs: vec![(t.at("b/v.bin"), t.at(to))], undo: false, seen: vec![] };
        let (d, asked) = run(join("c/v.bin"), &[]);
        assert!(asked.is_empty() && d.count == 4 && t.get("c/v.bin").unwrap() == whole);
        // Značka z internetu prejde na časti aj späť, stačí jedna a platí najprísnejšia.
        let zone = |n: &str| archive::zone(&t.at(n)).map(|z| archive::zone_id(&z));
        assert_eq!(zone("c/v.bin"), None);
        archive::mark(&t.at("b/v.bin.001"), Some(b"[ZoneTransfer]\r\nZoneId=3\r\n"));
        archive::mark(&t.at("b/v.bin.003"), Some(b"[ZoneTransfer]\r\nZoneId=4\r\n"));
        run(join("c/2.bin"), &[]);
        assert_eq!(zone("c/2.bin"), Some(4));
        let marked =
            Job { what: What::Split(300_000), pairs: vec![(t.at("c/2.bin"), t.at("d/2"))], undo: false, seen: vec![] };
        run(marked, &[]);
        assert_eq!([zone("d/2.001"), zone("d/2.004")], [Some(4); 2]);
        let (_, asked) = run(join("a/v.bin"), &[(Answer::Skip, false)]);
        assert!(matches!(asked[..], [Question::Exists { .. }]));
        // Poškodená a potom chýbajúca časť: spojený súbor nevznikne a nič po ňom neostane.
        t.put("b/v.bin.002", &"x".repeat(300_000));
        let before = t.all();
        assert!(run(join("a/zlý.bin"), &[(Answer::Skip, false)]).0.skipped == 1 && t.all() == before);
        fs::remove_file(t.at("b/v.bin.002")).unwrap();
        let before = t.all();
        assert!(run(join("a/zlý.bin"), &[(Answer::Skip, false)]).0.skipped == 1 && t.all() == before);
    }

    #[test]
    fn copy_beside_and_into_itself() {
        let t = Temp::new("vedla");
        t.put("a/foto.tar.gz", "x");
        t.put("a/.nastavenia", "x");
        fs::create_dir(t.at("a/v1.2")).unwrap();
        let files = ["a/foto.tar.gz", "a/.nastavenia", "a/v1.2"].map(|n| t.at(n));
        let (d, asked) = run(Job::into_dir(What::Copy, &files, &t.at("a")), &[]);
        assert!(asked.is_empty() && d.count == 3);
        assert!(
            t.at("a/foto.tar (2).gz").is_file() && t.at("a/.nastavenia (2)").is_file() && t.at("a/v1.2 (2)").is_dir()
        );
        // Presun na to isté miesto nič nespraví a nič nestratí.
        let before = t.all();
        let (d, asked) = run(Job::into_dir(What::Move, &files, &t.at("a")), &[]);
        assert!(asked.is_empty() && d.skipped == 0 && t.all() == before);
        assert!(!far_move(&files, &t.at("a"), &[]).1 && t.all() == before);
        for what in [What::Copy, What::Move] {
            let (d, asked) = run(Job::into_dir(what, &[t.at("a")], &t.at("a/v1.2/hlbšie")), &[(Answer::Skip, false)]);
            assert!(matches!(asked[0], Question::Trouble { .. }) && d.skipped == 1 && t.all() == before);
        }
    }

    #[test]
    fn move_merges_and_undo_returns_it() {
        let t = Temp::new("presun");
        t.put("a/d/1.txt", "1");
        t.put("a/d/2.txt", "nový");
        t.put("a/d/x/3.txt", "3");
        t.put("b/d/2.txt", "pôvodný");
        t.put("a/sám.txt", "s");
        let before = t.all();
        let files = [t.at("a/d"), t.at("a/sám.txt")];
        let (d, asked) = run(Job::into_dir(What::Move, &files, &t.at("b")), &[(Answer::Skip, false)]);
        assert_eq!((asked.len(), d.skipped, d.count), (1, 1, 1));
        // Preskočený súbor ostal na mieste, aj s priečinkom.
        assert_eq!((t.get("a/d/2.txt").unwrap(), t.get("b/d/2.txt").unwrap()), ("nový".into(), "pôvodný".into()));
        assert!(t.at("b/d/x/3.txt").is_file() && !t.at("a/d/1.txt").exists());
        let (d, asked) = run(d.back.unwrap(), &[]);
        assert!(asked.is_empty() && d.back.is_none() && t.all() == before);
    }

    #[test]
    fn move_to_another_disk_checks_the_copy() {
        let t = Temp::new("disk");
        let big: String = (0..300_000).map(|i| format!("{i:07}\n")).collect();
        t.put("a/d/veľký.bin", &big);
        t.put("a/d/prázdny.txt", "");
        t.put("a/d/x/3.txt", "3");
        let ro = t.put("a/d/iba čítať.txt", "r");
        unsafe { SetFileAttributesW(&HSTRING::from(ro.as_path()), FILE_ATTRIBUTE_READONLY).unwrap() };
        let before = t.all();
        fs::create_dir(t.at("b")).unwrap();
        let (d, all) = far_move(&[t.at("a/d")], &t.at("b"), &[]);
        assert!(all && !t.at("a/d").exists());
        assert!(t.get("b/d/veľký.bin").unwrap() == big && t.get("b/d/prázdny.txt").unwrap().is_empty());
        assert!(fs::metadata(t.at("b/d/iba čítať.txt")).unwrap().permissions().readonly());
        let back = d.back.unwrap();
        assert_eq!(back.pairs.len(), 1);
        run(back, &[]);
        fs::remove_dir(t.at("b")).unwrap();
        assert_eq!(t.all(), before);
    }

    #[test]
    fn original_that_cannot_be_deleted_stays() {
        let t = Temp::new("ostava");
        let a = t.put("a/d/1.txt", "1");
        t.put("a/d/2.txt", "2");
        fs::create_dir(t.at("b")).unwrap();
        // Čítať sa dá, zmazať nie.
        let f = OpenOptions::new().read(true).share_mode(1).open(&a).unwrap();
        let (d, all) = far_move(&[t.at("a/d")], &t.at("b"), &[(Answer::Skip, false)]);
        assert!(!all && d.skipped == 1 && a.exists() && !t.at("a/d/2.txt").exists());
        assert_eq!((t.get("b/d/1.txt").unwrap(), t.get("b/d/2.txt").unwrap()), ("1".into(), "2".into()));
        // Vrátiť treba iba to, čo sa naozaj presunulo.
        assert_eq!(d.back.unwrap().pairs.len(), 1);
        drop(f);
    }

    #[test]
    fn damaged_copy_keeps_the_original() {
        let t = Temp::new("poskodena");
        let text = "a".repeat(BLOCK + 5000);
        let a = t.put("a.bin", &text);
        let job = Job::into_dir(What::Move, &[], &t.0);
        let q = Queue::new(HWND::default(), 0);
        let mut r = Run::new(q.0.clone(), &job);
        for (bad, ok) in [
            (text.clone(), true),
            (text.clone() + "b", false),
            (text[1..].into(), false),
            (text[1..].to_string() + "b", false),
        ] {
            let b = t.put("b.bin", &bad);
            assert_eq!((r.verify(&a, &b, 0).is_ok(), r.equal(&a, &b).unwrap()), (ok, ok));
            assert_eq!(r.take_verified(&a, &b), ok);
            assert_eq!(a.exists(), !ok);
            t.put("a.bin", &text);
        }
    }

    #[test]
    fn locked_file_can_be_retried_or_skipped() {
        let t = Temp::new("zamknuty");
        let a = t.put("a/1.txt", "x");
        t.put("a/2.txt", "y");
        // Zdieľanie 0: nikto iný ho neotvorí.
        let lock = || OpenOptions::new().read(true).share_mode(0).open(&a).unwrap();
        let f = lock();
        let files = [a.clone(), t.at("a/2.txt")];
        let (d, asked) =
            run(Job::into_dir(What::Copy, &files, &t.at("b")), &[(Answer::Retry, false), (Answer::Skip, false)]);
        assert!(asked.len() == 2 && (d.count, d.skipped) == (1, 1));
        assert!(matches!(&asked[0], Question::Trouble { path, why } if *path == a && !why.is_empty()));
        let (d, _) = run(Job::remove(What::Erase, &[t.at("a")]), &[(Answer::Skip, true)]);
        assert!(d.count == 0 && a.exists() && !t.at("a/2.txt").exists());
        drop(f);
        let (d, asked) = run(Job::remove(What::Erase, &[t.at("a")]), &[]);
        assert!(asked.is_empty() && d.count == 1 && !t.at("a").exists());
    }

    #[test]
    fn swept_folders_are_checked_again() {
        let t = Temp::new("zametanie");
        t.put("cudzie/sub/drahe.txt", "x");
        t.put("a/vlastne.txt", "x");
        junction(&t.at("a").join("odkaz"), &t.at("cudzie"));
        let top = [long(&t.at("a"))];
        // Priečinok, ktorý sa po spočítaní zmenil na odkaz, aj priečinok pod takým.
        assert!(hold(&top, &long(&t.at("a/odkaz"))).is_none());
        assert!(hold(&top, &long(&t.at("a/odkaz/sub"))).is_none());
        let held = hold(&top, &top[0]).unwrap();
        assert!(fs::rename(t.at("a"), t.at("b")).is_err());
        drop(held);
    }

    #[test]
    fn merging_many_files_asks_only_about_clashes_and_can_be_undone() {
        let t = Temp::new("spojenie");
        for d in ["a", "b", "c"] {
            for i in 0..20 {
                t.put(&format!("z/d/{d}/{i}.txt"), "nove");
            }
            t.put(&format!("do/d/{d}/iny.txt"), "x");
        }
        t.put("do/d/b/7.txt", "povodne");
        let before = t.all();
        let (done, asked) = run(Job::into_dir(What::Move, &[t.at("z/d")], &t.at("do")), &[(Answer::Skip, false)]);
        assert_eq!(asked.len(), 1);
        assert_eq!((t.get("do/d/b/7.txt").unwrap(), t.get("z/d/b/7.txt").unwrap()), ("povodne".into(), "nove".into()));
        assert_eq!(fs::read_dir(t.at("do/d/b")).unwrap().count(), 21);
        assert!(!t.at("z/d/a").exists() && !t.at("z/d/c").exists());
        run(done.back.unwrap(), &[]);
        assert_eq!(t.all(), before);
    }

    #[test]
    fn erase_never_follows_links() {
        let t = Temp::new("odkaz");
        t.put("cudzie/vzácne.txt", "x");
        t.put("a/1.txt", "x");
        // Bez práv na odkazy (vypnutý režim vývojára) poslúži junction.
        if symlink_dir(t.at("cudzie"), t.at("a/odkaz")).is_err() {
            junction(&t.at("a").join("odkaz"), &t.at("cudzie"));
        }
        let (d, asked) = run(Job::into_dir(What::Copy, &[t.at("a")], &t.at("b")), &[(Answer::Skip, false)]);
        assert!(asked.len() == 1 && d.skipped == 1 && t.at("b/a/1.txt").exists() && !t.at("b/a/odkaz").exists());
        run(Job::remove(What::Erase, &[t.at("a")]), &[]);
        assert!(!t.at("a").exists() && t.get("cudzie/vzácne.txt").is_some());
    }

    #[test]
    fn dot_at_the_end_is_another_file() {
        let t = Temp::new("bodka");
        t.put("a", "bez bodky");
        fs::write(long(&t.at("a.")), "s bodkou").unwrap();
        run(Job::remove(What::Erase, &[t.at("a.")]), &[]);
        assert_eq!(t.all(), ["a"]);
        assert_eq!(long(Path::new("\\\\nas\\foto\\x")), Path::new("\\\\?\\UNC\\nas\\foto\\x"));
        assert_eq!(long(&long(Path::new("C:\\a."))), Path::new("\\\\?\\C:\\a."));
    }

    #[test]
    fn deep_paths_work() {
        let t = Temp::new("hlboko");
        let mut p = long(&t.at("a"));
        for _ in 0..8 {
            p.push("dlhý názov priečinka, ktorý má veľa znakov");
        }
        fs::create_dir_all(&p).unwrap();
        fs::write(p.join("x.txt"), "x").unwrap();
        assert!(p.as_os_str().len() > 300);
        let (d, asked) = run(Job::into_dir(What::Copy, &[t.at("a")], &t.at("b")), &[]);
        assert!(asked.is_empty() && d.count == 1);
        run(Job::remove(What::Erase, &[t.at("a"), t.at("b")]), &[]);
        assert!(t.all().is_empty());
    }

    #[test]
    fn paused_job_waits_and_stopped_one_cleans_up() {
        let t = Temp::new("pauza");
        for i in 0..40 {
            t.put(&format!("a/{i}.bin"), &"x".repeat(200_000));
        }
        let q = Queue::new(HWND::default(), 0);
        q.pause(true);
        q.add(Job::into_dir(What::Copy, &[t.at("a")], &t.at("b")));
        let second = q.add(Job::remove(What::Erase, &[t.at("a")]));
        std::thread::sleep(Duration::from_millis(80));
        assert!(q.busy() && q.has(second) && q.view().waiting == 1 && !t.at("b/a").exists());
        q.stop();
        while q.has(second) && q.view().waiting == 1 {
            std::thread::sleep(Duration::from_millis(1));
        }
        q.pause(false);
        while q.busy() {
            std::thread::sleep(Duration::from_millis(1));
        }
        // Zrušila sa iba prvá, ďalšia vo fronte pokračovala.
        let d = q.done();
        assert!(d.len() == 2 && d[0].stopped && !d[1].stopped && !t.at("a").exists());
        assert!(t.all().iter().all(|n| !n.contains("~ostro")));
    }

    #[test]
    fn names_windows_accepts() {
        assert_eq!(valid_name(" správa.txt. ").unwrap(), "správa.txt");
        assert!([".gitignore", "console.log", "com10", "nula", "COM"].iter().all(|n| valid_name(n).is_ok()));
        assert!(["", " .", "a/b", "a:b", "CON", "nul.txt", "Com1.log", "a\tb"].iter().all(|n| valid_name(n).is_err()));
    }

    #[test]
    fn quick_rename_never_replaces() {
        let t = Temp::new("nazov");
        let (a, b) = (t.put("a.txt", "a"), t.put("b.txt", "b"));
        let none = HWND::default();
        assert!(quick(none, Deed::Move, &a, &b).is_err() && t.get("b.txt").unwrap() == "b");
        quick(none, Deed::Move, &a, &t.at("A.TXT")).unwrap();
        assert_eq!(t.all(), ["A.TXT", "b.txt"]);
        quick(none, Deed::Folder, Path::new(""), &t.at("d")).unwrap();
        assert!(quick(none, Deed::Folder, Path::new(""), &t.at("d")).is_err());
    }

    #[test]
    fn chained_renames_and_back() {
        use crate::rename::{Rule, plan};
        let t = Temp::new("hromadne");
        for n in ["1.txt", "2.txt", "3.txt", "pes.txt", "x"] {
            t.put(n, n);
        }
        let before = t.all();
        // Posun čísel o jedno a výmena dvoch názvov.
        let mut pairs: Vec<_> = [("3.txt", "4.txt"), ("2.txt", "3.txt"), ("1.txt", "2.txt"), ("pes.txt", "PES.txt")]
            .map(|(a, b)| (t.at(a), t.at(b)))
            .into();
        let (d, asked) =
            run(Job { what: What::Rename, pairs: std::mem::take(&mut pairs), undo: false, seen: vec![] }, &[]);
        assert!(asked.is_empty() && d.count == 4 && t.all() == ["2.txt", "3.txt", "4.txt", "PES.txt", "x"]);
        assert_eq!((t.get("2.txt").unwrap(), t.get("4.txt").unwrap()), ("1.txt".into(), "3.txt".into()));
        assert_eq!(d.renamed.len(), 4);
        let (d, asked) = run(d.back.unwrap(), &[]);
        assert!(asked.is_empty() && t.all() == before);
        // Aj vrátenie povie, čo kam išlo, inak by výsledky hľadania zmizli.
        assert_eq!(d.renamed.last().map(|(now, was)| (plain(now), plain(was))), Some((t.at("3.txt"), t.at("4.txt"))));

        let (a, b) = (t.put("a", "a"), t.put("b", "b"));
        let taken = [&a, &b].map(|p| crate::rename::low(p)).into();
        let swap = Rule { find: "^(?:a|(b))$".into(), put: "a".into(), regex: true, ..Default::default() };
        assert_eq!(plan(&[(a.clone(), false), (b.clone(), false)], &taken, &swap).unwrap().bad, 1);
        let temp = t.at("~ostro-0-a");
        let ring = vec![(a.clone(), temp.clone()), (b.clone(), a.clone()), (temp, b.clone())];
        let (d, _) = run(Job { what: What::Rename, pairs: ring, undo: false, seen: vec![] }, &[]);
        assert_eq!((d.count, t.get("a").unwrap(), t.get("b").unwrap()), (2, "b".into(), "a".into()));
        run(d.back.unwrap(), &[]);
        assert_eq!((t.get("a").unwrap(), t.get("b").unwrap()), ("a".into(), "b".into()));
        for n in ["1.txt", "2.txt", "3.txt"] {
            assert_eq!(t.get(n).unwrap(), n);
        }
    }

    /// Odkaz premenovaný na názov toho, kam vedie, je to isté miesto, ale nie zmena veľkosti písmen.
    #[test]
    fn link_renamed_to_its_target() {
        let t = Temp::new("odkaz-na-ciel");
        t.put("cieľ/a", "a");
        let (link, to) = (t.at("odkaz"), t.at("cieľ"));
        if symlink_dir(&to, &link).is_err() {
            junction(&link, &to);
        }
        for what in [What::Rename, What::Move] {
            let (d, asked) = run(Job { what, pairs: vec![(link.clone(), to.clone())], undo: false, seen: vec![] }, &[]);
            assert!(asked.is_empty() && d.count == 0 && d.back.is_none());
            assert!(link.symlink_metadata().is_ok() && t.get("cieľ/a").unwrap() == "a");
        }
        // Samotný odkaz si veľkosť písmen zmeniť môže.
        let (d, _) =
            run(Job { what: What::Rename, pairs: vec![(link, t.at("ODKAZ"))], undo: false, seen: vec![] }, &[]);
        assert_eq!(d.count, 1);
        assert!(fs::read_dir(&t.0).unwrap().any(|e| e.unwrap().file_name() == "ODKAZ") && t.get("cieľ/a").is_some());
    }

    /// Skutočný Kôš: dá doň vlastný súbor a hneď ho vráti.
    #[test]
    fn recycle_bin_and_back() {
        let t = Temp::new("kos");
        t.put("a/1.txt", "jeden");
        t.put("2.txt", "dva");
        let before = t.all();
        let (d, asked) = run(Job::remove(What::Bin, &[t.at("a"), t.at("2.txt")]), &[]);
        assert!(asked.is_empty() && (d.count, d.no_bin.len()) == (2, 0), "{asked:?}");
        assert!(t.all().is_empty());
        let back = d.back.unwrap();
        assert!(back.pairs.iter().all(|p| p.0.exists() && p.0.to_string_lossy().contains("$R")), "{back:?}");
        let (d, _) = run(back.clone(), &[]);
        assert!(d.count == 2 && t.all() == before && t.get("a/1.txt").unwrap() == "jeden");
        let record = |p: &Path| p.with_file_name(p.file_name().unwrap().to_str().unwrap().replacen("$R", "$I", 1));
        assert!(back.pairs.iter().all(|p| !record(&p.0).exists()));
    }

    /// Cesta cez Windows bez práv správcu: čo by inak spravil po potvrdení.
    #[test]
    fn windows_does_the_same() {
        unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let t = Temp::new("windows");
        let (a, b) = (t.put("a/1.txt", "1"), t.put("a/2.txt", "2"));
        let c = t.put("a/3.txt", "3");
        let all = [
            (Deed::Folder, PathBuf::new(), long(&t.at("b"))),
            (Deed::Copy, long(&a), long(&t.at("a/kópia.txt"))),
            (Deed::Move, long(&b), long(&t.at("a/presun.txt"))),
            (Deed::Erase, long(&c), PathBuf::new()),
        ];
        let f = shell::as_admin(HWND::default(), &all);
        assert!(f.iter().all(|f| matches!(f, Fate::Done(_))), "{f:?}");
        assert_eq!(t.all(), ["a", "a\\1.txt", "a\\kópia.txt", "a\\presun.txt", "b"]);
    }

    #[test]
    fn windows_erases_only_an_empty_folder() {
        unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let t = Temp::new("prazdny");
        t.put("a/nový.txt", "1");
        fs::create_dir(t.at("b")).unwrap();
        let erase = |p| shell::as_admin(HWND::default(), &[(Deed::Erase, long(&t.at(p)), PathBuf::new())]).remove(0);
        assert!(matches!(erase("a"), Fate::Failed(_)));
        assert!(matches!(erase("b"), Fate::Done(_)));
        assert_eq!(t.all(), ["a", "a\\nový.txt"]);
    }

    fn pack(files: &[PathBuf], to: PathBuf) -> Job {
        Job {
            what: What::Pack,
            pairs: files.iter().map(|f| (f.clone(), to.clone())).collect(),
            undo: false,
            seen: vec![],
        }
    }

    fn unpack(from: PathBuf, to: PathBuf) -> Job {
        Job { what: What::Unpack, pairs: vec![(from, to)], undo: false, seen: vec![] }
    }

    #[test]
    fn archive_there_and_back() {
        let t = Temp::new("archiv");
        let big: String = (0..100_000).map(|i| format!("{i:07}\n")).collect();
        t.put("a/žltý kôň €.txt", &big);
        t.put("a/x/y/1.txt", "jeden");
        t.put("a/prázdny.txt", "");
        t.put("b.txt", "b");
        fs::create_dir(t.at("a/nič")).unwrap();
        for ext in ["zip", "7z"] {
            let (file, out) = (t.at(&format!("nový/{ext}/s.{ext}")), format!("von-{ext}"));
            let (d, asked) = run(pack(&[t.at("a"), t.at("b.txt")], file.clone()), &[]);
            assert!(asked.is_empty() && (d.count, d.skipped) == (4, 0), "{ext} {asked:?}");
            // Vrátenie zmaže aj priečinky, ktoré kvôli archívu vznikli.
            assert!(d.back.unwrap().pairs.iter().any(|p| plain(&p.0).ends_with("nový") || ext == "7z"));
            let (d, asked) = run(unpack(file.clone(), t.at(&out)), &[]);
            assert!(asked.is_empty() && (d.count, d.skipped) == (4, 0), "{ext} {asked:?}");
            assert!(t.get(&format!("{out}/a/žltý kôň €.txt")).unwrap() == big);
            assert_eq!(t.get(&format!("{out}/a/x/y/1.txt")).unwrap(), "jeden");
            assert_eq!(t.get(&format!("{out}/a/prázdny.txt")).unwrap(), "");
            assert!(t.at(&format!("{out}/a/nič")).is_dir());
            for p in ["a/x/y/1.txt", "a/x", "a/nič"] {
                let time = |p: &str| fs::metadata(t.at(p)).unwrap().modified().unwrap();
                let (x, y) = (time(p), time(&format!("{out}/{p}")));
                let far = x.duration_since(y).or(y.duration_since(x)).unwrap();
                assert!(far < Duration::from_secs(2), "{ext} {p} {far:?}");
            }
            let back = d.back.unwrap();
            assert_eq!((back.what, back.pairs.len(), plain(&back.pairs[0].0)), (What::Bin, 1, t.at(&out)));
            // Iba časť archívu.
            let one = |p: &str, to: &str| (file.join(p), t.at(&format!("časť-{ext}/{to}")));
            let pairs = vec![one("a\\x", "x"), one("b.txt", "b.txt")];
            let (d, asked) = run(Job { what: What::Unpack, pairs, undo: false, seen: vec![] }, &[]);
            assert!(asked.is_empty() && d.count == 2);
            assert!(t.at(&format!("časť-{ext}/x/y/1.txt")).is_file() && !t.at(&format!("časť-{ext}/a")).exists());
        }
        assert!(t.all().iter().all(|n| !n.contains("~ostro")));
    }

    #[test]
    fn unknown_size_has_no_percent() {
        let mut p = Progress::new(What::Unpack, false);
        (p.files, p.files_all, p.bytes, p.bytes_all) = (1, 2, 50, 100);
        assert_eq!(p.part(), Some(0.5));
        p.no_size = true;
        assert!(p.part().is_none() && p.left().is_none());
    }

    #[test]
    fn stopped_packing_leaves_nothing() {
        let t = Temp::new("archiv-stop");
        // Zle stlačiteľné, nech sa stihne zastaviť v polovici.
        let mut x = 1u32;
        let noise: String = (0..1_500_000)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (b' ' + (x >> 24) as u8 % 90) as char
            })
            .collect();
        t.put("a.txt", &noise.repeat(8));
        for ext in ["zip", "7z"] {
            let q = Queue::new(HWND::default(), 0);
            q.add(pack(&[t.at("a.txt")], t.at(&format!("s.{ext}"))));
            while q.0.lock().now.as_ref().is_none_or(|n| n.1.bytes == 0) {
                std::thread::sleep(Duration::from_millis(1));
            }
            q.stop();
            while q.busy() {
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(q.done()[0].stopped);
            assert_eq!(t.all(), ["a.txt"], "{ext}");
        }
    }

    #[test]
    fn archive_never_overwrites_without_an_answer() {
        let t = Temp::new("archiv-otazky");
        t.put("a/1.txt", "nový");
        t.put("a/2.txt", "nový");
        let file = t.at("s.zip");
        run(pack(&[t.at("a/1.txt"), t.at("a/2.txt")], file.clone()), &[]);
        t.put("b/1.txt", "pôvodný");
        fs::create_dir(t.at("b/2.txt")).unwrap();
        let (d, asked) = run(unpack(file.clone(), t.at("b")), &[(Answer::Skip, false), (Answer::Both, false)]);
        assert!(asked.len() == 2 && (d.count, d.skipped) == (1, 1));
        assert_eq!((t.get("b/1.txt").unwrap(), t.get("b/2.txt (2)").unwrap()), ("pôvodný".into(), "nový".into()));
        let (d, _) = run(unpack(file.clone(), t.at("b")), &[(Answer::Over, false), (Answer::Skip, false)]);
        // Prepísané sa vrátiť nedá.
        assert!(t.get("b/1.txt").unwrap() == "nový" && d.back.is_none());
        let old = fs::read(&file).unwrap();
        let (d, asked) = run(pack(&[t.at("b/1.txt")], file.clone()), &[(Answer::Skip, false)]);
        assert!(asked.len() == 1 && d.skipped == 1 && fs::read(&file).unwrap() == old);
        let (d, _) = run(pack(&[t.at("b/1.txt")], file.clone()), &[(Answer::Over, false)]);
        assert!(d.count == 1 && d.back.is_none() && archive::index(&file).unwrap().len() == 1);
        // Archív, ktorý sa prepisuje, sa do seba nezabalí.
        let whole = t.put("c/c.zip", "x");
        t.put("c/1.txt", "x");
        let (d, _) = run(pack(&[t.at("c")], whole.clone()), &[(Answer::Over, false)]);
        assert!(d.count == 1 && t.all().iter().all(|n| !n.contains("~ostro")));
        // Zamknutý súbor sa dá vynechať, ostatné sa zabalia.
        let f = OpenOptions::new().read(true).share_mode(0).open(t.at("a/1.txt")).unwrap();
        let (d, asked) = run(pack(&[t.at("a")], t.at("z.7z")), &[(Answer::Skip, false)]);
        assert!(asked.len() == 1 && (d.count, d.skipped) == (1, 1));
        drop(f);
    }

    #[test]
    fn bad_archives_do_no_harm() {
        let t = Temp::new("archiv-zly");
        let evil = t.at("zlý.zip");
        let mut w = Writer::new(&evil, &evil).unwrap();
        for (n, text) in [("../von.txt", "x"), ("C:/Windows/y.txt", "y"), ("CON", "z"), ("a.txt:skryté", "s")] {
            w.start(n, Some(1), 0).unwrap();
            w.write(text.as_bytes()).unwrap();
            w.end().unwrap();
        }
        w.close().unwrap();
        let (d, asked) = run(unpack(evil, t.at("d/e")), &[(Answer::Skip, false)]);
        assert!(asked.len() == 1 && (d.count, d.skipped) == (3, 1), "{asked:?}");
        assert_eq!(
            t.all()[..],
            [
                "d",
                "d\\e",
                "d\\e\\C_",
                "d\\e\\C_\\Windows",
                "d\\e\\C_\\Windows\\y.txt",
                "d\\e\\_CON",
                "d\\e\\a.txt_skryté",
                "zlý.zip"
            ]
        );

        // Poškodený súbor sa ohlási a neostane po ňom nič, ostatné sa rozbalia.
        let text: String = (0..5000).map(|i| format!("{} ", i * i)).collect();
        t.put("f/1.txt", &text);
        t.put("f/2.txt", "dva");
        let file = t.at("p.zip");
        run(pack(&[t.at("f/1.txt"), t.at("f/2.txt")], file.clone()), &[]);
        let mut b = fs::read(&file).unwrap();
        b[3000] ^= 0x55;
        fs::write(&file, &b).unwrap();
        let (d, asked) = run(unpack(file, t.at("g")), &[(Answer::Retry, false), (Answer::Skip, false)]);
        assert!(asked.len() == 2 && (d.count, d.skipped) == (1, 1), "{asked:?}");
        assert!(!t.at("g/1.txt").exists() && t.get("g/2.txt").unwrap() == "dva");
        assert!(t.all().iter().all(|n| !n.contains("~ostro")));
    }

    #[test]
    fn locked_archive_asks_for_the_password() {
        let t = Temp::new("archiv-heslo");
        t.put("a/1.txt", "tajné");
        t.put("a/2.txt", "tiež");
        for how in ["zipcrypt", "aes256"] {
            let file = t.at(&format!("{how}.zip"));
            let (to, from) = (file.display(), t.at("a"));
            let args = format!("--options zip:encryption={how} -a -cf \"{to}\" -C \"{}\" .", from.display());
            assert!(outside("tar.exe", &format!("--passphrase kľúč {args}")));
            let go = |a: &[(Answer, bool)]| run(unpack(file.clone(), t.at("von")), a);
            let (d, asked) = go(&[(Answer::Skip, false)]);
            assert!(matches!(&asked[..], [Question::Password { again: false, .. }]) && (d.count, d.skipped) == (0, 2));
            archive::add_key("zlé");
            let (d, asked) = go(&[(Answer::Skip, false)]);
            assert!(matches!(&asked[..], [Question::Password { again: true, .. }]) && d.count == 0, "{asked:?}");
            assert!(!archive::has_key() && !t.at("von/1.txt").exists());
            archive::add_key("kľúč");
            let (d, asked) = go(&[]);
            assert!(asked.is_empty() && d.count == 2 && t.get("von/1.txt").unwrap() == "tajné", "{asked:?}");
            archive::drop_key();
            fs::remove_dir_all(t.at("von")).unwrap();
        }
    }

    /// Rýchlosť: `OSTRO_KOPIA` je priečinok, ktorý sa skopíruje vedľa seba a kópia sa zmaže.
    #[test]
    #[ignore]
    fn copy_speed() {
        let Some(d) = std::env::var_os("OSTRO_KOPIA").map(PathBuf::from) else { return };
        let to = d.with_file_name("kopia-ostro");
        for what in ["kópia", "presun"] {
            let from = Instant::now();
            if what == "kópia" {
                run(Job::into_dir(What::Copy, std::slice::from_ref(&d), &to), &[]);
            } else {
                fs::create_dir(to.join("ďalej")).unwrap();
                far_move(&[to.join(d.file_name().unwrap())], &to.join("ďalej"), &[]);
            }
            println!("{what}: {:.2?}", from.elapsed());
        }
        let from = Instant::now();
        run(Job::remove(What::Erase, &[to]), &[]);
        println!("zmazanie: {:.2?}", from.elapsed());
    }
}
