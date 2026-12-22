//! Pomocný proces `ostro.exe --mobil`: malý webový server pre mobil v domácej sieti.
//! Beží iba kým sa posielajú súbory alebo je zapnutý PC Deck. Adresa obsahuje náhodný kľúč, bez neho neodpovie nič.
//! S ostrovom hovorí po riadkoch cez vstup a výstup, položky delí tabulátor.
use crate::clips::name;
use crate::lan::{self, Net};
use crate::lang::{self, tr};
use crate::{net, volume};
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

/// Stály, aby pravidlo brány aj adresa PC Decku platili aj nabudúce.
pub const PORT: u16 = 47800;
/// Po takomto čase bez sťahovania sa posielanie samo ukončí.
const IDLE: Duration = Duration::from_secs(600);
const MAX_GUESTS: usize = 16;

#[derive(Default)]
struct Shared {
    /// Kľúč posielania, prázdny = nič sa neposiela.
    share: String,
    files: Vec<PathBuf>,
    /// Kľúč PC Decku, prázdny = vypnutý.
    deck: String,
    /// Čo má PC Deck ukázať, posiela to ostrov.
    state: String,
    used: Option<Instant>,
    /// Koľko ľudí s platným kľúčom práve sťahuje.
    busy: usize,
}

impl Shared {
    /// Spojenia bez platného kľúča koniec posielania neoddialia.
    fn expired(&self) -> bool {
        !self.share.is_empty() && self.busy == 0 && self.used.is_some_and(|t| t.elapsed() > IDLE)
    }
}

struct Server {
    shared: Mutex<Shared>,
    guests: AtomicUsize,
}

/// Telo pomocného procesu. Skončí, keď Ostro zavrie rúru, aj keby spadlo.
pub fn serve() {
    unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
    let s = Arc::new(Server { shared: Default::default(), guests: AtomicUsize::new(0) });
    let (tx, rx) = channel();
    std::thread::spawn({
        let s = s.clone();
        move || watch(&s, &rx)
    });
    for l in io::stdin().lines().map_while(io::Result::ok) {
        let mut it = l.split('\t');
        let mut d = s.shared.lock().unwrap();
        match it.next() {
            Some("subory") => {
                d.share = it.next().unwrap_or_default().into();
                d.files = it.map(PathBuf::from).collect();
                d.used = Some(Instant::now());
            }
            Some("deck") => d.deck = it.next().unwrap_or_default().into(),
            Some("stav") => d.state = l.strip_prefix("stav\t").unwrap_or_default().into(),
            _ => {}
        }
        if !l.starts_with("stav") {
            let _ = tx.send(());
        }
    }
}

fn tell(line: &str) {
    let mut o = io::stdout().lock();
    // Bez ostrova nemá pre koho bežať.
    if writeln!(o, "{line}").and_then(|_| o.flush()).is_err() {
        std::process::exit(0);
    }
}

/// Stráži sieť a koniec posielania. Kým sa nedá pripojiť, chvíľu sa pýta častejšie, aby sa QR kód ukázal sám.
fn watch(s: &Arc<Server>, poke: &Receiver<()>) {
    let mut told = Net::Wait;
    let mut asked = Instant::now();
    loop {
        let ready = matches!(told, Net::Ready(_));
        let mut now = lan::check(!ready);
        if ready && now != told {
            // Iná sieť: ostrov spustí nový proces, ktorý začne odznova.
            std::process::exit(0);
        }
        if let (false, Net::Ready(ip)) = (ready, now)
            && listen(s, ip).is_err()
        {
            now = Net::Taken;
        }
        if now != told {
            told = now;
            tell(&format!("siet\t{}", now.to_text()));
        }
        {
            let mut d = s.shared.lock().unwrap();
            if d.expired() {
                (d.share, d.files) = Default::default();
                drop(d);
                tell("koniec");
            }
        }
        let soon = !matches!(told, Net::Ready(_)) && asked.elapsed() < Duration::from_secs(120);
        if poke.recv_timeout(Duration::from_secs(if soon { 3 } else { 30 })).is_ok() {
            asked = Instant::now();
        }
    }
}

fn listen(s: &Arc<Server>, ip: Ipv4Addr) -> io::Result<()> {
    let l = TcpListener::bind((ip, PORT))?;
    let s = s.clone();
    std::thread::spawn(move || {
        for c in l.incoming().flatten() {
            if s.guests.fetch_add(1, Relaxed) >= MAX_GUESTS {
                s.guests.fetch_sub(1, Relaxed);
                continue;
            }
            let guest = s.clone();
            let run = move || {
                // Prerušené spojenie nie je chyba, mobil sa jednoducho odpojil.
                let _ = answer(c, &guest.shared);
                guest.guests.fetch_sub(1, Relaxed);
            };
            if std::thread::Builder::new().stack_size(256 << 10).spawn(run).is_err() {
                s.guests.fetch_sub(1, Relaxed);
            }
        }
    });
    Ok(())
}

#[derive(PartialEq, Debug)]
enum Reply {
    Files(Vec<PathBuf>),
    File(PathBuf),
    Deck,
    State(String),
    Volume(f32),
    Order(String),
    Missing,
}

fn route(d: &Shared, method: &str, path: &str) -> Reply {
    let mut it = path.trim_start_matches('/').splitn(3, '/');
    let (key, what, more) = (it.next().unwrap_or(""), it.next().unwrap_or(""), it.next());
    if key.is_empty() {
        return Reply::Missing;
    }
    let read = matches!(method, "GET" | "HEAD");
    if key == d.share && read {
        return match what {
            "" => Reply::Files(d.files.clone()),
            n => n.parse().ok().and_then(|n: usize| d.files.get(n)).map_or(Reply::Missing, |f| Reply::File(f.clone())),
        };
    }
    if key != d.deck {
        return Reply::Missing;
    }
    let number = more.and_then(|n| n.parse::<u16>().ok());
    match (method, what, number) {
        (_, "", _) if read => Reply::Deck,
        (_, "stav", _) if read => Reply::State(d.state.clone()),
        ("POST", "hlasitost", Some(n)) => Reply::Volume(n.min(100) as f32 / 100.0),
        ("POST", "appka", Some(n)) => Reply::Order(format!("appka\t{n}")),
        ("POST", "prehrat" | "dalsia" | "predosla" | "mikrofon", _) => Reply::Order(what.into()),
        _ => Reply::Missing,
    }
}

fn answer(mut c: TcpStream, shared: &Mutex<Shared>) -> io::Result<()> {
    c.set_read_timeout(Some(Duration::from_secs(5)))?;
    c.set_write_timeout(Some(Duration::from_secs(60)))?;
    let (mut head, mut buf, start) = (Vec::new(), [0; 1024], Instant::now());
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = c.read(&mut buf)?;
        if n == 0 || head.len() > 8 << 10 || start.elapsed() > Duration::from_secs(10) {
            return Ok(());
        }
        head.extend_from_slice(&buf[..n]);
    }
    let head = String::from_utf8_lossy(&head);
    let mut it = head.split_ascii_whitespace();
    let (method, path) = (it.next().unwrap_or(""), it.next().unwrap_or(""));
    let full = method != "HEAD";
    let (reply, sharing) = {
        let mut d = shared.lock().unwrap();
        let r = route(&d, method, path);
        let sharing = matches!(r, Reply::Files(_) | Reply::File(_));
        d.busy += sharing as usize;
        (r, sharing)
    };
    let sent = send(&mut c, full, path, reply);
    if sharing {
        let mut d = shared.lock().unwrap();
        d.busy -= 1;
        d.used = Some(Instant::now());
    }
    sent?;
    c.shutdown(Shutdown::Write)
}

fn send(c: &mut TcpStream, full: bool, path: &str, reply: Reply) -> io::Result<()> {
    // Jazyk sa mohol zmeniť, odkedy proces beží. Stav si mobil pýta stále, v ňom texty nie sú.
    if !matches!(reply, Reply::State(_)) {
        lang::load();
    }
    match reply {
        Reply::Files(f) => page(c, full, "text/html", &files_page(path, &f)),
        Reply::File(p) => file(c, full, &p),
        Reply::Deck => page(c, full, "text/html", &lang::page(include_str!("../assets/deck.html"))),
        Reply::State(s) => {
            // Hlasitosť mohla zmeniť aj klávesnica, preto sa číta až teraz.
            let v = (volume::get().unwrap_or(0.0) * 100.0).round();
            page(c, full, "text/plain", &format!("{v}\t{s}"))
        }
        Reply::Volume(v) => {
            volume::set(v);
            page(c, full, "text/plain", "")
        }
        Reply::Order(o) => {
            tell(&o);
            page(c, full, "text/plain", "")
        }
        Reply::Missing => {
            let text = tr("Táto adresa už neplatí. Naskenuj v Ostre nový kód.");
            start_reply(c, "404 Not Found", "text/plain", text.len() as u64, "")?;
            c.write_all(text.as_bytes())
        }
    }
}

fn start_reply(c: &mut TcpStream, status: &str, kind: &str, len: u64, more: &str) -> io::Result<()> {
    let csp = "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'self'";
    write!(
        c,
        "HTTP/1.1 {status}\r\nContent-Type: {kind}; charset=utf-8\r\nContent-Length: {len}\r\nConnection: close\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\n\
         X-Frame-Options: DENY\r\nContent-Security-Policy: {csp}\r\n{more}\r\n"
    )
}

fn page(c: &mut TcpStream, full: bool, kind: &str, body: &str) -> io::Result<()> {
    start_reply(c, "200 OK", kind, body.len() as u64, "")?;
    if full { c.write_all(body.as_bytes()) } else { Ok(()) }
}

// shortcut: bez pokračovania od miesta prerušenia (Range), doplniť, ak budú padať veľké súbory.
fn file(c: &mut TcpStream, full: bool, p: &PathBuf) -> io::Result<()> {
    let open = || File::open(p).and_then(|f| f.metadata().map(|m| (f, m)));
    let Some((f, m)) = open().ok().filter(|x| x.1.is_file()) else {
        let text = tr("Súbor sa už nenašiel.");
        start_reply(c, "404 Not Found", "text/plain", text.len() as u64, "")?;
        return c.write_all(text.as_bytes());
    };
    // Vždy na stiahnutie: stránka z police by inak bežala na adrese Ostra.
    let more = format!("Content-Disposition: attachment; filename*=UTF-8''{}\r\n", net::encode(&name(p)));
    start_reply(c, "200 OK", "application/octet-stream", m.len(), &more)?;
    if full {
        let mut from = io::BufReader::with_capacity(64 << 10, f.take(m.len()));
        io::copy(&mut from, c)?;
    }
    Ok(())
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

fn size(n: u64) -> String {
    let n = n as f64;
    match n {
        ..1e3 => format!("{n} B"),
        ..1e6 => format!("{:.0} kB", n / 1e3),
        ..1e9 => lang::decimal(format!("{:.1} MB", n / 1e6)),
        _ => lang::decimal(format!("{:.1} GB", n / 1e9)),
    }
}

fn files_page(path: &str, files: &[PathBuf]) -> String {
    let base = escape(path.trim_end_matches('/'));
    let row = |(i, p): (usize, &PathBuf)| {
        let n = escape(&name(p));
        match std::fs::metadata(p) {
            Ok(m) if m.is_file() => {
                format!("<li><a href=\"{base}/{i}\" download><b>{n}</b><span>{}</span></a>", size(m.len()))
            }
            Ok(_) => format!("<li><p><b>{n}</b><span>{}</span></p>", tr("Priečinok sa poslať nedá")),
            Err(_) => format!("<li><p><b>{n}</b><span>{}</span></p>", tr("Súbor sa nenašiel")),
        }
    };
    let list: String = files.iter().enumerate().map(row).collect();
    lang::page(include_str!("../assets/subory.html")).replace("{{zoznam}}", &list)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shared() -> Shared {
        Shared { share: "aa".into(), files: vec!["C:\\a.txt".into()], deck: "bb".into(), ..Default::default() }
    }

    #[test]
    fn only_the_right_key_opens() {
        let d = shared();
        assert_eq!(route(&d, "GET", "/aa"), Reply::Files(d.files.clone()));
        assert_eq!(route(&d, "GET", "/aa/0"), Reply::File("C:\\a.txt".into()));
        assert_eq!(route(&d, "GET", "/bb/"), Reply::Deck);
        for p in ["/", "", "/cc", "/cc/0", "/aa/1", "/aa/-1", "/aa/../0", "/aa/C:/a.txt", "/aa/stav", "/bb/0"] {
            assert_eq!(route(&d, "GET", p), Reply::Missing, "{p}");
        }
        // Vypnuté časti majú prázdny kľúč, prázdna cesta ich nesmie otvoriť.
        for p in ["/", "//", "//0", "//stav"] {
            assert_eq!(route(&Shared::default(), "GET", p), Reply::Missing, "{p}");
        }
    }

    #[test]
    fn only_a_download_delays_the_end() {
        let mut d = Shared { used: Instant::now().checked_sub(IDLE * 2), ..shared() };
        assert!(d.used.is_some() && d.expired());
        d.busy = 1;
        assert!(!d.expired());
        d = Shared { used: Some(Instant::now()), ..shared() };
        assert!(!d.expired());
    }

    #[test]
    fn orders_need_post_and_deck_key() {
        let d = shared();
        assert_eq!(route(&d, "POST", "/bb/appka/3"), Reply::Order("appka\t3".into()));
        assert_eq!(route(&d, "POST", "/bb/hlasitost/250"), Reply::Volume(1.0));
        for (m, p) in [
            ("GET", "/bb/prehrat"),
            ("POST", "/aa/prehrat"),
            ("POST", "/bb/appka/x"),
            ("POST", "/bb/zmaz"),
            ("POST", "/bb/appka/1\tx"),
        ] {
            assert_eq!(route(&d, m, p), Reply::Missing, "{m} {p}");
        }
    }

    #[test]
    fn file_arrives_whole_under_its_name() {
        let f = std::env::temp_dir().join(format!("ostro-žaba &1 {}.bin", std::process::id()));
        let data: Vec<u8> = (0..300_000u32).map(|i| i as u8).collect();
        std::fs::write(&f, &data).unwrap();
        let d = Mutex::new(Shared { share: "aa".into(), files: vec![f.clone()], ..Default::default() });
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let ask = |path: &str| {
            let mut c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
            write!(c, "GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
            std::thread::scope(|s| {
                s.spawn(|| answer(l.accept().unwrap().0, &d).unwrap());
                let mut out = Vec::new();
                c.read_to_end(&mut out).unwrap();
                let at = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
                (String::from_utf8(out[..at].into()).unwrap(), out[at + 4..].to_vec())
            })
        };
        let (head, body) = ask("/aa/0");
        assert!(head.starts_with("HTTP/1.1 200") && head.contains("filename*=UTF-8''ostro%2D%C5%BEaba"), "{head}");
        assert!(body == data);
        let (_, body) = ask("/aa");
        let body = String::from_utf8(body).unwrap();
        assert!(body.contains("žaba &amp;1") && body.contains("href=\"/aa/0\"") && body.contains("300 kB"));
        std::fs::remove_file(f).unwrap();
        assert!(ask("/aa/0").0.starts_with("HTTP/1.1 404"));
        d.lock().unwrap().used = None;
        assert!(ask("/zle").0.starts_with("HTTP/1.1 404"));
        assert!(d.lock().unwrap().used.is_none() && d.lock().unwrap().busy == 0);
    }
}
