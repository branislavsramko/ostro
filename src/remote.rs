//! Servery SFTP a FTP ako priečinky: adresy, názvy, otázky na heslo a otvorené spojenia. Samotné protokoly sú
//! v `sftp.rs` a `ftp.rs`, prenosy vo fronte v `jobs_far.rs`.
//!
//! Vnútri appky je server cesta `\\sftp:\meno@server:port\priečinok`. Rodič, spájanie aj história s ňou fungujú samy
//! a Windows ju pre dvojbodku hneď odmietne, nikde sa nepripája. Človek vidí a píše `sftp://meno@server/priečinok`.
use crate::archive;
use crate::browse::Entry;
use crate::jobs::{TEMP, long, why};
use crate::lang::{tf, tr};
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, OpenOptions};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

// --- Adresa ---

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Sftp,
    /// Šifrované, ak to server vie. Ak nie, človek to musí povoliť.
    Ftp,
    /// Šifrované od prvého bajtu.
    Ftps,
}

const KINDS: [(Kind, &str); 3] = [(Kind::Sftp, "sftp:"), (Kind::Ftp, "ftp:"), (Kind::Ftps, "ftps:")];

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Site {
    pub kind: Kind,
    /// Prázdne meno = pri FTP anonymne, pri SFTP rozhodne `ssh`.
    pub user: String,
    pub host: String,
    /// 0 = bežný port, pri SFTP môže byť iný v nastavení `ssh`.
    pub port: u16,
}

impl Site {
    /// `meno@server:port`. Čo sa sem nezmestí, by sa mohlo dostať do príkazového riadka `ssh`.
    fn parse(kind: Kind, s: &str) -> Option<Self> {
        let (user, rest) = s.rsplit_once('@').unwrap_or(("", s));
        let (host, port) = match rest.rsplit_once(':') {
            Some((h, p)) if !p.ends_with(']') => (h, p.parse().ok().filter(|p| *p > 0)?),
            _ => (rest, 0),
        };
        let inner = host.strip_prefix('[').and_then(|h| h.strip_suffix(']'));
        let fine = match inner {
            Some(h) => h.parse::<std::net::Ipv6Addr>().is_ok(),
            None => host.chars().all(|c| c.is_alphanumeric() || ".-_".contains(c)),
        };
        let named = user.chars().all(|c| c.is_alphanumeric() || "._-@+".contains(c));
        let dash = host.starts_with('-') || user.starts_with('-');
        (!host.is_empty() && fine && named && !dash).then(|| Self {
            kind,
            user: user.into(),
            host: host.to_lowercase(),
            port,
        })
    }

    /// Bez zátvoriek okolo adresy IPv6.
    pub fn address(&self) -> &str {
        self.host.trim_matches(['[', ']'])
    }

    pub fn label(&self) -> String {
        let at = if self.user.is_empty() { "" } else { "@" };
        let port = if self.port == 0 { String::new() } else { format!(":{}", self.port) };
        format!("{}{at}{}{port}", self.user, self.host)
    }
}

pub fn is(p: &Path) -> bool {
    kind(p).is_some()
}

fn kind(p: &Path) -> Option<(Kind, String)> {
    let Some(Component::Prefix(x)) = p.components().next() else { return None };
    let (Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share)) = x.kind() else { return None };
    let k = KINDS.iter().find(|k| server == k.1)?;
    Some((k.0, share.to_str()?.into()))
}

/// Server a cesta na ňom. Cesta od `~` sa počíta od domovského priečinka, preto sa nezačína lomkou.
pub fn split(p: &Path) -> Option<(Site, Vec<u8>)> {
    let (kind, share) = kind(p)?;
    let site = Site::parse(kind, &share)?;
    let names: Vec<_> = p.components().filter(|c| matches!(c, Component::Normal(_))).collect();
    let mut path = Vec::new();
    for (i, n) in names.iter().enumerate() {
        let n = n.as_os_str().to_str()?;
        if i == 0 && n == "~" {
            continue;
        }
        if i > 0 || names[0].as_os_str() != "~" {
            path.push(b'/');
        }
        path.extend(raw(n));
    }
    let home = names.first().is_some_and(|n| n.as_os_str() == "~");
    Some((
        site,
        match (home, path.is_empty()) {
            (true, true) => b".".into(),
            (true, false) => path.split_off(1),
            (false, true) => b"/".into(),
            (false, false) => path,
        },
    ))
}

/// Znaky, ktoré Windows v názve nedovolí, a bajty, ktoré nie sú text, idú do znakov od U+F000. Tak to robí aj WSL.
const HIDE: u32 = 0xf000;
const BAD: &[u8] = b"\\:*?\"<>|";

fn hides(b: u8) -> bool {
    b >= 0x80 || (1..32).contains(&b) || b == 127 || BAD.contains(&b)
}

/// Názov zo servera tak, aby bol vo Windows jedným názvom. `None` = taký priečinok ukázať nemôže.
pub fn name(raw: &[u8]) -> Option<String> {
    if raw.is_empty() || raw == b"." || raw == b".." || raw.iter().any(|b| matches!(b, 0 | b'/')) {
        return None;
    }
    // `~` na začiatku cesty je domovský priečinok, skutočný priečinok s takým názvom ním nesmie byť.
    if raw == b"~" {
        return Some("\u{f07e}".into());
    }
    let hide = |b: &u8| char::from_u32(HIDE + *b as u32).expect("súkromný znak");
    let mut out = String::new();
    for c in raw.utf8_chunks() {
        for ch in c.valid().chars() {
            match ch as u32 {
                x if x < 128 && hides(x as u8) => out.push(hide(&(x as u8))),
                // Skutočný znak z tohto miesta by sa inak vrátil ako iný súbor.
                0xf000..=0xf0ff => out.extend(ch.encode_utf8(&mut [0; 4]).as_bytes().iter().map(hide)),
                _ => out.push(ch),
            }
        }
        out.extend(c.invalid().iter().map(hide));
    }
    Some(out)
}

fn hidden(c: char) -> Option<u8> {
    u8::try_from((c as u32).checked_sub(HIDE)?).ok().filter(|b| hides(*b) || *b == b'~')
}

/// Názov tak, ako ho pozná server.
pub fn raw(name: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for c in name.chars() {
        match hidden(c) {
            Some(b) => out.push(b),
            None => out.extend(c.encode_utf8(&mut [0; 4]).as_bytes()),
        }
    }
    out
}

/// Cesta pre človeka. Obyčajnú nemení.
pub fn shown(p: &Path) -> String {
    let Some((k, share)) = kind(p) else { return p.to_string_lossy().into() };
    let scheme = KINDS.iter().find(|x| x.0 == k).map_or("", |x| x.1);
    let mut s = format!("{scheme}//{share}");
    for c in p.components().filter(|c| matches!(c, Component::Normal(_))) {
        s.push('/');
        let text = c.as_os_str().to_string_lossy();
        s.extend(text.chars().map(|c| hidden(c).filter(|b| b.is_ascii_graphic()).map_or(c, char::from)));
    }
    if s.ends_with(&share) { s + "/" } else { s }
}

/// Napísaná adresa servera. Heslo v nej sa do cesty nedostane, inak by ostalo v histórii na disku.
pub fn typed(text: &str) -> Option<PathBuf> {
    let (path, site, password) = address(text)?;
    if let Some(p) = password {
        let mut keys = KEYS.lock().unwrap();
        // Nové heslo platí namiesto starého.
        keys.retain(|k| k.0 != site);
        keys.push((site, String::new(), p));
    }
    Some(path)
}

/// Cesta, server a heslo z napísanej adresy. Sama nič nezapamätá, dá sa volať pri každom písmene.
pub fn address(text: &str) -> Option<(PathBuf, Site, Option<String>)> {
    let (scheme, rest) = text.trim().split_once("//")?;
    let kind = KINDS.iter().find(|k| scheme.eq_ignore_ascii_case(k.1))?;
    let (who, path) = rest.split_once('/').map_or((rest, None), |(a, b)| (a, Some(b)));
    let (login, host) = who.rsplit_once('@').unwrap_or(("", who));
    let (user, password) = login.split_once(':').map_or((login, None), |(u, p)| (u, Some(p)));
    let at = if user.is_empty() { "" } else { "@" };
    let site = Site::parse(kind.0, &format!("{user}{at}{host}"))?;
    let mut out = PathBuf::from(format!("\\\\{}\\{}\\", kind.1, site.label()));
    let mut names = Vec::new();
    for (i, n) in path.unwrap_or("~").split('/').enumerate() {
        match n {
            "~" if i == 0 => names.push(n.into()),
            ".." => _ = names.pop(),
            _ => names.extend(name(n.as_bytes())),
        }
    }
    out.extend(names);
    Some((out, site, password.filter(|p| !p.is_empty()).map(Into::into)))
}

// --- Otázky ---

/// Čo treba od človeka, kým sa pripája. Čaká na to vlákno, nie okno.
pub struct Prompt {
    pub title: String,
    pub text: Vec<String>,
    /// Pýta sa heslo. Inak iba súhlas.
    pub secret: bool,
    pub reply: Sender<String>,
}

type Asker = Box<dyn Fn(Prompt) + Send + Sync>;
static ASKER: OnceLock<Asker> = OnceLock::new();

/// Kto otázky ukazuje. Bez neho sa na každú odpovie nie.
pub fn on_ask(f: impl Fn(Prompt) + Send + Sync + 'static) {
    let _ = ASKER.set(Box::new(f));
}

fn ask(title: String, text: Vec<String>, secret: bool) -> Option<String> {
    let (reply, rx) = channel();
    ASKER.get()?(Prompt { title, text, secret, reply });
    rx.recv().ok()
}

/// Súhlas s niečím, čo môže byť nebezpečné.
pub fn agrees(title: &str, text: Vec<String>) -> bool {
    ask(title.into(), text, false).is_some()
}

/// Heslá do zavretia okna: server, na čo sa pýtal a odpoveď. Prázdna otázka je heslo z napísanej adresy.
static KEYS: Mutex<Vec<(Site, String, String)>> = Mutex::new(Vec::new());

/// Heslá pri jednom pripájaní. Zapamätané sa skúsi iba raz, potom už zjavne neplatí.
#[derive(Default)]
pub struct Keys(HashSet<String>);

impl Keys {
    pub fn get(&mut self, site: &Site, what: &str) -> Option<String> {
        let again = !self.0.insert(what.into());
        // Jednorazový kód druhý raz neplatí.
        let lasting = ["assword", "assphrase"].iter().any(|w| what.contains(w));
        let own = asks_for(site, what);
        let mut keys = KEYS.lock().unwrap();
        if again {
            keys.retain(|k| k.0 != *site || k.1 != what && !(k.1.is_empty() && own));
        } else if lasting && let Some(k) = keys.iter().find(|k| k.0 == *site && (k.1 == what || k.1.is_empty() && own))
        {
            return Some(k.2.clone());
        }
        drop(keys);
        let title = if again { tr("Heslo nesedí") } else { tr("Server chce heslo") };
        let mut text = vec![site.label()];
        // Na heslo k menu stačí server. Fráza ku kľúču, kód a iný server po ceste sa musia pomenovať.
        if !own || !what.starts_with("Password") && !what.contains("'s password") {
            text.push(what.trim().trim_end_matches(':').into());
        }
        let key = ask(title.into(), text, true)?;
        if lasting {
            KEYS.lock().unwrap().push((site.clone(), what.into(), key.clone()));
        }
        Some(key)
    }
}

/// Pýta sa heslo naozaj tento server? Cez `ProxyJump` sa `ssh` pýta aj na heslo iného, ten cudzie dostať nesmie.
fn asks_for(site: &Site, what: &str) -> bool {
    if what == "Password" {
        return true;
    }
    // `meno@server's password: ` alebo `(meno@server) čokoľvek od servera`.
    let who = match what.strip_prefix('(') {
        Some(rest) => rest.split_once(')').map(|x| x.0),
        None => what.split_once("'s password").map(|x| x.0),
    };
    who.and_then(|w| w.rsplit_once('@')).is_some_and(|(user, host)| {
        host.eq_ignore_ascii_case(site.address()) && (site.user.is_empty() || user == site.user)
    })
}

/// Zabudne heslá k serveru, pri ďalšom pripojení sa opýta znova.
pub fn drop_keys(site: &Site) {
    KEYS.lock().unwrap().retain(|k| k.0 != *site);
}

/// Názov zo servera, ktorý sa vo Windows dá bežne otvoriť aj zmazať. `CON` alebo bodka na konci by sa nedali.
pub fn local_name(name: &OsStr) -> OsString {
    archive::clean(&name.to_string_lossy()).filter(|n| !n.is_empty()).unwrap_or_else(|| "_".into()).into()
}

pub fn cancelled() -> io::Error {
    io::Error::other(tr("Pripojenie je zrušené"))
}

// --- Spojenia ---

/// Čo musí vedieť každý server. Cesty sú v bajtoch, tak ako ich pozná on.
pub trait Server: Send {
    fn list(&mut self, dir: &[u8]) -> io::Result<Vec<Entry>>;
    fn stat(&mut self, path: &[u8]) -> io::Result<Option<Entry>>;
    fn get(&mut self, path: &[u8], to: &mut dyn FnMut(&[u8]) -> io::Result<()>) -> io::Result<()>;
    /// Vždy nový súbor, `time` je čas zmeny ako FILETIME.
    fn put(&mut self, path: &[u8], time: u64, from: &mut dyn FnMut(&mut [u8]) -> io::Result<usize>) -> io::Result<()>;
    fn mkdir(&mut self, path: &[u8]) -> io::Result<()>;
    fn remove(&mut self, path: &[u8]) -> io::Result<()>;
    fn rmdir(&mut self, path: &[u8]) -> io::Result<()>;
    /// Bez `over` nič neprepíše.
    fn rename(&mut self, from: &[u8], to: &[u8], over: bool) -> io::Result<()>;
    fn alive(&mut self) -> bool;
    /// Posledná výmena skončila celá, spojenie sa dá použiť znova.
    fn sound(&self) -> bool;
}

type Idle = (Site, Instant, Box<dyn Server>);
static POOL: Mutex<Vec<Idle>> = Mutex::new(Vec::new());

fn take(site: &Site) -> io::Result<Box<dyn Server>> {
    loop {
        let old = {
            let mut p = POOL.lock().unwrap();
            p.iter().position(|x| x.0 == *site).map(|i| p.swap_remove(i))
        };
        let Some((_, at, mut s)) = old else { break };
        // Čerstvo použité sa neskúša, stálo by to cestu na server a späť pri každom súbore.
        if at.elapsed() < Duration::from_secs(10) || s.alive() {
            return Ok(s);
        }
    }
    // Naraz sa pripája iba jedno, na heslo sa tak človeka nepýtajú dve vlákna.
    // shortcut: nedostupný server zdrží pripojenie k inému najviac o jeho časový limit, potom zámok pre každý server zvlášť.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    match site.kind {
        Kind::Sftp => Ok(Box::new(crate::sftp::Sftp::connect(site)?)),
        _ => Ok(Box::new(crate::ftp::Ftp::connect(site)?)),
    }
}

/// Spraví niečo na serveri, na ktorom cesta leží.
pub fn with<T>(p: &Path, f: impl FnOnce(&mut dyn Server, &[u8]) -> io::Result<T>) -> io::Result<T> {
    let (site, path) = split(p).ok_or(ErrorKind::InvalidFilename)?;
    let mut s = take(&site)?;
    let r = f(&mut *s, &path);
    if s.sound() {
        POOL.lock().unwrap().push((site, Instant::now(), s));
    }
    r
}

/// Zavrie nepoužívané spojenia. Heslá ostanú, kým je otvorené okno.
pub fn forget() {
    let old = std::mem::take(&mut *POOL.lock().unwrap());
    if !old.is_empty() {
        std::thread::spawn(move || drop(old));
    }
}

pub fn list(dir: &Path) -> io::Result<Vec<Entry>> {
    with(dir, |s, p| s.list(p))
}

pub fn stat(p: &Path) -> io::Result<Option<Entry>> {
    with(p, |s, p| s.stat(p))
}

/// Oboje musí byť na tom istom serveri.
pub fn rename(from: &Path, to: &Path, over: bool) -> io::Result<()> {
    let to = split(to).ok_or(ErrorKind::InvalidFilename)?.1;
    with(from, |s, from| s.rename(from, &to, over))
}

pub fn same_site(a: &Path, b: &Path) -> bool {
    split(a).zip(split(b)).is_some_and(|(a, b)| a.0 == b.0)
}

// --- Spoločné pre oba protokoly ---

pub fn broken() -> io::Error {
    io::Error::new(ErrorKind::ConnectionAborted, tr("Spojenie so serverom sa prerušilo"))
}

/// Server nerozumie, alebo posiela nezmysly.
pub fn garbled() -> io::Error {
    io::Error::new(ErrorKind::InvalidData, tr("Server odpovedal nezrozumiteľne"))
}

pub fn refused(kind: ErrorKind, text: &str) -> io::Error {
    let text = match kind {
        ErrorKind::NotFound => tr("Na serveri to už nie je").into(),
        ErrorKind::PermissionDenied => tr("Server na to nedal právo").into(),
        ErrorKind::AlreadyExists => tr("Taký názov tu už je").into(),
        _ => tf("Server to odmietol: {}", &[&text.trim()]),
    };
    io::Error::new(kind, text)
}

const EPOCH: u64 = 11_644_473_600;

/// Sekundy od roku 1970 na FILETIME.
pub fn filetime(unix: i64) -> u64 {
    if unix <= 0 { 0 } else { (unix as u64 + EPOCH) * 10_000_000 }
}

pub fn unix(filetime: u64) -> u32 {
    (filetime / 10_000_000).saturating_sub(EPOCH).min(u32::MAX as u64) as u32
}

/// Riadok zoznamu. Názov s bodkou na začiatku je na serveroch skrytý.
pub fn entry(raw: &[u8], dir: bool, link: bool, size: u64, time: u64) -> Option<Entry> {
    use windows::Win32::Storage::FileSystem::*;
    let on = |yes, a: FILE_FLAGS_AND_ATTRIBUTES| if yes { a.0 } else { 0 };
    let attr = on(dir, FILE_ATTRIBUTE_DIRECTORY)
        | on(link, FILE_ATTRIBUTE_REPARSE_POINT)
        | on(raw.starts_with(b"."), FILE_ATTRIBUTE_HIDDEN);
    let size = if dir || link { 0 } else { size };
    Some(Entry { name: name(raw)?.into(), size, time, attr, tag: 0, other: (0, 0) })
}

pub fn is_link(e: &Entry) -> bool {
    e.attr & windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
}

// --- Jeden súbor na pozretie ---

/// Značka pôvodu pre stiahnuté súbory, Windows pred nimi potom varuje.
pub const INTERNET: &[u8] = b"[ZoneTransfer]\r\nZoneId=3\r\n";

/// Stiahne súbor do dočasného priečinka iba na čítanie. `live` = ešte ho niekto chce.
pub fn to_temp(p: &Path, live: impl Fn() -> bool) -> Result<PathBuf, String> {
    let e = stat(p).map_err(|e| why(&e))?;
    let e = e.ok_or_else(|| why(&refused(ErrorKind::NotFound, "")))?;
    if e.size > archive::MOST {
        return Err(tr("Súbor na serveri je na otvorenie priveľký. Skopíruj ho do PC cez F5.").into());
    }
    let mut h = DefaultHasher::new();
    (p, e.size, e.time).hash(&mut h);
    let dir = archive::shelf().join(format!("{:x}", h.finish()));
    let to = dir.join(local_name(p.file_name().unwrap_or_default()));
    // Bez času by sa zmenený súbor s rovnakou veľkosťou ukázal starý.
    if e.time > 0 && to.is_file() {
        return Ok(to);
    }
    static N: AtomicU32 = AtomicU32::new(0);
    let tmp = long(&dir.join(format!("{TEMP}s{}.tmp", N.fetch_add(1, Relaxed))));
    let save = || {
        fs::create_dir_all(long(&dir))?;
        let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        let mut all = 0;
        with(p, |s, path| {
            s.get(path, &mut |b| {
                all += b.len() as u64;
                if all > archive::MOST || !live() {
                    return Err(ErrorKind::Interrupted.into());
                }
                f.write_all(b)
            })
        })?;
        if all < e.size {
            return Err(io::Error::other(tr("Súbor neprišiel celý")));
        }
        drop(f);
        archive::mark(&tmp, Some(INTERNET));
        let mut only = fs::metadata(&tmp)?.permissions();
        only.set_readonly(true);
        let _ = fs::set_permissions(&tmp, only);
        if to.is_file() { fs::remove_file(&tmp).or(Ok(())) } else { fs::rename(&tmp, long(&to)) }
    };
    match save() {
        Ok(()) => Ok(to),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(if live() { why(&e) } else { String::new() })
        }
    }
}

// --- Pomocný program na heslo ---

/// Názov rúry, cez ktorú sa `ssh` pýta. Kto ho má v prostredí, je ten pomocný program.
pub const ASKPASS: &str = "OSTRO_HESLO";

/// Spúšťa ho `ssh` s otázkou v prvom parametri a číta, čo vypíše. Odpoveď dá správca súborov.
pub fn helper(pipe: &std::ffi::OsStr) {
    let question = std::env::args().nth(1).unwrap_or_default();
    let until = Instant::now() + Duration::from_secs(5);
    let mut f = loop {
        match OpenOptions::new().read(true).write(true).open(pipe) {
            Ok(f) => break f,
            // Rúra sa medzi dvoma otázkami vytvára nanovo.
            Err(_) if Instant::now() < until => std::thread::sleep(Duration::from_millis(10)),
            Err(_) => std::process::exit(1),
        }
    };
    let mut all = (question.len() as u32).to_le_bytes().to_vec();
    all.extend(question.as_bytes());
    let mut answer = Vec::new();
    // Koniec rúry hlási Windows ako chybu, odpoveď je aj tak celá.
    if f.write_all(&all).is_err() || f.read_to_end(&mut answer).is_err() && answer.is_empty() || answer.is_empty() {
        std::process::exit(1);
    }
    let _ = io::stdout().write_all(&answer);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_there_and_back() {
        let t = |s: &str| typed(s).map(|p| (shown(&p), split(&p).unwrap()));
        let path = |s: &str| String::from_utf8(t(s).unwrap().1.1).unwrap();
        // Bez cesty je to domovský priečinok, s lomkou koreň.
        assert_eq!((path("sftp://ja@server"), path("sftp://ja@server/")), (".".into(), "/".into()));
        assert_eq!((path("SFTP://ja@server/~/web/a b"), path("ftp://x/a/../b//c")), ("web/a b".into(), "/b/c".into()));
        let (text, (site, _)) = t("ftp://ja@firma.sk@Server.SK:2121/x").unwrap();
        assert_eq!(text, "ftp://ja@firma.sk@server.sk:2121/x");
        assert_eq!((site.user.as_str(), site.host.as_str(), site.port), ("ja@firma.sk", "server.sk", 2121));
        assert_eq!(t("ftps://[::1]:99/x").unwrap().1.0.address(), "::1");
        for s in ["sftp://ja@server/", "sftp://ja@server/~", "ftp://x/a:b\\c", "ftp://h/č ž"] {
            assert_eq!(shown(&typed(&shown(&typed(s).unwrap())).unwrap()), s);
        }
        // Čo by mohlo byť parametrom alebo príkazom, adresou nie je.
        for s in [
            "sftp://-oProxyCommand=x/",
            "sftp://a b/",
            "sftp://$(x)@h/",
            "sftp://-l@h/",
            "sftp:///x",
            "C:\\x",
            "http://x/",
        ] {
            assert!(typed(s).is_none(), "{s}");
        }
        let p = typed("sftp://ja@server/a/b").unwrap();
        assert!(p.has_root() && is(&p) && !is(Path::new("\\\\server\\share\\x")) && !is(Path::new("C:\\")));
        assert_eq!(p.parent().unwrap().parent().unwrap(), typed("sftp://ja@server/").unwrap());
        assert_eq!(typed("sftp://ja@server/").unwrap().parent(), None);
    }

    #[test]
    fn password_never_stays_in_the_path() {
        let p = typed("sftp://jano:taj:ne@heslo.test/x").unwrap();
        assert_eq!(shown(&p), "sftp://jano@heslo.test/x");
        let site = split(&p).unwrap().0;
        assert_eq!(Keys::default().get(&site, "jano@heslo.test's password: ").as_deref(), Some("taj:ne"));
        typed("sftp://jano:druhe@heslo.test/x").unwrap();
        assert_eq!(Keys::default().get(&site, "Password").as_deref(), Some("druhe"));
        // Jednorazový kód ním nie je a zlé heslo sa druhý raz neposiela, tu sa už nemá kto opýtať.
        assert_eq!(Keys::default().get(&site, "Verification code: "), None);
        let mut k = Keys::default();
        k.get(&site, "Password");
        assert_eq!((k.get(&site, "Password"), Keys::default().get(&site, "Password")), (None, None));
    }

    #[test]
    fn password_goes_only_to_its_server() {
        let site = split(&typed("sftp://jano:tajne@ciel.test/x").unwrap()).unwrap().0;
        let get = |what: &str| Keys::default().get(&site, what);
        // Server po ceste, iné meno, kľúč a otázka, do ktorej si server napísal cudzie meno.
        for what in [
            "jano@skok.test's password: ",
            "root@ciel.test's password: ",
            "(jano@skok.test) jano@ciel.test's password: ",
            "Enter passphrase for key 'C:\\k': ",
            "password",
        ] {
            assert_eq!(get(what), None, "{what}");
        }
        assert_eq!(get("jano@CIEL.test's password: ").as_deref(), Some("tajne"));
        assert_eq!(get("(jano@ciel.test) Password: ").as_deref(), Some("tajne"));
        drop_keys(&site);
        assert_eq!(get("Password"), None);
    }

    #[test]
    fn downloaded_names_work_in_windows() {
        let n = |s: &str| local_name(s.as_ref()).into_string().unwrap();
        assert_eq!([n("CON"), n("nul.txt"), n("a.txt. "), n(" ")], ["_CON", "_nul.txt", "a.txt", "_"]);
        assert_eq!([n("č ž.txt"), n("a\u{f03a}b"), n(".htaccess")], ["č ž.txt", "a\u{f03a}b", ".htaccess"]);
    }

    /// Každý názov zo servera je vo Windows jeden názov a vráti sa na server bajt po bajte.
    #[test]
    fn names_survive_the_trip() {
        let all: [&[u8]; 8] = [
            b"obyc.txt",
            "čaj ž.txt".as_bytes(),
            b"a:b\\c*?\"<>|",
            b"riadok\nnovy\x7f",
            b"\xe8aj.txt",
            "\u{f041}\u{f02f}".as_bytes(),
            b"~",
            b"bodka.",
        ];
        for n in all {
            let w = name(n).unwrap();
            assert!(!w.contains(['\\', ':', '\n', '/']) && Path::new(&w).components().count() == 1, "{w:?}");
            assert_eq!(raw(&w), n);
        }
        // Priečinok `~` v koreni nie je domovský, jeho zmazanie by inak zmazalo všetko.
        let odd = typed("sftp://ja@server/").unwrap().join(name(b"~").unwrap());
        assert_eq!(split(&odd).unwrap().1, b"/~");
        for n in [&b""[..], b".", b"..", b"a/b", b"a\0b"] {
            assert_eq!(name(n), None);
        }
        // Miestny súbor s takýmito znakmi nesmie na serveri vyjsť z priečinka.
        assert!(
            !raw("\u{f02e}\u{f02e}").contains(&b'.') && !raw("\u{f02f}\u{f000}").iter().any(|b| matches!(b, b'/' | 0))
        );
        assert_eq!((unix(filetime(1_700_000_000)), filetime(0), unix(0)), (1_700_000_000, 0, 0));
    }
}
