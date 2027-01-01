//! Hľadanie bez okna: maska názvov, ktorú má aj rýchly filter, a prehľadávanie priečinkov na vláknach.
//! Rovnako sa hľadajú duplicity, miesto na disku, najväčšie a staré súbory a rozdiely medzi priečinkami.
use crate::browse::{Entry, Sort, label};
use crate::jobs::long;
use crate::lang::{tf, tr};
use crate::rename::low;
use crate::sums::{SHA256, Sum};
use regex::{Regex, RegexBuilder, bytes};
use std::borrow::Cow;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex};
use windows::Win32::Globalization::{CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS, MultiByteToWideChar};
use windows::Win32::Storage::FileSystem::*;

/// Viac výsledkov nikto neprejde a zoznam by zbytočne držal pamäť.
pub const MAX: usize = 100_000;
/// Koľko najväčších súborov sa ukáže.
pub const TOP: usize = 500;

/// Pred rokom, v čase súborov Windows.
pub fn year_ago() -> u64 {
    let now = unsafe { windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime() };
    let now = (now.dwHighDateTime as u64) << 32 | now.dwLowDateTime as u64;
    now.saturating_sub(365 * 86_400 * 10_000_000)
}

/// Čo má byť v názve: `;` oddeľuje možnosti, medzera slová, ktoré tam musia byť všetky. S `*` a `?` musí sedieť celý názov.
pub struct Mask(Vec<Vec<Regex>>);

impl Mask {
    /// Prázdny text pustí všetko.
    pub fn new(text: &str, case: bool) -> Result<Self, regex::Error> {
        let one = |s: &str, whole: bool| {
            let s = regex::escape(s);
            let s = if whole { format!("^{}$", s.replace("\\*", ".*").replace("\\?", ".")) } else { s };
            RegexBuilder::new(&s).case_insensitive(!case).dot_matches_new_line(true).build()
        };
        let any = |s: &str| match s.contains(['*', '?']) {
            true => Ok(vec![one(s, true)?]),
            false => s.split_whitespace().map(|w| one(w, false)).collect(),
        };
        text.split(';').map(str::trim).filter(|s| !s.is_empty()).map(any).collect::<Result<_, _>>().map(Self)
    }

    pub fn fits(&self, name: &OsStr) -> bool {
        let name = name.to_string_lossy();
        self.0.is_empty() || self.0.iter().any(|all| all.iter().all(|w| w.is_match(&name)))
    }
}

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Query {
    pub name: String,
    pub text: String,
    /// `text` je regulárny výraz.
    pub regex: bool,
    pub case: bool,
}

/// Pripravený `Query`.
pub struct Test {
    mask: Mask,
    text: Option<bytes::Regex>,
    /// Hľadajú sa aj iné znaky než ASCII, v starých súboroch ich treba prečítať podľa kódovania Windows.
    foreign: bool,
}

impl Query {
    pub fn is_empty(&self) -> bool {
        self.name.trim().is_empty() && self.text.is_empty()
    }

    pub fn compile(&self) -> Result<Test, regex::Error> {
        let text = if self.regex { self.text.clone() } else { regex::escape(&self.text) };
        let build = || bytes::RegexBuilder::new(&text).case_insensitive(!self.case).multi_line(true).crlf(true).build();
        Ok(Test {
            mask: Mask::new(&self.name, self.case)?,
            text: if text.is_empty() { None } else { Some(build()?) },
            foreign: !text.is_ascii(),
        })
    }

    fn label(&self) -> String {
        tf("Hľadanie: {}", &[if self.name.trim().is_empty() { &self.text } else { &self.name }])
    }
}

const BLOCK: usize = 1 << 20;
/// Koľko z konca bloku sa číta znova s ďalším.
// shortcut: zhoda dlhšia ako 4 kB cez hranicu bloku sa nenájde, zväčšiť, keby to niekomu chýbalo.
const KEEP: usize = 4096;

/// Kus súboru ako UTF-8. `head` je začiatok súboru, podľa neho sa spozná UTF-16.
pub fn decode<'a>(b: &'a [u8], head: [u8; 2], foreign: bool) -> Cow<'a, [u8]> {
    let wide = |f: fn([u8; 2]) -> u16| {
        let u: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| f(*c)).collect();
        String::from_utf16_lossy(&u).into_bytes().into()
    };
    match head {
        [0xff, 0xfe] => return wide(u16::from_le_bytes),
        [0xfe, 0xff] => return wide(u16::from_be_bytes),
        _ if !foreign => return b.into(),
        _ => {}
    }
    // Blok môže začínať aj končiť uprostred znaku, to ešte neznamená iné kódovanie.
    let cut = b.iter().take(3).take_while(|c| **c & 0xc0 == 0x80).count();
    if std::str::from_utf8(&b[cut..]).map_or_else(|e| e.error_len().is_none(), |_| true) {
        return b.into();
    }
    let mut u = vec![0u16; b.len()];
    let n = unsafe { MultiByteToWideChar(CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), b, Some(&mut u)) };
    String::from_utf16_lossy(&u[..n.max(0) as usize]).into_bytes().into()
}

impl Test {
    /// Je text v súbore? `stop` čítanie veľkého súboru preruší.
    fn inside(&self, p: &Path, buf: &mut Vec<u8>, stop: &AtomicBool) -> io::Result<bool> {
        let Some(re) = &self.text else { return Ok(true) };
        let mut f = File::open(p)?;
        buf.clear();
        let (mut head, mut first) = ([0; 2], true);
        while !stop.load(SeqCst) {
            let end = (&mut f).take(BLOCK as u64).read_to_end(buf)? < BLOCK;
            if first {
                buf.iter().zip(&mut head).for_each(|(b, h)| *h = *b);
            }
            let text = decode(buf, head, self.foreign);
            // Na kraji bloku nevidno, čo je za ním, `^`, `$` a `\b` by tam klamali. Tú zhodu ukáže susedný blok.
            let whole = |m: bytes::Match| (first || m.start() > 0) && (end || m.end() < text.len());
            if re.find_iter(&text).any(whole) {
                return Ok(true);
            }
            if end {
                break;
            }
            buf.drain(..buf.len() - KEEP);
            first = false;
        }
        Ok(false)
    }
}

/// Čo sa hľadá.
pub enum Seek {
    Files(Test),
    /// Rovnaké súbory medzi tými, ktorých názov sedí.
    Twins(Test),
    /// Koľko miesta zaberajú položky priečinka aj so všetkým, čo je v nich.
    Space,
    /// Najväčšie súbory. S časom iba tie, ktoré odvtedy nikto nezmenil.
    Big(Option<u64>),
    /// Čím sa priečinok líši od druhého. `content` = pri rovnakej veľkosti rozhodne obsah, nie čas.
    Versus {
        other: PathBuf,
        content: bool,
    },
}

/// Značka riadkov s miestom na disku. Pri duplicitách je značka číslo skupiny.
pub const SPACE: u32 = u32::MAX;
/// Značky riadkov porovnania v poradí, v akom sa ukážu.
pub const LEFT: u32 = 1;
pub const LEFT_NEWER: u32 = 2;
pub const DIFFERENT: u32 = 3;
pub const RIGHT_NEWER: u32 = 4;
pub const RIGHT: u32 = 5;

/// Ako sa líšia dva súbory, 0 = nijako. FAT ukladá čas po dvoch sekundách.
fn state(a: &Entry, b: &Entry) -> u32 {
    const FAT: u64 = 20_000_000;
    match () {
        _ if a.time > b.time + FAT => LEFT_NEWER,
        _ if b.time > a.time + FAT => RIGHT_NEWER,
        _ if a.size != b.size => DIFFERENT,
        _ => 0,
    }
}

/// Súbor je iba v cloude, čítanie by ho stiahlo a na disku nezaberá nič.
fn cloud(e: &Entry) -> bool {
    e.attr & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0 | FILE_ATTRIBUTE_OFFLINE.0) != 0
}

/// Priečinky Windows a appiek. Mazaním v nich by sa dal pokaziť počítač, preto sa z nich veľké súbory neponúkajú.
fn system() -> Vec<PathBuf> {
    let var = |n: &str| std::env::var_os(n).map(PathBuf::from);
    let mut all: Vec<_> =
        ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)", "ProgramW6432", "ProgramData"].into_iter().filter_map(var).collect();
    all.extend(var("LOCALAPPDATA").and_then(|p| p.parent().map(Into::into)));
    all.iter().map(|p| low(&long(p)).into()).collect()
}

/// Obsah priečinka podľa názvu malými písmenami a či je to odkaz. Chyba pri jedinej položke platí pre celý,
/// inak by sa zdalo, že v ňom nie je.
fn side(dir: &Path) -> io::Result<HashMap<String, (Entry, bool)>> {
    let one = |e: io::Result<std::fs::DirEntry>| {
        let e = e?;
        let (name, m) = (e.file_name(), e.metadata()?);
        Ok((low(Path::new(&name)), (Entry::new(name, &m), m.is_symlink())))
    };
    std::fs::read_dir(dir)?.map(one).collect()
}

/// Majú dva rovnako veľké súbory rovnaký obsah? Po zastavení na odpovedi nezáleží.
fn equal(a: &Path, b: &Path, stop: &AtomicBool) -> io::Result<bool> {
    let (mut a, mut b, mut x, mut y) = (File::open(a)?, File::open(b)?, Vec::new(), Vec::new());
    while !stop.load(SeqCst) {
        x.clear();
        y.clear();
        let n = (&mut a).take(BLOCK as u64).read_to_end(&mut x)?;
        (&mut b).take(BLOCK as u64).read_to_end(&mut y)?;
        if x != y || n < BLOCK {
            return Ok(x == y);
        }
    }
    Ok(true)
}

/// Cesty sú od priečinka, v ktorom sa hľadá.
enum Task {
    /// Pri mieste na disku aj číslo riadka, do ktorého sa priečinok ráta.
    Dir(PathBuf, usize),
    /// Súbory, ktorých názov sedí a treba ich ešte prečítať.
    Files(Vec<Entry>),
}

/// Jedno prehľadávanie. Vlákna si berú prácu zo spoločného zásobníka.
pub struct Hunt {
    dir: PathBuf,
    seek: Arc<Seek>,
    hidden: bool,
    /// Zásobník a koľko vlákien práve pracuje.
    tasks: Mutex<(Vec<Task>, usize)>,
    more: Condvar,
    pub rows: Mutex<Vec<Entry>>,
    /// Neprístupné priečinky a súbory, a súbory iba v cloude: čítanie by ich stiahlo.
    pub missed: AtomicUsize,
    stop: AtomicBool,
    /// Našlo sa viac, než sa ukáže.
    pub full: AtomicBool,
    /// Niečo sa našlo, aj keď si to okno už prevzalo.
    pub any: AtomicBool,
    /// Súbory, medzi ktorými môžu byť duplicity.
    pool: Mutex<Vec<Entry>>,
    /// Kam sa pri najväčších súboroch nechodí.
    avoid: Vec<PathBuf>,
    /// Koľko bajtov z koľkých sa už porovnalo.
    pub done: AtomicU64,
    pub all: AtomicU64,
}

impl Hunt {
    fn new(dir: &Path, seek: Arc<Seek>, hidden: bool) -> Self {
        let tasks = Mutex::new((vec![Task::Dir(PathBuf::new(), 0)], 0));
        let (more, rows, missed, stop, full, any, pool, done, all) = Default::default();
        let avoid = if matches!(*seek, Seek::Big(_)) { system() } else { Vec::new() };
        Self { dir: long(dir), seek, hidden, tasks, more, rows, missed, stop, full, any, pool, avoid, done, all }
    }

    /// Celé hľadanie na `n` vláknach.
    pub fn run(&self, n: usize) {
        let each = |f: &(dyn Fn() + Sync)| std::thread::scope(|s| (0..n).for_each(|_| _ = s.spawn(f)));
        each(&|| self.work());
        if let Seek::Big(_) = *self.seek {
            largest(&mut self.rows.lock().unwrap());
        }
        if let Seek::Twins(_) = *self.seek {
            let groups = self.same_size();
            let (next, tag) = (AtomicUsize::new(0), AtomicUsize::new(0));
            each(&|| {
                while let Some(g) = groups.get(next.fetch_add(1, SeqCst)).filter(|_| !self.stopped()) {
                    self.twins(g, &tag);
                }
            });
        }
    }

    /// Riadky sa menia, aj keď ich nepribúda.
    pub fn grows(&self) -> bool {
        !matches!(*self.seek, Seek::Files(_))
    }

    fn miss(&self) {
        self.missed.fetch_add(1, SeqCst);
    }

    pub fn stop(&self) {
        // Pod zámkom, aby vlákno nezaspalo medzi kontrolou a čakaním.
        let _s = self.tasks.lock().unwrap();
        self.stop.store(true, SeqCst);
        self.more.notify_all();
    }

    pub fn stopped(&self) -> bool {
        self.stop.load(SeqCst)
    }

    fn next(&self) -> Option<Task> {
        let mut s = self.tasks.lock().unwrap();
        loop {
            if self.stopped() {
                return None;
            }
            if let Some(t) = s.0.pop() {
                s.1 += 1;
                return Some(t);
            }
            if s.1 == 0 {
                return None;
            }
            s = self.more.wait(s).unwrap();
        }
    }

    /// Telo jedného vlákna, skončí, keď už nikto nič nemá.
    pub fn work(&self) {
        let mut buf = Vec::new();
        while let Some(t) = self.next() {
            match t {
                Task::Dir(d, top) => match &*self.seek {
                    Seek::Versus { other, content } => self.pair(&d, other, *content),
                    _ => self.folder(&d, top),
                },
                Task::Files(all) => {
                    for e in all {
                        let p = self.dir.join(&e.name);
                        let hit = match &*self.seek {
                            Seek::Files(t) => t.inside(&p, &mut buf, &self.stop),
                            Seek::Versus { other, .. } => {
                                equal(&p, &long(&other.join(&e.name)), &self.stop).map(|same| !same)
                            }
                            _ => Ok(false),
                        };
                        match hit {
                            Ok(true) => self.found(vec![e]),
                            Ok(false) => {}
                            Err(_) => self.miss(),
                        }
                        if self.stopped() {
                            break;
                        }
                    }
                }
            }
            let mut s = self.tasks.lock().unwrap();
            s.1 -= 1;
            if s.1 == 0 {
                self.more.notify_all();
            }
        }
    }

    fn folder(&self, d: &Path, top: usize) {
        let Ok(all) = std::fs::read_dir(self.dir.join(d)) else { return self.miss() };
        let (mut tasks, mut files, mut hits, mut sum) = (Vec::new(), Vec::new(), Vec::new(), 0);
        for e in all {
            if self.stopped() {
                return;
            }
            let Some((name, m)) = e.ok().and_then(|e| Some((e.file_name(), e.metadata().ok()?))) else {
                self.miss();
                continue;
            };
            let path = d.join(&name);
            let mut row = Entry::new(path.clone().into(), &m);
            if row.is_hidden() && !self.hidden {
                continue;
            }
            let test = match &*self.seek {
                Seek::Files(t) | Seek::Twins(t) => Some(t),
                _ => None,
            };
            if let Seek::Big(before) = *self.seek {
                // Súbory Windows, napríklad stránkovací, a Kôš na každom disku.
                let own = FILE_ATTRIBUTE_SYSTEM.0 | FILE_ATTRIBUTE_HIDDEN.0;
                // Stiahnutý alebo rozbalený súbor má starý dátum zmeny, no v počítači je nový.
                let old = |t: u64| row.time < t && m.creation_time() < t;
                if row.attr & own == own {
                } else if m.is_dir() {
                    let full = PathBuf::from(low(&self.dir.join(&path)));
                    if !self.avoid.contains(&full) {
                        tasks.push(Task::Dir(path, 0));
                    }
                } else if m.is_file() && row.size > 0 && !cloud(&row) && before.is_none_or(old) {
                    hits.push(row);
                }
                continue;
            }
            // Odkaz na priečinok sem nepatrí, dal by sa ním obísť celý disk aj dookola.
            if m.is_dir() {
                tasks.push(Task::Dir(path, if d.as_os_str().is_empty() { hits.len() } else { top }));
            }
            match test {
                None => {
                    if cloud(&row) {
                        row.size = 0;
                    }
                    if d.as_os_str().is_empty() {
                        hits.push(Entry { tag: SPACE, ..row });
                    } else {
                        sum += row.size;
                    }
                }
                Some(t) if !t.mask.fits(&name) => {}
                Some(_) if self.pools() => {
                    if m.is_file() && row.size > 0 {
                        if cloud(&row) { self.miss() } else { hits.push(row) }
                    }
                }
                Some(t) if t.text.is_none() => hits.push(row),
                _ if !m.is_file() => {}
                _ if cloud(&row) => self.miss(),
                _ => files.push(row),
            }
        }
        if self.pools() {
            self.pool.lock().unwrap().extend(hits);
        } else {
            self.found(hits);
        }
        if sum > 0
            && let Some(r) = self.rows.lock().unwrap().get_mut(top)
        {
            r.size += sum;
        }
        self.push(tasks, files);
    }

    fn pools(&self) -> bool {
        matches!(*self.seek, Seek::Twins(_))
    }

    fn push(&self, mut tasks: Vec<Task>, mut files: Vec<Entry>) {
        // Berie sa od konca, inak by sa zvyšok zakaždým celý presúval. Bez zámku, čaká naň aj Esc.
        while !files.is_empty() {
            tasks.push(Task::Files(files.split_off(files.len().saturating_sub(32))));
        }
        self.tasks.lock().unwrap().0.extend(tasks);
        self.more.notify_all();
    }

    // --- Porovnanie ---

    /// Jeden priečinok na oboch stranách. Čo je iba na jednej, je jeden riadok aj s obsahom.
    fn pair(&self, d: &Path, other: &Path, content: bool) {
        // Priečinok, ktorý sa nedá prečítať, nie je prázdny. Synchronizácia by v druhom všetko zmazala.
        let (Ok(a), Ok(mut b)) = (side(&self.dir.join(d)), side(&long(&other.join(d)))) else { return self.miss() };
        let (mut tasks, mut files, mut hits) = (Vec::new(), Vec::new(), Vec::new());
        for (key, (e, link)) in a {
            let two = b.remove(&key);
            let name = d.join(&e.name);
            let right = two.as_ref().map_or((0, 0), |o| (o.0.size, o.0.time));
            let row = |tag| Entry { name: name.clone().into(), tag, other: right, ..e.clone() };
            match two {
                _ if link => self.miss(),
                None => hits.push(row(LEFT)),
                Some((_, true)) => self.miss(),
                Some((o, _)) if e.is_dir() && o.is_dir() => tasks.push(Task::Dir(name, 0)),
                Some((o, _)) if e.is_dir() || o.is_dir() => hits.push(row(DIFFERENT)),
                Some((o, _)) if content && e.size == o.size => match state(&e, &o) {
                    _ if e.size == 0 => {}
                    _ if cloud(&e) || cloud(&o) => self.miss(),
                    0 => files.push(row(DIFFERENT)),
                    tag => files.push(row(tag)),
                },
                Some((o, _)) => match state(&e, &o) {
                    0 => {}
                    tag => hits.push(row(tag)),
                },
            }
        }
        for (e, link) in b.into_values() {
            if link {
                self.miss();
            } else {
                // Na ľavej strane nie je, preto má celú cestu.
                hits.push(Entry { name: other.join(d).join(&e.name).into(), tag: RIGHT, ..e });
            }
        }
        self.found(hits);
        self.push(tasks, files);
    }

    // --- Duplicity ---

    /// Súbory s rovnakou veľkosťou, od najväčších.
    fn same_size(&self) -> Vec<Vec<Entry>> {
        let mut by: HashMap<u64, Vec<Entry>> = HashMap::new();
        std::mem::take(&mut *self.pool.lock().unwrap()).into_iter().for_each(|e| by.entry(e.size).or_default().push(e));
        let mut all: Vec<_> = by.into_values().filter(|g| g.len() > 1).collect();
        all.sort_by_key(|g| std::cmp::Reverse(g[0].size));
        self.all.store(all.iter().map(|g| g[0].size * g.len() as u64).sum(), SeqCst);
        all
    }

    /// Rozdelí rovnako veľké súbory podľa obsahu. Najprv stačí začiatok, väčšina sa líši už v ňom.
    fn twins(&self, g: &[Entry], tag: &AtomicUsize) {
        const HEAD: u64 = 64 << 10;
        let size = g[0].size;
        let split = |g: Vec<&Entry>, limit: u64| {
            let mut by: HashMap<Vec<u8>, Vec<Entry>> = HashMap::new();
            for e in g {
                match self.digest(&self.dir.join(&e.name), limit) {
                    Ok(sum) => by.entry(sum).or_default().push(e.clone()),
                    Err(_) if self.stopped() => return Vec::new(),
                    Err(_) => self.miss(),
                }
            }
            by.into_values().filter(|g| g.len() > 1).collect()
        };
        let mut all: Vec<Vec<Entry>> = split(g.iter().collect(), HEAD);
        if size > HEAD {
            all = all.iter().flat_map(|g| split(g.iter().collect(), u64::MAX)).collect();
        }
        self.done.fetch_add(size * g.len() as u64, SeqCst);
        for mut g in all {
            // Značka je pre každú skupinu iná, podľa nej sa pozná, čo je kópia čoho.
            let n = tag.fetch_add(1, SeqCst) as u32 + 1;
            g.iter_mut().for_each(|e| e.tag = n);
            self.found(g);
        }
    }

    fn digest(&self, p: &Path, limit: u64) -> io::Result<Vec<u8>> {
        let (mut f, mut sum) = (File::open(p)?.take(limit), Sum::new(SHA256)?);
        let mut buf = vec![0; limit.min(BLOCK as u64) as usize];
        loop {
            if self.stopped() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            match f.read(&mut buf)? {
                0 => return sum.end(),
                n => sum.add(&buf[..n])?,
            }
        }
    }

    fn found(&self, new: Vec<Entry>) {
        self.any.fetch_or(!new.is_empty(), SeqCst);
        let mut rows = self.rows.lock().unwrap();
        rows.extend(new);
        if let Seek::Big(_) = *self.seek {
            if rows.len() > 4 * TOP {
                largest(&mut rows);
            }
        } else if rows.len() > MAX {
            rows.truncate(MAX);
            drop(rows);
            self.full.store(true, SeqCst);
            self.stop();
        }
    }
}

fn largest(rows: &mut Vec<Entry>) {
    rows.sort_by_key(|e| std::cmp::Reverse(e.size));
    rows.truncate(TOP);
}

/// Ako sa majú zoradiť výsledky, ktoré ešte len pribúdajú.
#[derive(Clone, PartialEq, Debug)]
pub struct View {
    pub sort: Sort,
    pub hidden: bool,
    pub filter: String,
    /// Typ súborov pre dialóg Windows.
    pub mask: String,
}

/// Hľadanie, ktorého výsledky ukazuje karta. So zavretou kartou skončí.
pub struct Find {
    pub query: Query,
    pub seek: Arc<Seek>,
    pub view: Arc<Mutex<Option<View>>>,
    pub hunt: Option<Arc<Hunt>>,
    /// Posledné výsledky ešte neprišli.
    pub on: bool,
}

impl Find {
    pub fn new(query: Query) -> Result<Self, regex::Error> {
        let mut f = Self::with(Seek::Files(query.compile()?));
        f.query = query;
        Ok(f)
    }

    pub fn with(seek: Seek) -> Self {
        let (query, view, hunt, on) = Default::default();
        Self { query, seek: Arc::new(seek), view, hunt, on }
    }

    /// Na kartu s výsledkami.
    pub fn label(&self, dir: &Path) -> String {
        match *self.seek {
            Seek::Files(_) => self.query.label(),
            Seek::Twins(_) => tf("Duplicity: {}", &[&label(dir)]),
            Seek::Space => tf("Miesto: {}", &[&label(dir)]),
            Seek::Big(None) => tf("Najväčšie: {}", &[&label(dir)]),
            Seek::Big(_) => tf("Staré: {}", &[&label(dir)]),
            Seek::Versus { .. } => tf("Porovnanie: {}", &[&label(dir)]),
        }
    }

    /// Skryté sa ukážu vždy, bez nich by miesto nesedelo a priečinky by sa zdali rovnaké.
    pub fn shows_hidden(&self) -> bool {
        matches!(*self.seek, Seek::Space | Seek::Versus { .. })
    }

    /// Čo znamená prázdny zoznam porovnania. Zhodu iba vtedy, keď prešlo celé a nič nenašlo:
    /// vyriešené rozdiely zmiznú, ale nové medzitým mohli pribudnúť.
    pub fn verdict(&self) -> Option<&'static str> {
        let h = self.hunt.as_ref().filter(|_| matches!(*self.seek, Seek::Versus { .. }))?;
        match () {
            _ if h.any.load(SeqCst) => Some(tr("Nájdené rozdiely sú vyriešené. Znova porovnáš cez Ctrl+R")),
            _ if h.stopped() || h.missed.load(SeqCst) > 0 => None,
            _ => Some(tr("Priečinky sú rovnaké")),
        }
    }

    pub fn start(&mut self, dir: &Path, view: View) -> Arc<Hunt> {
        self.stop();
        let hunt = Arc::new(Hunt::new(dir, self.seek.clone(), view.hidden));
        self.view = Arc::new(Mutex::new(Some(view)));
        (self.hunt, self.on) = (Some(hunt.clone()), true);
        hunt
    }

    pub fn stop(&self) {
        if let Some(h) = &self.hunt {
            h.stop();
        }
    }
}

impl Drop for Find {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Výsledky, ktoré ešte existujú, s novou veľkosťou a časom.
// shortcut: na každý výsledok sa ide na disk zvlášť, pri desaťtisícoch na sieti by to trvalo sekundy, potom na viac vlákien.
pub fn recheck(seek: &Seek, dir: &Path, rows: &[Entry]) -> Vec<Entry> {
    let twins = matches!(seek, Seek::Twins(_));
    if let Seek::Versus { other, content } = seek {
        return recompare(dir, other, *content, rows);
    }
    let dir = long(dir);
    let one = |e: &Entry| match dir.join(&e.name).symlink_metadata() {
        Ok(m) => {
            let new = Entry { tag: e.tag, ..Entry::new(e.name.clone(), &m) };
            // Zmenený súbor už nemusí byť kópia, veľkosť priečinka je známa iba z hľadania.
            let same = (new.size, new.time) == (e.size, e.time);
            let size = if m.is_dir() || e.tag == SPACE && cloud(&new) { e.size } else { new.size };
            let fits = match *seek {
                Seek::Twins(_) => same,
                Seek::Big(before) => !cloud(&new) && before.is_none_or(|t| new.time < t),
                _ => true,
            };
            fits.then_some(Entry { size, ..new })
        }
        Err(x) if twins || x.kind() == io::ErrorKind::NotFound => None,
        // Čo sa nedá overiť, zo zoznamu nezmizne.
        Err(_) => Some(e.clone()),
    };
    let mut rows: Vec<Entry> = rows.iter().filter_map(one).collect();
    if twins {
        let mut n: HashMap<u32, usize> = HashMap::new();
        rows.iter().for_each(|e| *n.entry(e.tag).or_default() += 1);
        rows.retain(|e| n[&e.tag] > 1);
    }
    rows
}

/// Rozdiely, ktoré ešte platia. Čo je už rovnaké, zmizne.
fn recompare(dir: &Path, other: &Path, content: bool, rows: &[Entry]) -> Vec<Entry> {
    // Odpojený disk by vyzeral, akoby na ňom nič nebolo.
    if !dir.is_dir() || !other.is_dir() {
        return rows.to_vec();
    }
    let look = |p: PathBuf| match long(&p).symlink_metadata() {
        Ok(m) => Ok(Some(Entry::new(p.into(), &m))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    };
    let one = |e: &Entry| {
        let short = Path::new(&e.name).strip_prefix(other).unwrap_or(Path::new(&e.name));
        let (Ok(a), Ok(b)) = (look(dir.join(short)), look(other.join(short))) else { return Some(e.clone()) };
        let right = b.as_ref().map_or((0, 0), |b| (b.size, b.time));
        let row = |e: Entry, tag| Some(Entry { name: short.into(), tag, other: right, ..e });
        match (a, b) {
            (None, None) => None,
            (Some(a), None) => row(a, LEFT),
            (None, Some(b)) => Some(Entry { tag: RIGHT, ..b }),
            (Some(a), Some(b)) if a.is_dir() && b.is_dir() => None,
            (Some(a), Some(b)) if a.is_dir() || b.is_dir() => row(a, DIFFERENT),
            (Some(a), Some(b)) => match state(&a, &b) {
                0 if content && e.tag == DIFFERENT => {
                    let same = equal(&long(&dir.join(short)), &long(&other.join(short)), &AtomicBool::new(false));
                    if same.unwrap_or(false) { None } else { row(a, DIFFERENT) }
                }
                0 => None,
                tag => row(a, tag),
            },
        }
    };
    rows.iter().filter_map(one).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fits(mask: &str, name: &str) -> bool {
        Mask::new(mask, false).unwrap().fits(OsStr::new(name))
    }

    #[test]
    fn masks_people_type() {
        assert!(fits("", "a") && fits(" ; ", "a") && fits("ŽLT", "môj žltý.txt"));
        assert!(fits("txt môj", "môj žltý.txt") && !fits("txt tvoj", "môj žltý.txt"));
        assert!(fits("*.jpg; *.png", "a.PNG") && !fits("*.jpg;*.png", "a.png.txt"));
        // S hviezdičkou je medzera súčasť názvu a sedieť musí celý.
        assert!(fits("moja fot?a*.jpg", "Moja fotka 1.jpg") && !fits("fot*", "Moja fotka"));
        // Ostatné znaky nič neznamenajú.
        assert!(fits("(1).", "a (1).txt") && !fits("a.c", "abc") && !fits("[ab]", "a"));
        assert!(!Mask::new("A", true).unwrap().fits(OsStr::new("a")));
    }

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ostro-hladanie-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn run(d: &Path, q: Query, hidden: bool) -> (Vec<String>, usize) {
        let h = Hunt::new(d, Arc::new(Seek::Files(q.compile().unwrap())), hidden);
        h.run(4);
        let mut v: Vec<_> = h.rows.lock().unwrap().iter().map(|e| e.name.to_string_lossy().into_owned()).collect();
        v.sort();
        (v, h.missed.load(SeqCst))
    }

    fn text(s: &str) -> Query {
        Query { text: s.into(), ..Default::default() }
    }

    #[test]
    fn finds_names_and_contents_in_subfolders() {
        let d = folder("obsah");
        std::fs::create_dir_all(d.join("a\\Žltý")).unwrap();
        let put = |n: &str, b: &[u8]| std::fs::write(d.join(n), b).unwrap();
        put("koreň.txt", "žltý kôň\r\nkoniec".as_bytes());
        put("a\\starý.txt", b"\x9elt\xfd k\xf4\xf2");
        let wide: Vec<u8> = "\u{feff}ŽLTÝ KÔŇ".encode_utf16().flat_map(u16::to_le_bytes).collect();
        put("a\\Žltý\\široký.txt", &wide);
        put("a\\iný.log", b"nic");
        let name = |s: &str| Query { name: s.into(), ..Default::default() };
        assert_eq!(run(&d, name("žltý"), false).0, ["a\\Žltý"]);
        assert_eq!(run(&d, name("*.txt"), false).0.len(), 3);
        // Windows-1250 iba ak je to kódovanie tohto Windows.
        let old = unsafe { windows::Win32::Globalization::GetACP() } == 1250;
        let want: &[&str] = &["a\\starý.txt", "a\\Žltý\\široký.txt", "koreň.txt"];
        assert_eq!(run(&d, text("žltý kôň"), false).0, want[usize::from(!old)..]);
        let exact = Query { case: true, ..text("žltý kôň") };
        assert!(!run(&d, exact, false).0.contains(&want[1].to_string()));
        assert_eq!(run(&d, Query { regex: true, ..text("^k.*c$") }, false).0, ["koreň.txt"]);
        assert_eq!(run(&d, Query { name: "*.log".into(), ..text("NIC") }, false).0, ["a\\iný.log"]);
        assert!(run(&d, text("a.*b"), false).0.is_empty() && Query { regex: true, ..text("(") }.compile().is_err());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn long_files_are_read_whole() {
        let d = folder("dlhy");
        // Hľadaný text leží presne cez hranicu bloku.
        let mut b = vec![b'x'; BLOCK * 2 + 10];
        b[BLOCK - 3..BLOCK + 3].copy_from_slice(b"ihla_a");
        std::fs::write(d.join("a"), &b).unwrap();
        assert_eq!(run(&d, text("ihla_a"), false).0, ["a"]);
        // Koniec bloku nie je koniec slova ani riadka.
        for (re, want) in [("ihl$", 0), ("^x+ihla_ax+$", 0), ("ihla_ax", 1), ("(?-u:\\b)ihla", 0)] {
            assert_eq!(run(&d, Query { regex: true, ..text(re) }, false).0.len(), want, "{re}");
        }
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn hidden_links_and_cloud_files_are_left_alone() {
        let d = folder("skryte");
        std::fs::create_dir_all(d.join("h\\x")).unwrap();
        for n in ["h\\x\\a.txt", "cloud.txt", "tu.txt"] {
            std::fs::write(d.join(n), "text").unwrap();
        }
        let set = |n: &str, a| unsafe {
            SetFileAttributesW(&windows::core::HSTRING::from(d.join(n).as_path()), a).unwrap();
        };
        set("h", FILE_ATTRIBUTE_HIDDEN);
        set("cloud.txt", FILE_ATTRIBUTE_OFFLINE);
        // Odkaz sám na seba, bez práv na odkazy sa vynechá.
        let link = std::os::windows::fs::symlink_dir(&d, d.join("odkaz")).is_ok();
        let all = |hidden| run(&d, Query { name: "*.txt".into(), ..text("text") }, hidden);
        assert_eq!(all(false), (vec!["tu.txt".into()], 1));
        assert_eq!(all(true), (vec!["h\\x\\a.txt".into(), "tu.txt".into()], 1));
        assert_eq!(run(&d, Query { name: "odkaz".into(), ..Default::default() }, false).0.len(), usize::from(link));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn stopped_search_ends() {
        let d = folder("stop");
        let mut f = Find::new(Query { name: "*".into(), ..Default::default() }).unwrap();
        let view = View { sort: crate::browse::SORT, hidden: false, filter: String::new(), mask: String::new() };
        let h = f.start(&d, view);
        // Vlákno čaká na prácu, ktorú by mu dalo iné.
        h.tasks.lock().unwrap().0.clear();
        h.tasks.lock().unwrap().1 = 1;
        let t = std::thread::spawn(move || h.work());
        std::thread::sleep(std::time::Duration::from_millis(20));
        drop(f);
        t.join().unwrap();
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn vanished_results_go_away() {
        let d = folder("zmizli");
        std::fs::write(d.join("a"), "12").unwrap();
        let e = |n: &str| Entry { name: n.into(), size: 0, time: 0, attr: 0, tag: 0, other: (0, 0) };
        let all = Seek::Files(Query::default().compile().unwrap());
        let r = recheck(&all, &d, &[e("a"), e("b"), e("c\\d")]);
        assert_eq!((r.len(), r[0].size), (1, 2));
        std::fs::remove_dir_all(d).unwrap();
    }

    /// Názov, značka a veľkosť riadkov zoradené podľa názvu, a koľko sa vynechalo.
    fn seek(d: &Path, seek: Seek) -> (Vec<(String, u32, u64)>, usize) {
        let h = Hunt::new(d, Arc::new(seek), true);
        h.run(4);
        let rows = h.rows.lock().unwrap();
        let mut v: Vec<_> = rows.iter().map(|e| (e.name.to_string_lossy().into_owned(), e.tag, e.size)).collect();
        v.sort();
        (v, h.missed.load(SeqCst))
    }

    fn put(d: &Path, n: &str, b: &[u8]) {
        let p = d.join(n);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b).unwrap();
    }

    fn aged(d: &Path, n: &str, secs: u64) {
        let f = File::options().write(true).open(d.join(n)).unwrap();
        f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000 + secs)).unwrap();
    }

    #[test]
    fn twins_have_the_same_contents() {
        let d = folder("dvojice");
        // Dlhé sa líšia až za začiatkom, ktorý sa číta najprv.
        let mut big = vec![7; 200_000];
        put(&d, "a\\1.bin", &big);
        put(&d, "2.bin", &big);
        big[150_000] = 8;
        put(&d, "3.bin", &big);
        for (n, b) in
            [("x.txt", "abc"), ("b\\y.txt", "abc"), ("z.log", "abc"), ("iné.txt", "abd"), ("p1", ""), ("p2", "")]
        {
            put(&d, n, b.as_bytes());
        }
        let twins = |mask: &str| Seek::Twins(Query { name: mask.into(), ..Default::default() }.compile().unwrap());
        let (v, missed) = seek(&d, twins(""));
        let names: Vec<_> = v.iter().map(|r| r.0.as_str()).collect();
        assert_eq!((names, missed), (vec!["2.bin", "a\\1.bin", "b\\y.txt", "x.txt", "z.log"], 0));
        // Každá skupina má vlastnú značku, inak by sa označila aj jediná kópia.
        assert!(v[0].1 == v[1].1 && v[2].1 == v[3].1 && v[3].1 == v[4].1 && v[0].1 != v[2].1);
        assert_eq!(seek(&d, twins("*.txt")).0.len(), 2);
        // Zmenený súbor už kópiou nie je a druhý z dvojice potom tiež nie.
        let h = Hunt::new(&d, Arc::new(twins("")), true);
        h.run(2);
        put(&d, "2.bin", b"ine");
        let left = recheck(&twins(""), &d, &h.rows.lock().unwrap());
        assert_eq!(left.len(), 3);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn space_adds_up_whole_folders() {
        let d = folder("miesto");
        for (n, size) in [("a\\b\\c\\1", 1000), ("a\\2", 20), ("b\\3", 3), ("4", 4)] {
            put(&d, n, &vec![0; size]);
        }
        std::fs::create_dir(d.join("nič")).unwrap();
        let link = std::os::windows::fs::symlink_dir(d.join("a"), d.join("odkaz")).is_ok();
        let (mut v, missed) = seek(&d, Seek::Space);
        v.retain(|r| r.0 != "odkaz" || r.2 != 0);
        let want = [("4", 4), ("a", 1020), ("b", 3), ("nič", 0)].map(|(n, s)| (n.to_string(), SPACE, s));
        assert_eq!((v, missed), (want.to_vec(), 0), "{link}");
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn biggest_files_come_from_all_folders() {
        let d = folder("najväčšie");
        (0..TOP * 5).for_each(|i| put(&d, &format!("malé\\{}\\{i}", i % 7), b"12"));
        for (n, size) in [("a\\b\\veľký", 900), ("stredný", 50), ("starý", 70), ("prázdny", 0), ("cloud", 999), ("windows", 998)] {
            put(&d, n, &vec![0; size]);
        }
        let set = |n: &str, a: FILE_FLAGS_AND_ATTRIBUTES| unsafe {
            SetFileAttributesW(&windows::core::HSTRING::from(d.join(n).as_os_str()), a).unwrap()
        };
        set("cloud", FILE_ATTRIBUTE_OFFLINE);
        set("windows", FILE_ATTRIBUTE_SYSTEM | FILE_ATTRIBUTE_HIDDEN);
        let (mut v, _) = seek(&d, Seek::Big(None));
        assert_eq!(v.len(), TOP);
        v.sort_by_key(|r| std::cmp::Reverse(r.2));
        let top: Vec<_> = v[..4].iter().map(|r| (r.0.as_str(), r.2)).collect();
        assert_eq!(top, [("a\\b\\veľký", 900), ("starý", 70), ("stredný", 50), (v[3].0.as_str(), 2)]);
        // Starý dátum zmeny nestačí, súbor vznikol práve teraz.
        aged(&d, "starý", 0);
        assert!(seek(&d, Seek::Big(Some(year_ago()))).0.is_empty());
        let now = year_ago() + 366 * 86_400 * 10_000_000;
        assert_eq!(seek(&d, Seek::Big(Some(now))).0.len(), TOP);
        set("windows", FILE_ATTRIBUTE_NORMAL);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn folders_of_windows_are_left_out() {
        let d = folder("systém");
        put(&d, "Windows\\a", b"1");
        put(&d, "Moje\\b", b"1");
        let mut h = Hunt::new(&d, Arc::new(Seek::Big(None)), true);
        assert!(h.avoid.len() >= 4, "{:?}", h.avoid);
        h.avoid = vec![low(&long(&d.join("windows"))).into()];
        h.run(2);
        let names: Vec<_> = h.rows.lock().unwrap().iter().map(|e| e.name.clone()).collect();
        assert_eq!(names, ["Moje\\b"]);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn folders_are_compared_both_ways() {
        let d = folder("porovnanie");
        let (l, r) = (d.join("l"), d.join("r"));
        for (n, a, b) in [
            ("s\\rovnaký", "abc", "abc"),
            ("s\\ľavý", "abc", "ab"),
            ("s\\pravý", "abc", "ab"),
            ("obsah", "abc", "abd"),
            ("veľkosť", "abc", "abcd"),
        ] {
            put(&l, n, a.as_bytes());
            put(&r, n, b.as_bytes());
            aged(&l, n, 100);
            aged(&r, n, 101);
        }
        aged(&l, "s\\ľavý", 200);
        aged(&r, "s\\pravý", 200);
        put(&l, "iba\\x\\1", b"1");
        put(&r, "s\\sám", b"1");
        put(&l, "druh", b"1");
        std::fs::create_dir(r.join("druh")).unwrap();
        let versus = |content| Seek::Versus { other: r.clone(), content };
        let far = r.join("s\\sám").to_string_lossy().into_owned();
        let got = |s: Seek| {
            let (v, missed) = seek(&l, s);
            assert_eq!(missed, 0);
            v.into_iter().map(|r| (r.0, r.1)).collect::<HashMap<_, _>>()
        };
        let mut want: HashMap<String, u32> = [
            ("s\\ľavý", LEFT_NEWER),
            ("s\\pravý", RIGHT_NEWER),
            ("veľkosť", DIFFERENT),
            ("iba", LEFT),
            ("druh", DIFFERENT),
            (&far, RIGHT),
        ]
        .map(|(n, t)| (n.to_string(), t))
        .into();
        // Rovnaká veľkosť aj čas, rozdiel vidí iba porovnanie obsahu.
        assert_eq!(got(versus(false)), want);
        want.insert("obsah".into(), DIFFERENT);
        assert_eq!(got(versus(true)), want);
        // Čo sa po porovnaní vyriešilo, ešte neznamená zhodu.
        let verdict = |other: &Path| {
            let mut f = Find::with(Seek::Versus { other: other.into(), content: false });
            f.start(&l, View { sort: crate::browse::SORT, hidden: true, filter: String::new(), mask: String::new() }).run(2);
            f.verdict()
        };
        let all = [&l, &r, &d.join("nie je")].map(|p| verdict(p));
        assert!(all[0].is_some() && all[1].is_some() && all[0] != all[1] && all[2].is_none(), "{all:?}");
        let h = Hunt::new(&l, Arc::new(versus(true)), true);
        h.run(2);
        let rows = h.rows.lock().unwrap().clone();
        for (n, b) in [("obsah", "abc"), ("s\\ľavý", "abc")] {
            put(&r, n, b.as_bytes());
            aged(&l, n, 300);
            aged(&r, n, 300);
        }
        std::fs::remove_file(r.join("s\\sám")).unwrap();
        put(&r, "iba\\x", b"1");
        let left: Vec<_> =
            recheck(&versus(true), &l, &rows).into_iter().map(|e| (e.name.into_string().unwrap(), e.tag)).collect();
        assert_eq!(left.len(), 3, "{left:?}");
        // Druhá strana zmizla celá: nie je prázdna, iba sa nedá prečítať.
        std::fs::remove_dir_all(&r).unwrap();
        assert_eq!(seek(&l, versus(false)), (vec![], 1));
        assert_eq!(recheck(&versus(false), &l, &rows).len(), rows.len());
        std::fs::remove_dir_all(d).unwrap();
    }

    /// Rýchlosť na skutočnom priečinku: `OSTRO_HLADAT` je cesta, `OSTRO_TEXT` hľadaný text.
    #[test]
    #[ignore]
    fn search_speed() {
        let Some(d) = std::env::var_os("OSTRO_HLADAT") else { return };
        let q = text(&std::env::var("OSTRO_TEXT").unwrap_or_default());
        for _ in 0..3 {
            let t = std::time::Instant::now();
            let h = Hunt::new(Path::new(&d), Arc::new(Seek::Files(q.compile().unwrap())), true);
            h.run(8);
            println!("{} výsledkov, {:?} neprečítaných, {:.0?}", h.rows.lock().unwrap().len(), h.missed, t.elapsed());
        }
    }
}
