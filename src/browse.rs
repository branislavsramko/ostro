//! Správca súborov bez okna: čítanie a triedenie priečinka, karta s históriou a výberom, písanie do poľa, uložený stav.
use crate::anim::Spring;
use crate::archive;
use crate::bin;
use crate::find::{Find, Mask, Seek};
use crate::lang::{decimal, tf, tr};
use crate::remote;
use crate::shell::plain;
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::Metadata;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use windows::Win32::Foundation::{FILETIME, HANDLE, LPARAM, SYSTEMTIME};
use windows::Win32::Globalization::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::core::{HSTRING, PCWSTR};

// --- Priečinok ---

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: OsString,
    pub size: u64,
    /// Čas zmeny ako FILETIME.
    pub time: u64,
    pub attr: u32,
    /// Iba vo výsledkoch: číslo skupiny duplicít, rozdiel pri porovnaní alebo `find::SPACE`.
    pub tag: u32,
    /// Iba pri porovnaní: veľkosť a čas súboru na pravej strane, ak je na oboch.
    pub other: (u64, u64),
}

impl Entry {
    pub fn new(name: OsString, m: &Metadata) -> Self {
        let size = if m.is_dir() { 0 } else { m.file_size() };
        Self { name, size, time: m.last_write_time(), attr: m.file_attributes(), tag: 0, other: (0, 0) }
    }

    /// Názov bez cesty, výsledok hľadania ju má pred ním.
    pub fn file(&self) -> &OsStr {
        Path::new(&self.name).file_name().unwrap_or(&self.name)
    }

    pub fn is_dir(&self) -> bool {
        self.attr & FILE_ATTRIBUTE_DIRECTORY.0 != 0
    }

    pub fn is_hidden(&self) -> bool {
        self.attr & FILE_ATTRIBUTE_HIDDEN.0 != 0
    }

    /// Prípona veľkými písmenami, priečinok ju nemá.
    pub fn ext(&self) -> String {
        if self.is_dir() { String::new() } else { crate::files::ext(Path::new(&self.name)) }
    }
}

pub fn read(dir: &Path) -> io::Result<Vec<Entry>> {
    if bin::is(dir) {
        return Ok(bin::list());
    }
    if remote::is(dir) {
        return remote::list(dir);
    }
    if let Some((file, inner)) = archive::split(dir) {
        return archive::list(&file, &inner);
    }
    let one = |e: io::Result<std::fs::DirEntry>| {
        let e = e.ok()?;
        // Windows pošle údaje spolu s názvom, na disk sa kvôli nim nejde znova.
        Some(Entry::new(e.file_name(), &e.metadata().ok()?))
    };
    Ok(std::fs::read_dir(dir)?.filter_map(one).collect())
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum By {
    Name,
    Ext,
    Size,
    Time,
}

pub const BY: [(By, &str); 4] = [(By::Name, "name"), (By::Ext, "ext"), (By::Size, "size"), (By::Time, "time")];

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Sort {
    pub by: By,
    pub down: bool,
}

pub const SORT: Sort = Sort { by: By::Name, down: false };

impl Sort {
    /// Klik na stĺpec: ten istý otočí smer, pri veľkosti a čase je najprv najväčšie a najnovšie.
    pub fn click(self, by: By) -> Self {
        Self { by, down: if self.by == by { !self.down } else { matches!(by, By::Size | By::Time) } }
    }
}

/// Kľúč, ktorého bajty idú v poradí podľa jazyka Windows, `súbor 2` pred `súbor 10`.
fn sort_key(name: &OsStr) -> Vec<u8> {
    let s: Vec<u16> = name.encode_wide().collect();
    let flags = LCMAP_SORTKEY | SORT_DIGITSASNUMBERS.0 | NORM_IGNORECASE.0;
    let mut buf = [0u16; 1024];
    // Veľkosť výstupu je pri tomto type v bajtoch, vyrovnávacia pamäť je preto dvojnásobná.
    let n = unsafe { LCMapStringEx(PCWSTR::null(), flags, &s, Some(&mut buf), None, None, LPARAM(0)) } as usize;
    if n == 0 {
        return s.iter().flat_map(|c| c.to_be_bytes()).collect();
    }
    buf.iter().flat_map(|c| c.to_le_bytes()).take(n).collect()
}

/// Poradie na obrazovke ako čísla riadkov v `rows`. `filter` je maska názvov, `kind` iba názvov súborov.
/// Priečinky sú vždy hore, vo výsledkoch so značkou idú namiesto toho spolu tie s rovnakou.
pub fn order(rows: &[Entry], sort: Sort, hidden: bool, filter: &str, kind: &str) -> Vec<u32> {
    struct Line {
        i: u32,
        dir: bool,
        ext: String,
        key: Vec<u8>,
    }
    // Text, z ktorého sa maska nedá spraviť, je priveľmi dlhý a žiadnemu názvu nevyhovie.
    let mask = Mask::new(filter, false).ok();
    let kind = Mask::new(kind, false).ok();
    let fits = |m: &Option<Mask>, e: &Entry| m.as_ref().is_some_and(|m| m.fits(e.file()));
    let shown = |e: &Entry| (hidden || !e.is_hidden()) && fits(&mask, e) && (e.is_dir() || fits(&kind, e));
    let ids: Vec<u32> = (0..rows.len() as u32).filter(|&i| shown(&rows[i as usize])).collect();
    let line = |&i: &u32| {
        let e = &rows[i as usize];
        let ext = if sort.by == By::Ext { e.ext() } else { String::new() };
        Line { i, dir: e.is_dir() && e.tag == 0, ext, key: sort_key(e.file()) }
    };
    // Kľúče sú najdlhšia časť práce, veľký priečinok ich rozdelí medzi jadrá.
    let part = ids.len().div_ceil(8).max(4000);
    let mut lines: Vec<Line> = std::thread::scope(|s| {
        let jobs: Vec<_> = ids.chunks(part).map(|c| s.spawn(move || c.iter().map(line).collect::<Vec<_>>())).collect();
        jobs.into_iter().flat_map(|j| j.join().expect("triedenie")).collect()
    });
    lines.sort_unstable_by(|a, b| {
        let (x, y) = (&rows[a.i as usize], &rows[b.i as usize]);
        let main = match sort.by {
            By::Name => a.key.cmp(&b.key),
            By::Ext => a.ext.cmp(&b.ext),
            By::Size => x.size.cmp(&y.size),
            By::Time => x.time.cmp(&y.time),
        };
        let main = if sort.down { main.reverse() } else { main };
        // Názvy líšiace sa iba veľkosťou písmen majú rovnaký kľúč.
        b.dir
            .cmp(&a.dir)
            .then(x.tag.cmp(&y.tag))
            .then(main)
            .then_with(|| a.key.cmp(&b.key))
            .then_with(|| x.name.cmp(&y.name))
    });
    lines.into_iter().map(|l| l.i).collect()
}

/// Upozornenie Windows, že sa v priečinku niečo zmenilo.
pub struct Watch(HANDLE);

// Handle nepatrí vláknu, ktoré ho vytvorilo.
unsafe impl Send for Watch {}

impl Watch {
    /// Vymeniteľný disk sa nesleduje: otvorený priečinok by nedovolil bezpečne ho odpojiť.
    // shortcut: externý disk hlásiaci sa ako pevný sa sleduje a môže blokovať odpojenie, potom RegisterDeviceNotification.
    pub fn new(dir: &Path) -> Option<Self> {
        const DRIVE_REMOVABLE: u32 = 2;
        let what = FILE_NOTIFY_CHANGE_FILE_NAME
            | FILE_NOTIFY_CHANGE_DIR_NAME
            | FILE_NOTIFY_CHANGE_ATTRIBUTES
            | FILE_NOTIFY_CHANGE_SIZE
            | FILE_NOTIFY_CHANGE_LAST_WRITE;
        unsafe {
            if GetDriveTypeW(&HSTRING::from(root(dir))) == DRIVE_REMOVABLE {
                return None;
            }
            FindFirstChangeNotificationW(&HSTRING::from(dir), false, what).ok().map(Self)
        }
    }

    pub fn handle(&self) -> HANDLE {
        self.0
    }

    pub fn again(&self) {
        unsafe { _ = FindNextChangeNotification(self.0) };
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        unsafe { _ = FindCloseChangeNotification(self.0) };
    }
}

pub fn root(p: &Path) -> &Path {
    p.ancestors().last().unwrap_or(p)
}

/// Cesta po častiach na klikanie: názov a kam vedie.
pub fn crumbs(p: &Path) -> Vec<(String, PathBuf)> {
    if bin::is(p) {
        return vec![(bin::label().into(), p.into())];
    }
    let name = |a: &Path| a.file_name().map_or_else(|| label(a), |n| n.to_string_lossy().into());
    let mut all: Vec<_> = p.ancestors().map(|a| (name(a), a.to_path_buf())).collect();
    all.reverse();
    all
}

/// Posledná časť cesty, pri disku `C:`. Domovský priečinok na serveri aj so serverom.
pub fn label(p: &Path) -> String {
    if bin::is(p) {
        return bin::label().into();
    }
    match p.file_name() {
        Some(n) if n != "~" || !remote::is(p) => n.to_string_lossy().into(),
        _ => {
            let all = remote::shown(p);
            all.split_once("://").map_or(&*all, |x| x.1).trim_end_matches(['\\', '/']).into()
        }
    }
}

/// Napísaná alebo vložená cesta. Relatívna platí od `from`.
pub fn typed_path(text: &str, from: &Path) -> Option<PathBuf> {
    let t = text.trim().trim_matches('"').trim();
    if t.is_empty() || t.contains('\0') {
        return None;
    }
    if t == bin::PATH {
        return Some(t.into());
    }
    if t.contains("://") {
        return remote::typed(t);
    }
    let mut buf = vec![0u16; 32 << 10];
    let n = unsafe { ExpandEnvironmentStringsW(&HSTRING::from(t), Some(&mut buf)) } as usize;
    let t = if (1..=buf.len()).contains(&n) { String::from_utf16_lossy(&buf[..n - 1]) } else { t.into() };
    let t = t.replace('/', "\\");
    // `C:` samo je vo Windows aktuálny priečinok disku, človek ním myslí koreň.
    let t = if t.len() == 2 && t.ends_with(':') { t + "\\" } else { t };
    let mut out = PathBuf::new();
    for c in from.join(t).components() {
        match c {
            Component::ParentDir => _ = out.pop(),
            Component::CurDir => {}
            c => out.push(c),
        }
    }
    out.has_root().then_some(out)
}

/// Ponuky k rozpísanej ceste: čo v priečinku začína na posledný kus, priečinky prvé. Napísaný začiatok ostáva, ako je.
/// Servery a sieťové cesty nie, čítanie sa robí hneď pri písaní a okno by na nich zamrzlo.
pub fn suggest(text: &str, from: &Path, hidden: bool) -> Vec<String> {
    let cut = text.rfind(['\\', '/']).map_or(0, |i| i + 1);
    let (head, part) = text.split_at(cut);
    if text.is_empty() || text.contains("://") {
        return Vec::new();
    }
    let dir = if head.is_empty() { Some(from.to_path_buf()) } else { typed_path(head, from) };
    let Some(dir) = dir.filter(|d| !remote::is(d) && local(d)) else { return Vec::new() };
    let part = part.to_lowercase();
    let mut all: Vec<(bool, String, String)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let e = e.ok()?;
            let name = e.file_name().into_string().ok()?;
            let low = name.to_lowercase();
            if !low.starts_with(&part) {
                return None;
            }
            let attr = e.metadata().ok()?.file_attributes();
            let skip = !hidden && attr & (FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0) != 0;
            (!skip).then_some((attr & FILE_ATTRIBUTE_DIRECTORY.0 == 0, low, name))
        })
        .collect();
    all.sort();
    let full = |(file, _, name): (bool, String, String)| format!("{head}{name}{}", if file { "" } else { "\\" });
    all.into_iter().take(HINTS).map(full).collect()
}

const HINTS: usize = 8;

/// Priečinok na disku v tomto počítači, nie na sieti.
fn local(dir: &Path) -> bool {
    use std::path::{Component, Prefix};
    let Some(Component::Prefix(p)) = dir.components().next() else { return false };
    let (Prefix::Disk(c) | Prefix::VerbatimDisk(c)) = p.kind() else { return false };
    let root = HSTRING::from(format!("{}:\\", c as char));
    // 4 = DRIVE_REMOTE
    unsafe { GetDriveTypeW(&root) != 4 }
}

/// Veľkosť v rovnakých jednotkách, aké ukazuje Prieskumník.
pub fn size(n: u64) -> String {
    const UNITS: [&str; 5] = ["kB", "MB", "GB", "TB", "PB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let (mut x, mut u) = (n as f64 / 1024.0, 0);
    // Pod 1000, aby číslo nikdy nemalo viac ako tri miesta pred čiarkou.
    while x >= 999.5 && u + 1 < UNITS.len() {
        (x, u) = (x / 1024.0, u + 1);
    }
    let places = if x < 9.995 && u > 0 { 2 } else { usize::from(x < 99.95) };
    format!("{} {}", decimal(format!("{x:.places$}")), UNITS[u])
}

/// Napísaná veľkosť ako `100 MB` alebo `4,7g`.
pub fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim().to_lowercase().replace(',', ".");
    let at = s.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(s.len());
    let unit = match s[at..].trim() {
        "" | "b" => 0,
        "k" | "kb" => 10,
        "m" | "mb" => 20,
        "g" | "gb" => 30,
        "t" | "tb" => 40,
        _ => return None,
    };
    let n = s[..at].parse::<f64>().ok()? * (1u64 << unit) as f64;
    (n >= 1.0).then_some(n as u64)
}

/// Miestny dátum a čas v tvare, aký má používateľ nastavený vo Windows.
pub fn date(time: u64) -> String {
    let ft = FILETIME { dwLowDateTime: time as u32, dwHighDateTime: (time >> 32) as u32 };
    let (mut utc, mut st) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    let (mut d, mut t) = ([0u16; 40], [0u16; 40]);
    unsafe {
        if time == 0
            || FileTimeToSystemTime(&ft, &mut utc).is_err()
            || SystemTimeToTzSpecificLocalTime(None, &utc, &mut st).is_err()
        {
            return String::new();
        }
        let none = PCWSTR::null();
        let a = GetDateFormatEx(none, DATE_SHORTDATE, Some(&st), none, Some(&mut d), none);
        let b = GetTimeFormatEx(none, TIME_NOSECONDS, Some(&st), none, Some(&mut t));
        let text = |s: &[u16], n: i32| String::from_utf16_lossy(&s[..(n - 1).max(0) as usize]);
        format!("{} {}", text(&d, a), text(&t, b))
    }
}

/// Prečo sa priečinok nedá ukázať.
pub fn explain(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::NotFound => tr("Tento priečinok už neexistuje").into(),
        io::ErrorKind::PermissionDenied => tr("Do tohto priečinka nemáš prístup").into(),
        _ => tf("Priečinok sa nedá otvoriť: {}", &[&e]),
    }
}

// --- Karta ---

#[derive(Clone, PartialEq, Debug)]
pub enum State {
    /// Ešte nebola na obrazovke, číta sa až vtedy.
    Unread,
    Reading,
    Ready,
    Failed(String),
}

/// Prečítaný priečinok z vlákna na pozadí.
pub struct Listing {
    pub rows: Arc<Vec<Entry>>,
    pub order: Vec<u32>,
    pub free: Option<u64>,
    /// `None`, keď sa iba zmenilo poradie.
    pub watch: Option<Watch>,
    /// Hľadá sa ďalej, prídu ďalšie riadky.
    pub more: bool,
}

#[derive(Default, Clone, Copy, PartialEq, Debug)]
pub struct Count {
    pub dirs: usize,
    pub files: usize,
    pub marked: usize,
    pub bytes: u64,
}

/// Miesto v histórii a na čom bol kurzor.
#[derive(Clone, PartialEq, Debug)]
struct Place(PathBuf, Option<OsString>);

pub struct Tab {
    pub id: u64,
    pub path: PathBuf,
    pub rows: Arc<Vec<Entry>>,
    pub order: Vec<u32>,
    pub sort: Sort,
    /// Maska rýchleho filtra, prázdna ukáže všetko.
    pub filter: String,
    /// Karta ukazuje výsledky hľadania. Názvy riadkov sú vtedy cesty od `path`.
    pub find: Option<Find>,
    pub state: State,
    /// Číslo čítania, na ktoré sa čaká. Staršie výsledky sa zahodia.
    pub job: u64,
    pub watch: Option<Watch>,
    /// Práve sa číta celý priečinok, nielen triedi.
    pub busy: bool,
    /// Zmena prišla, ale priečinok sa ešte znova nečítal.
    pub stale: bool,
    pub free: Option<u64>,
    /// Podľa čísel v `rows`.
    pub marked: Vec<bool>,
    pub count: Count,
    /// Riadok v `order`.
    pub cursor: usize,
    anchor: usize,
    /// Horný okraj v pixeloch, kam má zoznam dôjsť, a koľko mu ešte chýba.
    pub top: f64,
    pub lag: Spring,
    /// Koľko položiek je vedľa seba: v zozname 1, v mriežke podľa šírky panela.
    pub wide: usize,
    want: Option<OsString>,
    back: Vec<Place>,
    ahead: Vec<Place>,
}

const HISTORY: usize = 100;

impl Tab {
    pub fn new(id: u64, path: PathBuf, sort: Sort) -> Self {
        Self {
            id,
            path,
            rows: Default::default(),
            order: Vec::new(),
            sort,
            filter: String::new(),
            find: None,
            state: State::Unread,
            job: 0,
            watch: None,
            busy: false,
            stale: false,
            free: None,
            marked: Vec::new(),
            count: Count::default(),
            cursor: 0,
            anchor: 0,
            top: 0.0,
            wide: 1,
            lag: Spring::new(0.0, 0.16, 1.0),
            want: None,
            back: Vec::new(),
            ahead: Vec::new(),
        }
    }

    /// Na tento názov prejde kurzor po ďalšom prečítaní.
    pub fn want(&mut self, name: OsString) {
        self.want = Some(name);
    }

    pub fn entry(&self, row: usize) -> Option<&Entry> {
        self.order.get(row).map(|&i| &self.rows[i as usize])
    }

    pub fn current(&self) -> Option<&Entry> {
        self.entry(self.cursor)
    }

    fn place(&self) -> Place {
        Place(self.path.clone(), self.current().map(|e| e.name.clone()))
    }

    /// Staré riadky nesmú ostať pri novej ceste, inak by sa klik týkal iného súboru.
    fn leave(&mut self, to: PathBuf, want: Option<OsString>) {
        self.path = to;
        self.rows = Default::default();
        self.order.clear();
        self.marked.clear();
        self.count = Count::default();
        (self.cursor, self.anchor, self.top, self.free) = (0, 0, 0.0, None);
        self.lag.snap(0.0);
        self.watch = None;
        self.stale = false;
        self.state = State::Unread;
        self.want = want;
        self.filter.clear();
        self.find = None;
    }

    /// Karta ukáže výsledky hľadania v tomto priečinku.
    pub fn search(&mut self, f: Find) {
        let want = self.want.take();
        self.leave(self.path.clone(), want);
        self.find = Some(f);
    }

    /// Práve sa hľadá.
    pub fn hunting(&self) -> bool {
        self.find.as_ref().is_some_and(|f| f.on)
    }

    /// Karta ukazuje miesto na disku.
    pub fn space(&self) -> bool {
        self.find.as_ref().is_some_and(|f| matches!(*f.seek, Seek::Space))
    }

    /// Ktorý zo štyroch pohľadov na miesto karta ukazuje, v poradí `manager_work::USES`.
    pub fn uses(&self) -> Option<usize> {
        match *self.find.as_ref()?.seek {
            Seek::Space => Some(0),
            Seek::Big(None) => Some(1),
            Seek::Big(_) => Some(2),
            Seek::Twins(_) => Some(3),
            _ => None,
        }
    }

    pub fn label(&self) -> String {
        self.find.as_ref().map_or_else(|| label(&self.path), |f| f.label(&self.path))
    }

    /// Premenované výsledky hľadania ostanú v zozname, `pairs` je kde sú a kde boli.
    pub fn follow(&mut self, pairs: &[(PathBuf, PathBuf)]) {
        if self.find.is_none() {
            return;
        }
        let rows = Arc::make_mut(&mut self.rows);
        let mut at: HashMap<OsString, usize> = rows.iter().enumerate().map(|(i, e)| (e.name.clone(), i)).collect();
        for (now, was) in pairs {
            let short = |p: &PathBuf| Some(plain(p).strip_prefix(&self.path).ok()?.as_os_str().to_owned());
            if let (Some(now), Some(was)) = (short(now), short(was))
                && let Some(i) = at.remove(&was)
            {
                rows[i].name = now.clone();
                at.insert(now, i);
            }
        }
    }

    /// Prejde inam, `want` je riadok pod kurzorom. Bez neho ostane pri ceste nahor označený priečinok, z ktorého sa ide.
    pub fn go(&mut self, to: PathBuf, want: Option<OsString>) {
        if to == self.path && self.find.is_none() {
            self.want = want.or(self.want.take());
            self.state = State::Unread;
            return;
        }
        let from = self.path.strip_prefix(&to).ok().and_then(|p| p.components().next());
        let want = want.or(from.map(|c| c.as_os_str().to_owned()));
        self.back.push(self.place());
        if self.back.len() > HISTORY {
            self.back.remove(0);
        }
        self.ahead.clear();
        self.leave(to, want);
    }

    pub fn can(&self, back: bool) -> bool {
        !(if back { &self.back } else { &self.ahead }).is_empty()
    }

    pub fn history(&mut self, back: bool) -> bool {
        let here = self.place();
        let (from, to) = if back { (&mut self.back, &mut self.ahead) } else { (&mut self.ahead, &mut self.back) };
        let Some(Place(path, name)) = from.pop() else { return false };
        to.push(here);
        self.leave(path, name);
        true
    }

    /// Nový obsah alebo poradie. Výber a kurzor ostanú na tých istých súboroch.
    pub fn set(&mut self, l: Listing) {
        let old = std::mem::take(&mut self.marked);
        let same = Arc::ptr_eq(&self.rows, &l.rows);
        // Veľkosti priečinkov ešte rastú, kurzor na prvom riadku ostane hore a neodíde s ním dolu.
        let stay = self.cursor == 0 && self.space();
        let name = self.want.take().or_else(|| self.current().filter(|_| !stay).map(|e| e.name.clone()));
        let anchor = self.entry(self.anchor).map(|e| e.name.clone());
        self.marked = if same {
            old
        } else if self.count.marked == 0 {
            vec![false; l.rows.len()]
        } else {
            let names: HashSet<&OsStr> =
                self.rows.iter().zip(&old).filter(|x| *x.1).map(|x| x.0.name.as_os_str()).collect();
            l.rows.iter().map(|e| names.contains(e.name.as_os_str())).collect()
        };
        (self.rows, self.order) = (l.rows, l.order);
        // Čo z obrazovky zmizlo, nesmie ostať označené, inak by sa operácia týkala súboru, ktorý nevidno.
        let mut shown = vec![false; self.rows.len()];
        self.order.iter().for_each(|&i| shown[i as usize] = true);
        self.marked.iter_mut().zip(shown).for_each(|(m, s)| *m &= s);
        let last = self.order.len().saturating_sub(1);
        let find =
            |n: Option<OsString>| n.and_then(|n| self.order.iter().position(|&i| self.rows[i as usize].name == n));
        let cursor = find(name).unwrap_or(self.cursor.min(last));
        self.anchor = find(anchor).unwrap_or(cursor);
        self.cursor = cursor;
        if l.watch.is_some() {
            self.watch = l.watch;
        }
        self.free = l.free.or(self.free);
        self.state = State::Ready;
        self.recount();
    }

    fn recount(&mut self) {
        let mut c = Count::default();
        for &i in &self.order {
            let e = &self.rows[i as usize];
            if e.is_dir() {
                c.dirs += 1
            } else {
                c.files += 1
            }
            if self.marked[i as usize] {
                c.marked += 1;
                c.bytes += e.size;
            }
        }
        self.count = c;
    }

    pub fn is_marked(&self, row: usize) -> bool {
        self.order.get(row).is_some_and(|&i| self.marked[i as usize])
    }

    /// Kurzor na riadok. `extend` označí všetko od miesta, kde sa začalo.
    pub fn step_to(&mut self, row: usize, extend: bool) {
        self.cursor = row.min(self.order.len().saturating_sub(1));
        if !extend {
            self.anchor = self.cursor;
            return;
        }
        self.marked.fill(false);
        for row in self.anchor.min(self.cursor)..=self.anchor.max(self.cursor) {
            if let Some(&i) = self.order.get(row) {
                self.marked[i as usize] = true;
            }
        }
        self.recount();
    }

    pub fn toggle(&mut self, row: usize) {
        if let Some(&i) = self.order.get(row) {
            self.marked[i as usize] ^= true;
            self.recount();
        }
    }

    pub fn mark_all(&mut self, on: bool) {
        self.marked.fill(false);
        if on {
            self.order.iter().for_each(|&i| self.marked[i as usize] = true);
        }
        self.recount();
    }

    pub fn invert(&mut self) {
        self.order.iter().for_each(|&i| self.marked[i as usize] ^= true);
        self.recount();
    }

    /// Označí kópie. V každej skupine rovnakých súborov ostane jeden: najstarší, potom ten s najkratšou cestou.
    pub fn mark_copies(&mut self) {
        let age = |i: u32| {
            let e = &self.rows[i as usize];
            (e.time, e.name.len(), i)
        };
        let mut keep: HashMap<u32, u32> = HashMap::new();
        for &i in &self.order {
            let k = keep.entry(self.rows[i as usize].tag).or_insert(i);
            *k = if age(i) < age(*k) { i } else { *k };
        }
        self.marked.fill(false);
        for &i in &self.order {
            self.marked[i as usize] = keep[&self.rows[i as usize].tag] != i;
        }
        self.recount();
    }

    /// Najbližší riadok od kurzora, ktorý začína na `text`. `next` preskočí ten, na ktorom už je.
    pub fn starts_with(&self, text: &str, next: bool) -> Option<usize> {
        let (n, text) = (self.order.len(), text.to_lowercase());
        let hit = |row: &usize| {
            self.entry(*row).is_some_and(|e| e.file().to_string_lossy().to_lowercase().starts_with(&text))
        };
        (0..n).map(|i| (self.cursor + i + usize::from(next)) % n).find(hit)
    }

    // --- Posun, všetko v pixeloch ---

    pub fn scroll_max(&self, row: f64, view: f64) -> f64 {
        (self.order.len().div_ceil(self.wide) as f64 * row - view).max(0.0)
    }

    /// `smooth` nechá zoznam dobehnúť, inak je tam hneď.
    pub fn scroll_to(&mut self, top: f64, row: f64, view: f64, smooth: bool) {
        let top = top.clamp(0.0, self.scroll_max(row, view)).round();
        if smooth {
            self.lag.x += (top - self.top) as f32;
        } else {
            self.lag.snap(0.0);
        }
        self.top = top;
    }

    /// Čo má byť práve hore na obrazovke.
    pub fn shown_top(&self) -> i64 {
        (self.top - self.lag.x as f64).round().max(0.0) as i64
    }

    pub fn reveal(&mut self, row: f64, view: f64, smooth: bool) {
        let y = (self.cursor / self.wide) as f64 * row;
        let top = if y < self.top { y } else { self.top.max(y + row - view) };
        self.scroll_to(top, row, view, smooth);
    }
}

// --- Písanie do poľa ---

/// Riadok textu s kurzorom a výberom.
#[derive(Default, Clone, PartialEq, Debug)]
pub struct Line {
    pub text: Vec<char>,
    pub caret: usize,
    pub anchor: usize,
}

impl Line {
    /// Celý text je vybratý, písanie ho nahradí.
    pub fn new(s: &str) -> Self {
        let text: Vec<char> = s.chars().collect();
        Self { caret: text.len(), anchor: 0, text }
    }

    pub fn picked(&self) -> std::ops::Range<usize> {
        self.caret.min(self.anchor)..self.caret.max(self.anchor)
    }

    pub fn string(&self) -> String {
        self.text.iter().collect()
    }

    pub fn insert(&mut self, s: &str) {
        let r = self.picked();
        let new: Vec<char> = s.chars().filter(|c| !c.is_control()).collect();
        self.caret = r.start + new.len();
        self.anchor = self.caret;
        self.text.splice(r, new);
    }

    /// Začiatok alebo koniec slova, ktoré leží v danom smere.
    fn word(&self, left: bool) -> usize {
        let odd = |c: &char| !c.is_alphanumeric();
        if left {
            let t = &self.text[..self.caret];
            let end = t.iter().rposition(|c| !odd(c)).map_or(0, |i| i + 1);
            t[..end].iter().rposition(odd).map_or(0, |i| i + 1)
        } else {
            let t = &self.text[self.caret..];
            let from = t.iter().position(|c| !odd(c)).unwrap_or(t.len());
            self.caret + from + t[from..].iter().position(odd).unwrap_or(t.len() - from)
        }
    }

    pub fn delete(&mut self, left: bool, word: bool) {
        if self.picked().is_empty() {
            self.step(left, word, true);
        }
        self.insert("");
    }

    pub fn step(&mut self, left: bool, word: bool, keep: bool) {
        let r = self.picked();
        self.caret = match (keep || r.is_empty(), word, left) {
            (false, _, true) => r.start,
            (false, _, false) => r.end,
            (_, true, _) => self.word(left),
            (_, _, true) => self.caret.saturating_sub(1),
            _ => (self.caret + 1).min(self.text.len()),
        };
        self.hold(keep);
    }

    pub fn jump(&mut self, to: usize, keep: bool) {
        self.caret = to.min(self.text.len());
        self.hold(keep);
    }

    fn hold(&mut self, keep: bool) {
        if !keep {
            self.anchor = self.caret;
        }
    }
}

// --- Uložený stav ---

/// Čo si správca pamätá medzi spusteniami.
#[derive(Clone, PartialEq, Debug)]
pub struct Saved {
    /// Okno bez maximalizovania: vľavo, hore, vpravo, dole.
    pub window: Option<[i32; 4]>,
    pub max: bool,
    pub dual: bool,
    pub side: bool,
    pub hidden: bool,
    /// Dlaždice s náhľadmi namiesto riadkov.
    pub grid: bool,
    pub active: usize,
    /// `None` = používateľ ich ešte nemenil.
    pub stars: Option<Vec<PathBuf>>,
    pub recent: Vec<PathBuf>,
    /// Karty oboch panelov a ktorá je vpredu.
    pub tabs: [Vec<(PathBuf, Sort)>; 2],
    pub front: [usize; 2],
}

impl Default for Saved {
    fn default() -> Self {
        Self {
            window: None,
            max: false,
            dual: true,
            side: true,
            hidden: false,
            grid: false,
            active: 0,
            stars: None,
            recent: Vec::new(),
            tabs: Default::default(),
            front: [0; 2],
        }
    }
}

pub const RECENT: usize = 20;
pub const SAVED: &str = "subory.txt";

impl Saved {
    /// Neznáme alebo poškodené riadky sa preskočia.
    pub fn parse(text: &str) -> Self {
        let mut s = Self::default();
        for (k, v) in text.lines().filter_map(|l| l.split_once('=')) {
            let path = || Some(PathBuf::from(v)).filter(|p| p.has_root());
            match k {
                "window" => {
                    let n: Vec<i32> = v.split(',').filter_map(|x| x.parse().ok()).collect();
                    s.window = n.try_into().ok().filter(|r: &[i32; 4]| r[2] > r[0] && r[3] > r[1]);
                }
                "max" => s.max = v == "on",
                "dual" => s.dual = v != "off",
                "side" => s.side = v != "off",
                "hidden" => s.hidden = v == "on",
                "grid" => s.grid = v == "on",
                "active" => s.active = usize::from(v == "1"),
                "stars" => s.stars = Some(Vec::new()),
                "star" => s.stars.get_or_insert_default().extend(path()),
                "recent" => s.recent.extend(path().filter(|_| s.recent.len() < RECENT)),
                "front0" => s.front[0] = v.parse().unwrap_or(0),
                "front1" => s.front[1] = v.parse().unwrap_or(0),
                "tab0" | "tab1" => {
                    let mut p = v.splitn(3, ',');
                    let (Some(by), Some(dir), Some(path)) = (p.next(), p.next(), p.next()) else { continue };
                    let by = BY.iter().find(|b| b.1 == by).map_or(By::Name, |b| b.0);
                    let path = PathBuf::from(path);
                    if path.has_root() {
                        s.tabs[usize::from(k == "tab1")].push((path, Sort { by, down: dir == "down" }));
                    }
                }
                _ => {}
            }
        }
        for i in 0..2 {
            s.front[i] = s.front[i].min(s.tabs[i].len().saturating_sub(1));
        }
        s
    }

    pub fn to_text(&self) -> String {
        let on = |b| if b { "on" } else { "off" };
        let mut t = format!(
            "max={}\ndual={}\nside={}\nhidden={}\ngrid={}\nactive={}\nfront0={}\nfront1={}\n",
            on(self.max),
            on(self.dual),
            on(self.side),
            on(self.hidden),
            on(self.grid),
            self.active,
            self.front[0],
            self.front[1],
        );
        if let Some([a, b, c, d]) = self.window {
            t += &format!("window={a},{b},{c},{d}\n");
        }
        if self.stars.is_some() {
            t += "stars=on\n";
        }
        // Názov, ktorý sa nedá zapísať ako text, by sa vrátil ako iná cesta.
        let mut line = |k: &str, p: &Path| {
            if let Some(p) = p.to_str() {
                t += &format!("{k}{p}\n");
            }
        };
        self.stars.iter().flatten().for_each(|p| line("star=", p));
        self.recent.iter().for_each(|p| line("recent=", p));
        for (i, tabs) in self.tabs.iter().enumerate() {
            for (p, s) in tabs {
                let by = BY.iter().find(|b| b.0 == s.by).map_or("name", |b| b.1);
                line(&format!("tab{i}={by},{},", if s.down { "down" } else { "up" }), p);
            }
        }
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions_complete_the_last_part() {
        let dir = std::env::temp_dir().join(format!("ostro-ponuky-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Beta")).unwrap();
        std::fs::write(dir.join("bat.txt"), "").unwrap();
        std::fs::write(dir.join("iny"), "").unwrap();
        let base = format!("{}\\", dir.display());
        assert_eq!(suggest(&format!("{base}b"), &dir, false), [format!("{base}Beta\\"), format!("{base}bat.txt")]);
        assert_eq!(suggest("BE", &dir, false), ["Beta\\"]);
        assert!(suggest("\\\\server\\share\\", &dir, false).is_empty() && suggest("sftp://x/", &dir, false).is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn file(name: &str, size: u64) -> Entry {
        Entry { name: name.into(), size, time: size, attr: 0, tag: 0, other: (0, 0) }
    }

    fn dir(name: &str) -> Entry {
        Entry { attr: FILE_ATTRIBUTE_DIRECTORY.0, ..file(name, 0) }
    }

    fn tab(rows: Vec<Entry>) -> Tab {
        let mut t = Tab::new(1, "C:\\a\\b".into(), SORT);
        t.set(listing(rows));
        t
    }

    fn listing(rows: Vec<Entry>) -> Listing {
        Listing { order: order(&rows, SORT, false, "", ""), rows: Arc::new(rows), free: None, watch: None, more: false }
    }

    fn names(rows: &[Entry], sort: Sort, hidden: bool) -> Vec<&str> {
        order(rows, sort, hidden, "", "").into_iter().map(|i| rows[i as usize].name.to_str().unwrap()).collect()
    }

    #[test]
    fn sorted_like_people_read() {
        let mut rows = vec![file("súbor 10.txt", 5), file("Súbor 2.zip", 9), file("áno.txt", 7), dir("z"), dir("B")];
        rows.push(Entry { attr: FILE_ATTRIBUTE_HIDDEN.0, ..file("skryté", 1) });
        assert_eq!(names(&rows, SORT, false), ["B", "z", "áno.txt", "Súbor 2.zip", "súbor 10.txt"]);
        let down = Sort { down: true, ..SORT };
        assert_eq!(names(&rows, down, false), ["z", "B", "súbor 10.txt", "Súbor 2.zip", "áno.txt"]);
        let size = SORT.click(By::Size);
        assert_eq!(names(&rows, size, true)[..3], ["B", "z", "Súbor 2.zip"]);
        assert_eq!(names(&rows, size.click(By::Size), true)[2], "skryté");
        assert_eq!(names(&rows, SORT.click(By::Ext), false)[4], "Súbor 2.zip");
        // Dlhý názov sa do kľúča zmestí alebo sa použije náhrada, poradie musí byť úplné.
        let long = vec![file(&"ž".repeat(255), 1), file(&"a".repeat(255), 1)];
        assert!(names(&long, SORT, false)[0].starts_with('a'));
    }

    #[test]
    fn real_folder_is_read() {
        let d = std::env::temp_dir().join(format!("ostro-citanie-{}", std::process::id()));
        std::fs::create_dir_all(d.join("Priečinok")).unwrap();
        std::fs::write(d.join("žltý.txt"), "12345").unwrap();
        let mut rows = read(&d).unwrap();
        rows.sort_by_key(|e| e.is_dir());
        assert_eq!((rows.len(), rows[0].size, rows[0].ext()), (2, 5, "TXT".into()));
        assert!(rows[1].is_dir() && !date(rows[0].time).is_empty());
        let w = Watch::new(&d).unwrap();
        let changed = || unsafe {
            windows::Win32::System::Threading::WaitForSingleObject(w.handle(), 2000)
                == windows::Win32::Foundation::WAIT_OBJECT_0
        };
        std::fs::write(d.join("nový"), "").unwrap();
        assert!(changed());
        drop(w);
        std::fs::remove_dir_all(&d).unwrap();
        assert_eq!(read(&d).unwrap_err().kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn history_returns_to_the_same_file() {
        let mut t = tab(vec![dir("x"), file("1", 1), file("2", 2)]);
        t.step_to(2, false);
        t.go("C:\\a\\b\\x".into(), None);
        assert!(t.order.is_empty() && t.state == State::Unread && t.can(true) && !t.can(false));
        assert!(t.history(true));
        t.set(listing(vec![dir("x"), file("1", 1), file("2", 2)]));
        assert_eq!((t.path.to_str(), t.cursor), (Some("C:\\a\\b"), 2));
        assert!(t.history(false) && !t.history(false));
        // Cestou nahor ostane kurzor na priečinku, z ktorého sa prišlo.
        t.go("C:\\a".into(), None);
        t.set(listing(vec![dir("a"), dir("b"), dir("c")]));
        assert_eq!(t.cursor, 1);
        t.go("C:\\d".into(), None);
        assert!(!t.can(false));
    }

    #[test]
    fn marks_follow_their_files() {
        let mut t = tab(vec![file("a", 1), file("b", 2), file("c", 4), file("d", 8)]);
        t.step_to(1, false);
        t.step_to(2, true);
        assert_eq!((t.count.marked, t.count.bytes), (2, 6));
        // Medzitým pribudol súbor a jeden označený zmizol.
        t.set(listing(vec![file("a", 1), file("aa", 9), file("c", 5), file("d", 8)]));
        assert_eq!((t.count.marked, t.count.bytes, t.current().unwrap().name.to_str()), (1, 5, Some("c")));
        t.toggle(0);
        t.invert();
        assert_eq!((t.is_marked(0), t.is_marked(1), t.is_marked(2), t.is_marked(3)), (false, true, false, true));
        // Skrytý súbor nesmie ostať označený.
        t.mark_all(true);
        let l = Listing { rows: t.rows.clone(), order: vec![0, 1], free: None, watch: None, more: false };
        t.set(l);
        assert_eq!((t.count.marked, t.marked.iter().filter(|m| **m).count()), (2, 2));
        t.mark_all(false);
        t.set(listing(Vec::new()));
        t.step_to(5, true);
        t.toggle(0);
        assert!(t.current().is_none() && t.cursor == 0 && t.starts_with("a", true).is_none());
    }

    #[test]
    fn filter_hides_and_unmarks() {
        let mut t = tab(vec![dir("fotky"), file("a.txt", 1), file("b.jpg", 2), file("foto.jpg", 4)]);
        t.mark_all(true);
        let shown = |t: &mut Tab, f: &str| {
            let o = order(&t.rows, SORT, false, f, "");
            t.set(Listing { rows: t.rows.clone(), order: o, free: None, watch: None, more: false });
            (0..t.order.len()).map(|r| t.entry(r).unwrap().name.to_str().unwrap().to_string()).collect::<Vec<_>>()
        };
        assert_eq!(shown(&mut t, "fot"), ["fotky", "foto.jpg"]);
        // Čo filter skryl, sa nesmie zmazať spolu s viditeľným.
        assert_eq!((t.count.marked, t.count.bytes), (2, 4));
        assert_eq!(shown(&mut t, "*.jpg;*.txt"), ["a.txt", "b.jpg", "foto.jpg"]);
        assert_eq!((shown(&mut t, "").len(), t.count.marked), (4, 1));
        // Typ súboru z dialógu priečinky neskrýva a platí spolu s filtrom.
        assert_eq!((order(&t.rows, SORT, false, "", "*.JPG").len(), order(&t.rows, SORT, false, "a", "*.jpg").len()), (3, 0));
    }

    #[test]
    fn copies_leave_one_of_each() {
        let e = |name: &str, time, tag| Entry { time, tag, ..file(name, 5) };
        let mut t = tab(vec![]);
        t.set(listing(vec![e("b", 9, 2), e("x\\a", 1, 1), e("a", 1, 1), e("c", 3, 2), e("d", 9, 2)]));
        // Skupiny idú spolu, nech je zoradené akokoľvek.
        assert_eq!(t.order, [2, 1, 0, 3, 4]);
        t.mark_copies();
        assert_eq!(t.marked, [true, true, false, false, true]);
        assert_eq!((t.count.marked, t.count.bytes), (3, 15));
        // Čo skryl filter, sa neráta ani medzi tie, ktoré ostanú.
        t.set(Listing { order: vec![2, 0], ..listing(t.rows.to_vec()) });
        t.mark_copies();
        assert_eq!(t.count.marked, 0);
    }

    #[test]
    fn sizes_people_type() {
        assert_eq!(
            [parse_size("100 MB"), parse_size("1,5k"), parse_size(" 7 ")],
            [Some(100 << 20), Some(1536), Some(7)]
        );
        assert_eq!([parse_size(""), parse_size("0"), parse_size("5 x"), parse_size("MB"), parse_size("-1")], [None; 5]);
    }

    #[test]
    fn results_know_their_place() {
        let mut t = tab(vec![]);
        t.filter = "x".into();
        t.search(Find::new(crate::find::Query { name: "a".into(), ..Default::default() }).unwrap());
        assert!(t.filter.is_empty() && t.label() == "Hľadanie: a");
        t.set(listing(vec![file("z\\a2.txt", 1), file("b\\a10.txt", 1), dir("c\\a")]));
        // Zoradené podľa názvu, nie podľa cesty pred ním.
        assert_eq!(t.order, [2, 0, 1]);
        t.toggle(1);
        let was = |n: &str| Path::new("\\\\?\\C:\\a\\b").join(n);
        t.follow(&[(was("z\\q"), was("z\\a2.txt")), (was("z\\n.txt"), was("z\\q")), ("C:\\x".into(), was("c\\a"))]);
        assert_eq!((t.rows[0].name.to_str(), t.rows[2].name.to_str()), (Some("z\\n.txt"), Some("c\\a")));
        // Návrat do priečinka, v ktorom sa hľadalo.
        t.go("C:\\a\\b".into(), None);
        assert!(t.find.is_none() && t.order.is_empty() && t.state == State::Unread && t.label() == "b");
    }

    #[test]
    fn letters_find_the_next_file() {
        let mut t = tab(vec![file("auto", 1), file("Ábel", 1), file("beta", 1), file("Adam", 1)]);
        let at =
            |t: &Tab, s, next| t.starts_with(s, next).map(|r| t.entry(r).unwrap().name.to_str().unwrap().to_string());
        assert_eq!(at(&t, "A", false).as_deref(), Some("Adam"));
        t.step_to(t.starts_with("a", false).unwrap(), false);
        assert_eq!(at(&t, "a", true).as_deref(), Some("auto"));
        assert_eq!(at(&t, "x", false), None);
    }

    #[test]
    fn scrolling_stays_inside() {
        let mut t = tab((0..100).map(|i| file(&format!("{i:03}"), 1)).collect());
        t.scroll_to(1e9, 20.0, 205.0, false);
        assert_eq!((t.top, t.shown_top()), (1795.0, 1795));
        t.step_to(0, false);
        t.reveal(20.0, 205.0, true);
        // Zoznam sa hýbe odtiaľ, kde bol.
        assert_eq!((t.top, t.shown_top()), (0.0, 1795));
        t.lag.step(2.0);
        assert_eq!(t.shown_top(), 0);
        t.step_to(10, false);
        t.reveal(20.0, 205.0, false);
        assert_eq!(t.top, 15.0);
    }

    #[test]
    fn paths_people_type() {
        let p = |s| typed_path(s, Path::new("C:\\Users\\ja"));
        assert_eq!(p(" \"D:\\Moje veci\" "), Some("D:\\Moje veci".into()));
        assert_eq!(p("c:"), Some("c:\\".into()));
        assert_eq!(p("..\\iny/x"), Some("C:\\Users\\iny\\x".into()));
        assert_eq!(p("%windir%"), Some(std::env::var("windir").unwrap().into()));
        assert_eq!(p("\\\\nas\\foto\\2026"), Some("\\\\nas\\foto\\2026".into()));
        assert_eq!((p(""), p("\"\"")), (None, None));
        let c = crumbs(Path::new("C:\\Users\\ja"));
        assert_eq!(c.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["C:", "Users", "ja"]);
        assert_eq!(c[0].1, Path::new("C:\\"));
        assert_eq!(crumbs(Path::new("\\\\nas\\foto\\2026")).len(), 2);
    }

    #[test]
    fn sizes_like_windows() {
        let s = |n| size(n);
        assert_eq!([s(0), s(1023), s(1024), s(1536), s(150 << 10)], ["0 B", "1023 B", "1,0 kB", "1,5 kB", "150 kB"]);
        assert_eq!([s(3 << 20), s(1000 << 10), s(u64::MAX)], ["3,00 MB", "0,98 MB", "16384 PB"]);
    }

    #[test]
    fn line_edits() {
        let mut l = Line::new("C:\\Moje veci");
        l.step(false, false, false);
        l.delete(true, true);
        assert_eq!(l.string(), "C:\\Moje ");
        l.insert("fotky\r\n");
        l.jump(3, false);
        l.step(false, true, true);
        assert_eq!((l.picked(), l.string().as_str()), (3..7, "C:\\Moje fotky"));
        l.insert("ž");
        assert_eq!((l.string().as_str(), l.caret), ("C:\\ž fotky", 4));
        l.jump(99, false);
        l.delete(false, false);
        l.jump(0, true);
        l.delete(true, false);
        l.delete(true, true);
        l.step(true, true, false);
        assert_eq!(l, Line::default());
    }

    #[test]
    fn state_roundtrip_and_garbage() {
        let s = Saved {
            window: Some([-5, 0, 900, 700]),
            max: true,
            dual: false,
            side: false,
            hidden: true,
            grid: true,
            active: 1,
            stars: Some(vec!["C:\\a=b, c".into()]),
            recent: vec!["D:\\".into()],
            tabs: [vec![("C:\\x, y=z".into(), SORT.click(By::Time)), ("D:\\".into(), SORT)], vec![]],
            front: [1, 0],
        };
        assert_eq!(Saved::parse(&s.to_text()), s);
        let none = Saved { stars: Some(vec![]), ..Default::default() };
        assert_eq!(Saved::parse(&none.to_text()), none);
        assert_eq!(Saved::parse("window=5,5,1,1\ntab0=x\ntab1=name,up,relatívna\nfront0=9\n\0"), Saved::default());
    }

    /// Koľko trvá prečítať a zoradiť 100 000 súborov: `OSTRO_VELKY` je cesta k skúšobnému priečinku.
    #[test]
    #[ignore]
    fn big_folder_speed() {
        let Some(d) = std::env::var_os("OSTRO_VELKY") else { return };
        for _ in 0..3 {
            let t = std::time::Instant::now();
            let rows = read(Path::new(&d)).unwrap();
            let a = t.elapsed();
            let o = order(&rows, SORT, false, "", "");
            let b = t.elapsed();
            let mut tab = tab(Vec::new());
            tab.set(Listing { rows: Arc::new(rows), order: o, free: None, watch: None, more: false });
            tab.mark_all(true);
            println!(
                "{} riadkov: čítanie {a:.0?}, zoradené {b:.0?}, výber všetkého {:.0?}",
                tab.order.len(),
                t.elapsed() - b
            );
        }
    }
}
