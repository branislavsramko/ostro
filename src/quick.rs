//! Podstránky Ovládania namiesto rýchlych nastavení Windows: Wi‑Fi, Bluetooth, nočné svetlo, hotspot,
//! prístupnosť, premietanie a služby (ikony pri hodinách). Zoznam číta vlákno, ktoré existuje iba kým je podstránka otvorená.
use crate::card::{Action, Ui, W, focus_ring};
use crate::controls::Cmd;
use crate::day::{button, cross, list};
use crate::gfx::*;
use crate::icons;
use crate::lang::tr;
use crate::panels;
use crate::sound;
use crate::theme::*;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Wifi,
    Bluetooth,
    Night,
    Hotspot,
    Access,
    Project,
    /// Ikony pri hodinách. Zoznam má dock, nie vlákno podstránky.
    Services,
}

/// Čo je v riadku vpravo.
#[derive(Clone, PartialEq, Debug, Default)]
pub enum Tail {
    #[default]
    None,
    Button(&'static str),
    /// Klikateľný je celý riadok.
    Switch,
    Choice,
    /// Otázka, či sedí kód pri párovaní.
    Confirm,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Item {
    pub key: String,
    pub icon: &'static str,
    pub name: String,
    pub sub: String,
    pub on: bool,
    pub tail: Tail,
    /// Pred pripojením treba heslo.
    pub secret: bool,
    /// Dá sa zabudnúť alebo odobrať.
    pub forget: bool,
}

impl Item {
    pub fn info(text: &'static str) -> Self {
        Self { icon: icons::INFO, name: tr(text).into(), ..Self::default() }
    }

    fn switch(key: &str, icon: &'static str, name: &'static str, on: bool) -> Self {
        let sub = tr(if on { "Zapnuté" } else { "Vypnuté" }).into();
        Self { key: key.into(), icon, name: tr(name).into(), sub, on, tail: Tail::Switch, ..Self::default() }
    }
}

pub enum Act {
    Press(String),
    Password(String, String),
    Forget(String),
}

/// Pošle zoznam ostrovu, rovnaký ako naposledy nie.
#[derive(Clone)]
pub struct Tell {
    out: Arc<Mutex<Vec<Item>>>,
    hwnd: isize,
    message: u32,
}

impl Tell {
    pub fn send(&self, items: Vec<Item>) {
        let mut out = self.out.lock().unwrap();
        if *out != items {
            *out = items;
            unsafe { _ = PostMessageW(Some(HWND(self.hwnd as _)), self.message, WPARAM(0), LPARAM(0)) };
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Ask {
    Password,
    Forget,
}

pub struct Quick {
    pub kind: Kind,
    items: Vec<Item>,
    /// Riadok, ktorý čaká na heslo alebo na potvrdenie.
    ask: Option<(String, Ask)>,
    pass: String,
    tx: Sender<Act>,
    answer: Sender<bool>,
    out: Arc<Mutex<Vec<Item>>>,
}

impl Quick {
    pub fn start(kind: Kind, notify: HWND, message: u32) -> Self {
        let (tx, rx) = channel();
        let (answer, said) = channel();
        let out = Arc::new(Mutex::new(Vec::new()));
        let tell = Tell { out: out.clone(), hwnd: notify.0 as isize, message };
        if !matches!(kind, Kind::Night | Kind::Services) {
            std::thread::spawn(move || {
                unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
                match kind {
                    Kind::Wifi => crate::wifi::work(rx, tell),
                    Kind::Bluetooth => crate::pair::work(rx, said, tell),
                    Kind::Hotspot => simple(rx, tell, hotspot::items, |_| {}),
                    Kind::Access => simple(rx, tell, access::items, access::press),
                    Kind::Project => simple(rx, tell, project::items, project::press),
                    Kind::Night | Kind::Services => {}
                }
            });
        }
        Self { kind, items: Vec::new(), ask: None, pass: String::new(), tx, answer, out }
    }

    /// Prevezme nový zoznam. Riadok, do ktorého sa píše heslo, nesmie zmiznúť.
    pub fn collect(&mut self) {
        let new = self.out.lock().unwrap().clone();
        match &self.ask {
            Some((key, Ask::Password)) if !new.iter().any(|i| i.key == *key) => return,
            Some((key, Ask::Forget)) if !new.iter().any(|i| i.key == *key) => self.ask = None,
            _ => {}
        }
        self.items = new;
    }

    /// Hlavné tlačidlo riadka. Vráti, či sa má začať písať heslo.
    pub fn press(&mut self, i: usize) -> bool {
        let Some(it) = self.items.get(i) else { return false };
        match &self.ask {
            Some((key, Ask::Password)) if *key == it.key => {
                self.submit();
                return false;
            }
            Some((key, Ask::Forget)) if *key == it.key => {
                _ = self.tx.send(Act::Forget(it.key.clone()));
                self.ask = None;
                return false;
            }
            _ => {}
        }
        self.cancel();
        let it = &self.items[i];
        match it.tail {
            Tail::Confirm => _ = self.answer.send(true),
            _ if it.secret => {
                self.ask = Some((it.key.clone(), Ask::Password));
                return true;
            }
            _ => _ = self.tx.send(Act::Press(it.key.clone())),
        }
        false
    }

    /// Krížik v riadku: odmietnuť kód alebo zavrieť otázku.
    pub fn no(&mut self, i: usize) {
        if self.items.get(i).is_some_and(|it| it.tail == Tail::Confirm) {
            _ = self.answer.send(false);
        }
        self.cancel();
    }

    /// Kôš v riadku. Zabudne sa až po potvrdení.
    pub fn forget(&mut self, i: usize) {
        self.cancel();
        self.ask = self.items.get(i).map(|it| (it.key.clone(), Ask::Forget));
    }

    pub fn cancel(&mut self) {
        self.ask = None;
        self.pass.clear();
    }

    /// Písané heslo, ak ho niektorý riadok chce.
    pub fn password(&mut self) -> Option<&mut String> {
        matches!(self.ask, Some((_, Ask::Password))).then_some(&mut self.pass)
    }

    /// Odošle heslo. Kratšie než 8 znakov žiadna sieť nemá, vtedy sa píše ďalej.
    pub fn submit(&mut self) -> bool {
        let Some((key, Ask::Password)) = &self.ask else { return false };
        if self.pass.len() < 8 {
            return false;
        }
        _ = self.tx.send(Act::Password(key.clone(), std::mem::take(&mut self.pass)));
        self.ask = None;
        true
    }

    /// `icons` je počet ikon pri hodinách.
    fn rows(&self, icons: usize) -> usize {
        if self.kind == Kind::Services { icons } else { self.items.len() }.max(1)
    }

    pub fn height(&self, icons: usize) -> f32 {
        (sound::TOP + ROW * self.rows(icons) as f32 + 12.0).min(sound::MAX_H)
    }

    pub fn scroll_max(&self, icons: usize) -> f32 {
        (ROW * self.rows(icons) as f32 - (self.height(icons) - sound::TOP - 12.0)).max(0.0)
    }
}

/// Stránky, kde stačí raz za chvíľu prečítať stav.
fn simple(rx: Receiver<Act>, tell: Tell, read: fn() -> Vec<Item>, press: fn(&str)) {
    loop {
        tell.send(read());
        match rx.recv_timeout(Duration::from_millis(1500)) {
            Ok(Act::Press(key)) => {
                press(&key);
                std::thread::sleep(Duration::from_millis(700));
            }
            Err(RecvTimeoutError::Disconnected) => return,
            _ => {}
        }
    }
}

// --- Kreslenie ---

const X: f32 = 33.0;
const CW: f32 = W - 2.0 * X;
const ROW: f32 = 46.0;

pub fn page(p: &Painter, ui: &mut Ui, q: &Quick, d: &panels::Panel, scroll: f32) {
    let s = d.state;
    type Main = (&'static str, Option<(Option<bool>, fn(bool) -> Cmd)>);
    let (title, main): Main = match q.kind {
        Kind::Wifi => ("Wi\u{2011}Fi", Some((s.wifi, Cmd::Wifi))),
        Kind::Bluetooth => ("Bluetooth", Some((s.bluetooth, Cmd::Bluetooth))),
        Kind::Night => (tr("Nočné svetlo"), Some((s.night, Cmd::Night))),
        Kind::Hotspot => (tr("Mobilný hotspot"), Some((s.hotspot, Cmd::Hotspot))),
        Kind::Access => (tr("Prístupnosť"), None),
        Kind::Project => (tr("Premietanie"), None),
        Kind::Services => (tr("Služby"), None),
    };
    sound::head(p, ui, title, Action::Page(q.kind));
    if let Some((Some(on), cmd)) = main {
        panels::switch(p, ui, X + CW - 46.0, 50.0, on, Action::Control(cmd(!on)));
    }
    if q.kind == Kind::Night {
        let r = rect(X - 9.0, sound::TOP + 4.0, CW + 18.0, 32.0);
        p.icon(icons::NIGHT, r.left + 18.0, r.top + 16.0, 20.0, 1.7, WHITE);
        match s.warm {
            Some(v) => sound::level_row(p, ui, r, tr("Sila"), v, false, Action::Warm),
            None => {
                let line = rect(r.left + 42.0, r.top, 400.0, 32.0);
                p.text(tr("Nedostupné"), line, Font::Regular, 13.0, Align::Left, fade(WHITE, 0.6));
            }
        }
        return;
    }
    let services = q.kind == Kind::Services;
    let n = if services { d.tray.len() } else { q.items.len() };
    if n == 0 {
        let line = rect(X, sound::TOP, CW, ROW - 4.0);
        return p.text(tr(if services { "Žiadne služby" } else { "Hľadám…" }), line, Font::Regular, 13.0, Align::Left, fade(WHITE, 0.6));
    }
    let bottom = q.height(d.tray.len()) - 12.0;
    list(p, ui, n, (sound::TOP, bottom, ROW), scroll, |ui, i, r| {
        if services { service(p, ui, d, i, r) } else { row(p, ui, q, i, r, d.typing) }
    });
}

/// Klik, dvojklik aj pravý klik dostane appka rovnako ako od ikony pri hodinách.
fn service(p: &Painter, ui: &mut Ui, d: &panels::Panel, i: usize, r: Rect) {
    let (pic, tip) = &d.tray[i];
    let act = Action::Tray(i);
    let mid = (r.top + r.bottom) / 2.0;
    if ui.hot(r, act) {
        p.fill(r, ROUND_M, fade(WHITE, 0.14));
    }
    if let Some(b) = pic {
        p.small_image(b, rect(r.left + 10.0, mid - 10.0, 20.0, 20.0));
    }
    let mut lines = tip.lines().map(str::trim).filter(|l| !l.is_empty());
    let (name, sub) = (lines.next().unwrap_or_default(), lines.next().unwrap_or_default());
    let (y, w) = (if sub.is_empty() { 12.0 } else { 4.0 }, r.right - r.left - 56.0);
    p.text(name, rect(r.left + 42.0, r.top + y, w, 18.0), Font::Regular, 13.0, Align::Left, fade(WHITE, 0.95));
    p.text(sub, rect(r.left + 42.0, r.top + 21.0, w, 16.0), Font::Regular, 11.5, Align::Left, fade(WHITE, 0.55));
    focus_ring(p, ui, r, ROUND_M, act);
}

fn row(p: &Painter, ui: &mut Ui, q: &Quick, i: usize, r: Rect, typing: bool) {
    let it = &q.items[i];
    let act = Action::Item(i);
    let mid = (r.top + r.bottom) / 2.0;
    let ask = q.ask.as_ref().filter(|a| a.0 == it.key && !it.key.is_empty()).map(|a| a.1);
    // Tlačidlo pri pravom okraji, vráti miesto naľavo od neho.
    let push = |ui: &mut Ui, text: &str, main: bool| {
        let w = p.width(text, Font::Semibold, 13.5) + 28.0;
        button(p, ui, rect(r.right - w - 7.0, mid - 14.0, w, 28.0), text, main, act);
        r.right - w - 7.0
    };
    let whole = matches!(it.tail, Tail::Switch | Tail::Choice);
    let hot = whole && ui.hot(r, act);
    p.fill(r, ROUND_M, fade(WHITE, if hot { 0.14 } else if it.on || ask.is_some() { 0.09 } else { 0.0 }));
    let mut right = r.right - 9.0;
    match (ask, &it.tail) {
        (Some(Ask::Password), _) => {
            right = push(ui, tr("Pripojiť"), true);
            cross(p, ui, right - 18.0, mid, Action::ItemNo(i));
            let f = rect(r.left + 6.0, r.top + 4.0, right - r.left - 44.0, 34.0);
            let hint = format!("{}: {}", tr("Heslo"), it.name);
            let dots = "•".repeat(q.pass.chars().count());
            panels::field(p, ui, f, icons::LOCK, &hint, &dots, typing, 0.0, Action::Password);
            return focus_ring(p, ui, f, 17.0, Action::Password);
        }
        (Some(Ask::Forget), _) => {
            right = push(ui, tr("Zabudnúť"), true);
            cross(p, ui, right - 18.0, mid, Action::ItemNo(i));
            right -= 34.0;
        }
        (_, Tail::Confirm) => {
            right = push(ui, tr("Sedí"), true);
            cross(p, ui, right - 18.0, mid, Action::ItemNo(i));
            right -= 34.0;
        }
        (_, Tail::Button(t)) => right = push(ui, tr(t), false),
        (_, Tail::Switch) => {
            right -= 48.0;
            panels::switch(p, ui, right, mid - 13.0, it.on, act);
        }
        (_, Tail::Choice) if it.on => {
            right -= 24.0;
            p.icon(icons::CHECK, right + 10.0, mid, 17.0, 2.2, WHITE);
        }
        _ => {}
    }
    if it.forget && ask.is_none() {
        let b = rect(right - 36.0, mid - 14.0, 28.0, 28.0);
        let a = Action::ItemForget(i);
        let hot = ui.hot(b, a);
        p.fill(b, ROUND_S, fade(WHITE, if hot { 0.17 } else { 0.0 }));
        p.icon(icons::TRASH, b.left + 14.0, mid, 16.0, 1.7, fade(WHITE, if hot { 1.0 } else { 0.5 }));
        focus_ring(p, ui, b, ROUND_S, a);
        right = b.left;
    }
    p.icon(it.icon, r.left + 20.0, mid, 20.0, 1.7, fade(WHITE, if it.on { 1.0 } else { 0.75 }));
    let w = right - r.left - 50.0;
    let y = if it.sub.is_empty() { 12.0 } else { 4.0 };
    let font = if it.on { Font::Semibold } else { Font::Regular };
    p.text(&it.name, rect(r.left + 42.0, r.top + y, w, 18.0), font, 13.0, Align::Left, fade(WHITE, 0.95));
    p.text(&it.sub, rect(r.left + 42.0, r.top + 21.0, w, 16.0), Font::Regular, 11.5, Align::Left, fade(WHITE, 0.55));
    if whole {
        focus_ring(p, ui, r, ROUND_M, act);
    }
}

// --- Hotspot ---

pub mod hotspot {
    use super::*;
    use windows::Networking::Connectivity::NetworkInformation;
    use windows::Networking::NetworkOperators::*;
    use windows::core::Result;

    /// Hotspot zdieľa pripojenie, bez internetu ho Windows nedá.
    fn manager() -> Result<NetworkOperatorTetheringManager> {
        let net = NetworkInformation::GetInternetConnectionProfile()?;
        NetworkOperatorTetheringManager::CreateFromConnectionProfile(&net)
    }

    pub fn get() -> Option<bool> {
        match manager().ok()?.TetheringOperationalState().ok()? {
            TetheringOperationalState::On => Some(true),
            TetheringOperationalState::Off => Some(false),
            _ => None,
        }
    }

    pub fn set(on: bool) -> Result<()> {
        let m = manager()?;
        let r = if on { m.StartTetheringAsync()? } else { m.StopTetheringAsync()? }.join()?;
        if r.Status()? == TetheringOperationStatus::Success { Ok(()) } else { Err(E_FAIL.into()) }
    }

    pub fn items() -> Vec<Item> {
        let read = || -> Result<Vec<Item>> {
            let m = manager()?;
            let c = m.GetCurrentAccessPointConfiguration()?;
            let line = |icon, name: &'static str, sub: String| Item { icon, name: sub, sub: tr(name).into(), ..Item::default() };
            Ok(vec![
                line(icons::HOTSPOT, "Názov siete", c.Ssid()?.to_string_lossy()),
                line(icons::LOCK, "Heslo", c.Passphrase()?.to_string_lossy()),
                line(icons::PHONE, "Pripojené zariadenia", format!("{} / {}", m.ClientCount()?, m.MaxClientCount()?)),
            ])
        };
        read().unwrap_or_else(|_| vec![Item::info("Hotspot potrebuje pripojenie na internet")])
    }
}

// --- Prístupnosť ---

mod access {
    use super::*;
    use windows::Win32::System::Registry::*;
    use windows::Win32::UI::Accessibility::*;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{PCWSTR, w};

    const FILTER: PCWSTR = w!("Software\\Microsoft\\ColorFiltering");
    const HOTKEY: PCWSTR = w!("HotkeyEnabled");

    fn filter(name: PCWSTR) -> Option<u32> {
        let (mut v, mut n) = (0u32, 4);
        let out = Some((&raw mut v).cast());
        let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, FILTER, name, RRF_RT_REG_DWORD, None, out, Some(&mut n)) };
        r.is_ok().then_some(v)
    }

    /// Windows filter prepne iba s povolenou skratkou. Povolí sa na ten okamih a vráti sa, ako bola.
    fn flip_filter() {
        let old = filter(HOTKEY);
        let put = |v: u32| unsafe {
            _ = RegSetKeyValueW(HKEY_CURRENT_USER, FILTER, HOTKEY, REG_DWORD.0, Some((&raw const v).cast()), 4);
        };
        put(1);
        std::thread::sleep(Duration::from_millis(300));
        crate::taskbar::press(&[VK_LWIN, VK_CONTROL, VK_C]);
        // Povolenie sa číta až pri spracovaní skratky.
        std::thread::sleep(Duration::from_millis(1500));
        match old {
            Some(v) => put(v),
            None => unsafe { _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, FILTER, HOTKEY) },
        }
    }

    fn sticky() -> STICKYKEYS {
        let mut k = STICKYKEYS { cbSize: size_of::<STICKYKEYS>() as u32, ..Default::default() };
        let out = Some((&raw mut k).cast());
        unsafe { _ = SystemParametersInfoW(SPI_GETSTICKYKEYS, k.cbSize, out, Default::default()) };
        k
    }

    pub fn items() -> Vec<Item> {
        let all = crate::sources::processes();
        let runs = |exe: &str| all.iter().any(|(_, p)| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(exe)));
        vec![
            Item::switch("lupa", icons::SEARCH, "Zväčšovacie sklo", runs("Magnify.exe")),
            Item::switch("farby", icons::PALETTE, "Farebné filtre", filter(w!("Active")) == Some(1)),
            Item::switch("hlas", icons::SPEAKER, "Moderátor", runs("Narrator.exe")),
            Item::switch("titulky", icons::TEXT, "Živé titulky", runs("LiveCaptions.exe")),
            Item::switch("lepkave", icons::KEYBOARD, "Jedným prstom", sticky().dwFlags.contains(SKF_STICKYKEYSON)),
            Item::switch("klavesnica", icons::KEYBOARD, "Klávesnica na obrazovke", runs("osk.exe")),
        ]
    }

    /// Nástroje Windows nemajú rozhranie na zapnutie, majú však skratky, ktoré platia všade.
    pub fn press(key: &str) {
        let keys: &[VIRTUAL_KEY] = match key {
            "lupa" if items()[0].on => &[VK_LWIN, VK_ESCAPE],
            "lupa" => &[VK_LWIN, VK_ADD],
            "hlas" => &[VK_LWIN, VK_CONTROL, VK_RETURN],
            "titulky" => &[VK_LWIN, VK_CONTROL, VK_L],
            "klavesnica" => &[VK_LWIN, VK_CONTROL, VK_O],
            "farby" => return flip_filter(),
            _ => {
                let mut k = sticky();
                k.dwFlags.0 ^= SKF_STICKYKEYSON.0;
                let data = Some((&raw mut k).cast());
                let keep = SPIF_UPDATEINIFILE | SPIF_SENDCHANGE;
                unsafe { _ = SystemParametersInfoW(SPI_SETSTICKYKEYS, k.cbSize, data, keep) };
                return;
            }
        };
        crate::taskbar::press(keys);
    }
}

// --- Premietanie ---

mod project {
    use super::*;
    use windows::Win32::Devices::Display::*;

    const MODES: [(&str, &str, DISPLAYCONFIG_TOPOLOGY_ID, SET_DISPLAY_CONFIG_FLAGS); 4] = [
        ("pc", "Iba obrazovka počítača", DISPLAYCONFIG_TOPOLOGY_INTERNAL, SDC_TOPOLOGY_INTERNAL),
        ("kopia", "Duplikovať", DISPLAYCONFIG_TOPOLOGY_CLONE, SDC_TOPOLOGY_CLONE),
        ("rozsir", "Rozšíriť", DISPLAYCONFIG_TOPOLOGY_EXTEND, SDC_TOPOLOGY_EXTEND),
        ("druha", "Iba druhá obrazovka", DISPLAYCONFIG_TOPOLOGY_EXTERNAL, SDC_TOPOLOGY_EXTERNAL),
    ];

    fn query(flags: QUERY_DISPLAY_CONFIG_FLAGS, now: Option<*mut DISPLAYCONFIG_TOPOLOGY_ID>) -> Vec<DISPLAYCONFIG_PATH_INFO> {
        let (mut n, mut m) = (0, 0);
        unsafe {
            if GetDisplayConfigBufferSizes(flags, &mut n, &mut m) != ERROR_SUCCESS {
                return Vec::new();
            }
            let (mut paths, mut modes) = (vec![Default::default(); n as usize], vec![Default::default(); m as usize]);
            if QueryDisplayConfig(flags, &mut n, paths.as_mut_ptr(), &mut m, modes.as_mut_ptr(), now) != ERROR_SUCCESS {
                return Vec::new();
            }
            paths.truncate(n as usize);
            paths
        }
    }

    fn header<T>(kind: DISPLAYCONFIG_DEVICE_INFO_TYPE, t: &DISPLAYCONFIG_PATH_TARGET_INFO) -> DISPLAYCONFIG_DEVICE_INFO_HEADER {
        DISPLAYCONFIG_DEVICE_INFO_HEADER { r#type: kind, size: size_of::<T>() as u32, adapterId: t.adapterId, id: t.id }
    }

    /// Displeje, ktoré HDR vedia, a či ho majú zapnuté.
    fn hdr() -> Vec<(DISPLAYCONFIG_PATH_TARGET_INFO, bool)> {
        type Info = DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO;
        let read = |t: DISPLAYCONFIG_PATH_TARGET_INFO| unsafe {
            let header = header::<Info>(DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO, &t);
            let mut i = Info { header, ..Default::default() };
            let ok = DisplayConfigGetDeviceInfo(&mut i.header) == 0;
            // Prvý bit je podpora, druhý stav.
            (ok && i.Anonymous.value & 1 != 0).then_some((t, i.Anonymous.value & 2 != 0))
        };
        query(QDC_ONLY_ACTIVE_PATHS, None).into_iter().filter_map(|p| read(p.targetInfo)).collect()
    }

    pub fn items() -> Vec<Item> {
        let mut now = DISPLAYCONFIG_TOPOLOGY_ID::default();
        query(QDC_DATABASE_CURRENT, Some(&mut now));
        let mut ids: Vec<_> = query(QDC_ALL_PATHS, None)
            .iter()
            .filter(|p| p.targetInfo.targetAvailable.as_bool())
            .map(|p| (p.targetInfo.adapterId.LowPart, p.targetInfo.adapterId.HighPart, p.targetInfo.id))
            .collect();
        ids.sort_unstable();
        ids.dedup();
        let mut out = Vec::new();
        if ids.len() < 2 {
            out.push(Item::info("Druhá obrazovka nie je pripojená"));
        } else {
            out.extend(MODES.iter().map(|(key, name, id, _)| {
                let (key, name) = (key.to_string(), tr(name).into());
                Item { key, icon: icons::DESKTOP, name, on: *id == now, tail: Tail::Choice, ..Item::default() }
            }));
        }
        let hdr = hdr();
        if !hdr.is_empty() {
            out.push(Item::switch("hdr", icons::SUN, "HDR", hdr.iter().any(|h| h.1)));
        }
        out.push(Item {
            key: "bezdrot".into(),
            icon: icons::SCAN,
            name: tr("Bezdrôtová obrazovka").into(),
            sub: tr("Hľadanie otvorí okno Windows").into(),
            tail: Tail::Button("Otvoriť"),
            ..Item::default()
        });
        out
    }

    pub fn press(key: &str) {
        if let Some(m) = MODES.iter().find(|m| m.0 == key) {
            let r = unsafe { SetDisplayConfig(None, None, SDC_APPLY | m.3) };
            if r != 0 {
                eprintln!("premietanie {key}: {r}");
            }
        } else if key == "hdr" {
            type Set = DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE;
            let all = hdr();
            let on = !all.iter().any(|h| h.1);
            for (t, _) in all {
                let header = header::<Set>(DISPLAYCONFIG_DEVICE_INFO_SET_ADVANCED_COLOR_STATE, &t);
                let mut s = Set { header, ..Default::default() };
                s.Anonymous.value = on as u32;
                unsafe { _ = DisplayConfigSetDeviceInfo(&s.header) };
            }
        } else {
            crate::taskbar::press(&[VK_LWIN, VK_K]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quick(items: Vec<Item>) -> (Quick, Receiver<Act>, Receiver<bool>) {
        let ((tx, rx), (answer, said)) = (channel(), channel());
        let out = Arc::new(Mutex::new(items.clone()));
        (Quick { kind: Kind::Wifi, items, ask: None, pass: String::new(), tx, answer, out }, rx, said)
    }

    fn net(key: &str, secret: bool) -> Item {
        Item { key: key.into(), secret, tail: Tail::Button("Pripojiť"), ..Item::default() }
    }

    #[test]
    fn password_goes_only_to_its_network() {
        let (mut q, rx, _) = quick(vec![net("a", false), net("b", true)]);
        assert!(!q.press(0) && matches!(rx.try_recv(), Ok(Act::Press(k)) if k == "a"));
        assert!(q.press(1) && rx.try_recv().is_err(), "najprv heslo");
        q.password().unwrap().push_str("kratke");
        assert!(!q.submit() && rx.try_recv().is_err());
        // Sieť na chvíľu zmizla zo zoznamu a potom sa posunula, heslo ostane pri nej.
        *q.out.lock().unwrap() = vec![net("a", false)];
        q.collect();
        assert_eq!(q.items.len(), 2);
        *q.out.lock().unwrap() = vec![net("b", true), net("a", false)];
        q.collect();
        q.password().unwrap().push_str("-dlhe");
        q.press(0);
        assert!(matches!(rx.try_recv(), Ok(Act::Password(k, p)) if k == "b" && p == "kratke-dlhe"));
        assert!(q.password().is_none() && q.pass.is_empty());
    }

    #[test]
    fn services_follow_the_tray() {
        let q = Quick { kind: Kind::Services, ..quick(Vec::new()).0 };
        assert_eq!((q.rows(0), q.rows(5), q.scroll_max(5)), (1, 5, 0.0));
        assert!(q.height(40) == sound::MAX_H && q.scroll_max(40) > 0.0);
    }

    #[test]
    fn forgetting_needs_a_second_click() {
        let (mut q, rx, said) = quick(vec![net("a", false), Item { tail: Tail::Confirm, ..net("kod", false) }]);
        q.forget(0);
        q.no(0);
        assert!(rx.try_recv().is_err() && said.try_recv().is_err());
        q.forget(0);
        q.press(0);
        assert!(matches!(rx.try_recv(), Ok(Act::Forget(k)) if k == "a"));
        q.press(1);
        q.no(1);
        assert_eq!((said.try_recv(), said.try_recv()), (Ok(true), Ok(false)));
    }

    /// Nakreslí Ovládanie a podstránky s vymyslenými údajmi a odfotí ich do `%TEMP%`.
    #[test]
    #[ignore]
    fn pc_quick_preview() {
        use crate::controls::State;
        use crate::mic::Mute;
        use windows::Win32::UI::HiDpi::*;
        use windows::Win32::UI::WindowsAndMessaging::*;
        use windows::core::w;
        const K: f32 = 1.15;
        let row = |icon, name: &str, sub: &str, on, tail, secret, forget| Item {
            key: name.into(), icon, name: name.into(), sub: sub.into(), on, tail, secret, forget,
        };
        let off = || Tail::Button("Odpojiť");
        let go = || Tail::Button("Pripojiť");
        let wifi = vec![
            row(icons::WIFI, "Domáca sieť", "Pripojené · 90 %", true, off(), false, true),
            row(icons::WIFI, "Chata", "Uložená · 40 %", false, go(), false, true),
            row(icons::WIFI, "Kaviareň", "Zabezpečená · 60 %", false, go(), true, false),
            row(icons::WIFI, "Letisko", "Otvorená, bez hesla · 30 %", false, go(), false, false),
        ];
        let blue = vec![
            row(icons::HEADSET, "AirPods Pro 2", "Pripojené", true, off(), false, true),
            row(icons::MOUSE, "Mi Silent Mouse", "Pripojené · 80 %", true, Tail::None, false, true),
            row(icons::HEADSET, "Sennheiser MOMENTUM 4 Wireless s dlhým názvom", "Spárované", false, go(), false, true),
            row(icons::SEARCH, "Nové zariadenie", "Najprv na ňom zapni párovanie", false, Tail::Button("Hľadať"), false, false),
            row(icons::KEYBOARD, "MX Keys", "Je na zariadení kód 482913?", false, Tail::Confirm, false, false),
        ];
        unsafe {
            _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let (wide, high) = ((1260.0 * K) as i32, (1290.0 * K) as i32);
            let ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
            let hwnd = CreateWindowExW(ex, w!("STATIC"), None, WS_POPUP, 20, 20, wide, high, None, None, None, None).unwrap();
            let g = Gfx::new(false).unwrap();
            let s = Surface::new(&g, hwnd, wide as u32, high as u32).unwrap();
            let p = s.begin(&g);
            let mut ui = Ui::default();
            let state = State {
                wifi: Some(true), bluetooth: Some(true), night: Some(true), warm: Some(0.58), airplane: Some(false),
                saver: Some(false), hotspot: None, quiet: Some(true), power: Some(1), bright: Some(0.7),
            };
            let apps = crate::apps::Apps::new();
            let panel = panels::Panel {
                level: 0.4, sound: None, quick: None, state: &state, mic: true, muted: Mute::Off, hotkey: String::new(),
                taken: false, call: None, apps: &apps, typing: true, tray: &[],
            };
            let card = |x: f32, y: f32, h: f32| {
                p.place(x * K, y * K, K);
                p.fill(rect(0.0, 0.0, W, h), 30.0, rgb(0x0b0b0c));
            };
            p.fill(rect(0.0, 0.0, wide as f32, high as f32), 0.0, rgb(0x35506b));
            card(20.0, 10.0, panels::CONTROL_H);
            panels::control(&p, &mut ui, &panel);
            let make = |kind, items| Quick { kind, ..quick(items).0 };
            let mut asked = make(Kind::Wifi, wifi.clone());
            asked.press(2);
            asked.pass = "tajneheslo".into();
            let mut forget = make(Kind::Wifi, wifi);
            forget.forget(1);
            let all = [
                (640.0, 10.0, make(Kind::Bluetooth, blue)),
                (20.0, 400.0, asked),
                (640.0, 400.0, forget),
                (20.0, 710.0, make(Kind::Night, Vec::new())),
                (640.0, 710.0, make(Kind::Project, project::items())),
                (20.0, 870.0, make(Kind::Access, access::items())),
            ];
            for (x, y, q) in &all {
                card(*x, *y, q.height(0));
                page(&p, &mut ui, q, &panel, 0.0);
            }
            s.end(1).unwrap();
            _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            std::thread::sleep(Duration::from_millis(400));
            let wic = crate::picture::factory().unwrap();
            crate::taskbar::shoot(&wic, "quick", RECT { left: 20, top: 20, right: 20 + wide, bottom: 20 + high });
            _ = DestroyWindow(hwnd);
        }
    }

    /// Každý nástroj na chvíľu zapne a vráti. Bez Moderátora a titulkov, tie hovoria alebo čosi sťahujú.
    #[test]
    #[ignore]
    fn pc_access_there_and_back() {
        unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
        let on = |key: &str| access::items().into_iter().find(|i| i.key == key).unwrap().on;
        for key in ["farby", "lepkave", "klavesnica", "lupa"] {
            let was = on(key);
            for want in [!was, was] {
                access::press(key);
                std::thread::sleep(Duration::from_millis(2500));
                println!("{key}: má byť {want}, je {}", on(key));
            }
        }
    }

    /// Iba číta skutočný stav tohto PC.
    #[test]
    #[ignore]
    fn pc_quick_pages_are_read() {
        unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
        for (n, read) in [("hotspot", hotspot::items as fn() -> Vec<Item>), ("prístupnosť", access::items), ("premietanie", project::items)] {
            println!("{n}");
            for i in read() {
                // Heslo hotspotu do výpisu nepatrí.
                let name = if i.icon == icons::LOCK { "***" } else { &i.name };
                println!("  {} {name} · {}", if i.on { "*" } else { " " }, i.sub);
            }
        }
    }
}
