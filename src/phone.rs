//! Spojenie s mobilom na strane ostrova: pomocný proces so serverom (`server.rs`) a QR kód na karte.
use crate::card::{Action, Ui, focus_ring};
use crate::gfx::*;
use crate::lan::Net;
use crate::lang::tr;
use crate::qr;
use crate::server::PORT;
use crate::theme::*;
use std::io::{self, BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::*;
use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

/// Náhodný kľúč do adresy, 128 bitov. Bez náhody radšej žiadny.
pub fn new_key() -> Option<String> {
    let mut b = [0u8; 16];
    let r = unsafe { BCryptGenRandom(None, &mut b, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    r.is_ok().then(|| b.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn is_key(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub struct State {
    pub net: Net,
    /// Posielanie sa samo skončilo.
    pub ended: bool,
    pub closed: bool,
    /// Čo si vyžiadal PC Deck.
    pub orders: Vec<String>,
}

/// Bežiaci server. Zahodením skončí, lebo sa mu zavrie rúra.
pub struct Link {
    child: Child,
    pub state: Arc<Mutex<State>>,
}

impl Link {
    pub fn start(view: HWND, message: u32) -> io::Result<Self> {
        let mut c = Command::new(std::env::current_exe()?);
        c.arg("--mobil").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = c.creation_flags(CREATE_NO_WINDOW.0).spawn()?;
        let state = Arc::new(Mutex::new(State { net: Net::Wait, ended: false, closed: false, orders: Vec::new() }));
        if let Some(o) = child.stdout.take() {
            let (state, to) = (state.clone(), view.0 as isize);
            std::thread::spawn(move || {
                let tell = || unsafe { _ = PostMessageW(Some(HWND(to as _)), message, WPARAM(0), LPARAM(0)) };
                for l in BufReader::new(o).lines().map_while(io::Result::ok) {
                    {
                        let mut s = state.lock().unwrap();
                        match l.split_once('\t') {
                            Some(("siet", n)) => s.net = Net::parse(n),
                            _ if l == "koniec" => s.ended = true,
                            _ => s.orders.push(l),
                        }
                    }
                    tell();
                }
                state.lock().unwrap().closed = true;
                tell();
            });
        }
        Ok(Self { child, state })
    }

    pub fn tell(&mut self, line: &str) {
        if let Some(i) = &mut self.child.stdin {
            let _ = writeln!(i, "{line}");
        }
    }
}

// --- QR kód ---

pub struct View {
    pub net: Net,
    pub key: String,
}

const CODE: f32 = 172.0;

/// QR kód vľavo a text vpravo. Kým sa mobil pripojiť nedá, namiesto toho vysvetlí prečo.
pub fn draw(p: &Painter, ui: &mut Ui, (x, y): (f32, f32), w: f32, v: &View, ready: (&str, &str)) {
    let mut left = x;
    if let Net::Ready(ip) = v.net
        && let Some(code) = qr::encode(&format!("http://{ip}:{PORT}/{}", v.key))
    {
        // Biely okraj široký 4 štvorčeky je súčasť kódu, bez neho ho mobil nemusí nájsť. Nie je to `WHITE`,
        // tú by vlastný vzhľad prefarbil.
        p.fill(rect(x, y, CODE, CODE), 14.0, rgb(0xfefefe));
        let m = CODE / (qr::SIDE + 8) as f32;
        for (i, row) in code.iter().enumerate() {
            let mut from = 0;
            for run in row.chunk_by(|a, b| a == b) {
                if run[0] {
                    let (l, t) = (x + m * (from + 4) as f32, y + m * (i + 4) as f32);
                    // Malý presah, aby medzi riadkami nebolo vidno svetlé čiary.
                    p.fill(rect(l, t, m * run.len() as f32, m + 0.4), 0.0, rgb(0x000000));
                }
                from += run.len();
            }
        }
        left += CODE + 20.0;
    }
    let (title, text, button_) = match v.net {
        Net::Ready(_) => (ready.0, ready.1, None),
        Net::Wait => (tr("Pripravujem spojenie…"), "", None),
        Net::Off => (
            tr("Počítač nie je v domácej sieti"),
            tr("Pripoj ho na rovnakú Wi\u{2011}Fi ako mobil, kód sa potom ukáže sám."),
            None,
        ),
        Net::Public => (
            tr("Táto sieť je označená ako verejná"),
            tr(
                "Mobil sa na nej k počítaču nepripojí. Ak si doma, vyber v nastaveniach siete súkromnú sieť, kód sa potom \
             ukáže sám. V kaviarni či hoteli ju nechaj verejnú.",
            ),
            Some((tr("Nastavenia siete"), Action::NetSettings)),
        ),
        Net::Firewall => (
            tr("Brána Windows mobil nepustí"),
            tr("Povolenie platí iba pre Ostro a iba v súkromnej sieti. Windows si vypýta potvrdenie správcu."),
            Some((tr("Povoliť"), Action::Allow)),
        ),
        Net::Taken => {
            (tr("Spojenie používa iná appka"), tr("Zavri druhé Ostro alebo appku, ktorá má port 47800."), None)
        }
        Net::Broken => (tr("Spojenie sa nepodarilo spustiť"), tr("Skús to vypnúť a zapnúť znova."), None),
    };
    let w = x + w - left;
    p.text(title, rect(left, y, w, 26.0), Font::Semibold, 18.0, Align::Left, WHITE);
    p.text(text, rect(left, y + 32.0, w, 100.0), Font::Regular, 14.5, Align::Left, fade(WHITE, 0.68));
    if let Some((name, a)) = button_ {
        let bw = p.width(name, Font::Semibold, 14.0) + 32.0;
        button(p, ui, rect(left, y + 140.0, bw, 32.0), name, a);
    }
}

pub fn button(p: &Painter, ui: &mut Ui, r: Rect, name: &str, a: Action) {
    let hot = ui.hot(r, a);
    p.fill(r, 16.0, fade(WHITE, if hot { 0.24 } else { 0.14 }));
    p.text(name, r, Font::Semibold, 14.0, Align::Center, WHITE);
    focus_ring(p, ui, r, 16.0, a);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_long_and_different() {
        let (a, b) = (new_key().unwrap(), new_key().unwrap());
        assert!(is_key(&a) && is_key(&b) && a != b);
        assert!(!is_key("") && !is_key("../../../../../../../../../../aa"));
        // Najdlhšia možná adresa sa musí zmestiť do kódu.
        assert!(qr::encode(&format!("http://255.255.255.255:{PORT}/{a}")).is_some());
    }
}
