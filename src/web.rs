//! Web: pripnuté stránky na karte a panel pod ostrovom, ktorý beží v pomocnom procese (`drawer.rs`).
use crate::card::{Action, Ui, W, focus_ring};
use crate::files::Thumbs;
use crate::gfx::*;
use crate::icons;
use crate::lang::{tf, tr};
use crate::pages::small;
use crate::panels::{PER_PAGE, cell, field, spot};
use crate::settings;
use crate::theme::*;
use std::io::{self, BufRead, BufReader, Write};
use std::net::Ipv4Addr;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, PostMessageW};

// --- Pripnuté stránky ---

#[derive(Clone, PartialEq, Debug)]
pub struct Site {
    pub url: String,
    pub name: String,
}

const FILE: &str = "web.txt";

/// Zoznam mení karta aj panel, preto je pravda vždy v súbore.
pub fn load() -> Vec<Site> {
    parse(&settings::read(FILE))
}

fn parse(s: &str) -> Vec<Site> {
    let site = |(url, name): (&str, &str)| is_web(url).then(|| Site { url: url.into(), name: name.into() });
    s.lines().filter_map(|l| l.split_once('\t').and_then(site)).collect()
}

fn to_text(sites: &[Site]) -> String {
    sites.iter().map(|s| format!("{}\t{}\n", s.url, s.name)).collect()
}

/// Pripne stránku alebo ju odopne.
pub fn toggle(url: &str, title: &str) -> io::Result<()> {
    let old = std::fs::read_to_string(settings::dir().join(FILE));
    // Nečitateľný súbor sa nesmie prepísať prázdnym zoznamom.
    let mut all = match old {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        old => parse(&old.unwrap_or_default()),
    };
    if let Some(i) = all.iter().position(|s| s.url == url) {
        all.remove(i);
        if !all.iter().any(|s| host(&s.url) == host(url)) {
            let _ = std::fs::remove_file(icon_file(url));
        }
    } else if is_web(url) {
        let name = title.replace(char::is_control, " ");
        let name = if name.trim().is_empty() { host(url).into() } else { name.trim().into() };
        all.push(Site { url: url.into(), name });
    }
    settings::write(FILE, &to_text(&all))
}

pub fn is_web(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://")) && !url.contains(char::is_control)
}

/// `https://www.youtube.com/watch` -> `youtube.com`
pub fn host(url: &str) -> &str {
    let s = url.split_once("://").map_or(url, |x| x.1);
    let s = s.split(['/', '?', '#', '\\']).next().unwrap_or(s);
    // Pred @ je prihlasovacie meno, nie adresa: `https://banka.sk@zly.sk`
    let s = s.rsplit_once('@').map_or(s, |x| x.1);
    s.strip_prefix("www.").unwrap_or(s)
}

pub fn icons_dir() -> PathBuf {
    settings::dir().join("web-ikony")
}

/// Ikona stránky, uloží ju panel po pripnutí.
pub fn icon_file(url: &str) -> PathBuf {
    let safe = |c: char| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' };
    icons_dir().join(host(url).chars().map(safe).collect::<String>() + ".png")
}

/// Z napísaného textu urobí adresu, a ak to adresa nie je, vyhľadávanie.
pub fn address(s: &str) -> Option<String> {
    let s = s.trim();
    let low = s.to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    if low.starts_with("https://") || low.starts_with("http://") {
        return Some(s.into());
    }
    let name = s.split(['/', '?', '#']).next().unwrap_or(s);
    let name = name.rsplit_once(':').filter(|x| x.1.parse::<u16>().is_ok()).map_or(name, |x| x.0);
    // Router alebo vlastný server zvyčajne šifrovanie nemá.
    if name.eq_ignore_ascii_case("localhost") || name.parse::<Ipv4Addr>().is_ok() {
        return Some(format!("http://{s}"));
    }
    let end = name.rsplit_once('.').map_or("", |x| if x.0.is_empty() { "" } else { x.1 });
    let odd = |c: char| c.is_whitespace() || c == '@' || c == ':';
    if end.chars().count() >= 2 && end.chars().all(char::is_alphabetic) && !name.contains(odd) {
        return Some(format!("https://{s}"));
    }
    Some(format!("https://www.google.com/search?q={}", crate::net::encode(s)))
}

// --- Panel ---

#[derive(Default)]
pub struct State {
    /// Kde panel práve je.
    pub url: String,
    pub closed: bool,
}

/// Otvorený panel. Zahodením sa zavrie: proces skončí sám, keď sa zavrie rúra, aby stihol uložiť prihlásenia.
pub struct Drawer {
    child: Child,
    pub state: Arc<Mutex<State>>,
}

impl Drawer {
    pub fn open(url: &str, view: HWND, message: u32, r: RECT) -> io::Result<Self> {
        let mut c = Command::new(std::env::current_exe()?);
        c.args(["--web", url]);
        c.args(
            [view.0 as isize, r.left as isize, r.top as isize, r.right as isize, r.bottom as isize]
                .map(|n| n.to_string()),
        );
        c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = c.creation_flags(CREATE_NO_WINDOW.0).spawn()?;
        // Aby sa po otvorení dalo hneď písať do stránky.
        unsafe { _ = AllowSetForegroundWindow(child.id()) };
        let state = Arc::new(Mutex::new(State { url: url.into(), closed: false }));
        if let Some(o) = child.stdout.take() {
            let (state, to) = (state.clone(), view.0 as isize);
            std::thread::spawn(move || {
                let tell = || unsafe { _ = PostMessageW(Some(HWND(to as _)), message, WPARAM(0), LPARAM(0)) };
                for l in BufReader::new(o).lines().map_while(io::Result::ok) {
                    state.lock().unwrap().url = l;
                    tell();
                }
                state.lock().unwrap().closed = true;
                tell();
            });
        }
        Ok(Self { child, state })
    }

    pub fn go(&mut self, url: &str) {
        unsafe { _ = AllowSetForegroundWindow(self.child.id()) };
        if let Some(i) = &mut self.child.stdin {
            let _ = writeln!(i, "{url}");
        }
    }
}

// --- Stránka na karte ---

pub struct Page<'a> {
    pub sites: &'a [Site],
    pub address: &'a str,
    pub open: bool,
    /// Skratka panela, ak funguje.
    pub hotkey: Option<String>,
}

pub fn height(n: usize) -> f32 {
    if n > PER_PAGE / 2 { 284.0 } else { 196.0 }
}

pub fn page(p: &Painter, ui: &mut Ui, d: &Page, thumbs: &Thumbs, scroll: f32, typing: bool) {
    let r = rect(33.0, 46.0, 340.0, 34.0);
    field(p, ui, r, icons::SEARCH, tr("Adresa alebo hľadanie"), d.address, typing, 0.0, Action::Address);
    let r = rect(W - 173.0, 46.0, 140.0, 34.0);
    if d.open {
        let hot = ui.hot(r, Action::WebClose);
        p.fill(r, 17.0, fade(WHITE, if hot { 0.22 } else { 0.13 }));
        p.text(tr("Zavrieť panel"), r, Font::Semibold, 13.5, Align::Center, WHITE);
        focus_ring(p, ui, r, 17.0, Action::WebClose);
    } else if let Some(k) = &d.hotkey {
        p.text(&tf("Panel: {}", &[k]), r, Font::Regular, 13.0, Align::Right, fade(WHITE, 0.5));
    }
    if d.sites.is_empty() {
        let text = tr("Otvor stránku a pripni ju špendlíkom v paneli.\nPotom ju nájdeš tu.");
        p.text(text, rect(33.0, 106.0, W - 66.0, 50.0), Font::Regular, 15.0, Align::Center, fade(WHITE, 0.6));
    }
    for (n, s) in d.sites.iter().enumerate() {
        let Some(at) = spot(n, scroll) else { continue };
        let (r, hot) = cell(p, ui, at, &s.name, thumbs.get(&icon_file(&s.url)), 30.0, false, Action::Site(n));
        if hot {
            small(p, ui, icons::CLOSE, r.right - 13.0, r.top + 13.0, Action::SiteRemove(n));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let a = |s| address(s).unwrap();
        assert_eq!(a(" youtube.com/watch?v=1 "), "https://youtube.com/watch?v=1");
        assert_eq!(a("HTTP://sme.sk"), "HTTP://sme.sk");
        assert_eq!(a("192.168.0.1"), "http://192.168.0.1");
        assert_eq!(a("localhost:3000/x"), "http://localhost:3000/x");
        assert_eq!(a("dom.sk:8080"), "https://dom.sk:8080");
        for s in ["ako uvariť ryžu", "3.14", "ja@mail.sk", "javascript:alert(1)", "file:///C:/a.txt", ".sk", "počasie"]
        {
            assert!(a(s).starts_with("https://www.google.com/search?q="), "{s}");
        }
        assert_eq!(address("  "), None);
    }

    #[test]
    fn sites_roundtrip_and_garbage() {
        let s = Site { url: "https://www.youtube.com/".into(), name: "YouTube".into() };
        assert_eq!(parse(&to_text(std::slice::from_ref(&s))), [s]);
        assert!(parse("file:///c:/x\tzle\nbez tabulatora\n\t\n").is_empty());
        assert_eq!(host("https://www.youtube.com/watch?v=1"), "youtube.com");
        assert_eq!(host("https://banka.sk@zly.sk/banka.sk"), "zly.sk");
        assert_eq!(icon_file("http://a..b_:80/x").file_name().unwrap(), "a..b__80.png");
    }
}
