//! Procesy: jedno čítanie z jadra pre všetky naraz, spojenie do appiek, ukončenie a stráženie dlhej záťaže.
//! Okno je v `tasks_ui.rs`.
use crate::taskbar;
use crate::widgets::{cpu_times, load};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SYSTEM_INFORMATION_CLASS};
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, w};

/// Začiatok záznamu `SYSTEM_PROCESS_INFORMATION` na 64 bitoch. Hlavička Windows tieto polia skrýva ako `Reserved`.
#[repr(C)]
struct Raw {
    next: u32,
    threads: u32,
    /// Pamäť, ktorú má iba tento proces, to isté číslo ukazuje Správca úloh Windowsu.
    private: i64,
    _faults: [u32; 2],
    _cycles: u64,
    born: i64,
    user: i64,
    kernel: i64,
    name: UNICODE_STRING,
    _priority: i64,
    pid: usize,
    parent: usize,
    handles: u32,
    session: u32,
    _memory: [usize; 13],
    _counts: [i64; 3],
    read: i64,
    written: i64,
}
const _: () = assert!(std::mem::offset_of!(Raw, pid) == 80 && std::mem::offset_of!(Raw, read) == 232);

/// Číslo procesu Windows používa znova, spolu s časom vzniku je jedinečné.
pub type Id = (u32, i64);

#[derive(Clone, Debug, Default)]
pub struct Proc {
    pub id: Id,
    pub parent: u32,
    pub file: String,
    /// Čas procesora v stovkách nanosekúnd.
    time: u64,
    pub mem: u64,
    io: u64,
}

/// Všetky procesy bez nečinnosti, práva správcu netreba.
pub fn snapshot() -> Vec<Proc> {
    // u64 kvôli zarovnaniu.
    let mut buf = vec![0u64; 128 << 10];
    let mut need = 0;
    loop {
        let r = unsafe {
            let size = size_of_val(&buf[..]) as u32;
            NtQuerySystemInformation(SYSTEM_INFORMATION_CLASS(5), buf.as_mut_ptr().cast(), size, &mut need)
        };
        match r {
            STATUS_SUCCESS => break,
            // Medzi volaniami mohli pribudnúť ďalšie.
            STATUS_INFO_LENGTH_MISMATCH => buf = vec![0; need as usize / 8 + (16 << 10)],
            _ => return Vec::new(),
        }
    }
    let (mut out, mut at) = (Vec::new(), buf.as_ptr().cast::<u8>());
    loop {
        // Záznamy píše jadro, každý leží celý v `buf` a posledný má `next` nula.
        let r = unsafe { &*at.cast::<Raw>() };
        if r.pid != 0 {
            let name = match r.name.Buffer.is_null() {
                true => String::new(),
                false => unsafe {
                    String::from_utf16_lossy(std::slice::from_raw_parts(r.name.Buffer.0, r.name.Length as usize / 2))
                },
            };
            out.push(Proc {
                id: (r.pid as u32, r.born),
                parent: r.parent as u32,
                file: name,
                time: (r.user + r.kernel) as u64,
                mem: r.private.max(0) as u64,
                io: (r.read + r.written) as u64,
            });
        }
        if r.next == 0 {
            return out;
        }
        at = unsafe { at.add(r.next as usize) };
    }
}

/// Cesta k programu. Na rozdiel od `OpenProcess` ju takto Windows povie aj o cudzom procese.
fn path_of(pid: u32, disks: &[(String, String)]) -> Option<PathBuf> {
    #[repr(C)]
    struct Ask {
        pid: usize,
        name: UNICODE_STRING,
    }
    let mut buf = [0u16; 1024];
    let name = UNICODE_STRING { Length: 0, MaximumLength: 2048, Buffer: windows::core::PWSTR(buf.as_mut_ptr()) };
    let mut a = Ask { pid: pid as usize, name };
    let size = size_of::<Ask>() as u32;
    let r = unsafe { NtQuerySystemInformation(SYSTEM_INFORMATION_CLASS(88), (&raw mut a).cast(), size, &mut 0) };
    let n = a.name.Length as usize / 2;
    (r.is_ok() && n > 0).then(|| letter(&String::from_utf16_lossy(&buf[..n]), disks))
}

/// `\Device\HarddiskVolume3\a.exe` -> `C:\a.exe`
fn letter(path: &str, disks: &[(String, String)]) -> PathBuf {
    let hit = disks.iter().find_map(|(l, dev)| {
        let rest = path.strip_prefix(dev.as_str())?;
        rest.starts_with('\\').then(|| format!("{l}{rest}"))
    });
    hit.unwrap_or_else(|| path.into()).into()
}

fn disks() -> Vec<(String, String)> {
    let one = |i: u8| {
        let l = format!("{}:", (b'A' + i) as char);
        let mut buf = [0u16; 512];
        let n = unsafe { QueryDosDeviceW(&HSTRING::from(&l), Some(&mut buf)) };
        let end = buf.iter().position(|c| *c == 0)?;
        (n > 0).then(|| (l, String::from_utf16_lossy(&buf[..end])))
    };
    (0..26).filter_map(one).collect()
}

/// Názov appky z jej súboru, napríklad `Brave Browser`.
fn description(exe: &Path) -> Option<String> {
    let name = HSTRING::from(exe);
    unsafe {
        let n = GetFileVersionInfoSizeW(&name, None);
        let mut data = vec![0u8; n as usize];
        if n == 0 || GetFileVersionInfoW(&name, None, n, data.as_mut_ptr().cast()).is_err() {
            return None;
        }
        let find = |what: &HSTRING| {
            let (mut at, mut len) = (std::ptr::null_mut(), 0u32);
            let ok = VerQueryValueW(data.as_ptr().cast(), what, &mut at, &mut len).as_bool();
            // Dĺžku píše autor súboru, za načítané bajty sa nesmie čítať.
            let from = (at as usize).checked_sub(data.as_ptr() as usize).filter(|_| ok && !at.is_null())?;
            data.get(from..).map(|rest| (rest, len as usize))
        };
        let (at, len) = find(&HSTRING::from("\\VarFileInfo\\Translation"))?;
        let &[a, b, c, d, ..] = at.get(..len)? else { return None };
        let (lang, page) = (u16::from_le_bytes([a, b]), u16::from_le_bytes([c, d]));
        let (at, len) = find(&HSTRING::from(format!("\\StringFileInfo\\{lang:04x}{page:04x}\\FileDescription")))?;
        let wide = at.as_chunks::<2>().0.iter().take(len).map(|c| u16::from_le_bytes(*c)).take_while(|&c| c != 0);
        let text = String::from_utf16_lossy(&wide.collect::<Vec<_>>());
        Some(text.trim().to_string()).filter(|t| !t.is_empty())
    }
}

fn app_name(exe: &Path) -> String {
    description(exe).unwrap_or_else(|| crate::mic::app_name(&exe.to_string_lossy()))
}

// --- Appky ---

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    App,
    /// Procesy Windowsu bez vlastného okna, sú spolu v jednom riadku.
    Windows,
    /// Samotné Ostro sa ukončuje z ponuky pri hodinách, inak by po sebe neupratalo.
    Own,
}

#[derive(Clone, Debug)]
pub struct One {
    pub id: Id,
    pub file: String,
    pub path: Option<PathBuf>,
    /// Podiel z celého procesora 0..1.
    pub cpu: f32,
    pub mem: u64,
    /// Bajty za sekundu.
    pub io: u64,
    /// Patrí Windowsu, aj keď má okno.
    pub system: bool,
    pub critical: bool,
    pub window: bool,
}

#[derive(Clone, Debug)]
pub struct App {
    pub key: String,
    pub name: String,
    pub path: Option<PathBuf>,
    pub kind: Kind,
    pub all: Vec<One>,
    pub cpu: f32,
    pub mem: u64,
    pub io: u64,
}

pub struct Sample {
    pub apps: Vec<App>,
    /// Prvé meranie procesor ani disk ešte nepozná.
    pub ready: bool,
    pub cpu: f32,
    pub io: u64,
    /// Obsadená a celá pamäť.
    pub mem: (u64, u64),
}

/// Bez nich sa Windows zosype alebo hneď reštartuje.
const CRITICAL: [&str; 16] = [
    "system",
    "registry",
    "memory compression",
    "secure system",
    "smss.exe",
    "csrss.exe",
    "wininit.exe",
    "winlogon.exe",
    "services.exe",
    "lsass.exe",
    "lsaiso.exe",
    "svchost.exe",
    "dwm.exe",
    "fontdrvhost.exe",
    "logonui.exe",
    "ntoskrnl.exe",
];
/// Z priečinka Windows, ale púšťa ich používateľ alebo jeho appka.
const TOOLS: [&str; 7] =
    ["explorer.exe", "cmd.exe", "powershell.exe", "wscript.exe", "cscript.exe", "msiexec.exe", "taskmgr.exe"];
/// Web vložený v inej appke, patrí tomu, kto ho spustil.
const WEBVIEW: &str = "msedgewebview2.exe";

fn is_critical(file: &str) -> bool {
    CRITICAL.iter().any(|c| file.eq_ignore_ascii_case(c))
}

fn of_windows(path: Option<&Path>, root: &str) -> bool {
    // Bez cesty sú iba časti jadra.
    path.is_none_or(|p| {
        let p = p.to_string_lossy().to_lowercase();
        p.strip_prefix(root).is_some_and(|r| r.starts_with('\\')) || !p.contains('\\')
    })
}

fn windows_dir() -> String {
    std::env::var("SystemRoot").unwrap_or("C:\\Windows".into()).to_lowercase()
}

/// Poradie procesu, ktorého appke patrí proces `i`.
fn owner(all: &[Proc], by_pid: &HashMap<u32, usize>, mut i: usize) -> usize {
    // Rodič musí byť starší, inak je to nový proces s číslom po ňom. Preto sa cyklus skončí.
    while let Some(&p) = by_pid.get(&all[i].parent) {
        let same = all[p].file.eq_ignore_ascii_case(&all[i].file) || all[i].file.eq_ignore_ascii_case(WEBVIEW);
        if !same || all[p].id.1 >= all[i].id.1 {
            break;
        }
        i = p;
    }
    i
}

/// Okná, ktoré sa dajú zavrieť, a proces, ktorému patria.
fn windows() -> Vec<(isize, u32)> {
    let pid = |h: HWND| {
        let mut pid = 0;
        // Okno appky zo Storu drží cudzí rám, jej vlastné je v ňom.
        let inner = unsafe { FindWindowExW(Some(h), None, w!("Windows.UI.Core.CoreWindow"), None) };
        unsafe { GetWindowThreadProcessId(inner.unwrap_or(h), Some(&mut pid)) };
        pid
    };
    taskbar::windows().into_iter().map(|h| (h.0 as isize, pid(h))).collect()
}

/// Čas procesora a prenesené bajty od spustenia procesu.
type Spent = HashMap<Id, (u64, u64)>;

/// Číta procesy a pamätá si, čo sa medzi meraniami nemení.
pub struct Reader {
    disks: Vec<(String, String)>,
    paths: HashMap<Id, Option<PathBuf>>,
    names: HashMap<PathBuf, String>,
    last: Option<(Instant, Spent)>,
    root: String,
    me: PathBuf,
}

impl Reader {
    pub fn new() -> Self {
        let me = std::env::current_exe().unwrap_or_default();
        Self {
            disks: disks(),
            paths: HashMap::new(),
            names: HashMap::new(),
            last: None,
            root: windows_dir(),
            me,
        }
    }

    pub fn read(&mut self) -> Sample {
        let all = snapshot();
        let now = Instant::now();
        let old = self.last.take();
        let span = old.as_ref().map_or(1.0, |o| now.duration_since(o.0).as_secs_f64().max(0.001));
        let (cores, alive) = (cores(), all.iter().map(|p| p.id).collect::<HashSet<_>>());
        self.paths.retain(|id, _| alive.contains(id));
        for p in &all {
            self.paths.entry(p.id).or_insert_with(|| path_of(p.id.0, &self.disks));
        }
        let shown: HashSet<u32> = windows().into_iter().map(|w| w.1).collect();
        let by_pid: HashMap<u32, usize> = all.iter().enumerate().map(|(i, p)| (p.id.0, i)).collect();
        let mut apps: HashMap<String, App> = HashMap::new();
        for (i, p) in all.iter().enumerate() {
            let path = self.paths[&p.id].clone();
            let system = of_windows(path.as_deref(), &self.root);
            // Nový proces doteraz nebol, celý jeho čas teda patrí tomuto meraniu.
            let (time, io) = match &old {
                Some((_, o)) => {
                    let was = o.get(&p.id).copied().unwrap_or_default();
                    (p.time.saturating_sub(was.0), p.io.saturating_sub(was.1))
                }
                None => (0, 0),
            };
            let one = One {
                id: p.id,
                file: p.file.clone(),
                path,
                cpu: (time as f64 / (span * 1e7 * cores)) as f32,
                mem: p.mem,
                io: (io as f64 / span) as u64,
                system,
                critical: system && is_critical(&p.file),
                window: shown.contains(&p.id.0),
            };
            let top = &all[owner(&all, &by_pid, i)];
            let exe = self.paths[&top.id].clone();
            let alone = TOOLS.iter().any(|t| top.file.eq_ignore_ascii_case(t)) || shown.contains(&top.id.0);
            let hidden = of_windows(exe.as_deref(), &self.root) && (!alone || is_critical(&top.file));
            let own = exe.as_deref().is_some_and(|e| crate::manager::same(e, &self.me));
            let (kind, key) = match &exe {
                _ if hidden => (Kind::Windows, String::new()),
                Some(e) => (if own { Kind::Own } else { Kind::App }, e.to_string_lossy().to_lowercase()),
                None => (Kind::App, top.file.to_lowercase()),
            };
            let app = apps.entry(key.clone()).or_insert_with(|| {
                let named = |e: &PathBuf| self.names.entry(e.clone()).or_insert_with(|| app_name(e)).clone();
                let exe = exe.filter(|_| !hidden);
                let name = if hidden { String::new() } else { exe.as_ref().map_or(top.file.clone(), named) };
                App { key, name, path: exe, kind, all: Vec::new(), cpu: 0.0, mem: 0, io: 0 }
            });
            app.cpu += one.cpu;
            app.mem += one.mem;
            app.io += one.io;
            app.all.push(one);
        }
        self.last = Some((now, all.iter().map(|p| (p.id, (p.time, p.io))).collect()));
        let apps: Vec<App> = apps.into_values().collect();
        Sample {
            ready: old.is_some(),
            cpu: apps.iter().map(|a| a.cpu).sum::<f32>().min(1.0),
            io: apps.iter().map(|a| a.io).sum(),
            mem: taskbar::memory(),
            apps,
        }
    }
}

fn cores() -> f64 {
    std::thread::available_parallelism().map_or(1, |n| n.get()) as f64
}

// --- Ukončenie ---

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Fail {
    Critical,
    /// Beží s právami správcu alebo ho chráni Windows.
    Denied,
}

/// Slušne požiada okná týchto procesov, appka sa môže opýtať na uloženie. Vráti, či nejaké boli.
pub fn close(ids: &[Id]) -> bool {
    let wins: Vec<isize> =
        windows().into_iter().filter(|w| ids.iter().any(|i| i.0 == w.1)).map(|w| w.0).collect();
    taskbar::close(&wins);
    !wins.is_empty()
}

/// Ukončí procesy hneď. Ak je medzi nimi kritický, neukončí žiadny.
pub fn end(ids: &[Id]) -> Result<(), Fail> {
    let mut open = Vec::new();
    let mut r = Ok(());
    for &(pid, born) in ids {
        match look(pid, born) {
            Ok(Some(h)) => open.push(h),
            // Medzitým skončil sám.
            Ok(None) => {}
            Err(e) => r = if r == Err(Fail::Critical) { r } else { Err(e) },
        }
    }
    for h in open {
        unsafe {
            if r != Err(Fail::Critical) && TerminateProcess(h, 1).is_err() {
                r = Err(Fail::Denied);
            }
            _ = CloseHandle(h);
        }
    }
    r
}

/// Otvorí presne tento proces na ukončenie.
fn look(pid: u32, born: i64) -> Result<Option<HANDLE>, Fail> {
    unsafe {
        let h = match OpenProcess(PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(h) => h,
            Err(e) if e.code() == E_INVALIDARG || e.code() == ERROR_INVALID_PARAMETER.to_hresult() => return Ok(None),
            Err(_) => return Err(Fail::Denied),
        };
        let (mut made, mut a, mut b, mut c) = Default::default();
        let known = GetProcessTimes(h, &mut made, &mut a, &mut b, &mut c).is_ok();
        let same = known && (made.dwHighDateTime as i64) << 32 | made.dwLowDateTime as i64 == born;
        // Skončený proces existuje, kým naň niekto drží odkaz, a ukončiť sa už nedá. 259 = ešte beží.
        let mut code = 259;
        _ = GetExitCodeProcess(h, &mut code);
        let same = same && code == 259;
        let mut critical = BOOL(0);
        // Čo sa nedá overiť, berie sa ako kritické.
        let safe = IsProcessCritical(h, &mut critical).is_ok() && !critical.as_bool();
        if same && safe {
            return Ok(Some(h));
        }
        _ = CloseHandle(h);
        if same { Err(Fail::Critical) } else { Ok(None) }
    }
}

// --- Dlhá záťaž ---

/// Podiel celého procesora a obsadená pamäť, od ktorých je záťaž nezvyčajná.
const CPU: f32 = 0.25;
const RAM: f32 = 0.9;
/// Koľko minút po sebe musí trvať.
pub const LONG: u32 = 5;
const AGAIN: Duration = Duration::from_secs(3600);

#[derive(Clone, PartialEq, Debug)]
pub struct Heavy {
    /// Súbor, podľa ktorého sa appka znova neohlási.
    pub file: String,
    pub name: String,
    /// Podiel procesora, inak bajty pamäte a ako je plná.
    pub cpu: Option<f32>,
    pub mem: (u64, f32),
}

/// Raz za minútu pozrie iba na celkovú záťaž. Procesy číta, až keď je vysoká.
#[derive(Default)]
pub struct Strain {
    last: Option<(Instant, (u64, u64))>,
    /// Čas procesora z minulej minúty.
    before: Option<(Instant, HashMap<Id, u64>)>,
    /// Koľko minút po sebe berie program priveľa.
    runs: HashMap<String, u32>,
    full: u32,
    told: HashMap<String, Instant>,
}

impl Strain {
    /// Lacná časť. Vráti, či treba čítať procesy a či kvôli procesoru.
    fn minute(&mut self) -> Option<bool> {
        let (now, times) = (Instant::now(), cpu_times()?);
        let old = self.last.replace((now, times));
        // Po uspatí alebo hre by priemer zahŕňal aj čas, keď sa nemeralo.
        let busy = old.filter(|o| now.duration_since(o.0) < Duration::from_secs(100)).and_then(|o| load(o.1, times));
        let hot = busy.is_some_and(|b| b >= CPU);
        if !hot {
            self.before = None;
            self.runs.clear();
        }
        let (used, total) = taskbar::memory();
        let full = busy.is_some() && used as f32 / total.max(1) as f32 >= RAM;
        self.full = if full { self.full + 1 } else { 0 };
        (hot || self.full >= LONG).then_some(hot)
    }

    /// Minúta s podielmi programov. Vráti ten, ktorý berie priveľa už dlho.
    fn count(&mut self, used: &HashMap<String, f32>) -> Option<(String, f32)> {
        self.runs.retain(|f, _| used.get(f).is_some_and(|u| *u >= CPU));
        for (f, _) in used.iter().filter(|u| *u.1 >= CPU) {
            *self.runs.entry(f.clone()).or_default() += 1;
        }
        let long = self.runs.iter().filter(|r| *r.1 >= LONG && self.may(r.0));
        long.map(|r| (r.0.clone(), used[r.0])).max_by(|a, b| a.1.total_cmp(&b.1))
    }

    fn may(&self, file: &str) -> bool {
        self.told.get(file).is_none_or(|t| t.elapsed() >= AGAIN)
    }

    /// Upozornenie sa naozaj ukázalo.
    pub fn told(&mut self, file: &str) {
        self.told.insert(file.into(), Instant::now());
    }

    fn find(&mut self, hot: bool) -> Option<Heavy> {
        let (all, now) = (snapshot(), Instant::now());
        // Časti Windowsu sa ukončiť nedajú, upozornenie na ne by iba rušilo.
        let apps = || all.iter().filter(|p| !p.file.is_empty() && !is_critical(&p.file));
        let named = |file: &str, cpu, mem| {
            let pid = all.iter().find(|p| p.file == file)?.id.0;
            let name = path_of(pid, &disks()).map_or_else(|| file.into(), |p| app_name(&p));
            Some(Heavy { file: file.into(), name, cpu, mem })
        };
        if hot {
            let times = apps().map(|p| (p.id, p.time)).collect();
            if let Some((then, old)) = self.before.replace((now, times)) {
                let span = now.duration_since(then).as_secs_f64().max(1.0) * 1e7 * cores();
                let mut used: HashMap<String, f32> = HashMap::new();
                for p in apps() {
                    let was = old.get(&p.id).copied().unwrap_or_default();
                    *used.entry(p.file.clone()).or_default() += (p.time.saturating_sub(was) as f64 / span) as f32;
                }
                if let Some((file, v)) = self.count(&used) {
                    return named(&file, Some(v), (0, 0.0));
                }
            }
        }
        if self.full < LONG {
            return None;
        }
        let mut mem: HashMap<&str, u64> = HashMap::new();
        apps().for_each(|p| *mem.entry(&p.file).or_default() += p.mem);
        let (file, most) = mem.into_iter().max_by_key(|m| m.1).filter(|m| self.may(m.0))?;
        let (used, total) = taskbar::memory();
        named(file, None, (most, used as f32 / total.max(1) as f32))
    }
}

/// Volať raz za minútu. Čo sa našlo, príde oknu `to` ako `Box<Heavy>` v `lParam`.
pub fn watch(s: &Arc<Mutex<Strain>>, to: HWND, message: u32) {
    // Predošlé čítanie ešte beží, minúta sa vynechá.
    let Some(hot) = s.try_lock().ok().and_then(|mut s| s.minute()) else { return };
    let (s, to) = (s.clone(), to.0 as isize);
    std::thread::spawn(move || {
        let Some(h) = s.lock().ok().and_then(|mut s| s.find(hot)) else { return };
        let p = Box::into_raw(Box::new(h));
        unsafe {
            if PostMessageW(Some(HWND(to as _)), message, WPARAM(0), LPARAM(p as isize)).is_err() {
                drop(Box::from_raw(p));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: u32, parent: u32, born: i64, file: &str) -> Proc {
        Proc { id: (pid, born), parent, file: file.into(), ..Default::default() }
    }

    #[test]
    fn processes_of_one_app_are_together() {
        let all = [
            p(1, 99, 1, "explorer.exe"),
            p(2, 1, 2, "brave.exe"),
            p(3, 2, 3, "Brave.exe"),
            p(4, 1, 4, "teams.exe"),
            p(5, 4, 5, "msedgewebview2.exe"),
            p(6, 5, 6, "msedgewebview2.exe"),
            // Rodič s číslom 8 vznikol neskôr, je to už iný proces.
            p(7, 8, 7, "a.exe"),
            p(8, 7, 9, "a.exe"),
        ];
        let by: HashMap<u32, usize> = all.iter().enumerate().map(|(i, p)| (p.id.0, i)).collect();
        let owners: Vec<u32> = (0..all.len()).map(|i| all[owner(&all, &by, i)].id.0).collect();
        assert_eq!(owners, [1, 2, 2, 4, 4, 4, 7, 7]);
    }

    #[test]
    fn windows_is_recognised_by_its_folder() {
        let is = |p: &str| of_windows(Some(Path::new(p)), "c:\\windows");
        assert!(is("C:\\Windows\\System32\\svchost.exe") && of_windows(None, "c:\\windows"));
        assert!(!is("C:\\WindowsApps\\svchost.exe") && !is("D:\\Windows\\svchost.exe"));
        assert!(is_critical("CSRSS.exe") && !is_critical("explorer.exe"));
        let d = [("C:".into(), "\\Device\\HarddiskVolume3".into())];
        assert_eq!(letter("\\Device\\HarddiskVolume3\\a.exe", &d), Path::new("C:\\a.exe"));
        assert_eq!(letter("\\Device\\HarddiskVolume31\\a.exe", &d), Path::new("\\Device\\HarddiskVolume31\\a.exe"));
    }

    #[test]
    fn only_long_strain_is_told_and_once() {
        let mut s = Strain::default();
        let used = |v| HashMap::from([("hra.exe".to_string(), v), ("mala.exe".to_string(), 0.1)]);
        for _ in 1..LONG {
            assert_eq!(s.count(&used(0.5)), None);
        }
        // Jedna pokojná minúta počítanie zruší.
        assert_eq!(s.count(&used(0.2)), None);
        for _ in 1..LONG {
            assert_eq!(s.count(&used(0.5)), None);
        }
        assert_eq!(s.count(&used(0.5)), Some(("hra.exe".into(), 0.5)));
        // Kým sa neukázalo, ponúkne sa znova.
        assert!(s.count(&used(0.5)).is_some());
        s.told("hra.exe");
        assert_eq!(s.count(&used(0.5)), None);
    }

    /// Ukončí iba proces, ktorý si test sám spustil.
    #[test]
    fn ends_exactly_the_right_process() {
        use std::os::windows::process::CommandExt;
        let mut c = std::process::Command::new(crate::apps::system_dir().join("ping.exe"));
        let mut child = c.args(["-n", "60", "127.0.0.1"]).stdout(std::process::Stdio::null()).creation_flags(0x0800_0000).spawn().unwrap();
        let id = snapshot().into_iter().find(|p| p.id.0 == child.id()).unwrap().id;
        // Rovnaké číslo, iný čas vzniku: tento proces už neexistuje.
        assert_eq!(end(&[(id.0, id.1 - 1)]), Ok(()));
        assert!(child.try_wait().unwrap().is_none());
        assert_eq!(end(&[id]), Ok(()));
        assert_eq!(child.wait().unwrap().code(), Some(1));
        assert_eq!(end(&[id]), Ok(()));
    }

    #[test]
    fn own_process_is_measured() {
        let mut r = Reader::new();
        assert!(!r.read().ready);
        let end = Instant::now() + Duration::from_millis(200);
        while Instant::now() < end {}
        let s = r.read();
        let me = s.apps.iter().find(|a| a.kind == Kind::Own).unwrap();
        assert!(s.ready && me.mem > 0 && me.cpu > 0.2 / cores() as f32, "{me:?}");
        let system = s.apps.iter().find(|a| a.kind == Kind::Windows).unwrap();
        assert!(system.all.iter().any(|o| o.critical && o.file.eq_ignore_ascii_case("csrss.exe")));
    }
}
