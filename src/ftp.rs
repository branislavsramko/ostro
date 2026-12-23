//! FTP a FTPS: príkazy, prihlásenie, zoznamy súborov a prenosy. Šifrovanie je v `tls.rs`.
use crate::browse::Entry;
use crate::lang::tr;
use crate::remote::{Keys, Kind, Server, Site, agrees, broken, cancelled, entry, garbled, is_link, name, refused};
use crate::sums::hex;
use crate::tls::{Cred, Tls};
use crate::{remote, settings};
use regex::bytes::Regex;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::SystemInformation::GetSystemTime;
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToFileTime};

const CONNECT: Duration = Duration::from_secs(15);
const WAIT: Duration = Duration::from_secs(30);

enum Wire {
    Plain(TcpStream),
    Tls(Box<Tls>),
}

impl Read for Wire {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Plain(s) => s.read(b),
            Self::Tls(s) => s.read(b),
        }
    }
}

impl Write for Wire {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        match self {
            Self::Plain(s) => s.write(b),
            Self::Tls(s) => s.write(b),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn dial(to: &[SocketAddr]) -> io::Result<TcpStream> {
    let mut r = Err(broken());
    for a in to {
        r = TcpStream::connect_timeout(a, CONNECT);
        if let Ok(s) = &r {
            s.set_read_timeout(Some(WAIT))?;
            s.set_write_timeout(Some(WAIT))?;
            s.set_nodelay(true)?;
            break;
        }
    }
    r
}

/// Odpoveď servera: číslo a riadky.
struct Reply(u16, Vec<Vec<u8>>);

impl Reply {
    fn text(&self) -> String {
        let last = self.1.last().map(|l| String::from_utf8_lossy(l).into_owned()).unwrap_or_default();
        last.get(4..).unwrap_or_default().into()
    }

    fn error(&self) -> io::Error {
        // 550 je „nie je“ aj „nesmieš“, presnejšie to povie iba text od servera.
        refused(ErrorKind::Other, &format!("{} {}", self.0, self.text()))
    }

    fn good(self) -> io::Result<Self> {
        if (200..300).contains(&self.0) { Ok(self) } else { Err(self.error()) }
    }
}

#[derive(Default, Clone, Copy)]
struct Knows {
    /// Zoznam v tvare pre počítač, s presným časom a veľkosťou.
    mlst: bool,
    /// Nastaviť čas súboru.
    mfmt: bool,
    /// Nový spôsob otvárania dátového spojenia, bez neho starý.
    epsv: bool,
}

pub struct Ftp {
    c: Wire,
    /// Prijaté a ešte neprečítané.
    raw: Vec<u8>,
    peer: IpAddr,
    site: Site,
    cred: Option<Arc<Cred>>,
    print: Vec<u8>,
    knows: Knows,
    home: Vec<u8>,
    sound: bool,
}

/// Servery, pri ktorých človek povolil nešifrované spojenie. Platí do zavretia okna.
static OPEN: Mutex<Vec<Site>> = Mutex::new(Vec::new());
/// Servery, ktoré už šifrovali: `server:port` a odtlačok certifikátu, ktorému uveril človek, alebo `VERIFIED`.
const TRUSTED: &str = "servery.txt";
/// Certifikátu veril Windows.
const VERIFIED: &str = "windows";

/// Certifikát, ktorému Windows neverí, musí povoliť človek. Pýta sa raz, a potom iba keď sa zmení.
fn trust(site: &Site, print: &str, why: String) -> io::Result<()> {
    let old = known(site);
    if old.as_deref() == Some(print) {
        return Ok(());
    }
    let mut text = vec![site.label(), why, format!("SHA-256: {print}")];
    if old.is_some() {
        text.push(tr("Naposledy mal server iný certifikát. Môže sa zaň niekto vydávať.").into());
    }
    if !agrees(tr("Certifikát servera sa nedá overiť"), text) {
        return Err(cancelled());
    }
    remember(site, print)
}

fn place(site: &Site) -> String {
    format!("{}:{}", site.host, site.port)
}

/// Čím sa server naposledy preukázal. Kto tu je, ten už raz šifroval.
fn known(site: &Site) -> Option<String> {
    let name = place(site);
    settings::read(TRUSTED).lines().filter_map(|l| l.split_once(' ')).find(|l| l.0 == name).map(|l| l.1.into())
}

fn remember(site: &Site, what: &str) -> io::Result<()> {
    let (name, all) = (place(site), settings::read(TRUSTED));
    let keep = all.lines().filter(|l| l.split_once(' ').is_none_or(|l| l.0 != name));
    let text: String = keep.chain([&*format!("{name} {what}")]).map(|l| format!("{l}\n")).collect();
    settings::write(TRUSTED, &text)
}

impl Drop for Ftp {
    fn drop(&mut self) {
        if self.sound {
            let _ = self.c.write_all(b"QUIT\r\n");
        }
    }
}

impl Ftp {
    pub fn connect(site: &Site) -> io::Result<Self> {
        let mut keys = Keys::default();
        // Po zlom hesle niektoré servery spojenie zavrú, skúša sa preto od začiatku.
        for _ in 0..3 {
            let mut me = Self::reach(site)?;
            if me.login(&mut keys)? {
                me.settle()?;
                return Ok(me);
            }
        }
        Err(io::Error::other(tr("Server prihlásenie odmietol")))
    }

    fn reach(site: &Site) -> io::Result<Self> {
        let port = match (site.port, site.kind) {
            (0, Kind::Ftps) => 990,
            (0, _) => 21,
            (p, _) => p,
        };
        let all: Vec<_> = (site.address(), port).to_socket_addrs()?.collect();
        let s = dial(&all)?;
        let peer = s.peer_addr()?.ip();
        let mut me = Self {
            c: Wire::Plain(s),
            raw: Vec::new(),
            peer,
            site: site.clone(),
            cred: None,
            print: Vec::new(),
            knows: Knows::default(),
            home: b"/".into(),
            sound: true,
        };
        if site.kind == Kind::Ftps {
            me.encrypt()?;
        }
        me.reply()?.good()?;
        if site.kind == Kind::Ftp {
            if me.call(b"AUTH TLS")?.0 == 234 {
                me.encrypt()?;
                OPEN.lock().unwrap().retain(|s| s != site);
            } else if !OPEN.lock().unwrap().contains(site) {
                let text = tr("Heslo aj súbory pôjdu po sieti tak, že si ich môže prečítať ktokoľvek po ceste.");
                let mut text = vec![site.label(), text.into()];
                // Kto stojí medzi PC a serverom, vie ponuku šifrovania vymazať.
                let before = known(site).is_some();
                if before {
                    text.push(tr("Naposledy tento server šifroval. Spojenie môže niekto odpočúvať.").into());
                }
                let title = if before { tr("Server prestal šifrovať") } else { tr("Server nevie šifrovať") };
                if !agrees(title, text) {
                    return Err(cancelled());
                }
                if before {
                    // Heslo zo šifrovaného spojenia sa nešifrovane samo nepošle.
                    remote::drop_keys(site);
                }
                OPEN.lock().unwrap().push(site.clone());
            }
        }
        Ok(me)
    }

    fn encrypt(&mut self) -> io::Result<()> {
        // Čo prišlo pred šifrovaním, mohol podstrčiť ktokoľvek po ceste.
        if !self.raw.is_empty() {
            return Err(garbled());
        }
        let Wire::Plain(s) = &self.c else { return Err(garbled()) };
        let cred = Cred::new()?;
        let t = Tls::new(s.try_clone()?, cred.clone(), self.site.address())?;
        if let Some(why) = t.trouble() {
            trust(&self.site, &hex(&t.print), why)?;
        } else if known(&self.site).is_none() {
            remember(&self.site, VERIFIED)?;
        }
        self.print = t.print.clone();
        (self.c, self.cred) = (Wire::Tls(Box::new(t)), Some(cred));
        Ok(())
    }

    /// `false` = meno alebo heslo nesedí.
    fn login(&mut self, keys: &mut Keys) -> io::Result<bool> {
        let none = self.site.user.is_empty();
        let user = if none { "anonymous".into() } else { self.site.user.clone() };
        let mut r = self.call(format!("USER {user}").as_bytes())?;
        if r.0 == 331 {
            let key = if none { Some("ostro@".into()) } else { keys.get(&self.site, "Password") };
            let key = key.ok_or_else(cancelled)?;
            r = self.call(format!("PASS {key}").as_bytes())?;
        }
        match r.0 {
            200..300 => Ok(true),
            // Anonymné prihlásenie iné heslo nemá.
            530 if !none => Ok(false),
            _ => Err(r.error()),
        }
    }

    fn settle(&mut self) -> io::Result<()> {
        let r = self.call(b"FEAT")?;
        let has = |w: &str| {
            let one = |l: &Vec<u8>| String::from_utf8_lossy(l).trim().to_uppercase().starts_with(w);
            r.0 == 211 && r.1.iter().any(one)
        };
        self.knows = Knows { mlst: has("MLST"), mfmt: has("MFMT"), epsv: true };
        if has("UTF8") {
            self.call(b"OPTS UTF8 ON")?;
        }
        if self.cred.is_some() {
            self.call(b"PBSZ 0")?;
            // Bez súhlasu servera by dáta išli nešifrované, to sa nesmie stať potichu.
            self.call(b"PROT P")?.good()?;
        }
        self.call(b"TYPE I")?.good()?;
        let r = self.call(b"PWD")?;
        if r.0 == 257
            && let Some(home) = r.1.last().and_then(|l| quoted(l))
            && home.starts_with(b"/")
        {
            self.home = home;
        }
        Ok(())
    }

    // --- Príkazy ---

    fn line(&mut self) -> io::Result<Vec<u8>> {
        loop {
            if let Some(i) = self.raw.iter().position(|b| *b == b'\n') {
                let mut l: Vec<u8> = self.raw.drain(..=i).collect();
                while matches!(l.last(), Some(b'\r' | b'\n')) {
                    l.pop();
                }
                return Ok(l);
            }
            if self.raw.len() > 64 << 10 {
                return Err(garbled());
            }
            let mut b = [0; 4096];
            match self.c.read(&mut b) {
                Ok(0) => return Err(broken()),
                Ok(n) => self.raw.extend(&b[..n]),
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    return Err(io::Error::new(ErrorKind::TimedOut, tr("Server neodpovedá")));
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn reply(&mut self) -> io::Result<Reply> {
        self.sound = false;
        let mut all = vec![self.line()?];
        let code = |l: &[u8]| std::str::from_utf8(l.get(..3)?).ok()?.parse::<u16>().ok();
        let n = code(&all[0]).filter(|n| (100..600).contains(n)).ok_or_else(garbled)?;
        if all[0].get(3) == Some(&b'-') {
            loop {
                let l = self.line()?;
                let end = code(&l) == Some(n) && l.get(3).is_none_or(|b| *b == b' ');
                all.push(l);
                if end {
                    break;
                }
                if all.len() > 10_000 {
                    return Err(garbled());
                }
            }
        }
        self.sound = true;
        Ok(Reply(n, all))
    }

    fn call(&mut self, line: &[u8]) -> io::Result<Reply> {
        // Koniec riadka v názve by bol ďalší príkaz.
        if line.iter().any(|b| matches!(b, b'\r' | b'\n' | 0)) {
            return Err(io::Error::new(ErrorKind::InvalidFilename, tr("Taký názov sa cez FTP poslať nedá")));
        }
        self.sound = false;
        self.c.write_all(&[line, b"\r\n"].concat())?;
        self.reply()
    }

    fn order(&mut self, verb: &str, path: &[u8]) -> io::Result<Reply> {
        let line = [verb.as_bytes(), b" ", &self.full(path)].concat();
        self.call(&line)
    }

    /// Cesta od koreňa servera.
    fn full(&self, path: &[u8]) -> Vec<u8> {
        match path {
            _ if path.starts_with(b"/") => path.into(),
            b"." => self.home.clone(),
            _ if self.home.ends_with(b"/") => [&self.home, path].concat(),
            _ => [&self.home[..], b"/", path].concat(),
        }
    }

    // --- Dáta ---

    fn dial_data(&mut self) -> io::Result<TcpStream> {
        if self.knows.epsv {
            let r = self.call(b"EPSV")?;
            let port = r.1.last().filter(|_| r.0 == 229).and_then(|l| extended(l));
            match port {
                Some(p) => return dial(&[(self.peer, p).into()]),
                None => self.knows.epsv = false,
            }
        }
        let r = self.call(b"PASV")?.good()?;
        // Adresa v odpovedi sa neberie: za bránou býva zlá a cudzí server by ňou mohol poslať Ostro inam.
        let port = r.1.last().and_then(|l| passive(l)).ok_or_else(garbled)?;
        dial(&[(self.peer, port).into()])
    }

    /// Otvorí dátové spojenie pre príkaz. Koniec prenosu potom potvrdí `ended`.
    fn data(&mut self, line: &[u8]) -> io::Result<Wire> {
        let s = self.dial_data()?;
        let r = self.call(line)?;
        if !(100..200).contains(&r.0) {
            return Err(r.error());
        }
        self.sound = false;
        let Some(cred) = &self.cred else { return Ok(Wire::Plain(s)) };
        let t = Tls::new(s, cred.clone(), self.site.address())?;
        // Dáta musí posielať ten istý server ako príkazy.
        if t.print != self.print {
            return Err(io::Error::other(tr("Naposledy mal server iný certifikát. Môže sa zaň niekto vydávať.")));
        }
        Ok(Wire::Tls(Box::new(t)))
    }

    fn ended(&mut self) -> io::Result<()> {
        self.reply()?.good().map(|_| ())
    }

    fn listing(&mut self, line: &[u8]) -> io::Result<Vec<u8>> {
        let mut d = self.data(line)?;
        let mut all = Vec::new();
        Read::by_ref(&mut d).take(256 << 20).read_to_end(&mut all)?;
        drop(d);
        self.ended()?;
        Ok(all)
    }

    fn is_dir(&mut self, path: &[u8]) -> io::Result<bool> {
        Ok(self.order("CWD", path)?.0 == 250)
    }

    fn exists(&mut self, path: &[u8]) -> io::Result<bool> {
        if self.knows.mlst {
            return Ok(self.stat(path)?.is_some());
        }
        Ok(self.order("SIZE", path)?.0 == 213 || self.is_dir(path)?)
    }
}

impl Server for Ftp {
    fn list(&mut self, dir: &[u8]) -> io::Result<Vec<Entry>> {
        let mut rows: Vec<Entry> = if self.knows.mlst {
            let line = [b"MLSD ", &self.full(dir)[..]].concat();
            let all = self.listing(&line)?;
            lines(&all).filter_map(facts).collect()
        } else {
            // S cestou v príkaze LIST majú servery problém pri medzerách.
            let r = self.order("CWD", dir)?;
            if r.0 != 250 {
                return Err(r.error());
            }
            let all = self.listing(b"LIST")?;
            let now = now();
            lines(&all).filter_map(|l| unix_line(l, now).or_else(|| dos_line(l))).collect()
        };
        let here = self.full(dir);
        for e in rows.iter_mut().filter(|e| is_link(e)) {
            let one = crate::remote::raw(&e.name.to_string_lossy());
            if self.is_dir(&[&here[..], b"/", &one].concat())? {
                e.attr |= windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY.0;
            }
        }
        Ok(rows)
    }

    fn stat(&mut self, path: &[u8]) -> io::Result<Option<Entry>> {
        let full = self.full(path);
        let last = full.rsplit(|b| *b == b'/').next().unwrap_or_default().to_vec();
        if last.is_empty() {
            return Ok(entry(b"x", true, false, 0, 0));
        }
        if self.knows.mlst {
            let r = self.order("MLST", path)?;
            if r.0 == 250 {
                // V odpovedi je celá cesta, názov sa vezme z otázky.
                let l = r.1.iter().find(|l| l.contains(&b'=')).ok_or_else(garbled)?;
                let l = l.trim_ascii_start();
                let facts = l.split(|b| *b == b' ').next().unwrap_or_default();
                return Ok(self::facts(&[facts, b" ", &last].concat()).or_else(|| entry(&last, true, false, 0, 0)));
            }
            return if r.0 == 550 { Ok(None) } else { Err(r.error()) };
        }
        let up = &full[..full.len() - last.len()];
        let up = if up.len() > 1 { &up[..up.len() - 1] } else { up };
        if !self.is_dir(up)? {
            return Ok(None);
        }
        let want = name(&last);
        Ok(self.list(up)?.into_iter().find(|e| e.name.to_str() == want.as_deref()))
    }

    fn get(&mut self, path: &[u8], to: &mut dyn FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
        let mut d = self.data(&[b"RETR ", &self.full(path)[..]].concat())?;
        let mut b = vec![0; 256 << 10];
        loop {
            let n = d.read(&mut b)?;
            if n == 0 {
                break;
            }
            to(&b[..n])?;
        }
        drop(d);
        self.ended()
    }

    fn put(&mut self, path: &[u8], time: u64, from: &mut dyn FnMut(&mut [u8]) -> io::Result<usize>) -> io::Result<()> {
        let mut d = self.data(&[b"STOR ", &self.full(path)[..]].concat())?;
        let mut b = vec![0; 256 << 10];
        loop {
            let n = from(&mut b)?;
            if n == 0 {
                break;
            }
            d.write_all(&b[..n])?;
        }
        if let Wire::Tls(t) = &mut d {
            t.finish()?;
        }
        drop(d);
        self.ended()?;
        if time > 0 && self.knows.mfmt {
            // Bez času je súbor aj tak celý.
            self.order(&format!("MFMT {}", stamp(time)), path)?;
        }
        Ok(())
    }

    fn mkdir(&mut self, path: &[u8]) -> io::Result<()> {
        let r = self.order("MKD", path)?;
        if (200..300).contains(&r.0) {
            return Ok(());
        }
        Err(if self.exists(path)? { refused(ErrorKind::AlreadyExists, "") } else { r.error() })
    }

    fn remove(&mut self, path: &[u8]) -> io::Result<()> {
        self.order("DELE", path)?.good().map(|_| ())
    }

    fn rmdir(&mut self, path: &[u8]) -> io::Result<()> {
        self.order("RMD", path)?.good().map(|_| ())
    }

    fn rename(&mut self, from: &[u8], to: &[u8], over: bool) -> io::Result<()> {
        // Server by v cieli prepísal, čo tam je, a nič nepovedal.
        if !over && self.exists(to)? {
            return Err(refused(ErrorKind::AlreadyExists, ""));
        }
        let mut go = || {
            let r = self.order("RNFR", from)?;
            if r.0 != 350 {
                return Err(r.error());
            }
            self.order("RNTO", to)
        };
        let r = go()?;
        if over && r.0 >= 500 {
            // Servery vo Windows cez existujúci súbor nepremenujú.
            self.remove(to)?;
            let r = self.order("RNFR", from)?;
            return if r.0 == 350 { self.order("RNTO", to)?.good().map(|_| ()) } else { Err(r.error()) };
        }
        r.good().map(|_| ())
    }

    fn alive(&mut self) -> bool {
        self.call(b"NOOP").is_ok_and(|r| r.0 < 400)
    }

    fn sound(&self) -> bool {
        self.sound
    }
}

// --- Čítanie odpovedí ---

/// Cesta v úvodzovkách, úvodzovka v nej je zdvojená.
fn quoted(l: &[u8]) -> Option<Vec<u8>> {
    let from = l.iter().position(|b| *b == b'"')? + 1;
    let (mut out, mut i) = (Vec::new(), from);
    while i < l.len() {
        match (l[i], l.get(i + 1)) {
            (b'"', Some(b'"')) => i += 1,
            (b'"', _) => return Some(out),
            _ => {}
        }
        out.push(l[i]);
        i += 1;
    }
    None
}

/// Port z `229 … (|||6446|)`.
fn extended(l: &[u8]) -> Option<u16> {
    static R: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\(\|\|\|(\d{1,5})\|\)").expect("vlastný výraz"));
    number(&R.captures(l)?[1])
}

/// Port z `227 … (h1,h2,h3,h4,p1,p2)`.
fn passive(l: &[u8]) -> Option<u16> {
    static R: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+,\d+,\d+,\d+,(\d+),(\d+)").expect("vlastný výraz"));
    let c = R.captures(l)?;
    let (a, b): (u8, u8) = (number(&c[1])?, number(&c[2])?);
    Some(a as u16 * 256 + b as u16).filter(|p| *p > 0)
}

fn number<T: std::str::FromStr>(b: &[u8]) -> Option<T> {
    std::str::from_utf8(b).ok()?.parse().ok()
}

fn lines(all: &[u8]) -> impl Iterator<Item = &[u8]> {
    all.split(|b| *b == b'\n').map(|l| l.strip_suffix(b"\r").unwrap_or(l)).filter(|l| !l.is_empty())
}

/// FILETIME z dátumu, neplatný dátum je nula.
fn time(y: u16, mo: u16, d: u16, h: u16, mi: u16, s: u16) -> u64 {
    let st = SYSTEMTIME { wYear: y, wMonth: mo, wDay: d, wHour: h, wMinute: mi, wSecond: s, ..Default::default() };
    let mut ft = FILETIME::default();
    match unsafe { SystemTimeToFileTime(&st, &mut ft) } {
        Ok(()) => (ft.dwHighDateTime as u64) << 32 | ft.dwLowDateTime as u64,
        Err(_) => 0,
    }
}

fn now() -> SYSTEMTIME {
    unsafe { GetSystemTime() }
}

/// `YYYYMMDDHHMMSS` v čase UTC.
fn stamp(t: u64) -> String {
    let ft = FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 };
    let mut s = SYSTEMTIME::default();
    let _ = unsafe { FileTimeToSystemTime(&ft, &mut s) };
    format!("{:04}{:02}{:02}{:02}{:02}{:02}", s.wYear, s.wMonth, s.wDay, s.wHour, s.wMinute, s.wSecond)
}

/// Riadok MLSD: `type=file;size=5;modify=20261223101500; názov`.
fn facts(l: &[u8]) -> Option<Entry> {
    let i = l.iter().position(|b| *b == b' ')?;
    let (mut dir, mut link, mut size, mut when) = (false, false, 0, 0);
    for f in String::from_utf8_lossy(&l[..i]).split(';') {
        let Some((k, v)) = f.split_once('=') else { continue };
        let v = v.to_lowercase();
        match &*k.to_lowercase() {
            // Tento priečinok a ten nad ním.
            "type" if v == "cdir" || v == "pdir" => return None,
            "type" => (dir, link) = (v == "dir", v.contains("link")),
            "size" => size = v.parse().unwrap_or(0),
            "modify" => {
                let n = |r: std::ops::Range<usize>| v.get(r).and_then(|x| x.parse().ok()).unwrap_or(0);
                when = time(n(0..4), n(4..6), n(6..8), n(8..10), n(10..12), n(12..14));
            }
            _ => {}
        }
    }
    entry(&l[i + 1..], dir, link, size, when)
}

/// Riadok ako z `ls -l`. Čas je v pásme servera, ktoré nepovie, berie sa ako UTC.
fn unix_line(l: &[u8], now: SYSTEMTIME) -> Option<Entry> {
    static R: LazyLock<Regex> = LazyLock::new(|| {
        let days = r"([A-Za-z]{3})\s+(\d{1,2})\s+(?:(\d{1,2}):(\d\d)|(\d{4}))";
        let all = format!(r"(?-u)^([-dlbcps])[-rwxsStTl]{{9}}\S?\s+(?:\S.*?\s+)??(\d+)\s+{days}\s(.+)$");
        Regex::new(&all).expect("vlastný výraz")
    });
    const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let c = R.captures(l)?;
    let month = String::from_utf8_lossy(&c[3]).to_lowercase();
    let month = MONTHS.iter().position(|m| *m == month)? as u16 + 1;
    let day = number(&c[4])?;
    let n = |i| c.get(i).and_then(|m| number::<u16>(m.as_bytes()));
    let when = match n(7) {
        Some(y) => time(y, month, day, 0, 0, 0),
        None => {
            // Bez roka je to posledných pol roka. Zajtrajšok ešte môže byť iné časové pásmo.
            let ahead = (month, day) > (now.wMonth, now.wDay + 1);
            time(now.wYear - u16::from(ahead), month, day, n(5)?, n(6)?, 0)
        }
    };
    let link = &c[1] == b"l";
    let mut name = &c[8];
    if link && let Some(i) = name.windows(4).position(|w| w == b" -> ") {
        name = &name[..i];
    }
    entry(name, &c[1] == b"d", link, number(&c[2])?, when)
}

/// Riadok servera vo Windows: `12-23-26  10:15AM  <DIR>  názov`.
fn dos_line(l: &[u8]) -> Option<Entry> {
    static R: LazyLock<Regex> = LazyLock::new(|| {
        let all = r"(?-u)^(\d\d)-(\d\d)-(\d{2,4})\s+(\d\d):(\d\d)\s*([AaPp][Mm])?\s+(<DIR>|\d+)\s+(.+)$";
        Regex::new(all).expect("vlastný výraz")
    });
    let c = R.captures(l)?;
    let n = |i: usize| number::<u16>(&c[i]);
    let year = n(3)?;
    let year = if year < 100 { year + if year < 70 { 2000 } else { 1900 } } else { year };
    let hour = match c.get(6).map(|m| m.as_bytes()[0] | 32) {
        Some(b'p') => n(4)? % 12 + 12,
        Some(_) => n(4)? % 12,
        None => n(4)?,
    };
    let dir = &c[7] == b"<DIR>";
    entry(&c[8], dir, false, number(&c[7]).unwrap_or(0), time(year, n(1)?, n(2)?, hour, n(5)?, 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browse::Entry;

    fn seen(e: Option<Entry>) -> Option<(String, bool, bool, u64, String)> {
        let e = e?;
        Some((e.name.to_string_lossy().into(), e.is_dir(), is_link(&e), e.size, stamp(e.time)))
    }

    fn row(name: &str, dir: bool, link: bool, size: u64, time: &str) -> Option<(String, bool, bool, u64, String)> {
        Some((name.into(), dir, link, size, time.into()))
    }

    #[test]
    fn lists_of_different_servers() {
        let now = SYSTEMTIME { wYear: 2026, wMonth: 3, wDay: 5, ..Default::default() };
        let unix = |s: &str| seen(unix_line(s.as_bytes(), now));
        assert_eq!(
            unix("-rw-r--r--   1 ja   users   1234 Mar  5 09:07 a  b.txt"),
            row("a  b.txt", false, false, 1234, "20260305090700")
        );
        // Bez roka v decembri je vlani, meno vlastníka môže mať medzery alebo chýbať.
        assert_eq!(unix("drwxr-xr-x 2 Domain Users 4096 Dec 24 23:59 x"), row("x", true, false, 0, "20251224235900"));
        assert_eq!(
            unix("-rw-r--r--+ 1 5 7 Jan 1 2019 5 6 2020 7"),
            row("5 6 2020 7", false, false, 7, "20190101000000")
        );
        assert_eq!(unix("lrwxrwxrwx 1 a b 7 Mar 1 2020 web -> /var/www"), row("web", false, true, 0, "20200301000000"));
        assert_eq!((unix("total 24"), unix("-rw-r--r-- 1 a b 7 Xxx 1 2020 x"), unix("")), (None, None, None));
        let dos = |s: &str| seen(dos_line(s.as_bytes()));
        assert_eq!(
            dos("12-23-26  12:05AM       <DIR>          Moje veci"),
            row("Moje veci", true, false, 0, "20261223000500")
        );
        assert_eq!(dos("01-02-2019  01:30PM    77 a.txt"), row("a.txt", false, false, 77, "20190102133000"));
        let mlsd = |s: &str| seen(facts(s.as_bytes()));
        assert_eq!(
            mlsd("Type=file;Size=5;Modify=20261223101500.123;UNIX.mode=0644;  medzera"),
            row(" medzera", false, false, 5, "20261223101500")
        );
        assert_eq!(mlsd("type=OS.unix=slink:/x;size=3; o"), row("o", false, true, 0, "16010101000000"));
        assert_eq!((mlsd("type=cdir; ."), mlsd("type=pdir; .."), mlsd("type=file; ../zle")), (None, None, None));
    }

    #[test]
    fn replies_are_read_carefully() {
        assert_eq!(quoted(b"257 \"/a \"\"b\"\"\" je"), Some(b"/a \"b\"".into()));
        assert_eq!((quoted(b"257 nic"), quoted(b"257 \"/bez konca")), (None, None));
        assert_eq!((extended(b"229 Ok (|||6446|)"), extended(b"229 Ok (|||99999|)")), (Some(6446), None));
        assert_eq!(
            (passive(b"227 Ok (10,0,0,1,4,1)"), passive(b"227 (1,2,3,4,999,1)"), passive(b"227")),
            (Some(1025), None, None)
        );
    }
}
