//! Okno správcu súborov. Beží v druhom Ostre (`--subory`): zavreté neberie pamäť a jeho pád ostrov nezhodí.
//! Kreslenie je v `manager_ui.rs`, čítanie, výber a história bez okna v `browse.rs`.
use crate::bin;
use crate::browse::*;
use crate::card::{Action, Ui};
use crate::day::{GREEN, ORANGE};
use crate::find::{self, Find, Hunt, Seek, View};
use crate::gfx::*;
use crate::lang::{self, tf, tr};
use crate::manager_ui::Icons;
use crate::panels::Pill;
use crate::settings::{self, Settings};
use crate::shell::{self, Deed};
use crate::theme::*;
use crate::{FILES_ICO, archive, clips, icon_of, icons, remote, work_area};
use std::cell::RefCell;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicIsize, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{OleInitialize, RevokeDragDrop};
use windows::Win32::System::Threading::{CreateMutexW, INFINITE};
use windows::Win32::UI::Controls::{MARGINS, WM_MOUSELEAVE};
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, Interface, PCWSTR, Result, w};

#[path = "manager_work.rs"]
pub mod work;
use work::{Do, Work};
#[path = "manager_pc.rs"]
pub mod pc;
#[path = "manager_pick.rs"]
mod picking;
#[path = "manager_view.rs"]
pub mod view;
use view::{Preview, See};

/// Čo sa dá v okne stlačiť. Prvé číslo je panel.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Act {
    /// Stránka „Tento počítač“, priečinok na nej a ponuka pri písaní cesty.
    Pc,
    /// Kôš v bočnom paneli.
    Trash,
    Known(usize),
    Hint(usize),
    Side,
    Back,
    Forward,
    Up,
    Hidden,
    /// Zoznam alebo mriežka s náhľadmi.
    Grid,
    Dual,
    Min,
    Max,
    Close,
    /// Potvrdiť výber pre dialóg Windows a písať v ňom názov.
    PickOk,
    PickName,
    PickKind,
    Tab(usize, usize),
    TabClose(usize, usize),
    TabNew(usize),
    /// Časť cesty, poradie v `crumbs`.
    Crumb(usize, usize),
    Path(usize),
    Star(usize),
    Recent(usize),
    Sort(usize, By),
    Body(usize),
    Bar(usize),
    /// Obľúbené a disky v bočnom paneli.
    Fav(usize),
    FavRemove(usize),
    Drive(usize),
    /// Položka otvorenej ponuky.
    Item(usize),
    /// Riadok ponuky po pravom kliknutí a jej pozadie.
    Menu(usize),
    MenuBack,
    /// Písať filter a zrušiť ho.
    Filter(usize),
    FilterOff(usize),
    /// Otázka, čo hľadať.
    Find,
    Palette,
    /// Riadok palety príkazov.
    Command(usize),
    /// Práca so súbormi.
    Work(Do),
    /// Otvorený náhľad.
    See(See),
}

const CLASS: PCWSTR = w!("OstroSubory");
const MSG_NEWS: u32 = WM_APP + 1;
/// Časovač panela, ktorý sa má znova prečítať. Druhý panel má číslo o jedno vyššie.
const T_READ: usize = 1;
const T_TRIM: usize = 3;
/// Správa dole po chvíli zmizne.
const T_TOAST: usize = 4;
/// Ostrov sa raz za sekundu dozvie, ako ďaleko je práca.
const T_ISLAND: usize = 5;
/// Snímky počas ťahania a ponuky Windows.
const T_LOOP: usize = 6;

/// Druhy správ cez `WM_COPYDATA`: nový vzhľad a jazyk, otvoriť cestu.
const LOOK: usize = 0x4f53_4c4b;
const OPEN: usize = 0x4f53_4f50;
/// Správy ostrovu: priebeh práce a súbory na policu.
pub const PROGRESS: usize = 0x4f53_5052;
pub const SHELF: usize = 0x4f53_5348;

/// Okno, ktorému vlákna na pozadí hlásia výsledok. 0 = ešte neexistuje, vtedy si ho okno vyzdvihne samo.
static TO: AtomicIsize = AtomicIsize::new(0);

thread_local!(static MANAGER: RefCell<Option<Manager>> = const { RefCell::new(None) });

fn with<T>(f: impl FnOnce(&mut Manager) -> T) -> Option<T> {
    MANAGER.with(|a| a.try_borrow_mut().ok()?.as_mut().map(f))
}

// --- Spojenie s ostrovom ---

pub fn running() -> Option<HWND> {
    unsafe { FindWindowW(CLASS, None) }.ok()
}

fn island() -> Option<HWND> {
    unsafe { FindWindowW(w!("OstroView"), None) }.ok()
}

/// Pošle súbory na policu, bez bežiaceho ostrova ich tam zapíše rovno.
pub fn shelve(files: &[PathBuf]) -> std::io::Result<()> {
    let text = files.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("\n");
    if island().is_some_and(|h| send(h, SHELF, &text)) { Ok(()) } else { crate::files::Shelf::load().add(files.to_vec()) }
}

pub fn island_runs() -> bool {
    island().is_some()
}

/// Čo správca práve robí, na zavretý ostrov.
#[derive(PartialEq, Debug)]
pub struct Doing {
    text: String,
    /// Hotové percentá, `None` = veľkosť sa ešte zisťuje.
    part: Option<u32>,
    pause: bool,
    ask: bool,
}

impl Doing {
    /// Tri riadky z `tell_island`.
    pub fn parse(s: &str) -> Option<Self> {
        let mut l = s.lines();
        let (how, part, text) = (l.next()?, l.next()?.parse().ok(), l.next()?.into());
        Some(Self { text, part, pause: how == "pause", ask: how == "ask" })
    }

    pub fn pill(&self) -> Pill<'_> {
        let (color, text) = match () {
            _ if self.ask => (ORANGE, tr("Čaká na teba")),
            _ if self.pause => (GREEN, tr("Pozastavené")),
            _ => (GREEN, &*self.text),
        };
        Pill { icon: icons::FOLDER, color, text, clock: self.part.filter(|_| !self.ask).map(|p| format!("{p} %")) }
    }
}

fn send(h: HWND, what: usize, text: &str) -> bool {
    let d = COPYDATASTRUCT { dwData: what, cbData: text.len() as u32, lpData: text.as_ptr() as _ };
    let mut r = 0usize;
    let lp = LPARAM(&raw const d as isize);
    unsafe { SendMessageTimeoutW(h, WM_COPYDATA, WPARAM(0), lp, SMTO_ABORTIFHUNG, 300, Some(&mut r)) };
    r == 1
}

/// Iba čo správca potrebuje, v nastaveniach je aj poloha a kľúč pre mobil.
fn looks(s: &Settings) -> Settings {
    Settings { language: s.language, skin: s.skin, skins: s.skins, ..Default::default() }
}

/// Ostrov zmenil nastavenia, otvorený správca sa hneď prispôsobí.
pub fn dress(s: &Settings) {
    if let Some(h) = running() {
        send(h, LOOK, &looks(s).to_text());
    }
}

/// Ukáže správcu, prípadne v ňom otvorí `path`. Bežiacemu ju iba odovzdá.
pub fn open(path: &str) -> std::io::Result<()> {
    if let Some(h) = running() {
        let mut pid = 0;
        unsafe {
            GetWindowThreadProcessId(h, Some(&mut pid));
            let _ = AllowSetForegroundWindow(pid);
        }
        if send(h, OPEN, path) {
            return Ok(());
        }
    }
    let mut c = std::process::Command::new(std::env::current_exe()?);
    let child = c.arg("--subory").args((!path.is_empty()).then_some(path)).spawn()?;
    unsafe { _ = AllowSetForegroundWindow(child.id()) };
    Ok(())
}

// --- Práca na pozadí ---

pub struct Drive {
    pub path: PathBuf,
    pub name: String,
    pub free: u64,
    pub total: u64,
}

enum News {
    /// Karta, číslo čítania, výsledok a ako dlho trval.
    List(u64, u64, std::result::Result<Listing, String>, Duration),
    Drives(Vec<Drive>),
    Say(String),
    /// Číslo náhľadu a čo sa z neho prečítalo.
    Look(u64, crate::preview::Loaded),
    /// Server chce heslo alebo súhlas.
    Ask(remote::Prompt),
    /// Odkaz viedol na priečinok.
    Go(u64, PathBuf),
    /// Premenovanie alebo nový priečinok, `Err` je dôvod, prečo sa to nepodarilo.
    Named {
        deed: Deed,
        dir: PathBuf,
        old: OsString,
        new: String,
        r: std::result::Result<(), String>,
    },
}

fn tell(tx: &Sender<News>, n: News) {
    let _ = tx.send(n);
    let to = TO.load(SeqCst);
    if to != 0 {
        unsafe { _ = PostMessageW(Some(HWND(to as _)), MSG_NEWS, WPARAM(0), LPARAM(0)) };
    }
}

fn space(p: &Path) -> Option<(u64, u64)> {
    let (mut free, mut total) = (0, 0);
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(p), Some(&mut free), Some(&mut total), None) }.ok()?;
    Some((free, total))
}

fn drives() -> Vec<Drive> {
    let bits = unsafe { GetLogicalDrives() };
    let one = |i: u8| {
        let letter = (b'A' + i) as char;
        let path = PathBuf::from(format!("{letter}:\\"));
        let mut name = [0u16; 64];
        let r =
            unsafe { GetVolumeInformationW(&HSTRING::from(path.as_path()), Some(&mut name), None, None, None, None) };
        let name = String::from_utf16_lossy(&name[..name.iter().position(|c| *c == 0).unwrap_or(0)]);
        let name = if name.is_empty() { format!("{letter}:") } else { format!("{name} ({letter}:)") };
        // Mechanika bez média sa neukáže.
        let (free, total) = r.ok().and_then(|_| space(&path))?;
        Some(Drive { path, name, free, total })
    };
    (0..26).filter(|i| bits & 1 << i != 0).filter_map(one).collect()
}

/// Cieľ odkazu `.lnk` bez hľadania, ak sa presunul.
fn link_target(p: &Path) -> Option<PathBuf> {
    unsafe {
        let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        l.cast::<IPersistFile>().ok()?.Load(&HSTRING::from(p), STGM_READ).ok()?;
        let mut buf = [0u16; 1024];
        l.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
        let n = buf.iter().position(|c| *c == 0)?;
        (n > 0).then(|| String::from_utf16_lossy(&buf[..n]).into())
    }
}

/// Otvorí súbor tak ako dvojklik v Prieskumníkovi, chybu ukáže Windows.
fn launch(p: PathBuf, tab: u64, tx: Sender<News>) {
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let p = match archive::to_temp(&p, || true) {
            // Archív v archíve.
            Ok(t) if t != p && archive::known(&t) => return tell(&tx, News::Go(tab, t)),
            Ok(t) => t,
            Err(e) => return tell(&tx, News::Say(e)),
        };
        let link = p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
        match link.then(|| link_target(&p)).flatten().filter(|t| t.is_dir()) {
            Some(dir) => tell(&tx, News::Go(tab, dir)),
            None => {
                // Ostatné chyby ukáže Windows sám.
                if let Err(e) = shell::execute(&p, PCWSTR::null(), 0)
                    && e.code() == E_INVALIDARG
                {
                    tell(&tx, News::Say(e.message()));
                }
            }
        }
        CoUninitialize();
    });
}

/// Priečinky používateľa, ktoré majú vlastný názov a ikonu.
fn known_folders() -> Vec<(PathBuf, &'static str, &'static str)> {
    let one = |(id, name, icon): (&windows::core::GUID, _, _)| unsafe {
        let s = SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, None).ok()?;
        let path = s.to_string();
        CoTaskMemFree(Some(s.0.cast()));
        Some((PathBuf::from(path.ok()?), name, icon))
    };
    [
        (&FOLDERID_Profile, "Domov", icons::HOME),
        (&FOLDERID_Desktop, "Plocha", icons::DESKTOP),
        (&FOLDERID_Downloads, "Stiahnuté", icons::DOWNLOAD),
        (&FOLDERID_Documents, "Dokumenty", icons::PAGE),
        (&FOLDERID_Pictures, "Obrázky", icons::IMAGE),
        (&FOLDERID_Music, "Hudba", icons::MUSIC),
        (&FOLDERID_Videos, "Videá", icons::VIDEO),
    ]
    .into_iter()
    .filter_map(one)
    .collect()
}

pub fn same(a: &Path, b: &Path) -> bool {
    a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
}

// --- Okno ---

pub struct Pane {
    pub tabs: Vec<Tab>,
    pub cur: usize,
    pub strip: Strip,
    /// Zmena je ohlásená a časovač čaká, kým sa priečinok ukľudní.
    waits: bool,
    /// Ako dlho trvalo posledné čítanie, veľký priečinok sa nesmie čítať stále dookola.
    took: Duration,
}

impl Pane {
    pub fn tab(&self) -> &Tab {
        &self.tabs[self.cur]
    }

    fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.cur]
    }

    /// Cesta zvonka: karta, ktorá ju už má otvorenú, alebo nová s číslom `id`.
    fn bring(&mut self, id: u64, dir: PathBuf, name: Option<OsString>) {
        self.cur = self.tabs.iter().position(|t| t.find.is_none() && same(&t.path, &dir)).unwrap_or_else(|| {
            self.tabs.push(Tab::new(id, dir.clone(), self.tabs[self.cur].sort));
            self.tabs.len() - 1
        });
        self.tab_mut().go(dir, name);
    }
}

/// Ponuka pod cestou: nedávne priečinky alebo disky.
pub struct Popup {
    pub pane: usize,
    pub items: Vec<(&'static str, String, PathBuf)>,
    pub sel: usize,
}

/// Ponuka po pravom kliknutí. Kreslí ju správca sám, preto sa ukáže hneď; ponuka Windows čaká na cudzie rozšírenia.
pub struct Context {
    /// Miesto kliknutia v okne a na obrazovke.
    pub at: (f32, f32),
    pub screen: POINT,
    /// Skratky z `COMMANDS`, `-` je čiara a prázdny text ponuka Windows.
    pub rows: Vec<&'static str>,
    pub sel: usize,
    /// Na čo sa kliklo. Ak sa to medzitým zmenilo, príkaz sa nespustí.
    pub dir: PathBuf,
    pub picked: Vec<PathBuf>,
}

/// Čo sa v paneli píše.
#[derive(Clone, PartialEq, Debug)]
pub enum Goal {
    Path,
    /// Nový názov tohto riadka.
    Name(OsString),
    Filter,
}

pub struct Edit {
    pub pane: usize,
    pub goal: Goal,
    pub line: Line,
    /// Ponuky k písanej ceste a ktorá je vybratá šípkami.
    pub hints: Vec<String>,
    pub sel: Option<usize>,
}

impl Edit {
    pub fn new(pane: usize, goal: Goal, line: Line) -> Self {
        Self { pane, goal, line, hints: Vec::new(), sel: None }
    }
}

/// Paleta príkazov: čo je v nej napísané a vybratý riadok.
pub struct Palette {
    pub line: Line,
    pub sel: usize,
}

/// Všetky príkazy a ich skratky. Paleta iba stlačí skratku, príkaz tak nikdy nerobí niečo iné než klávesy.
pub const COMMANDS: [(&str, &str); 60] = [
    ("Kopírovať cestu", "Ctrl+Shift+C"),
    ("Vlastnosti", "Alt+Enter"),
    ("Otvoriť", "Enter"),
    ("Náhľad súboru", "F3"),
    ("Hľadať súbory", "Alt+F7"),
    ("Filtrovať priečinok", "Ctrl+F"),
    ("Ukázať výsledok v jeho priečinku", "Ctrl+Enter"),
    ("Premenovať", "F2"),
    ("Hromadne premenovať", "Ctrl+M"),
    ("Upraviť", "F4"),
    ("Kopírovať do priečinka", "F5"),
    ("Presunúť do priečinka", "F6"),
    ("Nový priečinok", "F7"),
    ("Zabaliť do archívu", "Alt+F5"),
    ("Rozbaliť archív", "Alt+F9"),
    ("Porovnať priečinky v paneloch", "Alt+F3"),
    ("Synchronizovať rozdiely", "Alt+F6"),
    ("Nájsť duplicity", "Alt+F8"),
    ("Označiť kópie okrem jednej", "Ctrl+Shift+A"),
    ("Miesto na disku", "Alt+F10"),
    ("Vypočítať alebo overiť kontrolné súčty", "Ctrl+K"),
    ("Rozdeliť súbor na časti", "Ctrl+Shift+J"),
    ("Spojiť časti súboru", "Ctrl+J"),
    ("Zmazať do Koša", "F8"),
    ("Zmazať natrvalo", "Shift+F8"),
    ("Vrátiť z Koša", "Ctrl+Shift+R"),
    ("Vysypať Kôš", "Ctrl+Shift+E"),
    ("Vrátiť poslednú zmenu", "Ctrl+Z"),
    ("Kopírovať do schránky", "Ctrl+C"),
    ("Vystrihnúť do schránky", "Ctrl+X"),
    ("Vložiť zo schránky", "Ctrl+V"),
    ("Pridať na policu", "Ctrl+P"),
    ("Označiť všetko", "Ctrl+A"),
    ("Otočiť výber", "Num *"),
    ("Nová karta", "Ctrl+T"),
    ("Zavrieť kartu", "Ctrl+W"),
    ("Ďalšia karta", "Ctrl+Tab"),
    ("Napísať cestu", "Ctrl+L"),
    ("Nedávne priečinky", "Alt+Down"),
    ("Vybrať disk", "Alt+F1"),
    ("Tento počítač", "Alt+Home"),
    ("Kôš", "Alt+End"),
    ("Pripojiť k serveru", "Ctrl+N"),
    ("Pridať medzi obľúbené alebo odobrať", "Ctrl+D"),
    ("Späť", "Alt+Left"),
    ("Dopredu", "Alt+Right"),
    ("O úroveň vyššie", "Backspace"),
    ("Obnoviť", "Ctrl+R"),
    ("Skryté súbory", "Ctrl+H"),
    ("Mriežka s náhľadmi", "Ctrl+G"),
    ("Bočný panel", "Ctrl+B"),
    ("Dva panely", "F9"),
    ("Vymeniť panely", "Ctrl+U"),
    ("Druhý panel", "Tab"),
    ("Otvoriť priečinok vo vedľajšom paneli", "Ctrl+Right"),
    ("Zoradiť podľa názvu", "Ctrl+F3"),
    ("Zoradiť podľa typu", "Ctrl+F4"),
    ("Zoradiť podľa času", "Ctrl+F5"),
    ("Zoradiť podľa veľkosti", "Ctrl+F6"),
    ("Zavrieť okno", "Alt+F4"),
];

/// Príkazy, ktoré majú v názve alebo skratke všetky napísané slová.
pub fn commands(text: &str) -> Vec<usize> {
    let text = text.to_lowercase();
    let fits = |c: &(&'static str, &str)| {
        let name = format!("{} {}", tr(c.0), c.1).to_lowercase();
        text.split_whitespace().all(|w| name.contains(w))
    };
    (0..COMMANDS.len()).filter(|&i| fits(&COMMANDS[i])).collect()
}

/// Kláves zo zápisu ako `Ctrl+F3` a či sú k nemu Ctrl, Shift a Alt.
fn shortcut(s: &str) -> Option<(VIRTUAL_KEY, bool, bool, bool)> {
    let name = s.rsplit('+').next()?;
    let key = match name {
        "Enter" => VK_RETURN,
        "Backspace" => VK_BACK,
        "Tab" => VK_TAB,
        "Left" => VK_LEFT,
        "Right" => VK_RIGHT,
        "Down" => VK_DOWN,
        "Home" => VK_HOME,
        "End" => VK_END,
        "Num *" => VK_MULTIPLY,
        _ => match name.strip_prefix('F').and_then(|n| n.parse::<u16>().ok()) {
            Some(n) => VIRTUAL_KEY(VK_F1.0 + n - 1),
            None => VIRTUAL_KEY(name.bytes().next().filter(|b| name.len() == 1 && b.is_ascii_uppercase())?.into()),
        },
    };
    Some((key, s.contains("Ctrl+"), s.contains("Shift+"), s.contains("Alt+")))
}

pub struct Manager {
    pub hwnd: HWND,
    pub g: Gfx,
    pub surf: Surface,
    pub ui: Ui,
    pub icons: Icons,
    pub th: Theme,
    pub k: f32,
    /// V pixeloch.
    pub size: (u32, u32),
    pub max: bool,
    pub panes: [Pane; 2],
    pub active: usize,
    pub dual: bool,
    pub side: bool,
    pub hidden: bool,
    pub grid: bool,
    pub known: Vec<(PathBuf, &'static str, &'static str)>,
    stars: Option<Vec<PathBuf>>,
    pub recent: Vec<PathBuf>,
    pub drives: Vec<Drive>,
    pub popup: Option<Popup>,
    pub context: Option<Context>,
    pub edit: Option<Edit>,
    pub palette: Option<Palette>,
    pub pc: Option<pc::Pc>,
    /// Okno otvorené iba na výber pre dialóg Windows.
    pub pick: Option<picking::Pick>,
    /// Náhľad cez celé okno.
    pub look: Option<Preview>,
    pub work: Work,
    /// Ťahaný posuvník a kde v ňom myš drží.
    drag: Option<(usize, f32)>,
    /// Stlačené tlačidlo v titulku.
    press: Option<Act>,
    /// Karta a riadok posledného obyčajného kliknutia, Ctrl+klik ho pridá do výberu.
    clicked: (u64, usize),
    typed: (String, Instant),
    still: bool,
    dirty: bool,
    last: Instant,
    /// Počítadlo kariet a čítaní.
    next: u64,
    tx: Sender<News>,
    rx: Receiver<News>,
}

/// Telo procesu, `path` je priečinok alebo súbor, ktorý sa má ukázať.
pub fn serve(path: Option<String>) {
    let path = path.unwrap_or_default();
    unsafe {
        let _ = OleInitialize(None);
        // Z dvojkliku by proces stál v otváranom priečinku a ten by sa nedal zmazať.
        let _ = std::env::set_current_dir(crate::apps::system_dir());
        let one = CreateMutexW(None, false, w!("Local\\OstroSuboryJedinaInstancia"));
        if one.is_ok() && GetLastError() == ERROR_ALREADY_EXISTS {
            // Druhé kliknutie mohlo prísť skôr, než sa prvé okno stihlo ukázať.
            for _ in 0..40 {
                if running().is_some() {
                    let _ = open(&path);
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            return;
        }
    }
    if let Err(e) = run(&path, None) {
        let t = HSTRING::from(tf("Správcu súborov sa nepodarilo otvoriť: {}", &[&e.message()]));
        unsafe { MessageBoxW(None, &t, w!("Ostro"), MB_ICONWARNING | MB_SETFOREGROUND) };
    }
}

/// Telo procesu na výber pre dialóg Windows. Môže ich bežať viac, nič neukladá.
pub fn serve_pick(dialog: HWND) {
    let Some(target) = crate::pick::find(dialog) else { return };
    unsafe {
        let _ = OleInitialize(None);
        let _ = std::env::set_current_dir(crate::apps::system_dir());
    }
    if let Err(e) = run("", Some(picking::Pick::new(target))) {
        eprintln!("výber: {e}");
    }
}

fn run(path: &str, pick: Option<picking::Pick>) -> Result<()> {
    unsafe {
        let set = Settings::load();
        let saved = Saved::parse(&settings::read(SAVED));
        let known = known_folders();
        let (tx, rx) = channel();
        let t = tx.clone();
        remote::on_ask(move |p| tell(&t, News::Ask(p)));
        let mut next = 0;
        let mut id = || {
            next += 1;
            next
        };
        let home = known.first().map_or_else(|| PathBuf::from("C:\\"), |k| k.0.clone());
        let mut panes = [0, 1].map(|i| {
            let mut tabs: Vec<Tab> = saved.tabs[i].iter().map(|(p, s)| Tab::new(id(), p.clone(), *s)).collect();
            if tabs.is_empty() {
                tabs.push(Tab::new(id(), if i == 0 { home.clone() } else { root(&home).into() }, SORT));
            }
            Pane { tabs, cur: saved.front[i], strip: Strip::default(), waits: false, took: Duration::ZERO }
        });
        let active = if saved.dual { saved.active } else { 0 };
        if let Some((dir, name)) = target(path, &home) {
            panes[active].bring(id(), dir, name);
        }
        // Priečinky sa čítajú, kým sa pripravuje okno a grafika.
        for p in panes.iter_mut().take(1 + usize::from(saved.dual)) {
            next += 1;
            start_reading(p.tab_mut(), next, saved.hidden, true, pick.as_ref().map_or("", |p| p.mask()), &tx);
        }
        let t = tx.clone();
        std::thread::spawn(move || {
            tell(&t, News::Drives(drives()));
            archive::clean_temp(false);
        });

        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let icon = icon_of(FILES_ICO, 32);
        let class = if pick.is_some() { crate::pick::CLASS } else { CLASS };
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: icon,
            hIconSm: icon,
            lpszClassName: class,
            ..Default::default()
        });
        let r = first_place(saved.window, (1240.0, 780.0));
        let hwnd = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            class,
            w!("Ostro"),
            // Bez systémovej ponuky, inak by pri priehľadnej téme spod vlastných tlačidiel presvitali pôvodné.
            WS_OVERLAPPEDWINDOW & !WS_SYSMENU,
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            None,
            None,
            Some(inst),
            None,
        )?;
        // Rám okna sa počíta nanovo, až keď ho o to niekto požiada.
        let same = SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED;
        SetWindowPos(hwnd, None, 0, 0, 0, 0, same)?;
        let mut c = RECT::default();
        GetClientRect(hwnd, &mut c)?;
        let size = (c.right.max(1) as u32, c.bottom.max(1) as u32);
        let (g, surf) = canvas(hwnd, size)?;
        let mut m = Manager {
            hwnd,
            surf,
            g,
            ui: Ui::default(),
            icons: Icons::new(hwnd, MSG_NEWS),
            th: set.theme_of(settings::FILES),
            k: GetDpiForWindow(hwnd) as f32 / 96.0,
            size,
            max: false,
            panes,
            active,
            dual: saved.dual,
            side: saved.side,
            hidden: saved.hidden,
            grid: saved.grid,
            known,
            stars: saved.stars,
            recent: saved.recent,
            drives: Vec::new(),
            popup: None,
            context: None,
            edit: None,
            palette: None,
            pc: None,
            pick,
            look: None,
            work: Work::new(hwnd),
            drag: None,
            press: None,
            clicked: (0, 0),
            typed: (String::new(), Instant::now()),
            still: !settings::animations(),
            dirty: true,
            last: Instant::now(),
            next,
            tx,
            rx,
        };
        TO.store(hwnd.0 as isize, SeqCst);
        m.wait(Duration::from_millis(120));
        m.wear();
        m.title();
        m.frame();
        MANAGER.set(Some(m));
        work::accept(hwnd);
        let _ = ShowWindow(hwnd, if saved.max { SW_SHOWMAXIMIZED } else { SW_SHOWNORMAL });
        let _ = SetForegroundWindow(hwnd);
        if with(|m| m.pick.is_some()) == Some(true) {
            // shortcut: počas výberu je navrchu, inak by ho dialóg prekryl, ak Windows nedá popredie.
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
            SetTimer(Some(hwnd), picking::T_PICK, 150, None);
        }
        pump();
        MANAGER.take();
        archive::clean_temp(true);
    }
    Ok(())
}

/// Priehľadnosť okna na pozadí, ktoré rozmaže Windows.
pub fn alpha(th: &Theme) -> f32 {
    if th.glass { th.alpha.min(0.62) } else { th.alpha }
}

/// Okno podľa témy: rám, svetlý alebo tmavý režim a rozmazané pozadie.
pub fn dress_window(h: HWND, th: &Theme) {
    let bg = th.bg;
    let dark = BOOL::from(0.3 * bg.r + 0.59 * bg.g + 0.11 * bg.b < 0.5);
    let color = |c: Color| {
        let b = |x: f32| (x * 255.0).round() as u32;
        COLORREF(b(c.r) | b(c.g) << 8 | b(c.b) << 16)
    };
    const DWMWA_COLOR_DEFAULT: COLORREF = COLORREF(0xffff_ffff);
    let edge = th.edge.filter(|e| e.1 > 0.0).map_or(DWMWA_COLOR_DEFAULT, |e| color(e.0));
    let through = alpha(th) < 1.0;
    let back = if through { DWMSBT_TRANSIENTWINDOW } else { DWMSBT_NONE };
    let m = if through { -1 } else { 0 };
    let margins = MARGINS { cxLeftWidth: m, cxRightWidth: m, cyTopHeight: m, cyBottomHeight: m };
    unsafe {
        let _ = DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE, (&raw const dark).cast(), 4);
        let _ = DwmSetWindowAttribute(h, DWMWA_BORDER_COLOR, (&raw const edge).cast(), 4);
        let _ = DwmSetWindowAttribute(h, DWMWA_SYSTEMBACKDROP_TYPE, (&raw const back).cast(), 4);
        let _ = DwmExtendFrameIntoClientArea(h, &margins);
    }
}

/// Celé okno plynulo prekreslí iba grafická karta.
fn canvas(hwnd: HWND, size: (u32, u32)) -> Result<(Gfx, Surface)> {
    let g = Gfx::new(true)?;
    let s = Surface::new(&g, hwnd, size.0, size.1)?;
    Ok((g, s))
}

/// V pokoji vlákno spí, zobudí ho správa alebo zmena v otvorenom priečinku.
fn pump() {
    let mut m = MSG::default();
    loop {
        unsafe {
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                if m.message == WM_QUIT {
                    return;
                }
                if with(|mgr| mgr.editor_message(&m)).unwrap_or(false) {
                    continue;
                }
                if m.message == WM_RBUTTONUP && with(|mgr| mgr.is_editor(m.hwnd)).unwrap_or(false) {
                    crate::editor::menu(m.hwnd, &|f| _ = with(|mgr| f(&mgr.g, &mgr.th)));
                    continue;
                }
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
            if with(|m| m.step()).unwrap_or(false) {
                continue;
            }
            let watched = with(|m| m.watched()).unwrap_or_default();
            let handles: Vec<HANDLE> = watched.iter().map(|w| w.1).collect();
            let wait = with(|m| m.pulse()).unwrap_or(INFINITE);
            let r = MsgWaitForMultipleObjectsEx(Some(&handles), wait, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            if let Some((pane, _)) = watched.get(r.0.wrapping_sub(WAIT_OBJECT_0.0) as usize) {
                with(|m| m.changed(*pane));
            }
        }
    }
}

/// Klávesy v písanom texte.
pub(crate) fn line_key(hwnd: HWND, l: &mut Line, key: VIRTUAL_KEY, ctrl: bool, shift: bool) {
    let end = l.text.len();
    match key {
        VK_LEFT => l.step(true, ctrl, shift),
        VK_RIGHT => l.step(false, ctrl, shift),
        VK_HOME => l.jump(0, shift),
        VK_END => l.jump(end, shift),
        VK_BACK => l.delete(true, ctrl),
        VK_DELETE => l.delete(false, ctrl),
        VK_A if ctrl => (l.anchor, l.caret) = (0, end),
        VK_V if ctrl => l.insert(&clips::to_paste(hwnd)),
        VK_C | VK_X if ctrl => {
            let r = l.picked();
            if !r.is_empty() && clips::copy_text(hwnd, &l.text[r].iter().collect::<String>()).is_ok() && key == VK_X {
                l.insert("");
            }
        }
        _ => {}
    }
}

/// Kam vedie cesta zvonka: priečinok a prípadne súbor v ňom.
fn target(path: &str, from: &Path) -> Option<(PathBuf, Option<OsString>)> {
    // Hotovú cestu (z dvojkliku vo Windows) nemeniť, `%TEMP%` môže byť aj názov priečinka.
    let real = Some(PathBuf::from(path)).filter(|p| p.is_absolute() && p.exists());
    let p = real.or_else(|| typed_path(path, from))?;
    match p.parent() {
        // Archív sa otvorí ako priečinok.
        Some(dir) if p.is_file() && !archive::known(&p) => Some((dir.into(), p.file_name().map(Into::into))),
        _ => Some((p, None)),
    }
}

/// Uložené miesto okna, ak je stále na niektorom monitore, inak stred hlavného.
pub fn first_place(saved: Option<[i32; 4]>, size: (f32, f32)) -> RECT {
    let r = saved.map(|[l, t, r, b]| RECT { left: l, top: t, right: r, bottom: b });
    let a = work_area(&r.unwrap_or_default());
    if let Some(r) = r
        && r.left < a.right - 60
        && r.right > a.left + 60
        && r.top >= a.top - 8
        && r.top < a.bottom - 60
    {
        return r;
    }
    let k = unsafe { GetDpiForSystem() } as f32 / 96.0;
    let (w, h) = (((size.0 * k) as i32).min(a.right - a.left), ((size.1 * k) as i32).min(a.bottom - a.top));
    let (x, y) = ((a.left + a.right - w) / 2, (a.top + a.bottom - h) / 2);
    RECT { left: x, top: y, right: x + w, bottom: y + h }
}

/// Prečíta priečinok na vlákne. Ak sú riadky známe, iba ich nanovo zoradí.
/// `watch` = zmeny v ňom sa majú aj sledovať.
fn start_reading(t: &mut Tab, job: u64, hidden: bool, watch: bool, mask: &str, tx: &Sender<News>) {
    let hidden = hidden || t.find.as_ref().is_some_and(|f| f.shows_hidden());
    if let Some(f) = &mut t.find {
        let view = View { sort: t.sort, hidden, filter: t.filter.clone(), mask: mask.into() };
        if t.state != State::Unread && f.on {
            // Vlákno zoradí výsledky po novom samo. Keď skončí, prečítajú sa ešte raz.
            *f.view.lock().unwrap() = Some(view);
            t.stale = true;
            return;
        }
        if t.state == State::Unread {
            (t.job, t.state, t.busy, t.stale) = (job, State::Reading, true, false);
            let (hunt, id, tx) = (f.start(&t.path, view), t.id, tx.clone());
            let view = f.view.clone();
            std::thread::spawn(move || hunting(&hunt, &view, id, job, &tx));
            return;
        }
    }
    t.job = job;
    let rows = (t.state == State::Ready && !t.stale && !t.busy).then(|| t.rows.clone());
    t.busy = rows.is_none();
    if t.state != State::Ready {
        t.state = State::Reading;
    }
    t.stale = false;
    let bin = bin::is(&t.path);
    // Kôš nie je na jednom disku, voľné miesto sa pri ňom neukazuje.
    let far = bin || remote::is(&t.path);
    match &t.watch {
        // Pred čítaním, aby sa nestratila zmena, ktorá príde počas neho.
        Some(w) if rows.is_none() => w.again(),
        _ => {}
    }
    let (id, path, sort, tx) = (t.id, t.path.clone(), t.sort, tx.clone());
    let (filter, mask) = (t.filter.clone(), mask.to_string());
    let results = t.find.as_ref().map(|f| (f.seek.clone(), t.rows.clone()));
    let watch = watch && (bin || !far) && t.watch.is_none() && results.is_none();
    std::thread::spawn(move || {
        let from = Instant::now();
        let fresh = rows.is_none();
        let watched = || if bin { bin::watched() } else { Some(path.clone()) };
        let watch = (fresh && watch).then(watched).flatten().and_then(|d| Watch::new(&d));
        let again = || match results {
            Some((seek, r)) => Ok(find::recheck(&seek, &path, &r)),
            None => read(&path),
        };
        let list = rows.map_or_else(|| again().map(Arc::new), Ok).map(|rows| Listing {
            order: order(&rows, sort, hidden, &filter, &mask),
            rows,
            free: if fresh && !far { space(&path).map(|s| s.0) } else { None },
            watch,
            more: false,
        });
        tell(&tx, News::List(id, job, list.map_err(|e| explain(&e)), from.elapsed()));
    });
}

/// Prehľadáva na všetkých jadrách a priebežne posiela, čo sa našlo.
fn hunting(hunt: &Arc<Hunt>, view: &Mutex<Option<View>>, id: u64, job: u64, tx: &Sender<News>) {
    let n = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8);
    let h = hunt.clone();
    let all = std::thread::spawn(move || h.run(n));
    let mut set = view.lock().unwrap().clone().expect("zoradenie výsledkov");
    let (mut told, mut last, mut took) = (0, Instant::now(), Duration::ZERO);
    loop {
        let done = all.is_finished();
        // Triedenie veľa výsledkov trvá, nesmie brať čas hľadaniu.
        let due = last.elapsed() > (took * 5).max(Duration::from_millis(if told == 0 { 0 } else { 200 }));
        let new = hunt.rows.lock().unwrap().len();
        let now = view.lock().unwrap().clone().unwrap_or(set.clone());
        if done || due && (new != told || now != set || hunt.grows()) {
            let from = Instant::now();
            let mut rows = hunt.rows.lock().unwrap();
            let rows = Arc::new(if done { std::mem::take(&mut *rows) } else { rows.clone() });
            (told, set) = (rows.len(), now);
            let order = order(&rows, set.sort, set.hidden, &set.filter, &set.mask);
            let list = Listing { order, rows, free: None, watch: None, more: !done };
            (took, last) = (from.elapsed(), Instant::now());
            tell(tx, News::List(id, job, Ok(list), took));
        }
        if done {
            return;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

impl Manager {
    // --- Priečinky ---

    pub fn shown(&self) -> usize {
        1 + usize::from(self.dual)
    }

    /// Výška riadka zoznamu alebo radu dlaždíc v pixeloch.
    pub fn row(&self) -> f64 {
        let row = if self.grid { crate::manager_ui::TILE.1 } else { crate::manager_ui::ROW };
        (row * self.k).round() as f64
    }

    /// Dlaždice v paneli: koľko vedľa seba a aká je jedna široká v pixeloch.
    pub fn cells(&self, pane: usize) -> (usize, f64) {
        let width = self.places().1[pane].as_ref().map_or(0.0, |p| self.pixels(p.list).2 as f64);
        if !self.grid {
            return (1, width);
        }
        // Vpravo ostáva miesto na posuvník.
        let room = (width - 14.0 * self.k as f64).max(1.0);
        let n = ((room / (crate::manager_ui::TILE.0 * self.k) as f64) as usize).max(1);
        (n, room / n as f64)
    }

    /// Počet dlaždíc vedľa seba sa mení so šírkou panela, potrebuje ho posúvanie aj klávesy.
    pub fn fit(&mut self) {
        for pane in 0..self.shown() {
            let wide = self.cells(pane).0;
            self.panes[pane].tabs.iter_mut().for_each(|t| t.wide = wide);
        }
    }

    fn view(&self, pane: usize) -> f64 {
        self.places().1[pane].as_ref().map_or(0.0, |p| self.pixels(p.list).3 as f64)
    }

    pub fn stars(&self) -> Vec<PathBuf> {
        self.stars.clone().unwrap_or_else(|| self.known.iter().map(|k| k.0.clone()).collect())
    }

    /// Prečíta kartu, ktorá je v paneli vpredu.
    fn load(&mut self, pane: usize) {
        self.next += 1;
        let (job, hidden) = (self.next, self.hidden);
        let p = &mut self.panes[pane];
        p.waits = false;
        p.strip.stale();
        // Sledovaný priečinok by sa nedal presunúť ani zmazať.
        let watch = !self.work.queue.holds(&p.tab().path);
        start_reading(p.tab_mut(), job, hidden, watch, self.pick.as_ref().map_or("", |p| p.mask()), &self.tx);
        if !self.panes.iter().flat_map(|p| &p.tabs).any(|t| archive::split(&t.path).is_some()) {
            archive::forget();
        }
        if !self.panes.iter().flat_map(|p| &p.tabs).any(|t| remote::is(&t.path)) {
            remote::forget();
        }
        self.dirty = true;
        // Malý priečinok je prečítaný skôr, než by sa stihla ukázať prázdna strana.
        if self.panes[pane].tab().state != State::Ready {
            self.wait(Duration::from_millis(50));
        }
        self.title();
    }

    /// Počká, kým sa prečítajú viditeľné priečinky, najviac však `max`.
    fn wait(&mut self, max: Duration) {
        let end = Instant::now() + max;
        while self.panes[..self.shown()].iter().any(|p| p.tab().state == State::Reading) {
            let Ok(n) = self.rx.recv_timeout(end.saturating_duration_since(Instant::now())) else { return };
            self.news(n);
        }
    }

    fn news(&mut self, n: News) {
        self.dirty = true;
        match n {
            News::Drives(d) => self.drives = d,
            News::Say(text) => self.toast(text, false),
            News::Ask(p) => self.ask_server(p),
            News::Look(job, l) => self.loaded(job, l),
            News::Named { deed, dir, old, new, r } => self.named(deed, dir, old, new, r),
            News::Go(tab, to) => {
                // „Sťahujem“ a „Rozbaľujem“ už neplatí.
                self.work.toast = None;
                if let Some(i) = (0..2).find(|&i| self.panes[i].tab().id == tab) {
                    self.visit(i, to);
                }
            }
            News::List(tab, job, list, took) => {
                let Some(i) = (0..2).find(|&i| self.panes[i].tabs.iter().any(|t| t.id == tab)) else { return };
                let (row, view) = (self.row(), self.view(i));
                let p = &mut self.panes[i];
                let front = p.tab().id == tab;
                let Some(t) = p.tabs.iter_mut().find(|t| t.id == tab && t.job == job) else { return };
                let first = t.state != State::Ready;
                t.busy = false;
                // Hľadanie práve samo dobehlo, nezastavil ho používateľ.
                let mut ended = false;
                match list {
                    Ok(mut l) => {
                        t.busy = l.more;
                        if let Some(f) = &mut t.find {
                            ended = f.on
                                && !l.more
                                && matches!(*f.seek, Seek::Files(_))
                                && f.hunt.as_ref().is_some_and(|h| !h.stopped());
                            f.on = l.more;
                        }
                        l.watch.take_if(|_| self.work.queue.holds(&t.path));
                        t.set(l);
                        if first {
                            t.reveal(row, view, false);
                            let path = t.path.clone();
                            self.recent.retain(|r| !same(r, &path));
                            if !bin::is(&path) {
                                self.recent.insert(0, path);
                            }
                            self.recent.truncate(RECENT);
                        } else if self.edit.as_ref().is_some_and(|e| e.pane == i && e.goal == Goal::Filter) {
                            t.reveal(row, view, false);
                        } else {
                            t.scroll_to(t.top, row, view, true);
                        }
                    }
                    Err(e) => {
                        (t.rows, t.order) = Default::default();
                        t.mark_all(false);
                        t.watch = None;
                        t.state = State::Failed(e);
                    }
                }
                // Jediný nájdený súbor sa rovno ukáže vo svojom priečinku.
                let only =
                    (ended && front && t.order.len() == 1).then(|| t.path.join(&t.entry(0).expect("riadok").name));
                if let Some(found) = only
                    && self.dialog().is_none()
                    && let Some(dir) = found.parent()
                {
                    return self.go(i, dir.into(), found.file_name().map(Into::into));
                }
                let p = &mut self.panes[i];
                if front {
                    p.strip.stale();
                    p.took = took;
                    if p.tab().stale && !p.tab().hunting() {
                        self.changed(i);
                    }
                }
            }
        }
    }

    /// Sledované priečinky, ktoré sú na obrazovke.
    fn watched(&self) -> Vec<(usize, HANDLE)> {
        let one = |i: usize| {
            let p = &self.panes[i];
            p.tab().watch.as_ref().filter(|_| !p.waits).map(|w| (i, w.handle()))
        };
        (0..self.shown()).filter_map(one).collect()
    }

    /// Pri kopírovaní príde zmien veľa naraz, prečítajú sa spolu o chvíľu.
    fn changed(&mut self, pane: usize) {
        let p = &mut self.panes[pane];
        p.waits = true;
        p.tab_mut().stale = true;
        let ms = (p.took.as_millis() as u32 * 3).clamp(150, 5000);
        unsafe { SetTimer(Some(self.hwnd), T_READ + pane, ms, None) };
    }

    /// Znova prečíta priečinok, karta ostane tak, ako je.
    fn refresh(&mut self, pane: usize) {
        self.panes[pane].tab_mut().stale = true;
        self.load(pane);
    }

    fn read_drives(&self) {
        let tx = self.tx.clone();
        std::thread::spawn(move || tell(&tx, News::Drives(drives())));
    }

    pub fn go(&mut self, pane: usize, to: PathBuf, name: Option<OsString>) {
        (self.popup, self.edit, self.pc) = (None, None, None);
        self.active = pane;
        self.panes[pane].tab_mut().go(to, name);
        self.load(pane);
    }

    /// Otvorí priečinok. Výsledky hľadania ostanú na svojej karte.
    fn visit(&mut self, pane: usize, to: PathBuf) {
        if self.panes[pane].tab().find.is_some() {
            self.new_tab(pane, to, None);
        } else {
            self.go(pane, to, None);
        }
    }

    fn up(&mut self) {
        let t = self.panes[self.active].tab();
        if t.space() {
            return if let Some(p) = t.path.parent() {
                self.show_space(p.into())
            };
        }
        if t.find.is_some() {
            return self.go(self.active, self.panes[self.active].tab().path.clone(), None);
        }
        if self.in_bin(self.active) {
            return self.show_pc();
        }
        match self.panes[self.active].tab().path.parent() {
            Some(p) => self.go(self.active, p.into(), None),
            // Nad koreňom disku je celý počítač.
            None if !remote::is(&self.panes[self.active].tab().path) => self.show_pc(),
            None => {}
        }
    }

    fn history(&mut self, back: bool) {
        if self.panes[self.active].tab_mut().history(back) {
            self.edit = None;
            self.load(self.active);
        }
    }

    fn full_path(&self, pane: usize, row: usize) -> Option<(PathBuf, bool)> {
        let t = self.panes[pane].tab();
        t.entry(row).map(|e| (t.path.join(&e.name), e.is_dir()))
    }

    fn enter(&mut self) {
        let pane = self.active;
        let Some((path, dir)) = self.full_path(pane, self.panes[pane].tab().cursor) else { return };
        let inside = self.in_archive(pane);
        if self.in_bin(pane) {
            // Ako vo Windows sa z Koša nič neotvára, iba sa povie, odkiaľ to je.
            if let Some(from) = bin::origin(&bin::file(&path)).as_deref().and_then(Path::parent) {
                self.toast(tf("Pôvodne v: {}", &[&from.display()]), false);
            }
        } else if dir && self.panes[pane].tab().space() {
            self.show_space(path);
        } else if dir || self.pick.is_none() && archive::known(&path) && !inside && !remote::is(&path) {
            self.visit(pane, path);
        } else if self.pick.is_some() {
            self.pick_file(&path);
        } else {
            if inside {
                self.toast(tr("Rozbaľujem").into(), false);
            } else if remote::is(&path) {
                self.toast(tr("Sťahujem").into(), false);
            }
            launch(path, self.panes[pane].tab().id, self.tx.clone());
        }
    }

    /// Priečinok, v ktorom výsledok hľadania leží, na novej karte.
    fn show_place(&mut self) {
        let pane = self.active;
        if self.panes[pane].tab().find.is_some()
            && let Some((p, _)) = self.full_path(pane, self.panes[pane].tab().cursor)
            && let Some(dir) = p.parent()
        {
            self.new_tab(pane, dir.into(), p.file_name().map(Into::into));
        }
    }

    // --- Hľadanie, filter a paleta ---

    /// Výsledky nahradia predošlé, inak dostanú vlastnú kartu.
    fn search(&mut self, dir: PathBuf, f: Find) {
        let pane = self.active;
        if self.panes[pane].tab().find.is_none() {
            self.new_tab(pane, dir, None);
        }
        self.panes[pane].tab_mut().search(f);
        self.load(pane);
    }

    /// Koľko zaberá obsah priečinka. Po priečinkoch sa potom chodí na tej istej karte.
    fn show_space(&mut self, dir: PathBuf) {
        self.show_use(dir, Seek::Space);
    }

    /// Miesto po priečinkoch alebo najväčšie a staré súbory.
    fn show_use(&mut self, dir: PathBuf, seek: Seek) {
        let pane = self.active;
        if self.on_server(pane) {
            return;
        }
        if archive::split(&dir).is_some() {
            return self.toast(tr("Priečinok v archíve sa takto prejsť nedá").into(), false);
        }
        if self.panes[pane].tab().space() && matches!(seek, Seek::Space) {
            self.panes[pane].tab_mut().go(dir, None);
        } else {
            if self.panes[pane].tab().find.is_none() {
                self.new_tab(pane, dir, None);
            }
            self.panes[pane].tab_mut().sort = Sort { by: By::Size, down: true };
        }
        self.panes[pane].tab_mut().search(Find::with(seek));
        self.load(pane);
    }

    fn edit_filter(&mut self, pane: usize) {
        (self.popup, self.active) = (None, pane);
        let line = Line::new(&self.panes[pane].tab().filter);
        self.edit = Some(Edit::new(pane, Goal::Filter, line));
        self.dirty = true;
    }

    fn filter(&mut self, pane: usize, text: String) {
        if self.panes[pane].tab().filter != text {
            self.panes[pane].tab_mut().filter = text;
            self.load(pane);
        }
    }

    /// Písaný filter platí hneď.
    fn typed(&mut self) {
        if let Some(e) = self.edit.as_mut().filter(|e| e.goal == Goal::Path) {
            let from = &self.panes[e.pane].tab().path;
            (e.hints, e.sel) = (suggest(&e.line.string(), from, self.hidden), None);
        }
        if let Some(e) = self.edit.as_ref().filter(|e| e.goal == Goal::Filter) {
            self.filter(e.pane, e.line.string());
        }
    }

    fn show_palette(&mut self) {
        (self.popup, self.edit, self.context) = (None, None, None);
        self.palette = Some(Palette { line: Line::default(), sel: 0 });
        self.dirty = true;
    }

    fn palette_key(&mut self, key: VIRTUAL_KEY, ctrl: bool, shift: bool) -> bool {
        let Some(p) = &mut self.palette else { return false };
        let text = p.line.string();
        let n = commands(&text).len();
        match key {
            VK_ESCAPE | VK_TAB => self.palette = None,
            VK_UP if n > 0 => p.sel = (p.sel + n - 1) % n,
            VK_DOWN if n > 0 => p.sel = (p.sel + 1) % n,
            VK_RETURN => {
                let i = p.sel;
                self.run_command(i);
            }
            _ => {
                line_key(self.hwnd, &mut p.line, key, ctrl, shift);
                if p.line.string() != text {
                    p.sel = 0;
                }
            }
        }
        true
    }

    /// Spustí príkaz na tomto riadku palety.
    fn run_command(&mut self, row: usize) {
        let Some(p) = self.palette.take() else { return };
        let Some(&i) = commands(&p.line.string()).get(row) else { return };
        self.pc = None;
        if let Some((key, ctrl, shift, alt)) = shortcut(COMMANDS[i].1) {
            self.combo(key, ctrl, shift, alt);
        }
    }

    fn menu_key(&mut self, key: VIRTUAL_KEY) -> bool {
        let Some(m) = &mut self.context else { return false };
        let n = m.rows.len();
        let step = |from: usize, by: usize| {
            let mut i = (from + by) % n;
            while m.rows[i] == "-" {
                i = (i + by) % n;
            }
            i
        };
        match key {
            VK_SHIFT | VK_CONTROL | VK_MENU => {}
            VK_UP => m.sel = step(m.sel, n - 1),
            VK_DOWN => m.sel = step(m.sel, 1),
            VK_HOME => m.sel = 0,
            VK_END => m.sel = n - 1,
            VK_ESCAPE | VK_TAB | VK_APPS => self.context = None,
            VK_RETURN => {
                let i = m.sel;
                self.run_menu(i);
            }
            // Iný kláves ponuku zavrie a spraví svoje.
            _ => {
                self.context = None;
                self.dirty = true;
                return false;
            }
        }
        true
    }

    fn run_menu(&mut self, row: usize) {
        let Some(m) = self.context.take() else { return };
        self.dirty = true;
        let Some(&key) = m.rows.get(row) else { return };
        let same = self.panes[self.active].tab().path == m.dir
            && (m.picked.is_empty() || self.chosen(self.active) == m.picked);
        if !same {
            return;
        }
        if key.is_empty() {
            self.work.later = Some(work::Later::Menu { at: m.screen, dir: m.dir, picked: m.picked, more: false });
        } else if let Some((key, ctrl, shift, alt)) = shortcut(key) {
            self.combo(key, ctrl, shift, alt);
        }
    }

    /// Okno pod otázkou alebo paletou nereaguje.
    pub fn covered(&self) -> bool {
        self.palette.is_some() || self.dialog().is_some()
    }

    // --- Karty a panely ---

    fn new_tab(&mut self, pane: usize, path: PathBuf, name: Option<OsString>) {
        self.next += 1;
        let p = &mut self.panes[pane];
        let mut t = Tab::new(self.next, path, p.tab().sort);
        t.go(t.path.clone(), name);
        p.tabs.insert(p.cur + 1, t);
        self.show_tab(pane, self.panes[pane].cur + 1);
    }

    fn show_tab(&mut self, pane: usize, i: usize) {
        (self.popup, self.edit) = (None, None);
        self.active = pane;
        let p = &mut self.panes[pane];
        // Karta v pozadí sa nesleduje, po návrate sa prečíta znova.
        p.tab_mut().watch = None;
        p.cur = i.min(p.tabs.len() - 1);
        p.tab_mut().stale = true;
        self.load(pane);
    }

    fn close_tab(&mut self, pane: usize, i: usize) {
        let p = &mut self.panes[pane];
        if p.tabs.len() < 2 || i >= p.tabs.len() {
            return;
        }
        p.tabs.remove(i);
        let cur = if i < p.cur { p.cur - 1 } else { p.cur };
        if i == p.cur {
            // Odobratá bola tá vpredu, na jej mieste je susedná.
            p.cur = cur.min(p.tabs.len() - 1);
            self.show_tab(pane, self.panes[pane].cur);
        } else {
            p.cur = cur;
        }
        self.dirty = true;
    }

    fn set_dual(&mut self, on: bool) {
        self.dual = on;
        if on {
            self.refresh(1);
        } else {
            // Panel, s ktorým sa pracuje, ostane.
            if self.active == 1 {
                self.panes.swap(0, 1);
            }
            self.active = 0;
            self.panes[1].tab_mut().watch = None;
        }
        self.resized();
    }

    fn toggle_star(&mut self, path: &Path) {
        let mut all = self.stars();
        let n = all.len();
        all.retain(|p| !same(p, path));
        if all.len() == n {
            all.push(path.into());
        }
        self.stars = Some(all);
        self.save();
        self.dirty = true;
    }

    fn sort(&mut self, pane: usize, by: By) {
        self.active = pane;
        let t = self.panes[pane].tab_mut();
        t.sort = t.sort.click(by);
        self.load(pane);
    }

    fn show_popup(&mut self, pane: usize, items: Vec<(&'static str, String, PathBuf)>) {
        self.edit = None;
        self.active = pane;
        let same = self.popup.as_ref().is_some_and(|p| p.pane == pane);
        self.popup = (!same && !items.is_empty()).then_some(Popup { pane, items, sel: 0 });
        self.dirty = true;
    }

    fn show_recent(&mut self, pane: usize) {
        let here = &self.panes[pane].tab().path;
        let all = self.recent.iter().filter(|p| !same(p, here)).take(12);
        let items = all
            .map(|p| (if remote::is(p) { icons::GLOBE } else { icons::FOLDER }, remote::shown(p), p.clone()))
            .collect();
        self.show_popup(pane, items);
    }

    fn show_drives(&mut self, pane: usize) {
        let mut items: Vec<_> = self.drives.iter().map(|d| (icons::DRIVE, d.name.clone(), d.path.clone())).collect();
        // Prázdna cesta = opýtať sa na adresu.
        items.push((icons::GLOBE, tr("Pripojiť k serveru").into(), PathBuf::new()));
        self.show_popup(pane, items);
    }

    fn edit_path(&mut self, pane: usize) {
        self.popup = None;
        self.active = pane;
        let line = Line::new(&remote::shown(&self.panes[pane].tab().path));
        self.edit = Some(Edit::new(pane, Goal::Path, line));
        self.dirty = true;
    }

    // --- Vzhľad a okno ---

    /// Pozadie cez ktoré vidno, vtedy ho rozmaže Windows.
    pub fn alpha(&self) -> f32 {
        alpha(&self.th)
    }

    fn wear(&mut self) {
        dress_window(self.hwnd, &self.th);
        self.panes.iter_mut().for_each(|p| p.strip.stale());
        self.look.iter_mut().for_each(|l| l.stale());
        self.dirty = true;
    }

    /// Názov okna na paneli úloh je otvorený priečinok.
    fn title(&self) {
        let here = self.panes[self.active].tab().label();
        let what = self.pick.as_ref().map(|p| match p.target {
            crate::pick::Target { save: true, .. } => tr("Uložiť ako"),
            crate::pick::Target { folder: true, .. } => tr("Vybrať priečinok"),
            _ => tr("Otvoriť"),
        });
        let t = HSTRING::from(match what {
            Some(w) => format!("{w}: {here} – Ostro"),
            None => format!("{here} – Ostro"),
        });
        unsafe { _ = SetWindowTextW(self.hwnd, &t) };
    }

    fn resized(&mut self) {
        self.context = None;
        let (row, smooth) = (self.row(), false);
        for i in 0..self.shown() {
            let view = self.view(i);
            let t = self.panes[i].tab_mut();
            if t.top > t.scroll_max(row, view) {
                t.scroll_to(t.top, row, view, smooth);
            }
        }
        self.dirty = true;
    }

    pub fn save(&self) {
        // Výber pre dialóg neprepíše uložené karty a miesto okna.
        if self.pick.is_some() {
            return;
        }
        let mut w = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        unsafe { _ = GetWindowPlacement(self.hwnd, &mut w) };
        let r = w.rcNormalPosition;
        // `rcNormalPosition` je voči pracovnej ploche, okno sa vytvára v súradniciach obrazovky.
        let a = work_area(&r);
        let m = unsafe {
            use windows::Win32::Graphics::Gdi::*;
            let mut i = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            _ = GetMonitorInfoW(MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST), &mut i);
            i.rcMonitor
        };
        let (x, y) = (a.left - m.left, a.top - m.top);
        let max = w.showCmd == SW_SHOWMAXIMIZED.0 as u32
            || w.showCmd == SW_SHOWMINIMIZED.0 as u32 && w.flags.contains(WPF_RESTORETOMAXIMIZED);
        // Karty na serveroch sa neotvoria, správca by sa hneď po spustení pýtal heslo.
        let kept = |i: usize| self.panes[i].tabs.iter().filter(|t| !remote::is(&t.path) && !bin::is(&t.path));
        let front = |i: usize| {
            let p = &self.panes[i];
            p.tabs[..p.cur]
                .iter()
                .filter(|t| !remote::is(&t.path) && !bin::is(&t.path))
                .count()
                .min(kept(i).count().saturating_sub(1))
        };
        let s = Saved {
            window: Some([r.left + x, r.top + y, r.right + x, r.bottom + y]),
            max,
            dual: self.dual,
            side: self.side,
            hidden: self.hidden,
            grid: self.grid,
            active: self.active,
            stars: self.stars.clone(),
            recent: self.recent.clone(),
            tabs: [0, 1].map(|i| kept(i).map(|t| (t.path.clone(), t.sort)).collect()),
            front: [0, 1].map(front),
        };
        if let Err(e) = settings::write(SAVED, &s.to_text()) {
            eprintln!("stav správcu súborov: {e}");
        }
    }

    // --- Pohyb a kreslenie ---

    /// Jedna snímka, ak ju treba. Vráti, či sa niečo ešte hýbe.
    fn step(&mut self) -> bool {
        let moving = |m: &Self| {
            m.look.as_ref().is_some_and(|l| l.lag.x != 0.0) || m.panes[..m.shown()].iter().any(|p| p.tab().lag.x != 0.0)
        };
        if unsafe { IsIconic(self.hwnd).as_bool() || !IsWindowVisible(self.hwnd).as_bool() } {
            return false;
        }
        self.view_tick();
        let was = moving(self);
        if was {
            let dt = self.last.elapsed().as_secs_f32().min(0.05);
            let lists = self.panes.iter_mut().map(|p| &mut p.tab_mut().lag);
            for lag in lists.chain(self.look.iter_mut().map(|l| &mut l.lag)) {
                lag.step(dt);
                // Posledný kúsok pixelu už nevidno.
                if lag.x.abs() < 0.5 {
                    lag.snap(0.0);
                }
            }
        }
        self.last = Instant::now();
        if was || self.dirty {
            self.frame();
            return true;
        }
        false
    }

    fn frame(&mut self) {
        self.dirty = false;
        self.dialog_shown();
        let r = self.render();
        self.place_editor();
        if let Err(e) = r {
            eprintln!("správca súborov, kreslenie: {e:?}");
            // Ovládač grafiky sa reštartoval, všetko sa vytvorí nanovo. Nabudúce, aby sa to nezacyklilo.
            std::thread::sleep(Duration::from_millis(200));
            self.surf.detach();
            if let Ok((g, s)) = canvas(self.hwnd, self.size) {
                self.panes.iter_mut().for_each(|p| p.strip = Strip::default());
                self.icons.clear();
                (self.surf, self.g) = (s, g);
                self.view_again();
            }
            self.dirty = true;
        }
    }

    fn scroll(&mut self, pane: usize, to: f64, smooth: bool) {
        let (row, view, smooth) = (self.row(), self.view(pane), smooth && !self.still);
        self.panes[pane].tab_mut().scroll_to(to, row, view, smooth);
        self.dirty = true;
    }

    /// Kurzor na riadok a zoznam za ním.
    fn cursor(&mut self, row: usize, extend: bool) {
        let (h, view, still, pane) = (self.row(), self.view(self.active), self.still, self.active);
        let t = self.panes[pane].tab_mut();
        t.step_to(row, extend);
        // Pri držanej šípke by dobiehanie zaostávalo, animuje sa iba skok.
        let far = (t.cursor as f64 * h - t.top - view / 2.0).abs() > view;
        t.reveal(h, view, far && !still);
        self.dirty = true;
    }

    // --- Vstup ---

    pub fn act(&mut self, a: Act) {
        self.dirty = true;
        if let Some(p) = &mut self.pick {
            // Klik inam ukončí písanie názvu.
            p.naming = a == Act::PickName;
        }
        if self.pc.is_some() && !matches!(a, Act::Min | Act::Max | Act::Close | Act::Side | Act::Work(_)) {
            self.pc = None;
            // Späť zo stránky iba zavrie ju.
            if a == Act::Back {
                return;
            }
        }
        match a {
            Act::Pc => self.show_pc(),
            Act::Trash => self.go(self.active, bin::PATH.into(), None),
            Act::Known(i) => {
                if let Some(p) = self.known.get(i).map(|k| k.0.clone()) {
                    self.go(self.active, p, None);
                }
            }
            Act::Hint(i) if self.dialog().is_some() => {
                self.click_hint(i);
            }
            Act::Hint(i) => {
                if let Some(e) = self.edit.take()
                    && let Some(text) = e.hints.get(i)
                    && let Some((dir, name)) = target(text, &self.panes[e.pane].tab().path)
                {
                    self.go(e.pane, dir, name);
                }
            }
            Act::Side => {
                self.side = !self.side;
                self.resized();
            }
            Act::Back => self.history(true),
            Act::Forward => self.history(false),
            Act::Up => self.up(),
            Act::Hidden => {
                self.hidden = !self.hidden;
                // Do skrytých priečinkov sa pri hľadaní nešlo, musí sa začať znova.
                for t in self.panes.iter_mut().flat_map(|p| &mut p.tabs).filter(|t| t.find.is_some()) {
                    t.state = State::Unread;
                }
                (0..self.shown()).for_each(|i| self.load(i));
            }
            Act::Grid => {
                self.grid = !self.grid;
                self.fit();
                let (row, view) = (self.row(), self.view(self.active));
                self.panes.iter_mut().for_each(|p| p.strip.stale());
                // Vybraná položka má ostať na očiach.
                let pane = self.active;
                self.panes[pane].tab_mut().reveal(row, view, false);
            }
            Act::Dual => self.set_dual(!self.dual),
            Act::Min => self.command(SC_MINIMIZE),
            Act::Max => self.command(if self.max { SC_RESTORE } else { SC_MAXIMIZE }),
            Act::Close => self.command(SC_CLOSE),
            Act::PickOk => self.pick_confirm(),
            Act::PickName => {}
            Act::PickKind => self.work.later = Some(work::Later::Kinds),
            Act::Tab(p, i) => {
                if self.panes[p].cur != i {
                    self.show_tab(p, i);
                }
                self.active = p;
                self.title();
            }
            Act::TabClose(p, i) => self.close_tab(p, i),
            Act::TabNew(p) => self.new_tab(p, self.panes[p].tab().path.clone(), None),
            Act::Crumb(p, i) => {
                if let Some((_, to)) = crumbs(&self.panes[p].tab().path).into_iter().nth(i) {
                    self.go(p, to, None);
                }
            }
            Act::Path(p) => self.edit_path(p),
            Act::Star(p) => self.toggle_star(&self.panes[p].tab().path.clone()),
            Act::Recent(p) => self.show_recent(p),
            Act::Sort(p, by) => self.sort(p, by),
            Act::Fav(i) => {
                if let Some(p) = self.stars().into_iter().nth(i) {
                    self.go(self.active, p, None);
                }
            }
            Act::FavRemove(i) => {
                if let Some(p) = self.stars().into_iter().nth(i) {
                    self.toggle_star(&p);
                }
            }
            Act::Drive(i) => {
                if let Some(p) = self.drives.get(i).map(|d| d.path.clone()) {
                    self.go(self.active, p, None);
                }
            }
            Act::Item(i) => {
                if let Some(p) = self.popup.take()
                    && let Some((_, _, to)) = p.items.into_iter().nth(i)
                {
                    if to.as_os_str().is_empty() {
                        self.active = p.pane;
                        self.ask_connect();
                    } else {
                        self.go(p.pane, to, None);
                    }
                }
            }
            Act::Filter(p) => self.edit_filter(p),
            Act::FilterOff(p) => {
                self.edit = None;
                self.filter(p, String::new());
            }
            Act::Find => self.ask_find(),
            Act::Palette => self.show_palette(),
            Act::Command(i) => self.run_command(i),
            Act::Work(a) => self.work_act(a),
            Act::See(a) => self.see(a),
            Act::Menu(i) => self.run_menu(i),
            Act::MenuBack | Act::Body(_) | Act::Bar(_) => {}
        }
    }

    /// Až po spracovaní tejto správy, zmena okna si pošle ďalšie.
    fn command(&self, c: u32) {
        unsafe { _ = PostMessageW(Some(self.hwnd), WM_SYSCOMMAND, WPARAM(c as usize), LPARAM(0)) };
    }

    pub fn under(&self, m: (f32, f32)) -> Option<Act> {
        match self.ui.under(m).map(|h| h.a) {
            Some(Action::Files(a)) => Some(a),
            _ => None,
        }
    }

    /// Položka na mieste v pixeloch okna, aj za koncom zoznamu.
    pub fn row_at(&self, pane: usize, m: (f32, f32)) -> usize {
        let Some(p) = &self.places().1[pane] else { return usize::MAX };
        let (x, y, ..) = self.pixels(p.list);
        let from = m.1 as i64 - y as i64 + self.panes[pane].tab().shown_top();
        let line = (from.max(0) as f64 / self.row()) as usize;
        if !self.grid {
            return line;
        }
        let (n, width) = self.cells(pane);
        let column = ((m.0 as f64 - x as f64).max(0.0) / width) as usize;
        if column < n { line.saturating_mul(n).saturating_add(column) } else { usize::MAX }
    }

    fn mouse_down(&mut self, m: (f32, f32), double: bool, ctrl: bool, shift: bool) {
        self.dirty = true;
        let a = self.under(m);
        if self.context.is_some() {
            match a {
                Some(Act::Menu(i)) => self.run_menu(i),
                Some(Act::MenuBack) => {}
                _ => self.context = None,
            }
            return;
        }
        if self.palette.is_some() {
            match a {
                Some(Act::Command(i)) => self.run_command(i),
                // Pole na písanie a okraj palety.
                Some(Act::Palette) => {}
                _ => self.palette = None,
            }
            return;
        }
        let was = self.popup.take_if(|_| !matches!(a, Some(Act::Item(_) | Act::Recent(_))));
        if !matches!(a, Some(Act::Path(_) | Act::Filter(_) | Act::Hint(_))) {
            self.edit = None;
        }
        match a {
            _ if was.is_some() => {}
            Some(Act::Body(p)) => {
                (self.active, self.typed.0) = (p, String::new());
                self.title();
                let row = self.row_at(p, m);
                let t = self.panes[p].tab_mut();
                match t.entry(row) {
                    None => t.mark_all(false),
                    Some(_) if double && !ctrl && !shift => {
                        t.step_to(row, false);
                        self.enter();
                    }
                    Some(_) if ctrl => {
                        // Riadok, na ktorom kurzor iba stojí, by sa označil bez vedomia človeka.
                        if t.count.marked == 0 && t.cursor != row && self.clicked == (t.id, t.cursor) {
                            t.toggle(t.cursor);
                        }
                        t.step_to(row, false);
                        t.toggle(row);
                    }
                    // Označené sa dajú chytiť a ťahať spolu, výber sa zruší až po pustení na mieste.
                    Some(_) if !shift && t.is_marked(row) => {
                        t.step_to(row, false);
                        self.grab(m, p, row, true);
                    }
                    Some(_) => {
                        if !shift {
                            t.mark_all(false);
                            self.clicked = (t.id, row);
                        }
                        t.step_to(row, shift);
                        self.grab(m, p, row, false);
                    }
                }
            }
            Some(Act::Bar(p)) => {
                self.active = p;
                let (top, h) = self.thumb(p).unwrap_or_default();
                // Klik mimo držadla ho priťahne stredom pod myš.
                let hold = if (top..top + h).contains(&m.1) { m.1 - top } else { h / 2.0 };
                self.drag = Some((p, hold));
                unsafe { SetCapture(self.hwnd) };
                self.drag_bar(m.1);
            }
            Some(a) => self.act(a),
            None => {}
        }
    }

    fn drag_bar(&mut self, y: f32) {
        let Some((p, hold)) = self.drag else { return };
        let (Some(at), Some((_, h))) = (&self.places().1[p], self.thumb(p)) else { return };
        let (_, top, _, view) = self.pixels(at.list);
        let max = self.panes[p].tab().scroll_max(self.row(), view as f64);
        let part = (y - hold - top as f32) / (view as f32 - h).max(1.0);
        self.scroll(p, part as f64 * max, false);
    }

    fn middle_click(&mut self, m: (f32, f32)) {
        match self.under(m) {
            Some(Act::Tab(p, i) | Act::TabClose(p, i)) => self.close_tab(p, i),
            Some(Act::Body(p)) => {
                if let Some((path, true)) = self.full_path(p, self.row_at(p, m)) {
                    self.new_tab(p, path, None);
                }
            }
            Some(Act::Fav(i)) => {
                if let Some(path) = self.stars().into_iter().nth(i) {
                    self.new_tab(self.active, path, None);
                }
            }
            _ => {}
        }
    }

    /// O koľko posunie jeden zub kolieska.
    fn wheel_step(&self, page: f64, row: f64) -> f64 {
        let mut lines = 3u32;
        let out = Some((&raw mut lines).cast());
        unsafe { _ = SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, out, Default::default()) };
        // „Po stranách“ je vo Windows najväčšie číslo.
        if lines == u32::MAX { page } else { lines as f64 * row }
    }

    fn wheel(&mut self, m: (f32, f32), delta: f32) {
        let pane = (0..self.shown())
            .find(|&i| self.places().1[i].as_ref().is_some_and(|p| m.0 < p.all.right * self.k))
            .unwrap_or(self.active);
        let step = self.wheel_step(self.view(pane), self.row());
        let to = self.panes[pane].tab().top - delta as f64 / 120.0 * step;
        // Touchpad posiela drobné kroky, tie sú plynulé samy.
        self.scroll(pane, to, delta.abs() >= 120.0);
    }

    /// Čo je pod myšou, aby sa prekresľovalo iba pri zmene.
    fn hovered(&self) -> (Option<Act>, usize) {
        let Some(m) = self.ui.mouse else { return (None, 0) };
        let a = self.under(m);
        (a, if let Some(Act::Body(p)) = a { self.row_at(p, m) } else { 0 })
    }

    fn mouse_moved(&mut self, m: Option<(f32, f32)>) {
        let before = self.hovered();
        self.ui.mouse = m;
        if let Some(Act::Menu(i)) = m.and_then(|m| self.under(m))
            && let Some(c) = &mut self.context
            && c.sel != i
        {
            (c.sel, self.dirty) = (i, true);
        }
        if self.hovered() != before {
            self.dirty = true;
        }
    }

    /// Klávesy patria písaniu, kým sa neskončí. F8 by inak zmazal súbor pod ním.
    fn edit_key(&mut self, key: VIRTUAL_KEY, ctrl: bool, shift: bool) -> bool {
        let Some(e) = &mut self.edit else { return false };
        match key {
            VK_ESCAPE if e.goal == Goal::Filter => {
                let pane = e.pane;
                self.act(Act::FilterOff(pane));
            }
            VK_ESCAPE if !e.hints.is_empty() => (e.hints, e.sel) = (Vec::new(), None),
            VK_UP | VK_DOWN if !e.hints.is_empty() => {
                let n = e.hints.len();
                let i = match (e.sel, key == VK_DOWN) {
                    (None, true) => 0,
                    (None, false) => n - 1,
                    (Some(i), true) => (i + 1) % n,
                    (Some(i), false) => (i + n - 1) % n,
                };
                e.sel = Some(i);
                e.line = Line::new(&e.hints[i]);
                e.line.anchor = e.line.caret;
            }
            // Tab doplní a ponúkne, čo je ďalej.
            VK_TAB if !e.hints.is_empty() => {
                e.line = Line::new(&e.hints[e.sel.unwrap_or(0)]);
                e.line.anchor = e.line.caret;
                self.typed();
            }
            VK_ESCAPE | VK_TAB => self.edit = None,
            // Popri písaní filtra sa dá po zozname chodiť.
            VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT if e.goal == Goal::Filter => return false,
            VK_RETURN => {
                let Some(Edit { pane, goal, line, .. }) = self.edit.take() else { return true };
                let (text, from) = (line.string(), self.panes[pane].tab().path.clone());
                match goal {
                    Goal::Filter => {}
                    Goal::Name(old) => {
                        // Výsledok hľadania má v názve aj cestu k priečinku, v ktorom leží.
                        let p = from.join(old);
                        if let (Some(dir), Some(old)) = (p.parent(), p.file_name()) {
                            self.quick(Deed::Move, dir.into(), old.into(), &text);
                        }
                    }
                    Goal::Path => {
                        if let Some((dir, name)) = target(&text, &from) {
                            self.go(pane, dir, name);
                        }
                    }
                }
            }
            _ => {
                let was = e.line.string();
                line_key(self.hwnd, &mut e.line, key, ctrl, shift);
                if e.line.string() != was {
                    self.typed();
                }
            }
        }
        true
    }

    fn popup_key(&mut self, key: VIRTUAL_KEY) -> bool {
        let Some(p) = &mut self.popup else { return false };
        let n = p.items.len();
        match key {
            VK_ESCAPE | VK_TAB => self.popup = None,
            VK_UP => p.sel = (p.sel + n - 1) % n,
            VK_DOWN => p.sel = (p.sel + 1) % n,
            VK_HOME => p.sel = 0,
            VK_END => p.sel = n - 1,
            VK_RETURN => {
                let i = p.sel;
                self.act(Act::Item(i));
            }
            _ => {}
        }
        true
    }

    /// Klávesy podľa Total Commandera. `false` = nech ju spracuje Windows.
    fn key(&mut self, key: VIRTUAL_KEY) -> bool {
        let down = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
        let (shift, alt) = (down(VK_SHIFT), down(VK_MENU));
        // Pravý Alt píše na slovenskej klávesnici znaky a hlási sa ako Ctrl+Alt.
        let ctrl = down(VK_CONTROL) && !alt;
        self.combo(key, ctrl, shift, alt)
    }

    fn combo(&mut self, key: VIRTUAL_KEY, ctrl: bool, shift: bool, alt: bool) -> bool {
        if alt && key != VK_F4 && (self.covered() || self.look.is_some() || self.pc.is_some()) {
            return false;
        }
        if !alt && self.pick_key(key, ctrl, shift) {
            self.dirty = true;
            return true;
        }
        if !alt && self.menu_key(key) {
            self.dirty = true;
            return true;
        }
        if !alt
            && (self.palette_key(key, ctrl, shift)
                || self.dialog_key(key, ctrl, shift)
                || self.pc_key(key, ctrl)
                || self.popup_key(key)
                || self.edit_key(key, ctrl, shift)
                || self.view_key(key, ctrl)
                || self.work_key(key, ctrl, shift))
        {
            self.dirty = true;
            return true;
        }
        let pane = self.active;
        let t = self.panes[pane].tab();
        let (at, last) = (t.cursor, t.order.len().saturating_sub(1));
        let wide = t.wide;
        let page = ((self.view(pane) / self.row()).max(2.0) as usize - 1) * wide;
        match key {
            VK_LEFT if alt => self.history(true),
            VK_RIGHT if alt => self.history(false),
            VK_UP if alt => self.up(),
            VK_DOWN if alt => self.show_recent(pane),
            VK_HOME if alt => self.show_pc(),
            VK_END if alt => self.go(pane, bin::PATH.into(), None),
            VK_RETURN if alt => self.ask_properties(),
            VK_F1 if alt => self.show_drives(0),
            VK_F2 if alt => self.show_drives(self.shown() - 1),
            VK_F3 if alt => self.ask_compare(),
            VK_F5 if alt => self.ask_pack(),
            VK_F6 if alt => self.ask_sync(),
            VK_F7 if alt => self.ask_find(),
            VK_F8 if alt => self.ask_twins(),
            VK_F9 if alt => self.ask_unpack(),
            VK_F10 if alt => self.show_space(self.panes[pane].tab().path.clone()),
            VK_D if alt => self.edit_path(pane),
            // Oknu bez systémovej ponuky to Windows sám nespraví.
            VK_F4 if alt => self.command(SC_CLOSE),
            _ if alt => return false,
            VK_F3 if ctrl => self.sort(pane, By::Name),
            VK_F4 if ctrl => self.sort(pane, By::Ext),
            VK_F5 if ctrl => self.sort(pane, By::Time),
            VK_F6 if ctrl => self.sort(pane, By::Size),
            VK_F if ctrl && shift => self.ask_find(),
            VK_F | VK_S if ctrl => self.edit_filter(pane),
            VK_P if ctrl && shift => self.show_palette(),
            VK_RETURN if ctrl => self.show_place(),
            VK_NEXT if ctrl => self.enter(),
            VK_PRIOR if ctrl => self.up(),
            VK_LEFT | VK_RIGHT if ctrl && self.dual => {
                // Do druhého panela pôjde priečinok pod kurzorom alebo ten, ktorý je otvorený.
                let to = self.full_path(pane, at).filter(|p| p.1 && !self.in_bin(pane)).map(|p| p.0);
                let to = to.unwrap_or_else(|| self.panes[pane].tab().path.clone());
                self.go(1 - pane, to, None);
                self.active = pane;
                self.title();
            }
            VK_TAB if ctrl => {
                let (n, cur) = (self.panes[pane].tabs.len(), self.panes[pane].cur);
                if n > 1 {
                    self.show_tab(pane, (cur + if shift { n - 1 } else { 1 }) % n);
                }
            }
            VK_A if ctrl && shift => self.mark_copies(),
            VK_A if ctrl => self.panes[pane].tab_mut().mark_all(true),
            VK_T if ctrl => self.act(Act::TabNew(pane)),
            VK_W if ctrl => self.close_tab(pane, self.panes[pane].cur),
            VK_L if ctrl => self.edit_path(pane),
            VK_N if ctrl => self.ask_connect(),
            VK_D if ctrl => self.act(Act::Star(pane)),
            VK_H if ctrl => self.act(Act::Hidden),
            VK_G if ctrl => self.act(Act::Grid),
            VK_B if ctrl => self.act(Act::Side),
            VK_R if ctrl => {
                if self.panes[pane].tab().find.is_some() {
                    self.panes[pane].tab_mut().state = State::Unread;
                }
                self.refresh(pane);
            }
            VK_U if ctrl && self.dual => {
                self.panes.swap(0, 1);
                self.title();
            }
            VK_UP => self.cursor(at.saturating_sub(wide), shift),
            VK_DOWN => self.cursor(at + wide, shift),
            // V mriežke idú šípky do strán po dlaždiciach, o úroveň vyššie ostáva Backspace.
            VK_LEFT if self.grid => self.cursor(at.saturating_sub(1), shift),
            VK_RIGHT if self.grid => self.cursor(at + 1, shift),
            VK_PRIOR => self.cursor(at.saturating_sub(page), shift),
            VK_NEXT => self.cursor(at + page, shift),
            VK_HOME => self.cursor(0, shift),
            VK_END => self.cursor(last, shift),
            VK_TAB if self.dual => {
                self.active = 1 - pane;
                self.title();
            }
            VK_RETURN => self.enter(),
            VK_BACK | VK_LEFT => self.up(),
            // Vpravo iba dnu do priečinka a archívu; súbor otvorí len Enter, aby sa nespustil omylom.
            VK_RIGHT => {
                let inside = self.in_archive(pane) || self.in_bin(pane);
                let into =
                    self.full_path(pane, at).filter(|p| {
                    p.1 || self.pick.is_none() && !inside && !remote::is(&p.0) && archive::known(&p.0)
                });
                if into.is_some() && !self.in_bin(pane) {
                    self.enter();
                }
            }
            VK_F9 => self.act(Act::Dual),
            VK_INSERT => {
                self.panes[pane].tab_mut().toggle(at);
                self.cursor(at + 1, false);
            }
            VK_MULTIPLY => self.panes[pane].tab_mut().invert(),
            VK_ESCAPE => {
                self.typed.0.clear();
                let t = self.panes[pane].tab_mut();
                match &t.find {
                    Some(f) if f.on => f.stop(),
                    _ if !t.filter.is_empty() => self.filter(pane, String::new()),
                    _ => t.mark_all(false),
                }
            }
            _ => return false,
        }
        self.dirty = true;
        true
    }

    /// Písmeno: do poľa, medzerník ukáže náhľad, inak skočí na súbor, ktorý sa tak začína.
    fn letter(&mut self, c: char) {
        if c.is_control() {
            return;
        }
        self.dirty = true;
        if let Some(p) = &mut self.palette {
            p.sel = 0;
            return p.line.insert(c.encode_utf8(&mut [0; 4]));
        }
        if self.dialog().is_none()
            && self.edit.is_none()
            && let Some(p) = self.pick.as_mut().filter(|p| p.naming)
        {
            return p.name.insert(c.encode_utf8(&mut [0; 4]));
        }
        if self.dialog_letter(c) || self.pc.is_some() {
            return;
        }
        if let Some(e) = &mut self.edit {
            e.line.insert(c.encode_utf8(&mut [0; 4]));
            return self.typed();
        }
        let late = self.typed.1.elapsed() > Duration::from_millis(900);
        if late {
            self.typed.0.clear();
        }
        // Hviezdičku na číselnej klávesnici už vybavil kláves.
        if c == '*' {
            return;
        }
        if c == ' ' && self.typed.0.is_empty() {
            return self.view_file();
        }
        self.typed.0.push(c);
        self.typed.1 = Instant::now();
        // To isté písmeno dookola prechádza súbory, ktoré sa ním začínajú.
        let first = self.typed.0.chars().next();
        let again = self.typed.0.chars().count() > 1 && self.typed.0.chars().all(|x| Some(x) == first);
        let text = if again { c.to_string() } else { self.typed.0.clone() };
        let next = again || self.typed.0.chars().count() == 1;
        if let Some(row) = self.panes[self.active].tab().starts_with(&text, next) {
            self.cursor(row, false);
        }
    }

    // --- Správy ---

    fn message(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<isize> {
        let at = crate::mouse(lp);
        let word = |x: usize| (x >> 16 & 0xffff) as i16;
        if let Some(r) = self.view_message(msg, wp, lp) {
            return Some(r);
        }
        match msg {
            MSG_NEWS => {
                while let Ok(n) = self.rx.try_recv() {
                    self.news(n);
                }
                self.queue_news();
                self.dirty = true;
                if self.icons.collect(&self.surf.painter(&self.g)) {
                    self.panes.iter_mut().for_each(|p| p.strip.stale());
                    self.dirty = true;
                }
            }
            WM_COPYDATA => {
                let d = unsafe { (lp.0 as *const COPYDATASTRUCT).as_ref()? };
                if d.cbData > 256 << 10 || d.cbData > 0 && d.lpData.is_null() {
                    return None;
                }
                let b = match d.cbData {
                    0 => &[][..],
                    n => unsafe { std::slice::from_raw_parts(d.lpData as *const u8, n as usize) },
                };
                let text = String::from_utf8_lossy(b);
                match d.dwData {
                    LOOK => {
                        let s = Settings::parse(&text);
                        lang::set(s.language);
                        self.th = s.theme_of(settings::FILES);
                        self.wear();
                    }
                    OPEN => {
                        self.come_back();
                        self.close_view();
                        self.pc = None;
                        let here = self.panes[self.active].tab().path.clone();
                        if let Some((dir, name)) = target(&text, &here) {
                            self.next += 1;
                            let (id, pane) = (self.next, self.active);
                            self.panes[pane].tab_mut().watch = None;
                            self.panes[pane].bring(id, dir, name);
                            (self.popup, self.edit, self.palette, self.context) = (None, None, None, None);
                            self.load(pane);
                        }
                        unsafe {
                            if IsIconic(self.hwnd).as_bool() {
                                self.command(SC_RESTORE);
                            }
                            let _ = SetForegroundWindow(self.hwnd);
                        }
                    }
                    _ => return None,
                }
                return Some(1);
            }
            WM_TIMER if wp.0 == T_TRIM => {
                unsafe { _ = KillTimer(Some(self.hwnd), T_TRIM) };
                self.g.trim();
            }
            WM_TIMER if wp.0 == T_TOAST => {
                unsafe { _ = KillTimer(Some(self.hwnd), T_TOAST) };
                self.work.toast = None;
                self.dirty = true;
            }
            WM_TIMER if wp.0 == T_ISLAND => self.tell_island(),
            WM_TIMER if wp.0 == picking::T_PICK => {
                if let Some(p) = &self.pick {
                    if !p.target.alive() {
                        self.command(SC_CLOSE);
                    } else if !p.sent && unsafe { GetForegroundWindow() } == p.target.dialog {
                        // Dialóg nevidno, klávesy by sa v ňom stratili.
                        unsafe { _ = SetForegroundWindow(self.hwnd) };
                    }
                }
            }
            WM_TIMER if wp.0 == T_LOOP => _ = self.step(),
            WM_TIMER if (T_READ..T_READ + 2).contains(&wp.0) => {
                unsafe { _ = KillTimer(Some(self.hwnd), wp.0) };
                let pane = wp.0 - T_READ;
                // Karta sa medzitým mohla vymeniť alebo panel skryť.
                if pane < self.shown() && self.panes[pane].tab().stale {
                    self.load(pane);
                } else {
                    self.panes[pane].waits = false;
                }
            }
            WM_SIZE => {
                if wp.0 as u32 == SIZE_MINIMIZED {
                    self.view_pause();
                    unsafe { SetTimer(Some(self.hwnd), T_TRIM, 2000, None) };
                    return Some(0);
                }
                self.max = wp.0 as u32 == SIZE_MAXIMIZED;
                self.size = ((lp.0 & 0xffff) as u32, (lp.0 >> 16 & 0xffff) as u32);
                if let Err(e) = self.surf.resize(self.size.0, self.size.1) {
                    eprintln!("správca súborov, veľkosť: {e:?}");
                }
                self.resized();
                self.place_editor();
                // Pri ťahaní okraja má slovo Windows, na snímku sa nedá čakať.
                self.frame();
            }
            WM_MOVE => {
                self.place_editor();
                return None;
            }
            WM_DPICHANGED => {
                self.k = (wp.0 & 0xffff) as f32 / 96.0;
                let r = unsafe { *(lp.0 as *const RECT) };
                // Mimo tejto správy, zmena veľkosti si pošle ďalšie.
                let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
                unsafe { _ = SetWindowPos(self.hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, flags) };
                self.panes.iter_mut().for_each(|p| p.strip.stale());
                self.look.iter_mut().for_each(|l| l.stale());
                self.resized();
            }
            WM_ACTIVATE if wp.0 & 0xffff != 0 => {
                unsafe { _ = KillTimer(Some(self.hwnd), T_TRIM) };
                // Čo Windows nesleduje, sa prečíta pri návrate do okna.
                self.refresh_unwatched();
                self.read_drives();
                return None;
            }
            WM_ACTIVATE => {
                // Kým sa pracuje inde, nech správca nedrží pamäť, ktorú práve nepotrebuje.
                unsafe { SetTimer(Some(self.hwnd), T_TRIM, 10_000, None) };
                self.dirty |= self.context.take().is_some();
                return None;
            }
            WM_DEVICECHANGE => self.read_drives(),
            WM_SETTINGCHANGE => self.still = !settings::animations(),
            WM_MOUSEMOVE => {
                if self.ui.mouse.is_none() {
                    self.leave(TME_LEAVE);
                }
                if self.drag.is_some() {
                    self.drag_bar(at.1);
                }
                self.maybe_drag(at, wp.0 as u32 & 1 != 0);
                self.mouse_moved(Some(at));
            }
            WM_MOUSELEAVE | WM_NCMOUSELEAVE => self.mouse_moved(None),
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                let (ctrl, shift) = (wp.0 as u32 & 8 != 0, wp.0 as u32 & 4 != 0);
                self.mouse_down(at, msg == WM_LBUTTONDBLCLK, ctrl, shift);
            }
            WM_LBUTTONUP => {
                self.mouse_up();
                if self.drag.take().is_some() {
                    unsafe { _ = ReleaseCapture() };
                    self.dirty = true;
                }
            }
            WM_MOUSEWHEEL if self.dialog().is_some() => self.dialog_scroll(-(word(wp.0) as i32).signum() * 3),
            // Pod otázkou sa nedá posúvať ani prejsť inam.
            WM_MBUTTONDOWN | WM_RBUTTONDOWN | WM_XBUTTONUP | WM_MOUSEWHEEL | WM_CONTEXTMENU if self.covered() => {}
            WM_MOUSEWHEEL if self.pc.is_some() => self.pc_wheel(word(wp.0) as f32),
            WM_MBUTTONDOWN | WM_RBUTTONDOWN | WM_XBUTTONUP | WM_CONTEXTMENU if self.pc.is_some() => {}
            WM_MBUTTONDOWN | WM_XBUTTONUP | WM_MOUSEWHEEL if self.context.is_some() => {
                (self.context, self.dirty) = (None, true);
            }
            WM_MBUTTONDOWN => self.middle_click(at),
            WM_RBUTTONDOWN => self.right_down(at),
            WM_CONTEXTMENU => self.open_menu(lp),
            WM_XBUTTONUP => {
                self.history(word(wp.0) == 1);
                return Some(1);
            }
            WM_MOUSEWHEEL => {
                let m = self.client(lp);
                self.wheel(m, word(wp.0) as f32);
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => return self.key(VIRTUAL_KEY(wp.0 as u16)).then_some(0),
            WM_CHAR => self.letter(char::from_u32(wp.0 as u32)?),
            // Alt+písmeno, ktoré už vybavil kláves, by inak zapípalo.
            WM_SYSCHAR if wp.0 as u32 != ' ' as u32 => {}
            WM_GETMINMAXINFO => {
                let i = unsafe { &mut *(lp.0 as *mut MINMAXINFO) };
                i.ptMinTrackSize = POINT { x: (560.0 * self.k) as i32, y: (360.0 * self.k) as i32 };
            }
            WM_NCHITTEST => return self.hit_test(lp),
            WM_NCMOUSEMOVE => {
                if self.ui.mouse.is_none() {
                    self.leave(TME_LEAVE | TME_NONCLIENT);
                }
                self.mouse_moved(Some(self.client(lp)));
                return None;
            }
            // Tlačidlá okna sú vlastné, Windows by pod ne nakreslil staré.
            WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if self.button(wp).is_some() => {
                self.press = self.button(wp);
            }
            WM_NCLBUTTONUP if self.button(wp).is_some() => {
                let a = self.button(wp);
                if self.press.take() == a
                    && let Some(a) = a
                {
                    self.act(a);
                }
            }
            WM_CLOSE | WM_QUERYENDSESSION | WM_ENDSESSION => {
                self.save();
                if msg == WM_CLOSE {
                    // Okno sa počas práce iba skryje, video by v ňom hralo ďalej.
                    if !self.close_view() {
                        return Some(0);
                    }
                    if let Some(p) = self.pick.as_ref().filter(|p| !p.sent) {
                        p.target.cancel();
                    }
                }
                return if msg == WM_ENDSESSION { None } else { work::closing(self, msg) };
            }
            _ => return None,
        }
        Some(0)
    }

    fn leave(&self, how: TRACKMOUSEEVENT_FLAGS) {
        let mut t = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: how,
            hwndTrack: self.hwnd,
            dwHoverTime: 0,
        };
        unsafe { _ = TrackMouseEvent(&mut t) };
    }

    /// Poloha z obrazovky v súradniciach okna.
    fn client(&self, lp: LPARAM) -> (f32, f32) {
        let (x, y) = crate::mouse(lp);
        let mut p = POINT { x: x as i32, y: y as i32 };
        unsafe { _ = ScreenToClient(self.hwnd, &mut p) };
        (p.x as f32, p.y as f32)
    }

    fn button(&self, wp: WPARAM) -> Option<Act> {
        match wp.0 as u32 {
            HTMINBUTTON => Some(Act::Min),
            HTMAXBUTTON => Some(Act::Max),
            HTCLOSE => Some(Act::Close),
            _ => None,
        }
    }

    /// Čo je na tomto mieste pre Windows: okraj, titulok na ťahanie, tlačidlo okna alebo obsah.
    fn hit_test(&self, lp: LPARAM) -> Option<isize> {
        let border = unsafe { DefWindowProcW(self.hwnd, WM_NCHITTEST, WPARAM(0), lp) }.0;
        if border != HTCLIENT as isize {
            return Some(border);
        }
        let m = self.client(lp);
        let hit = match self.under(m) {
            _ if !self.max && m.1 < 5.0 * self.k => HTTOP,
            Some(Act::Min) => HTMINBUTTON,
            // Vďaka tomuto Windows 11 ponúkne rozloženia okien.
            Some(Act::Max) => HTMAXBUTTON,
            Some(Act::Close) => HTCLOSE,
            None | Some(Act::Work(Do::Shade)) if m.1 < crate::manager_ui::TOP * self.k => HTCAPTION,
            _ => HTCLIENT,
        };
        Some(hit as isize)
    }
}

/// Odpoveď na `WM_NCCALCSIZE`: titulok je vlastný, okraje na bokoch a dole ostávajú od Windows.
pub fn no_title(hwnd: HWND, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let top = (*(lp.0 as *const RECT)).top;
        let r = DefWindowProcW(hwnd, WM_NCCALCSIZE, wp, lp);
        let dpi = GetDpiForWindow(hwnd);
        let edge = || GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
        // Maximalizované okno presahuje obrazovku o svoj okraj.
        (*(lp.0 as *mut RECT)).top = top + if IsZoomed(hwnd).as_bool() { edge() } else { 0 };
        r
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_NCCALCSIZE if wp.0 != 0 => return no_title(hwnd, wp, lp),
            WM_DESTROY => {
                let _ = RevokeDragDrop(hwnd);
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {}
        }
        if let Some(r) = shell::menu_message(msg, wp, lp) {
            return LRESULT(r);
        }
        let r = with(|m| m.message(msg, wp, lp)).flatten();
        // Ťahanie a ponuka si pýtajú ďalšie správy, správca vtedy nesmie byť požičaný.
        work::later(hwnd);
        match r {
            Some(r) => LRESULT(r),
            None => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_has_a_key_and_a_name() {
        for (i, c) in COMMANDS.iter().enumerate() {
            assert!(shortcut(c.1).is_some(), "{}", c.1);
            assert!(COMMANDS[..i].iter().all(|x| x.1 != c.1 && x.0 != c.0), "{}", c.0);
            assert!(!lang::tr_in(3, c.0).is_empty() && lang::tr_in(3, c.0) != c.0, "{}", c.0);
        }
        assert_eq!(shortcut("Ctrl+F3"), Some((VK_F3, true, false, false)));
        assert_eq!(shortcut("Alt+F7"), Some((VK_F7, false, false, true)));
        assert_eq!(shortcut("Alt+F10"), Some((VK_F10, false, false, true)));
        assert_eq!(shortcut("Ctrl+F"), Some((VK_F, true, false, false)));
        assert_eq!((commands("").len(), commands("zmazať shift").len(), commands("xyz").len()), (COMMANDS.len(), 1, 0));
    }

    /// Celé hľadanie cez vlákna: posledná správa má všetko, aj keď sa medzitým zmenilo triedenie.
    #[test]
    fn search_reports_until_the_end() {
        let d = std::env::temp_dir().join(format!("ostro-karta-{}", std::process::id()));
        std::fs::create_dir_all(d.join("x")).unwrap();
        (0..300).for_each(|i| std::fs::write(d.join(format!("x\\{i}.txt")), "").unwrap());
        let (tx, rx) = channel();
        let mut t = Tab::new(1, d.clone(), SORT);
        t.search(Find::new(find::Query { name: "*.txt".into(), ..Default::default() }).unwrap());
        start_reading(&mut t, 5, false, true, "", &tx);
        assert!(t.hunting() && t.state == State::Reading);
        t.sort = Sort { down: true, ..SORT };
        start_reading(&mut t, 6, false, true, "", &tx);
        // Číslo čítania sa nezmení, inak by sa posledné výsledky zahodili.
        assert!(t.job == 5 && t.stale);
        loop {
            let News::List(1, 5, Ok(l), _) = rx.recv_timeout(Duration::from_secs(10)).unwrap() else { panic!() };
            let more = l.more;
            t.set(l);
            if !more {
                break;
            }
        }
        (t.busy, t.find.as_mut().unwrap().on) = (false, false);
        assert_eq!((t.count.files, t.watch.is_none()), (300, true));
        // Po skončení sa iba overí, čo ešte existuje.
        std::fs::remove_file(d.join("x\\0.txt")).unwrap();
        start_reading(&mut t, 7, false, true, "", &tx);
        let News::List(1, 7, Ok(l), _) = rx.recv_timeout(Duration::from_secs(10)).unwrap() else { panic!() };
        t.set(l);
        assert_eq!((t.count.files, t.entry(0).unwrap().name.to_str()), (299, Some("x\\299.txt")));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn manager_gets_only_the_looks() {
        let mut s = Settings { language: 2, video: "C:\\moje.mp4".into(), ..Default::default() };
        s.skin.theme = 3;
        s.skin_mut(settings::FILES).look_mut().on = true;
        let got = Settings::parse(&looks(&s).to_text());
        assert_eq!((got.language, got.skin, got.skins), (2, s.skin, s.skins));
        assert!(got.video.is_empty() && got.place.is_none());
    }
}
