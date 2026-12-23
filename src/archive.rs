//! Archívy bez okna cez `archiveint.dll`, knižnicu libarchive, ktorú má Windows v sebe.
//! Archív sa tvári ako priečinok: `C:\a.zip\obrázky` je priečinok `obrázky` v archíve `a.zip`.
use crate::browse::Entry;
use crate::jobs::{TEMP, long, valid_name, why};
use crate::lang::{tf, tr};
use crate::remote;
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::fs::{self, File, OpenOptions};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Write};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime};
use windows::Win32::Globalization::{CP_ACP, CP_OEMCP, GetOEMCP, WC_NO_BEST_FIT_CHARS, WideCharToMultiByte};
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
use windows::Win32::System::LibraryLoader::*;
use windows::core::{HSTRING, PCSTR, w};

// --- Knižnica Windows ---

type Handle = *mut c_void;
type Ended = unsafe extern "C" fn(Handle, *mut c_void) -> i32;
type Written = unsafe extern "C" fn(Handle, *mut c_void, *const u8, usize) -> isize;

macro_rules! api {
    ($($name:ident($($t:ty),*) $(-> $r:ty)?;)*) => {
        #[allow(non_snake_case)]
        struct Api { $($name: unsafe extern "C" fn($($t),*) $(-> $r)?,)* }

        impl Api {
            fn load() -> Option<Self> {
                unsafe {
                    let m = LoadLibraryExW(w!("archiveint.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
                    Some(Self { $($name: {
                        let f = GetProcAddress(m, PCSTR(concat!("archive_", stringify!($name), "\0").as_ptr()))?;
                        std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "C" fn($($t),*) $(-> $r)?>(f)
                    },)* })
                }
            }
        }
    };
}

// Typy sú z `archive.h` pre Windows: `long` má 32 bitov, `mode_t` 16.
api! {
    error_string(Handle) -> *const c_char;
    read_new() -> Handle;
    read_free(Handle) -> i32;
    read_support_filter_gzip(Handle) -> i32;
    read_support_filter_bzip2(Handle) -> i32;
    read_support_filter_xz(Handle) -> i32;
    read_support_filter_zstd(Handle) -> i32;
    read_support_format_zip(Handle) -> i32;
    read_support_format_7zip(Handle) -> i32;
    read_support_format_rar(Handle) -> i32;
    read_support_format_rar5(Handle) -> i32;
    read_support_format_tar(Handle) -> i32;
    read_add_passphrase(Handle, *const c_char) -> i32;
    read_set_options(Handle, *const c_char) -> i32;
    read_open_filenames_w(Handle, *const *const u16, usize) -> i32;
    read_next_header(Handle, *mut Handle) -> i32;
    read_data(Handle, *mut u8, usize) -> isize;
    entry_pathname_w(Handle) -> *const u16;
    entry_pathname_utf8(Handle) -> *const c_char;
    entry_hardlink_w(Handle) -> *const u16;
    entry_filetype(Handle) -> u16;
    entry_size(Handle) -> i64;
    entry_size_is_set(Handle) -> i32;
    entry_mtime(Handle) -> i64;
    entry_mtime_nsec(Handle) -> i32;
    entry_mtime_is_set(Handle) -> i32;
    entry_is_data_encrypted(Handle) -> i32;
    write_new() -> Handle;
    write_free(Handle) -> i32;
    write_fail(Handle) -> i32;
    write_close(Handle) -> i32;
    write_set_format_zip(Handle) -> i32;
    write_set_format_7zip(Handle) -> i32;
    write_set_options(Handle, *const c_char) -> i32;
    write_set_bytes_in_last_block(Handle, i32) -> i32;
    write_open(Handle, *mut c_void, Option<Ended>, Option<Written>, Option<Ended>) -> i32;
    write_header(Handle, Handle) -> i32;
    write_data(Handle, *const u8, usize) -> isize;
    write_finish_entry(Handle) -> i32;
    entry_new() -> Handle;
    entry_free(Handle);
    entry_copy_pathname_w(Handle, *const u16);
    entry_set_filetype(Handle, u32);
    entry_set_perm(Handle, u16);
    entry_set_size(Handle, i64);
    entry_set_mtime(Handle, i64, i32);
}

const EOF: i32 = 1;
/// Varovanie, s položkou sa dá pracovať ďalej.
const WARN: i32 = -20;
const FOLDER: u16 = 0o040000;
const FILE: u16 = 0o100000;

static API: LazyLock<Option<Api>> = LazyLock::new(Api::load);

fn api() -> Result<&'static Api, String> {
    API.as_ref().ok_or_else(|| tr("Táto verzia Windows archívy čítať nevie").into())
}

pub fn no_cipher() -> String {
    tr("Archív je zašifrovaný. Windows vie heslo použiť iba pri ZIP.").into()
}

/// Dôvod od knižnice. Je po anglicky, preto je pred ním veta pre človeka.
fn reason(a: &Api, h: Handle) -> String {
    let p = unsafe { (a.error_string)(h) };
    let s = if p.is_null() { String::new() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned() };
    if s.to_lowercase().contains("encrypt") {
        return no_cipher();
    }
    tf("Archív je poškodený alebo ho Windows nevie prečítať: {}", &[&s])
}

// --- Cesty ---

/// Podľa názvu sa dá otvoriť ako priečinok.
pub fn known(p: &Path) -> bool {
    let name = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    let Some((stem, ext)) = name.rsplit_once('.') else { return false };
    match ext {
        "zip" | "7z" | "rar" | "tar" | "tgz" => !stem.is_empty(),
        "gz" | "xz" | "bz2" | "zst" => stem.ends_with(".tar"),
        _ => false,
    }
}

/// Archív, v ktorom cesta leží, a miesto v ňom. Obyčajná cesta sa disku ani nedotkne.
pub fn split(p: &Path) -> Option<(PathBuf, String)> {
    let file = p.ancestors().find(|a| known(a) && a.is_file())?;
    Some((file.into(), p.strip_prefix(file).ok()?.to_string_lossy().into_owned()))
}

/// Názov bez prípony, tak sa bude volať priečinok s obsahom.
pub fn stem(p: &Path) -> String {
    let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let cut = |s: &str| s.rfind('.').filter(|i| *i > 0).unwrap_or(s.len());
    let s = &name[..cut(&name)];
    let low = s[cut(s)..].to_lowercase();
    let part = low.strip_prefix(".part").is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()));
    s[..if low == ".tar" || part { cut(s) } else { s.len() }].into()
}

/// Všetky diely archívu `foto.part1.rar` po poradí, inak iba on sám.
fn volumes(file: &Path) -> Vec<PathBuf> {
    let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let low = name.to_ascii_lowercase();
    let digits = low.strip_suffix(".rar").and_then(|s| Some(s.rfind(".part")? + 5..s.len()));
    let Some(r) = digits.filter(|r| !r.is_empty() && low[r.clone()].bytes().all(|c| c.is_ascii_digit())) else {
        return vec![file.into()];
    };
    let one = |n: usize| file.with_file_name(format!("{}{n:0w$}{}", &name[..r.start], &name[r.end..], w = r.len()));
    let all: Vec<_> = (1..).map(one).take_while(|p| p.is_file()).collect();
    if all.is_empty() { vec![file.into()] } else { all }
}

/// Bezpečná cesta položky. `None` = vedie von z priečinka, do ktorého sa rozbaľuje.
pub fn clean(name: &str) -> Option<String> {
    let mut out: Vec<String> = Vec::new();
    for part in name.split(['/', '\\']) {
        match part {
            "" | "." => continue,
            ".." => return None,
            _ => {}
        }
        // Dvojbodka by písala do skrytej časti iného súboru, bodku na konci by Windows zahodil.
        let bad = |c: char| c.is_control() || ":*?\"<>|".contains(c);
        let s: String = part.chars().map(|c| if bad(c) { '_' } else { c }).collect();
        let s = s.trim_end_matches(['.', ' ']);
        out.push(if valid_name(s).is_ok() { s.into() } else { format!("_{s}") });
    }
    Some(out.join("\\"))
}

// --- Čítanie ---

/// Sekundy medzi rokom 1601 a 1970.
const EPOCH: i64 = 11_644_473_600;
/// Koniec roka 9999, väčší čas je nezmysel.
const LAST: i64 = 253_402_300_799;

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// Miesto v archíve, `None` = nebezpečné.
    pub path: Option<String>,
    pub dir: bool,
    /// `None`, keď ju archív neuvádza.
    pub size: Option<u64>,
    /// FILETIME, 0 = neznámy.
    pub time: u64,
    /// Odkaz alebo iná položka bez vlastného obsahu.
    pub link: bool,
    pub locked: bool,
}

/// Prečo sa položku nepodarilo uložiť, a či za to môže archív.
#[derive(Debug)]
pub struct Fault {
    pub text: String,
    pub archive: bool,
}

/// Heslá zadané od otvorenia okna, najnovšie prvé. Na disk sa nezapisujú.
/// Každé je vo viacerých kódovaniach, programy sa pri diakritike nezhodnú.
static KEYS: Mutex<Vec<Vec<CString>>> = Mutex::new(Vec::new());

pub fn add_key(s: &str) {
    let wide: Vec<u16> = s.encode_utf16().collect();
    let old = |page| {
        let mut b = vec![0; wide.len() * 4];
        let n = unsafe { WideCharToMultiByte(page, 0, &wide, Some(&mut b), PCSTR::null(), None) };
        b.truncate(n.max(0) as usize);
        b
    };
    let mut all = vec![s.as_bytes().to_vec(), old(CP_ACP), old(CP_OEMCP)];
    all.dedup();
    let all = all.into_iter().filter(|k| !k.is_empty()).filter_map(|k| CString::new(k).ok()).collect();
    KEYS.lock().unwrap().insert(0, all);
}

/// Posledné zadané heslo nesedelo.
pub fn drop_key() {
    let mut k = KEYS.lock().unwrap();
    if !k.is_empty() {
        k.remove(0);
    }
}

pub fn has_key() -> bool {
    !KEYS.lock().unwrap().is_empty()
}

/// macOS a Linux píšu názvy v UTF-8 bez značky a tie sa prečítali ako OEM.
/// Skutočný názov v OEM je platné UTF-8 iba náhodou.
fn unmarked(name: String) -> String {
    if name.is_ascii() {
        return name;
    }
    let wide: Vec<u16> = name.encode_utf16().collect();
    let mut b = vec![0; wide.len() * 4];
    let mut lost = false.into();
    let n = unsafe {
        WideCharToMultiByte(CP_OEMCP, WC_NO_BEST_FIT_CHARS, &wide, Some(&mut b), PCSTR::null(), Some(&mut lost))
    };
    b.truncate(n.max(0) as usize);
    match String::from_utf8(b) {
        Ok(s) if n > 0 && !lost.as_bool() => s,
        _ => name,
    }
}

pub struct Reader {
    a: &'static Api,
    h: Handle,
    /// Heslo vie knižnica použiť iba tu.
    pub zip: bool,
}

impl Drop for Reader {
    fn drop(&mut self) {
        unsafe { _ = (self.a.read_free)(self.h) };
    }
}

impl Reader {
    pub fn open(file: &Path) -> Result<Self, String> {
        // Prečo sa súbor nedá otvoriť, povie Windows zrozumiteľnejšie.
        File::open(long(file)).map_err(|e| why(&e))?;
        let a = api()?;
        let names: Vec<HSTRING> = volumes(file).iter().map(|p| HSTRING::from(long(p).as_path())).collect();
        let mut list: Vec<*const u16> = names.iter().map(|n| n.as_ptr()).collect();
        list.push(std::ptr::null());
        unsafe {
            let zip = crate::files::ext(file) == "ZIP";
            let r = Self { a, h: (a.read_new)(), zip };
            // Iba čo treba: ostatné formáty môžu odkazovať na iné súbory alebo spúšťať programy.
            for f in [
                a.read_support_filter_gzip,
                a.read_support_filter_bzip2,
                a.read_support_filter_xz,
                a.read_support_filter_zstd,
                a.read_support_format_zip,
                a.read_support_format_7zip,
                a.read_support_format_rar,
                a.read_support_format_rar5,
                a.read_support_format_tar,
            ] {
                f(r.h);
            }
            // Názvy bez značky kódovania. Sama by ich knižnica raz brala ako OEM a raz ako ANSI.
            let page = CString::new(format!("hdrcharset=CP{}", GetOEMCP())).unwrap();
            (a.read_set_options)(r.h, page.as_ptr());
            for k in KEYS.lock().unwrap().iter().flatten() {
                (a.read_add_passphrase)(r.h, k.as_ptr());
            }
            if (a.read_open_filenames_w)(r.h, list.as_ptr(), 10240) < WARN { Err(reason(a, r.h)) } else { Ok(r) }
        }
    }

    pub fn next(&mut self) -> Result<Option<Item>, String> {
        let a = self.a;
        unsafe {
            let mut e = std::ptr::null_mut();
            match (a.read_next_header)(self.h, &mut e) {
                EOF => return Ok(None),
                c if c < WARN => return Err(reason(a, self.h)),
                _ => {}
            }
            let (wide, utf8) = ((a.entry_pathname_w)(e), (a.entry_pathname_utf8)(e));
            let name = match () {
                _ if !wide.is_null() => unmarked(windows::core::PCWSTR(wide).to_hstring().to_string_lossy()),
                _ if !utf8.is_null() => CStr::from_ptr(utf8).to_string_lossy().into_owned(),
                // Bez názvu sa nedá uložiť, aj tak sa o nej má človek dozvedieť.
                _ => "..".into(),
            };
            let kind = (a.entry_filetype)(e);
            let time = (a.entry_mtime)(e);
            let time = if (a.entry_mtime_is_set)(e) != 0 && (-EPOCH..=LAST).contains(&time) {
                (time + EPOCH) as u64 * 10_000_000 + ((a.entry_mtime_nsec)(e) as u32 / 100) as u64
            } else {
                0
            };
            let size = ((a.entry_size_is_set)(e) != 0).then(|| (a.entry_size)(e).max(0) as u64);
            Ok(Some(Item {
                path: clean(&name),
                dir: kind == FOLDER,
                size,
                time,
                link: kind != FOLDER && kind != FILE || !(a.entry_hardlink_w)(e).is_null(),
                locked: (a.entry_is_data_encrypted)(e) == 1,
            }))
        }
    }

    fn read(&mut self, buf: &mut [u8]) -> Result<usize, String> {
        // Aj varovanie tu znamená, že obsah nesedí s kontrolným súčtom.
        let n = unsafe { (self.a.read_data)(self.h, buf.as_mut_ptr(), buf.len()) };
        usize::try_from(n).map_err(|_| reason(self.a, self.h))
    }

    /// Uloží položku, na ktorej čítanie stojí, do nového súboru. `step` dostane počet bajtov a `false` ju zastaví.
    pub fn save(
        &mut self,
        item: &Item,
        to: &Path,
        zone: Option<&[u8]>,
        mut step: impl FnMut(u64) -> bool,
    ) -> Result<(), Fault> {
        let disk = |e: io::Error| Fault { text: why(&e), archive: false };
        let broken = |text| Fault { text, archive: true };
        let mut f = OpenOptions::new().write(true).create_new(true).open(to).map_err(disk)?;
        let (mut buf, mut all) = (vec![0; 256 << 10], 0);
        loop {
            let n = self.read(&mut buf).map_err(broken)?;
            if n == 0 {
                break;
            }
            all += n as u64;
            // Skôr ako na disk, inak by ho klamlivý archív mohol zaplniť.
            if item.size.is_some_and(|s| all > s) {
                return Err(broken(tr("Súbor je väčší, ako archív uvádza").into()));
            }
            f.write_all(&buf[..n]).map_err(disk)?;
            if !step(all) {
                return Err(disk(io::ErrorKind::Interrupted.into()));
            }
        }
        if item.size.is_some_and(|s| s != all) {
            return Err(broken(tr("Súbor v archíve nie je celý").into()));
        }
        mark(to, zone);
        if item.time > 0 {
            let _ = f.set_times(fs::FileTimes::new().set_modified(moment(item.time)));
        }
        Ok(())
    }
}

pub fn moment(t: u64) -> SystemTime {
    let from = SystemTime::UNIX_EPOCH - Duration::from_secs(EPOCH as u64);
    from + Duration::new(t / 10_000_000, (t % 10_000_000) as u32 * 100)
}

fn stream(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(":Zone.Identifier");
    s.into()
}

/// Značka, že archív je z internetu. Rozbalené súbory ju dostanú tiež, inak by pred nimi Windows nevaroval.
pub fn zone(file: &Path) -> Option<Vec<u8>> {
    match fs::read(stream(&long(file))) {
        Ok(z) if z.len() < 64 << 10 => Some(z),
        // Značka nie je, alebo ju disk nepozná (FAT).
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::InvalidFilename) => None,
        // Je tam, ale nedá sa použiť. Radšej varovať zbytočne.
        _ => Some(remote::INTERNET.into()),
    }
}

/// Číslo zóny zo značky. Bez čitateľného čísla sa berie ako internet (3), väčšie je prísnejšie.
pub fn zone_id(zone: &[u8]) -> u32 {
    let text = String::from_utf8_lossy(zone);
    text.lines().find_map(|l| l.trim().strip_prefix("ZoneId=")?.trim().parse().ok()).unwrap_or(3)
}

/// Dá súboru značku pôvodu. Disk bez skrytých častí súboru (FAT) si ju nezapamätá.
pub fn mark(file: &Path, zone: Option<&[u8]>) {
    if let Some(z) = zone {
        let _ = fs::write(stream(&long(file)), z);
    }
}

// --- Obsah archívu ---

type Index = Arc<Vec<Item>>;
/// Archív, čas zmeny s veľkosťou a obsah.
type Seen = (PathBuf, (u64, u64), Index);

/// Posledné dva prečítané archívy, pre každý panel jeden.
static SEEN: Mutex<Vec<Seen>> = Mutex::new(Vec::new());

/// Všetky položky. Pri `.tar.gz` ich treba celé rozbaliť, preto sa pamätajú.
pub fn index(file: &Path) -> io::Result<Index> {
    let m = fs::metadata(file)?;
    let stamp = (m.last_write_time(), m.len());
    if let Some(s) = SEEN.lock().unwrap().iter().find(|s| s.0 == file && s.1 == stamp) {
        return Ok(s.2.clone());
    }
    let mut r = Reader::open(file).map_err(io::Error::other)?;
    let mut all = Vec::new();
    while let Some(i) = r.next().map_err(io::Error::other)? {
        all.push(i);
    }
    let all = Arc::new(all);
    let mut seen = SEEN.lock().unwrap();
    seen.retain(|s| s.0 != file);
    seen.insert(0, (file.into(), stamp, all.clone()));
    seen.truncate(2);
    Ok(all)
}

/// Žiadna karta už archív neukazuje.
pub fn forget() {
    *SEEN.lock().unwrap() = Vec::new();
}

/// Čo zostane z cesty položky v priečinku `dir`. Prázdne, ak je to on sám.
pub fn under<'a>(path: &'a str, dir: &str) -> Option<&'a str> {
    let rest = path.strip_prefix(dir)?;
    if dir.is_empty() || rest.is_empty() { Some(rest) } else { rest.strip_prefix('\\') }
}

/// Riadky priečinka v archíve. Archív nemusí mať pre priečinky vlastné položky.
pub fn list(file: &Path, dir: &str) -> io::Result<Vec<Entry>> {
    let all = index(file)?;
    let (mut rows, mut real) = (HashMap::<&str, Entry>::new(), dir.is_empty());
    for i in all.iter() {
        let Some(rest) = i.path.as_deref().and_then(|p| under(p, dir)) else { continue };
        let (name, deeper) = rest.split_once('\\').map_or((rest, false), |r| (r.0, true));
        real |= deeper || i.dir || !name.is_empty();
        if name.is_empty() {
            continue;
        }
        let folder = deeper || i.dir;
        let attr = if folder { FILE_ATTRIBUTE_DIRECTORY.0 } else { 0 };
        let (size, time) = if deeper { (0, 0) } else { (i.size.unwrap_or(0), i.time) };
        let new = Entry { name: name.into(), size: if folder { 0 } else { size }, time, attr, tag: 0, other: (0, 0) };
        // Čas má iba vlastná položka priečinka, tá môže prísť aj po jeho súboroch.
        if rows.get(name).is_none_or(|old| !deeper && (folder || !old.is_dir())) {
            rows.insert(name, new);
        }
    }
    if real { Ok(rows.into_values().collect()) } else { Err(io::ErrorKind::NotFound.into()) }
}

// --- Jeden súbor na pozretie ---

const PREFIX: &str = "ostro-archiv-";
/// Na pozretie sa rozbaľuje bez priebehu a otázok, väčšie idú cez F5.
pub const MOST: u64 = 2 << 30;

pub fn shelf() -> PathBuf {
    std::env::temp_dir().join(format!("{PREFIX}{}", std::process::id()))
}

/// Súbor z archívu alebo zo servera pripraví v dočasnom priečinku, iný vráti tak, ako je. `live` = ešte ho niekto chce.
pub fn to_temp(p: &Path, live: impl Fn() -> bool) -> Result<PathBuf, String> {
    if remote::is(p) {
        return remote::to_temp(p, live);
    }
    let Some((file, inner)) = split(p).filter(|s| !s.1.is_empty()) else { return Ok(p.into()) };
    let m = fs::metadata(&file).map_err(|e| why(&e))?;
    let mut h = DefaultHasher::new();
    (&file, m.last_write_time(), m.len(), Path::new(&inner).parent()).hash(&mut h);
    let dir = shelf().join(format!("{:x}", h.finish()));
    let to = dir.join(p.file_name().unwrap_or_default());
    if to.is_file() {
        return Ok(to);
    }
    let mut r = Reader::open(&file)?;
    let item = loop {
        match r.next()? {
            Some(i) if !i.dir && i.path.as_deref() == Some(&*inner) => break i,
            Some(_) if live() => {}
            Some(_) => return Err(String::new()),
            None => return Err(tr("Tento súbor už v archíve nie je").into()),
        }
    };
    if item.link {
        return Err(tr("Je to odkaz na iné miesto, ten sa kopírovať nedá").into());
    }
    let locked = || tr("Súbor je chránený heslom. Rozbaľ ho cez F5, potom sa otvorí aj tu.").to_string();
    if item.locked && r.zip && !has_key() {
        return Err(locked());
    }
    let big = || tr("Súbor je na otvorenie z archívu priveľký. Rozbaľ ho cez F5.").to_string();
    if item.size.is_some_and(|s| s > MOST) {
        return Err(big());
    }
    fs::create_dir_all(long(&dir)).map_err(|e| why(&e))?;
    // Dva náhľady toho istého súboru si nesmú písať do jedného.
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = long(&dir.join(format!("{TEMP}{n}.tmp")));
    // Veľkosť v archíve byť nemusí.
    let mut all = 0;
    let done = r.save(&item, &tmp, zone(&file).as_deref(), |n| {
        all = n;
        n <= MOST && live()
    });
    let done = done.and_then(|_| {
        // Zmeny by sa do archívu nevrátili, nech to appka povie hneď.
        let mut p = fs::metadata(&tmp).map_err(|e| Fault { text: why(&e), archive: false })?.permissions();
        p.set_readonly(true);
        let _ = fs::set_permissions(&tmp, p);
        fs::rename(&tmp, long(&to)).map_err(|e| Fault { text: why(&e), archive: false })
    });
    match done {
        Ok(()) => Ok(to),
        Err(_) if to.is_file() => Ok(to),
        Err(f) => {
            let _ = fs::remove_file(&tmp);
            Err(match () {
                _ if all > MOST => big(),
                _ if f.archive && item.locked && r.zip => locked(),
                _ => f.text,
            })
        }
    }
}

/// Zmaže dočasné súbory, ktoré ostali po páde, a na konci (`own`) aj vlastné. Správca beží vždy iba jeden.
pub fn clean_temp(own: bool) {
    let mine = shelf();
    for e in fs::read_dir(std::env::temp_dir()).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().starts_with(PREFIX) && (own || e.path() != mine) {
            let _ = fs::remove_dir_all(e.path());
        }
    }
}

// --- Zápis ---

/// Prípony, ktoré sa dajú vytvoriť.
pub fn can_write(p: &Path) -> bool {
    matches!(&*crate::files::ext(p), "ZIP" | "7Z")
}

pub struct Writer {
    a: &'static Api,
    h: Handle,
    e: Handle,
    /// Súbor je náš: knižnica by ho po `write_fail` nechala otvorený a nedal by sa zmazať.
    out: *mut Out,
    done: bool,
}

struct Out {
    file: File,
    error: Option<io::Error>,
}

unsafe extern "C" fn written(_: Handle, out: *mut c_void, b: *const u8, n: usize) -> isize {
    let out = unsafe { &mut *out.cast::<Out>() };
    match out.file.write_all(unsafe { std::slice::from_raw_parts(b, n) }) {
        Ok(()) => n as isize,
        Err(e) => {
            out.error = Some(e);
            -1
        }
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        unsafe {
            if !self.done {
                // Nedokončený archív sa iba zavrie, nič sa už nedopisuje.
                (self.a.write_fail)(self.h);
            }
            (self.a.entry_free)(self.e);
            (self.a.write_free)(self.h);
            drop(Box::from_raw(self.out));
        }
    }
}

impl Writer {
    /// `name` určuje formát, píše sa do `to`.
    pub fn new(to: &Path, name: &Path) -> Result<Self, String> {
        let a = api()?;
        let out = Box::into_raw(Box::new(Out { file: File::create(to).map_err(|e| why(&e))?, error: None }));
        unsafe {
            let w = Self { a, h: (a.write_new)(), e: (a.entry_new)(), out, done: false };
            if crate::files::ext(name) == "7Z" {
                w.check((a.write_set_format_7zip)(w.h))?;
            } else {
                w.check((a.write_set_format_zip)(w.h))?;
                // Bez toho by názvy boli v kódovaní tohto PC a inde by sa pokazili.
                w.check((a.write_set_options)(w.h, c"zip:hdrcharset=UTF-8".as_ptr()))?;
            }
            // Koniec súboru sa nedopĺňa nulami.
            w.check((a.write_set_bytes_in_last_block)(w.h, 1))?;
            w.check((a.write_open)(w.h, out.cast(), None, Some(written), None))?;
            Ok(w)
        }
    }

    fn check(&self, code: i32) -> Result<(), String> {
        if code >= 0 {
            return Ok(());
        }
        if let Some(e) = unsafe { &(*self.out).error } {
            return Err(why(e));
        }
        let p = unsafe { (self.a.error_string)(self.h) };
        let s = if p.is_null() { Default::default() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy() };
        Err(tf("Do archívu sa nedá zapísať: {}", &[&s]))
    }

    /// Začne položku. Názov má lomky ako na webe, `size` priečinka je `None`.
    pub fn start(&mut self, name: &str, size: Option<u64>, time: u64) -> Result<(), String> {
        let (a, dir) = (self.a, size.is_none());
        let name = if dir { format!("{name}/") } else { name.into() };
        unsafe {
            (a.entry_free)(self.e);
            self.e = (a.entry_new)();
            (a.entry_copy_pathname_w)(self.e, HSTRING::from(name).as_ptr());
            (a.entry_set_filetype)(self.e, if dir { FOLDER } else { FILE }.into());
            (a.entry_set_perm)(self.e, if dir { 0o755 } else { 0o644 });
            (a.entry_set_size)(self.e, size.unwrap_or(0) as i64);
            (a.entry_set_mtime)(self.e, (time / 10_000_000) as i64 - EPOCH, (time % 10_000_000) as i32 * 100);
            self.check((a.write_header)(self.h, self.e))
        }
    }

    pub fn write(&mut self, mut b: &[u8]) -> Result<(), String> {
        while !b.is_empty() {
            let n = unsafe { (self.a.write_data)(self.h, b.as_ptr(), b.len()) };
            if n <= 0 {
                self.check(n.min(-1) as i32)?;
            }
            b = &b[n as usize..];
        }
        Ok(())
    }

    pub fn end(&mut self) -> Result<(), String> {
        self.check(unsafe { (self.a.write_finish_entry)(self.h) })
    }

    pub fn close(mut self) -> Result<(), String> {
        self.done = true;
        self.check(unsafe { (self.a.write_close)(self.h) })
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// RAR vytvoriť nevieme, tento spravil WinRAR: `a.txt` s textom „ahoj“ a `ďalší\b.txt`.
    pub const RAR: &[u8] = include_bytes!("../assets/skuska.rar");

    #[test]
    fn names_and_paths() {
        let yes = ["a.zip", "A.ZIP", "b.7z", "c.rar", "d.tar.gz", "e.tgz", "f.tar"];
        assert!(yes.iter().all(|n| known(Path::new(n))));
        assert!(["a.gz", ".zip", "zip", "a.zip.txt", "a.docx"].iter().all(|n| !known(Path::new(n))));
        let s = |n| stem(Path::new(n));
        assert_eq!([s("a.zip"), s("a.tar.gz"), s("f.part01.rar"), s("v1.2.7z")], ["a", "a", "f", "v1.2"]);
        assert_eq!((under("a\\b", "a"), under("a", "a"), under("ab", "a")), (Some("b"), Some(""), None));
        assert_eq!(under("a\\b", ""), Some("a\\b"));
        assert_eq!(split(Path::new("C:\\nie je\\a.zip\\x")), None);
    }

    #[test]
    fn dangerous_names_never_leave_the_folder() {
        assert_eq!(clean("./a//b/ž.txt").unwrap(), "a\\b\\ž.txt");
        assert_eq!(clean("./").unwrap(), "");
        for bad in ["../x", "a/../../x", "a\\..\\x", ".."] {
            assert_eq!(clean(bad), None, "{bad}");
        }
        assert_eq!(clean("C:\\Windows\\x").unwrap(), "C_\\Windows\\x");
        assert_eq!(clean("/etc/x").unwrap(), "etc\\x");
        assert_eq!(clean("a.txt:skryté").unwrap(), "a.txt_skryté");
        assert_eq!(clean("NUL/con.txt/a. ./...").unwrap(), "_NUL\\_con.txt\\a\\_");
    }

    #[test]
    fn rar_is_a_folder() {
        let d = std::env::temp_dir().join(format!("ostro-rar-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let f = d.join("skúška.rar");
        fs::write(&f, RAR).unwrap();
        fs::write(stream(&f), "[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
        let names = |p: &Path| {
            let mut v: Vec<_> = crate::browse::read(p).unwrap().into_iter().map(|e| (e.name, e.size, e.attr)).collect();
            v.sort();
            v
        };
        assert_eq!(names(&f), [("a.txt".into(), 4, 0), ("ďalší".into(), 0, 16)]);
        assert_eq!(names(&f.join("ďalší")), [("b.txt".into(), 1, 0)]);
        assert_eq!(crate::browse::read(&f.join("nič")).unwrap_err().kind(), io::ErrorKind::NotFound);
        // Na pozretie ide do dočasného priečinka, iba na čítanie a aj so značkou, že je z internetu.
        let t = to_temp(&f.join("ďalší\\b.txt"), || true).unwrap();
        assert!(fs::read(&t).unwrap() == b"b" && t.ends_with("b.txt") && !t.starts_with(&d));
        assert!(fs::metadata(&t).unwrap().permissions().readonly() && zone(&t) == zone(&f) && zone(&f).is_some());
        assert_eq!(to_temp(&f.join("ďalší\\b.txt"), || false).unwrap(), t);
        assert_eq!(to_temp(&f, || true).unwrap(), f);
        fs::remove_dir_all(shelf()).unwrap();
        fs::write(&f, "toto nie je archív").unwrap();
        assert!(crate::browse::read(&f).is_err());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn names_without_a_charset_mark() {
        // „é“ je 0x82 v každej bežnej stránke OEM (437, 850, 852). `made` je systém, na ktorom ZIP vznikol.
        let zip = |name: &[u8], made: u8, mark: u8| {
            let n = name.len() as u8;
            let local = [&b"PK\x03\x04\x14\0\0"[..], &[mark], &[0; 18], &[n, 0, 0, 0], name].concat();
            let list = [&b"PK\x01\x02\x14"[..], &[made, 20, 0, 0, mark], &[0; 18], &[n], &[0; 17], name].concat();
            let sizes = [list.len() as u8, 0, 0, 0, local.len() as u8, 0, 0, 0, 0, 0];
            [&local[..], &list, b"PK\x05\x06\0\0\0\0\x01\0\x01\0", &sizes].concat()
        };
        let f = std::env::temp_dir().join(format!("ostro-nazvy-{}.zip", std::process::id()));
        for made in [0, 3] {
            for (name, mark, want) in [
                (&b"caf\x82.txt"[..], 0, "café.txt"),
                ("žltý kôň €.txt".as_bytes(), 0, "žltý kôň €.txt"),
                ("žltý kôň €.txt".as_bytes(), 8, "žltý kôň €.txt"),
            ] {
                fs::write(&f, zip(name, made, mark)).unwrap();
                let got = Reader::open(&f).unwrap().next().unwrap().unwrap();
                assert_eq!(got.path.as_deref(), Some(want), "{made} {mark}");
            }
        }
        fs::remove_file(f).unwrap();
    }

    #[test]
    fn lying_size_never_reaches_the_disk() {
        // Päť bajtov v nestlačenom bloku deflate, archív tvrdí veľkosť `says`.
        let body = b"\x01\x05\0\xfa\xffahoj!";
        let zip = |says: u8| {
            let sizes = [&[0, 0, 0, 0, body.len() as u8, 0, 0, 0, says, 0, 0, 0, 1, 0, 0, 0][..]].concat();
            let local = [&b"PK\x03\x04\x14\0\0\0\x08\0\0\0\0\0"[..], &sizes, b"a", body].concat();
            let list = [&b"PK\x01\x02\x14\0\x14\0\0\0\x08\0\0\0\0\0"[..], &sizes, &[0; 14], b"a"].concat();
            let ends = [list.len() as u8, 0, 0, 0, local.len() as u8, 0, 0, 0, 0, 0];
            [&local[..], &list, b"PK\x05\x06\0\0\0\0\x01\0\x01\0", &ends].concat()
        };
        let d = std::env::temp_dir().join(format!("ostro-lož-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let (f, to) = (d.join("a.zip"), d.join("a"));
        fs::write(&f, zip(1)).unwrap();
        let mut r = Reader::open(&f).unwrap();
        let i = r.next().unwrap().unwrap();
        assert_eq!(i.size, Some(1));
        let e = r.save(&i, &to, None, |_| true).unwrap_err();
        // Pri ZIP to stráži už knižnica, inde naša kontrola v `save`.
        assert!(e.archive, "{}", e.text);
        assert_eq!(fs::metadata(&to).unwrap().len(), 0);
        drop(r);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn unreadable_mark_still_warns() {
        let f = std::env::temp_dir().join(format!("ostro-znacka-{}.zip", std::process::id()));
        fs::write(&f, "x").unwrap();
        assert_eq!(zone(&f), None);
        fs::write(stream(&f), vec![b'x'; 70_000]).unwrap();
        assert!(zone(&f).unwrap().ends_with(b"ZoneId=3\r\n"));
        fs::write(stream(&f), "[ZoneTransfer]\r\nZoneId=4\r\n").unwrap();
        assert!(zone(&f).unwrap().ends_with(b"ZoneId=4\r\n"));
        fs::remove_file(f).unwrap();
    }

    #[test]
    fn time_goes_there_and_back() {
        let now = SystemTime::now();
        let t = now.duration_since(SystemTime::UNIX_EPOCH).unwrap();
        let ft = (t.as_secs() + EPOCH as u64) * 10_000_000 + t.subsec_nanos() as u64 / 100;
        assert!(now.duration_since(moment(ft)).unwrap() < Duration::from_micros(1));
        // Koniec roka 9999 nesmie zhodiť appku.
        moment((LAST + EPOCH) as u64 * 10_000_000);
    }
}
