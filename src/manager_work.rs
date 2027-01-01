//! Práca so súbormi v okne správcu: klávesy, otázky, schránka, polica a ťahanie myšou.
//! Samotné kopírovanie a mazanie je bez okna v `jobs.rs`.
use super::*;
use crate::bin;
use crate::files;
use crate::find::Query;
use crate::jobs::{self, Answer, Done, Job, Progress, Question, Queue, Side, What};
use crate::rename::{self, Row, Rule};
use crate::shell::{self, Deed, Pick, plain};
use crate::sums;
use std::collections::HashSet;
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::System::Ole::*;
use windows::Win32::System::Shutdown::{ShutdownBlockReasonCreate, ShutdownBlockReasonDestroy};
use windows::Win32::System::SystemServices::{MK_CONTROL, MK_SHIFT, MODIFIERKEYS_FLAGS};
use windows::core::{Ref, implement};

/// Tlačidlá spodného panela a otvorenej otázky.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Do {
    Rename,
    View,
    Edit,
    Copy,
    Move,
    Folder,
    Bin,
    Undo,
    /// Tlačidlá pod Košom.
    Restore,
    Empty,
    /// Tlačidlá pod porovnaním a pod duplicitami.
    Sync,
    Copies,
    /// Iný pohľad na to, čo zaberá miesto.
    Use(usize),
    Pause,
    Stop,
    /// Tlačidlo otázky.
    Button(usize),
    /// Políčko na zaškrtnutie a pole na písanie v otázke.
    Check(usize),
    Field(usize),
    /// Okno pod otázkou.
    Shade,
}

/// Pohľady na to, čo zaberá miesto.
pub const USES: [&str; 4] = ["Priečinky", "Najväčšie", "Staré", "Rovnaké"];

/// Kláves, názov a čo spraví.
pub const KEYS: [(&str, &str, Do); 7] = [
    ("F2", "Premenovať", Do::Rename),
    ("F3", "Náhľad", Do::View),
    ("F4", "Upraviť", Do::Edit),
    ("F5", "Kopírovať", Do::Copy),
    ("F6", "Presunúť", Do::Move),
    ("F7", "Priečinok", Do::Folder),
    ("F8", "Zmazať", Do::Bin),
];

/// Čo sa stane po potvrdení.
#[derive(Default)]
enum Ask {
    #[default]
    Nothing,
    /// Kopírovať alebo presunúť do napísaného priečinka, cesta sa počíta od druhého.
    Into(What, Vec<PathBuf>, PathBuf),
    /// Nový priečinok v tomto.
    Folder(PathBuf),
    /// Zabaliť do napísaného archívu a rozbaliť celé archívy, cesta sa počíta od priečinka.
    Pack(Vec<PathBuf>, PathBuf),
    Unpack(Vec<PathBuf>, PathBuf),
    Erase(Vec<PathBuf>),
    /// Hľadať v tomto priečinku.
    Find(PathBuf),
    Twins(PathBuf),
    /// Porovnať ľavý a pravý priečinok a zosúladiť ich rozdiely.
    Compare(PathBuf, PathBuf),
    Sync(Vec<Entry>, PathBuf, PathBuf),
    /// Súčty súborov do nového súboru v tomto priečinku.
    Sums(Vec<PathBuf>, PathBuf),
    /// Súbor a jeho veľkosť.
    Split(PathBuf, u64),
    /// Názov bez čísla časti.
    Join(PathBuf),
    /// Hromadne premenovať: súbory, či sú to priečinky, a obsadené názvy.
    Rename(Vec<(PathBuf, bool)>, HashSet<String>),
    /// Otázka z fronty a čo znamenajú jej tlačidlá.
    Queue(u64, Vec<Answer>),
    /// Napísaná adresa servera.
    Connect,
    /// Server čaká na heslo alebo súhlas. Zahodená otázka je odmietnutie.
    Server(Sender<String>),
}

#[derive(Default)]
pub struct Dialog {
    pub title: String,
    pub text: Vec<String>,
    /// Polia na písanie s popisom, prázdny sa neukáže.
    pub fields: Vec<(&'static str, Line)>,
    pub checks: Vec<(&'static str, bool)>,
    /// Text a či niečo nenávratne zmení.
    pub buttons: Vec<(&'static str, bool)>,
    /// Kde je kurzor: polia, políčka a tlačidlá idú za sebou.
    pub at: usize,
    /// Ukážka nových názvov a prvý riadok, ktorý z nej vidno.
    pub rows: Vec<Row>,
    pub top: usize,
    /// Súhrn, alebo prečo sa to ešte nedá potvrdiť.
    pub note: String,
    pub bad: bool,
    /// Namiesto písmen sa kreslia bodky.
    pub secret: bool,
    /// Ponuky priečinkov k ceste v prvom poli, vybratá a čo za kurzorom po doplnení ostane.
    pub hints: Vec<String>,
    pub hint: Option<usize>,
    tail: String,
    what: Ask,
    /// Kedy sa ukázala. Klávesy, ktoré patrili zoznamu, ju nesmú hneď potvrdiť.
    since: Option<Instant>,
}

/// Adresa bez druhu servera je SFTP.
fn server(text: &str) -> String {
    if text.contains("://") { text.into() } else { format!("sftp://{}", text.trim()) }
}

impl Dialog {
    /// Prvé tlačidlo v poradí kurzora.
    fn first_button(&self) -> usize {
        self.fields.len() + self.checks.len()
    }

    /// Tlačidlo, ktoré stlačí Enter. Z poľa a políčka je to prvé.
    pub fn sel(&self) -> usize {
        self.at.saturating_sub(self.first_button())
    }

    fn text(&self, i: usize) -> String {
        self.fields.get(i).map(|f| f.1.string()).unwrap_or_default()
    }

    fn on(&self, i: usize) -> bool {
        self.checks.get(i).is_some_and(|c| c.1)
    }

    fn query(&self) -> Query {
        Query { name: self.text(0), text: self.text(1), regex: self.on(0), case: self.on(1) }
    }

    fn plan(&self) -> std::result::Result<rename::Plan, regex::Error> {
        let Ask::Rename(files, taken) = &self.what else { return Ok(Default::default()) };
        let (find, put) = (self.text(0), self.text(1));
        rename::plan(files, taken, &Rule { find, put, regex: self.on(0), case: self.on(1), ext: self.on(2) })
    }

    /// Po každej zmene: ukážka a či sa to dá potvrdiť.
    fn review(&mut self) {
        let wrong = || tr("Regulárny výraz nie je platný").to_string();
        match &self.what {
            Ask::Find(_) => {
                let q = self.query();
                self.note = if q.compile().is_ok() { String::new() } else { wrong() };
                self.bad = q.is_empty() || !self.note.is_empty();
            }
            Ask::Rename(..) => match self.plan() {
                Ok(p) => {
                    self.bad = p.bad > 0 || p.pairs.is_empty();
                    self.note = match p.bad {
                        0 => tf("Zmení sa: {}", &[&p.rows.len()]),
                        n => tf("Názvy, ktoré nejdú použiť: {}", &[&n]),
                    };
                    self.rows = p.rows;
                    self.top = self.top.min(self.rows.len().saturating_sub(1));
                }
                Err(_) => (self.note, self.bad, self.rows) = (wrong(), true, Vec::new()),
            },
            Ask::Sums(..) => {
                let given = self.given_sum();
                self.bad = match &given {
                    Some(s) => sums::by_text(s).is_none(),
                    None => {
                        sums::by_ext(Path::new(&self.text(0))).is_none() || jobs::valid_name(&self.text(0)).is_err()
                    }
                };
                let wrong = given.is_some() && self.bad;
                self.note = if wrong {
                    tr("Toto nie je súčet SHA-256, SHA-512, SHA-1 ani MD5").into()
                } else {
                    String::new()
                };
            }
            Ask::Split(_, all) => {
                let n = parse_size(&self.text(1)).map_or(0, |one| all.div_ceil(one));
                self.bad = !(2..=sums::PARTS).contains(&n);
                self.note = tf("Počet častí: {}", &[&n]);
            }
            Ask::Connect => self.bad = remote::address(&server(&self.text(0))).is_none(),
            Ask::Pack(..) => self.bad = !archive::can_write(Path::new(self.text(0).trim().trim_matches('"'))),
            _ => {}
        }
    }

    /// Vložený súčet, za ním môže byť aj názov súboru.
    fn given_sum(&self) -> Option<String> {
        self.text(1).split_whitespace().next().map(String::from)
    }

    /// Od ktorého priečinka sa počíta cesta v prvom poli, ak v ňom cesta je.
    fn path_from(&self) -> Option<&Path> {
        match &self.what {
            Ask::Into(_, _, p) | Ask::Pack(_, p) | Ask::Unpack(_, p) => Some(p),
            _ => None,
        }
    }

    /// Ponúkne priečinky k tomu, čo je napísané po kurzor.
    fn suggest(&mut self, hidden: bool) {
        (self.hints, self.hint) = (Vec::new(), None);
        let Some(from) = self.path_from().filter(|_| self.at == 0) else { return };
        let l = &self.fields[0].1;
        let head: String = l.text[..l.caret].iter().collect();
        let rest: String = l.text[l.caret..].iter().collect();
        // Pri balení je za kurzorom aj bez lomky názov archívu, inak iba zvyšok priečinka.
        let tail = match rest.split_once('\\') {
            Some((_, t)) => t.into(),
            None if matches!(self.what, Ask::Pack(..)) => rest,
            None => String::new(),
        };
        let mut hints = suggest(&head, from, hidden);
        hints.retain(|h| h.ends_with('\\'));
        (self.hints, self.tail) = (hints, tail);
    }

    /// Doplní ponuku do poľa, kurzor ostane za priečinkom.
    pub fn take_hint(&mut self, i: usize) {
        let Some(h) = self.hints.get(i) else { return };
        let caret = h.chars().count();
        let line = Line::new(&format!("{h}{}", self.tail));
        self.fields[0].1 = Line { caret, anchor: caret, ..line };
        self.review();
    }

    fn toggle(&mut self, i: usize) {
        if let Some(c) = self.checks.get_mut(i) {
            c.1 = !c.1;
            self.review();
        }
    }

    fn scroll(&mut self, by: i32) {
        self.top = self.top.saturating_add_signed(by as isize).min(self.rows.len().saturating_sub(1));
    }
}

/// Čo nemôže bežať vnútri `with`, lebo správy medzitým vybavuje Windows.
pub(super) enum Later {
    Drag(Vec<PathBuf>),
    Menu {
        at: POINT,
        dir: PathBuf,
        picked: Vec<PathBuf>,
        more: bool,
    },
    /// Okno vlastností si vybavuje správy, nesmie sa otvoriť pod požičaným správcom.
    Properties(PathBuf),
    /// Ponuka typov súboru pri výbere pre dialóg.
    Kinds,
}

/// Stlačená myš na riadku, z ktorej môže byť ťahanie.
pub(super) struct Grab {
    at: (f32, f32),
    pane: usize,
    row: usize,
    /// Výber sa zruší, až keď sa ťahať nezačne.
    clear: bool,
}

/// Súbory ťahané nad oknom.
pub(super) struct Over {
    /// Čo sa ťahá. `None` = zdroj ich pripraví, až keď ich človek pustí.
    files: Option<Vec<PathBuf>>,
    to: PathBuf,
    same_disk: bool,
    scrolled: Instant,
}

pub struct Work {
    pub(super) queue: Queue,
    pub view: jobs::View,
    dialogs: Vec<Dialog>,
    /// Úlohy, ktoré vrátia predošlé zmeny, posledná je najnovšia.
    undo: Vec<Job>,
    /// Správa dole a či sa k nej dá vrátiť zmena.
    pub toast: Option<(String, bool)>,
    pub(super) later: Option<Later>,
    pub(super) grab: Option<Grab>,
    pub(super) over: Option<Over>,
    /// Kam by sa ťahané súbory pustili: plocha a riadok, ak je to priečinok v zozname.
    pub aim: Option<(Act, Option<usize>)>,
    /// Okno je zavreté a dokončí sa iba práca.
    pub(super) closing: bool,
    /// Zo zoznamov, kde sa maže iba do Koša. Čo sa doň nezmestí, natrvalo sa neponúkne.
    only_bin: HashSet<PathBuf>,
}

const UNDO: usize = 30;

impl Work {
    pub fn new(hwnd: HWND) -> Self {
        let (view, dialogs, undo) = Default::default();
        let (toast, later, grab, over, aim, closing, only_bin) = Default::default();
        let queue = Queue::new(hwnd, MSG_NEWS);
        Self { queue, view, dialogs, undo, toast, later, grab, over, aim, closing, only_bin }
    }

    fn remember(&mut self, job: Option<Job>) {
        self.undo.extend(job);
        if self.undo.len() > UNDO {
            self.undo.remove(0);
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
}

fn verb(what: What, undo: bool) -> &'static str {
    match what {
        _ if undo => tr("Vraciam"),
        What::Copy => tr("Kopírujem"),
        What::Move => tr("Presúvam"),
        What::Rename => tr("Premenúvam"),
        What::Bin | What::Erase => tr("Mažem"),
        What::Unpack => tr("Rozbaľujem"),
        What::Pack => tr("Balím"),
        What::Sync => tr("Synchronizujem"),
        What::Sum | What::Check => tr("Počítam súčty"),
        What::Split(_) => tr("Rozdeľujem"),
        What::Join => tr("Spájam"),
    }
}

/// Čo sa práve robí, na spodný panel.
pub fn doing(p: &Progress) -> String {
    if p.name.is_empty() { verb(p.what, p.undo).into() } else { format!("{} {}", verb(p.what, p.undo), p.name) }
}

fn left(s: f32) -> String {
    let m = (s / 60.0).round() as u64;
    match s {
        ..55.0 => tf("zostáva {} s", &[&((s / 5.0).ceil() as u64 * 5).max(5)]),
        ..3570.0 => tf("zostáva {} min", &[&m.max(1)]),
        _ => tf("zostáva {} h {} min", &[&(m / 60), &(m % 60)]),
    }
}

/// Ako ďaleko to je, rýchlosť a zvyšný čas.
pub fn numbers(v: &jobs::View) -> String {
    let Some(p) = &v.now else { return String::new() };
    let mut t = Vec::new();
    match p.part() {
        None if p.counting => t.push(tr("Zisťujem veľkosť…").to_string()),
        None => {}
        Some(x) => t.push(format!("{} %", (x * 100.0) as u32)),
    }
    if v.paused {
        t.push(tr("Pozastavené").into());
    } else if p.since.elapsed() > Duration::from_secs(1) && !p.counting {
        if p.speed() > 0 {
            t.push(format!("{}/s", size(p.speed())));
        }
        t.extend(p.left().map(left));
    }
    if v.waiting > 0 {
        t.push(tf("+{} čaká", &[&v.waiting]));
    }
    t.join(" · ")
}

/// Prvé názvy a koľko ich je ešte.
fn names(files: &[PathBuf]) -> Vec<String> {
    const MAX: usize = 5;
    let mut t: Vec<String> = files.iter().take(MAX).map(|p| label(p)).collect();
    if files.len() > MAX {
        t.push(tf("a ďalšie: {}", &[&(files.len() - MAX)]));
    }
    t
}

/// Porovnávané priečinky do otázky.
fn sides(left: &Path, right: &Path) -> Vec<String> {
    vec![tf("Vľavo: {}", &[&left.display()]), tf("Vpravo: {}", &[&right.display()])]
}

/// Pri súbore sa vyberie názov bez prípony, tá sa mení málokedy.
fn stem(name: &str, dir: bool) -> usize {
    let all = name.chars().count();
    let dot = name.rfind('.').filter(|i| *i > 0 && !dir);
    dot.map_or(all, |i| name[..i].chars().count())
}

/// Už napísaný text s kurzorom na konci, prvý kláves ho nesmie prepísať.
fn ending(s: &str) -> Line {
    let l = Line::new(s);
    Line { anchor: l.caret, ..l }
}

/// Čo sa po pustení stane. Bez klávesu presun na tom istom disku a kópia na iný, ako v Prieskumníkovi.
fn effect(ctrl: bool, shift: bool, same_disk: bool, allowed: DROPEFFECT) -> DROPEFFECT {
    let can = |e| allowed.contains(e);
    match () {
        _ if ctrl && can(DROPEFFECT_COPY) => DROPEFFECT_COPY,
        _ if ctrl => DROPEFFECT_NONE,
        _ if (shift || same_disk) && can(DROPEFFECT_MOVE) => DROPEFFECT_MOVE,
        _ if can(DROPEFFECT_COPY) => DROPEFFECT_COPY,
        _ if can(DROPEFFECT_MOVE) => DROPEFFECT_MOVE,
        _ => DROPEFFECT_NONE,
    }
}

/// Čo a kam sa skopíruje a čo ide do Koša. `way`: 0 obojsmerne, 1 doprava, 2 doľava.
fn sync(rows: &[Entry], left: &Path, right: &Path, way: usize, extra: bool) -> (Job, Vec<PathBuf>) {
    use find::{LEFT, LEFT_NEWER, RIGHT, RIGHT_NEWER};
    let (mut pairs, mut seen, mut bin) = (Vec::new(), Vec::new(), Vec::new());
    for e in rows {
        let (l, r) = (left.join(&e.name), right.join(&e.name));
        let both = !matches!(e.tag, LEFT | RIGHT);
        let mut copy = |from, to, (size, time)| {
            pairs.push((from, to));
            seen.push(both.then_some(Side { size, time, dir: false }));
        };
        let here = (e.size, e.time);
        match (way, e.tag) {
            (0, LEFT | LEFT_NEWER) => copy(l, r, e.other),
            (0, RIGHT | RIGHT_NEWER) => copy(r, l, here),
            // Rovnako staré, nevedno, ktorý je ten správny.
            (0, _) => {}
            (1, RIGHT) => bin.extend(extra.then_some(r)),
            (1, _) => copy(l, r, e.other),
            (_, LEFT) => bin.extend(extra.then_some(l)),
            _ => copy(r, l, here),
        }
    }
    (Job { what: What::Sync, pairs, undo: false, seen }, bin)
}

/// Otvorí súbor na úpravu. Čo úpravu nepozná, otvorí Poznámkový blok.
pub(super) fn edit_file(p: PathBuf, tx: Sender<News>) {
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if let Err(e) = shell::execute(&p, w!("edit"), SEE_MASK_FLAG_NO_UI) {
            if e.code() == E_INVALIDARG {
                return tell(&tx, News::Say(e.message()));
            }
            // Nie cez `Command`: Poznámkový blok by zdedil otvorený archív a držal ho, kým ho človek nezavrie.
            let exe = HSTRING::from(crate::apps::system_dir().join("notepad.exe").as_path());
            let file = HSTRING::from(format!("\"{}\"", p.display()));
            ShellExecuteW(None, PCWSTR::null(), &exe, &file, None, SW_SHOWNORMAL);
        }
        CoUninitialize();
    });
}

impl Manager {
    // --- Čoho sa to týka ---

    /// Označené riadky, inak ten pod kurzorom, a či je to priečinok.
    fn chosen_rows(&self, pane: usize) -> Vec<(PathBuf, bool)> {
        let t = self.panes[pane].tab();
        let rows = 0..t.order.len();
        let rows: Vec<usize> =
            if t.count.marked > 0 { rows.filter(|&r| t.is_marked(r)).collect() } else { vec![t.cursor] };
        rows.into_iter().filter_map(|r| self.full_path(pane, r)).collect()
    }

    /// Vo výsledkoch hľadania môže byť označený priečinok aj súbor v ňom, ten ide už s ním.
    pub(super) fn chosen(&self, pane: usize) -> Vec<PathBuf> {
        let all: Vec<PathBuf> = self.chosen_rows(pane).into_iter().map(|p| p.0).collect();
        if self.in_bin(pane) {
            return all.iter().map(|p| bin::file(p)).collect();
        }
        if self.panes[pane].tab().find.is_none() {
            return all;
        }
        let set: HashSet<&Path> = all.iter().map(|p| p.as_path()).collect();
        all.iter().filter(|p| !p.ancestors().skip(1).any(|a| set.contains(a))).cloned().collect()
    }

    /// Priečinok, do ktorého sa v tomto paneli dá niečo pridať. Výsledky hľadania žiadny nie sú.
    fn place(&mut self, pane: usize) -> Option<PathBuf> {
        let t = self.panes[pane].tab();
        if t.find.is_none() {
            return Some(t.path.clone());
        }
        self.toast(tr("Výsledky hľadania nie sú priečinok, najprv nejaký otvor").into(), false);
        None
    }

    pub(super) fn in_bin(&self, pane: usize) -> bool {
        bin::is(&self.panes[pane].tab().path)
    }

    /// V Koši sa dá iba vrátiť a zmazať, o ostatnom sa to človek dozvie.
    fn binned(&mut self, pane: usize) -> bool {
        let yes = self.in_bin(pane);
        if yes {
            self.toast(tr("V Koši sa dá iba vrátiť alebo zmazať natrvalo").into(), false);
        }
        yes
    }

    /// Vybrané sa presunú, odkiaľ boli zmazané. Ak je tam medzitým niečo iné, fronta sa opýta.
    fn restore(&mut self) {
        let pane = self.active;
        let pairs: Vec<_> = self.chosen(pane).into_iter().filter_map(|f| bin::origin(&f).map(|to| (f, to))).collect();
        if !pairs.is_empty() {
            self.taken(pane, true);
            // `undo`: vrátenie sa už nevracia, v Koši by po ňom ostal súbor bez záznamu.
            self.submit(Job { what: What::Move, pairs, undo: true, seen: vec![] });
        }
    }

    fn ask_empty(&mut self) {
        let t = self.panes[self.active].tab();
        let files: Vec<PathBuf> = t.rows.iter().map(|e| bin::file(Path::new(&e.name))).collect();
        if files.is_empty() {
            return;
        }
        let text = vec![tf("Zmaže sa natrvalo: {}", &[&files.len()]), tr("Zmazané natrvalo sa už nedá vrátiť.").into()];
        let buttons = vec![(tr("Vysypať"), true), (tr("Zrušiť"), false)];
        self.ask(tr("Vysypať Kôš?").into(), text, buttons, 1, Ask::Erase(files));
    }

    pub(super) fn in_archive(&self, pane: usize) -> bool {
        archive::split(&self.panes[pane].tab().path).is_some()
    }

    /// V archíve sa nič meniť nedá, človek sa dozvie, čo sa s ním dá robiť.
    fn sealed(&mut self, pane: usize) -> bool {
        if self.binned(pane) {
            return true;
        }
        let yes = self.in_archive(pane);
        if yes {
            self.toast(tr("Archív sa dá iba čítať, súbory z neho rozbalíš cez F5").into(), false);
        }
        yes
    }

    /// Čo sa so súbormi na serveri robiť nedá, o tom sa človek dozvie, čo namiesto toho.
    pub(super) fn on_server(&mut self, pane: usize) -> bool {
        if self.binned(pane) {
            return true;
        }
        let yes = remote::is(&self.panes[pane].tab().path);
        if yes {
            self.only_here();
        }
        yes
    }

    fn only_here(&mut self) {
        self.toast(tr("Na serveri sa to nedá, súbory najprv skopíruj do PC cez F5").into(), false);
    }

    /// Otvorená otázka. Kým sa niekde píše, počká.
    pub fn dialog(&self) -> Option<&Dialog> {
        let free = self.edit.is_none() && self.popup.is_none() && self.palette.is_none() && self.context.is_none();
        self.work.dialogs.first().filter(|_| free)
    }

    // --- Fronta ---

    /// Pošle úlohu do fronty a uvoľní priečinky, ktoré by sledovanie zmien držalo otvorené.
    fn submit(&mut self, job: Job) -> u64 {
        if job.pairs.is_empty() {
            return 0;
        }
        if job.pairs.iter().any(|p| p.1.parent().is_some_and(|d| archive::split(d).is_some())) {
            self.toast(tr("Do archívu sa pridávať nedá, vytvor nový cez Alt+F5").into(), false);
            return 0;
        }
        if job.pairs.iter().any(|p| p.1.starts_with(bin::PATH)) {
            self.binned_target();
            return 0;
        }
        if job.far() && !matches!(job.what, What::Copy | What::Move | What::Rename | What::Erase) {
            self.only_here();
            return 0;
        }
        if job.what.takes() {
            self.release(&job);
        }
        self.work.toast = None;
        unsafe { SetTimer(Some(self.hwnd), T_ISLAND, 1000, None) };
        self.work.queue.add(job)
    }

    fn release(&mut self, job: &Job) {
        for t in self.panes.iter_mut().flat_map(|p| &mut p.tabs) {
            if job.pairs.iter().any(|p| t.path.starts_with(plain(&p.0))) {
                t.watch = None;
            }
        }
    }

    fn binned_target(&mut self) {
        self.toast(tr("V Koši sa dá iba vrátiť alebo zmazať natrvalo").into(), false);
    }

    /// Označené už sú vo fronte. Kurzor prejde na riadok, ktorý po nich ostane.
    fn taken(&mut self, pane: usize, gone: bool) {
        let t = self.panes[pane].tab_mut();
        if gone {
            let marked = t.count.marked > 0;
            let stays = |&r: &usize| if marked { !t.is_marked(r) } else { r != t.cursor };
            let next = (t.cursor..t.order.len()).find(stays).or_else(|| (0..t.cursor).rev().find(stays));
            if let Some(row) = next {
                t.step_to(row, false);
            }
        }
        t.mark_all(false);
    }

    /// Najväčšie, staré a rovnaké súbory sú z celého disku, omylom by sa zmazalo niečo, čo človek ani nevidel.
    fn careful(&self) -> bool {
        self.panes[self.active].tab().uses().is_some_and(|u| u > 0)
    }

    fn taken_to_bin(&mut self, files: Vec<PathBuf>) {
        let careful = self.careful();
        if careful && self.panes[self.active].tab().count.marked == 0 {
            return self.toast(tr("Najprv označ, čo chceš zmazať (Ctrl+klik alebo Insert)").into(), false);
        }
        for f in &files {
            if careful { self.work.only_bin.insert(f.clone()) } else { self.work.only_bin.remove(f) };
        }
        // Server Kôš nemá.
        if files.iter().any(|f| remote::is(f)) {
            self.ask_erase(files, true);
        } else if !files.is_empty() {
            self.taken(self.active, true);
            self.submit(Job::remove(What::Bin, &files));
        }
    }

    /// Čo je nové vo fronte.
    pub(super) fn queue_news(&mut self) {
        self.work.view = self.work.queue.view();
        let done = self.work.queue.done();
        let any = !done.is_empty();
        done.into_iter().for_each(|d| self.finished(d));
        if any {
            self.refresh_unwatched();
        }
        let ask = self.work.view.ask.take();
        let id = ask.as_ref().map(|a| a.0);
        self.work.dialogs.retain(|d| !matches!(d.what, Ask::Queue(i, _) if Some(i) != id));
        if let Some((id, q)) = ask
            && !self.work.dialogs.iter().any(|d| matches!(d.what, Ask::Queue(i, _) if i == id))
        {
            self.work.dialogs.push(question(id, q));
            self.call();
        }
        if !self.work.queue.busy() {
            unsafe { _ = ShutdownBlockReasonDestroy(self.hwnd) };
            if self.work.closing && self.work.dialogs.is_empty() {
                self.command(SC_CLOSE);
            }
        }
    }

    /// Čaká sa na človeka: skryté okno sa ukáže a tlačidlo na paneli úloh zabliká.
    fn call(&mut self) {
        self.come_back();
        unsafe {
            if GetForegroundWindow() != self.hwnd {
                let f = FLASHWINFO {
                    cbSize: size_of::<FLASHWINFO>() as u32,
                    hwnd: self.hwnd,
                    dwFlags: FLASHW_ALL | FLASHW_TIMERNOFG,
                    ..Default::default()
                };
                let _ = FlashWindowEx(&f);
            }
        }
        self.tell_island();
    }

    /// Okno zavreté počas práce je iba skryté.
    pub(super) fn come_back(&mut self) {
        if std::mem::take(&mut self.work.closing) {
            unsafe { _ = ShowWindowAsync(self.hwnd, SW_SHOW) };
            self.dirty = true;
        }
    }

    fn finished(&mut self, d: Done) {
        let mut t = match d.what {
            _ if d.undo => tf("Vrátené: {}", &[&d.count]),
            What::Copy => tf("Skopírované: {}", &[&d.count]),
            What::Move => tf("Presunuté: {}", &[&d.count]),
            What::Rename => tf("Premenované: {}", &[&d.count]),
            What::Bin => tf("V Koši: {}", &[&d.count]),
            What::Erase => tf("Zmazané: {}", &[&d.count]),
            What::Unpack => tf("Rozbalené: {}", &[&d.count]),
            What::Pack => tf("Zabalené: {}", &[&d.count]),
            What::Sync => tf("Synchronizované: {}", &[&d.count]),
            What::Sum => tf("Vypočítané súčty: {}", &[&d.count]),
            What::Check => tf("Súčet sedí: {}", &[&d.count]),
            What::Split(_) => tf("Rozdelené, častí: {}", &[&d.count]),
            What::Join => tf("Spojené, častí: {}", &[&d.count]),
        };
        if d.skipped > 0 {
            t += " · ";
            t += &match d.what {
                What::Check => tf("Nesedí alebo chýba: {}", &[&d.skipped]),
                _ => tf("Preskočené: {}", &[&d.skipped]),
            };
        }
        if d.stopped {
            t += " · ";
            t += tr("Zastavené");
        }
        self.toast(t, d.back.is_some());
        if d.what == What::Erase || d.undo {
            bin::changed();
        }
        self.panes.iter_mut().flat_map(|p| &mut p.tabs).for_each(|t| t.follow(&d.renamed));
        self.work.remember(d.back);
        let (stay, erase): (Vec<_>, Vec<_>) = d.no_bin.into_iter().partition(|p| self.work.only_bin.contains(p));
        if !stay.is_empty() {
            self.toast(tf("Do Koša sa nezmestia, ostali na mieste: {}", &[&stay.len()]), false);
        }
        if !erase.is_empty() {
            self.ask_erase(erase, true);
            self.call();
        }
    }

    pub(super) fn toast(&mut self, text: String, undo: bool) {
        self.work.toast = Some((text, undo));
        unsafe { SetTimer(Some(self.hwnd), T_TOAST, 8000, None) };
        self.dirty = true;
    }

    fn undo(&mut self) {
        match self.work.undo.pop() {
            Some(job) => _ = self.submit(job),
            None => self.toast(tr("Nie je čo vrátiť").into(), false),
        }
    }

    // --- Otázky ---

    fn ask(&mut self, title: String, text: Vec<String>, buttons: Vec<(&'static str, bool)>, sel: usize, what: Ask) {
        let d = Dialog { title, text, buttons, at: sel, what, ..Default::default() };
        self.work.dialogs.push(d);
        self.dirty = true;
    }

    fn ask_line(&mut self, title: &str, text: Vec<String>, line: Line, button: &'static str, what: Ask) {
        self.ask(title.into(), text, vec![(button, false), (tr("Zrušiť"), false)], 0, what);
        self.work.dialogs.last_mut().expect("práve pridaná").fields.push(("", line));
    }

    /// Otázka s poľami a políčkami, kurzor je v prvom poli.
    fn ask_form(&mut self, d: Dialog, button: &'static str) {
        let mut d = Dialog { buttons: vec![(button, false), (tr("Zrušiť"), false)], ..d };
        d.review();
        self.work.dialogs.push(d);
        self.dirty = true;
    }

    pub(super) fn ask_connect(&mut self) {
        // Ponúkne sa server, ku ktorému sa pripájalo naposledy.
        let last = self.recent.iter().find(|p| remote::is(p)).map(|p| remote::shown(p));
        self.ask_form(
            Dialog {
                title: tr("Pripojiť k serveru").into(),
                text: vec![tr("Heslo si správca vypýta potom a zabudne ho, keď sa zavrie.").into()],
                fields: vec![(
                    tr("Adresa, napríklad sftp://meno@server alebo ftp://meno@server/priecinok"),
                    Line::new(&last.unwrap_or_default()),
                )],
                what: Ask::Connect,
                ..Default::default()
            },
            tr("Pripojiť"),
        );
    }

    /// Pripájanie na vlákne čaká na heslo alebo súhlas.
    pub(super) fn ask_server(&mut self, p: remote::Prompt) {
        let mut d = Dialog {
            title: p.title,
            text: p.text,
            buttons: vec![(tr("Pripojiť"), !p.secret), (tr("Zrušiť"), false)],
            secret: p.secret,
            what: Ask::Server(p.reply),
            ..Default::default()
        };
        if p.secret {
            d.fields.push(("", Line::default()));
        } else {
            d.at = 1;
        }
        self.work.dialogs.push(d);
        self.call();
    }

    pub(super) fn ask_find(&mut self) {
        if self.on_server(self.active) {
            return;
        }
        let t = self.panes[self.active].tab();
        let old = t.find.as_ref().map(|f| f.query.clone()).unwrap_or_default();
        let dir = t.path.clone();
        if self.in_archive(self.active) {
            return self.toast(tr("V archíve sa hľadať nedá, použi filter (Ctrl+F)").into(), false);
        }
        self.ask_form(
            Dialog {
                title: tr("Hľadať súbory").into(),
                text: vec![dir.to_string_lossy().into()],
                fields: vec![
                    (tr("Názov, napríklad *.jpg;*.png alebo časť názvu"), Line::new(&old.name)),
                    (tr("Text v súbore"), Line::new(&old.text)),
                ],
                checks: vec![
                    (tr("Text je regulárny výraz"), old.regex),
                    (tr("Rozlišovať veľké a malé písmená"), old.case),
                ],
                what: Ask::Find(dir),
                ..Default::default()
            },
            tr("Hľadať"),
        );
    }

    pub(super) fn ask_twins(&mut self) {
        if self.on_server(self.active) {
            return;
        }
        let dir = self.panes[self.active].tab().path.clone();
        if self.in_archive(self.active) {
            return self.toast(tr("Priečinok v archíve sa takto prejsť nedá").into(), false);
        }
        self.ask_form(
            Dialog {
                title: tr("Nájsť duplicity").into(),
                text: vec![dir.to_string_lossy().into(), tr("Súbory s rovnakým obsahom, aj v podpriečinkoch.").into()],
                fields: vec![(tr("Iba tieto názvy, napríklad *.jpg;*.png. Prázdne je všetko."), Line::default())],
                what: Ask::Twins(dir),
                ..Default::default()
            },
            tr("Hľadať"),
        );
    }

    /// Kópie okrem jednej z každej skupiny, zmaže ich potom F8.
    pub(super) fn mark_copies(&mut self) {
        let t = self.panes[self.active].tab_mut();
        match &t.find {
            Some(f) if matches!(*f.seek, Seek::Twins(_)) && !f.on => t.mark_copies(),
            _ => self.toast(tr("Najprv nájdi duplicity (Alt+F8)").into(), false),
        }
    }

    pub(super) fn ask_compare(&mut self) {
        if self.dual && (self.on_server(0) || self.on_server(1)) {
            return;
        }
        let [a, b] = [0, 1].map(|i| self.panes[i].tab().path.clone());
        let wrong = match () {
            _ if !self.dual => tr("Porovnávajú sa priečinky v dvoch paneloch, druhý zapneš cez F9"),
            _ if self.in_archive(0) || self.in_archive(1) => tr("Priečinok v archíve sa takto prejsť nedá"),
            _ if jobs::inside(&a, &b) || jobs::inside(&b, &a) => {
                tr("Otvor v paneloch dva rôzne priečinky, ktoré neležia v sebe")
            }
            _ => "",
        };
        if !wrong.is_empty() {
            return self.toast(wrong.into(), false);
        }
        self.ask_form(
            Dialog {
                title: tr("Porovnať priečinky").into(),
                text: sides(&a, &b),
                checks: vec![(tr("Porovnať aj obsah súborov (pomalšie)"), false)],
                at: 1,
                what: Ask::Compare(a, b),
                ..Default::default()
            },
            tr("Porovnať"),
        );
    }

    /// Čo spraviť s rozdielmi. Týka sa označených, inak všetkých viditeľných.
    pub(super) fn ask_sync(&mut self) {
        let t = self.panes[self.active].tab();
        let Some(Seek::Versus { other, .. }) = t.find.as_ref().filter(|f| !f.on).map(|f| &*f.seek) else {
            return self.toast(tr("Najprv porovnaj priečinky (Alt+F3)").into(), false);
        };
        let (left, right) = (t.path.clone(), other.clone());
        let one = |r: usize| {
            let e = t.entry(r).filter(|_| t.count.marked == 0 || t.is_marked(r))?;
            let name = Path::new(&e.name);
            Some(Entry { name: name.strip_prefix(&right).unwrap_or(name).into(), ..e.clone() })
        };
        let rows: Vec<_> = (0..t.order.len()).filter_map(one).collect();
        let n = |tag| rows.iter().filter(|r| r.tag == tag).count();
        let [a, a_new, odd, b_new, b] =
            [find::LEFT, find::LEFT_NEWER, find::DIFFERENT, find::RIGHT_NEWER, find::RIGHT].map(n);
        if rows.is_empty() {
            return self.toast(tr("Nie je čo synchronizovať").into(), false);
        }
        let mut text = sides(&left, &right);
        text.push(tf("Iba vľavo: {} · Novšie vľavo: {}", &[&a, &a_new]));
        text.push(tf("Iba vpravo: {} · Novšie vpravo: {}", &[&b, &b_new]));
        if odd > 0 {
            text.push(tf("Rozdielne s rovnakým časom: {}. Obojsmerne sa preskočia.", &[&odd]));
        }
        let (both, one) = (a_new + b_new > 0, a_new + b_new + odd > 0);
        if one {
            text.push(tr("Prepísané súbory sa už nedajú vrátiť. Jeden smer prepíše aj novšie staršími.").into());
        }
        let buttons = vec![(tr("Obojsmerne"), both), (tr("Doprava"), one), (tr("Doľava"), one), (tr("Zrušiť"), false)];
        let sel = if one { 3 } else { 0 };
        self.ask(tr("Synchronizovať").into(), text, buttons, sel, Ask::Sync(rows, left, right));
        let d = self.work.dialogs.last_mut().expect("práve pridaná");
        d.checks.push((tr("Pri jednom smere dať do Koša, čo je v cieli navyše"), false));
        d.at += 1;
    }

    /// Súbor so súčtami sa overí hneď, z ostatných sa nový spraví.
    fn ask_sums(&mut self) {
        let files = self.chosen(self.active);
        if files.is_empty() {
            return;
        }
        if files.iter().all(|f| sums::known(f) && f.is_file()) {
            self.taken(self.active, false);
            self.submit(Job { undo: false, ..Job::remove(What::Check, &files) });
            return;
        }
        let root = jobs::common(files.iter());
        if root.as_os_str().is_empty() {
            return self.toast(tr("Súbory sú na rôznych diskoch").into(), false);
        }
        let name = if let [f] = &*files { label(f) } else { label(&root).replace(':', "") };
        let mut fields = vec![(
            tr("Nový súbor so súčtami: .sha256, .sha512, .sha1 alebo .md5"),
            Line::new(&format!("{name}.sha256")),
        )];
        if let [f] = &*files
            && f.is_file()
        {
            fields.push((tr("Alebo sem vlož súčet z internetu a súbor sa s ním iba porovná"), Line::default()));
        }
        self.ask_form(
            Dialog {
                title: tr("Kontrolné súčty").into(),
                text: names(&files),
                fields,
                what: Ask::Sums(files, root),
                ..Default::default()
            },
            tr("Vypočítať"),
        );
    }

    fn ask_split(&mut self) {
        let files = self.chosen(self.active);
        let bytes = |f: &PathBuf| f.metadata().ok().filter(|m| m.is_file()).map(|m| m.len());
        let ([file], Some(all)) = (&*files, files.first().and_then(bytes)) else {
            return self.toast(tr("Rozdeliť sa dá iba jeden súbor").into(), false);
        };
        let to = self.other_place(false);
        self.ask_form(
            Dialog {
                title: tr("Rozdeliť súbor na časti").into(),
                text: vec![format!("{} · {}", label(file), size(all))],
                fields: vec![
                    (tr("Kam"), Line::new(&to.to_string_lossy())),
                    (tr("Veľkosť jednej časti, napríklad 100 MB alebo 4 GB"), Line::new("100 MB")),
                ],
                at: 1,
                what: Ask::Split(file.clone(), all),
                ..Default::default()
            },
            tr("Rozdeliť"),
        );
    }

    fn ask_join(&mut self) {
        let Some(whole) = self.chosen(self.active).first().and_then(|f| sums::whole(f)) else {
            return self.toast(tr("Najprv označ prvú časť súboru, má príponu .001").into(), false);
        };
        let to = self.other_place(false).join(whole.file_name().unwrap_or_default());
        let text = vec![whole.with_file_name(format!("{}.001", label(&whole))).to_string_lossy().into()];
        let line = Line::new(&to.to_string_lossy());
        self.ask_line(tr("Spojiť časti súboru"), text, line, tr("Spojiť"), Ask::Join(whole));
    }

    fn ask_rename(&mut self) {
        let files = self.chosen_rows(self.active);
        if files.is_empty() {
            return;
        }
        let t = self.panes[self.active].tab();
        let taken = t.rows.iter().map(|e| rename::low(&t.path.join(&e.name))).collect();
        self.ask_form(
            Dialog {
                title: tr("Hromadne premenovať").into(),
                text: vec![
                    tr("{n} je poradové číslo, {nnn} číslo s nulami, $1 časť v zátvorke regulárneho výrazu").into(),
                ],
                fields: vec![
                    (tr("Nájsť v názve, prázdne je celý názov"), Line::default()),
                    (tr("Nahradiť za"), Line::default()),
                ],
                checks: vec![
                    (tr("Regulárny výraz"), false),
                    (tr("Rozlišovať veľké a malé písmená"), false),
                    (tr("Aj príponu"), false),
                ],
                what: Ask::Rename(files, taken),
                ..Default::default()
            },
            tr("Premenovať"),
        );
    }

    /// Priečinok, kam sa navrhne výsledok: druhý panel, inak tento. V archíve ten, v ktorom archív leží.
    /// `far` = môže byť aj na serveri.
    fn other_place(&self, far: bool) -> PathBuf {
        let all = [1 - self.active, self.active];
        let mut all = all.iter().skip(usize::from(!self.dual)).map(|&p| &self.panes[p].tab().path);
        let out = all.find(|p| archive::split(p).is_none() && !bin::is(p) && (far || !remote::is(p))).cloned();
        out.or_else(|| Some(archive::split(&self.panes[self.active].tab().path)?.0.parent()?.into()))
            .unwrap_or_default()
    }

    /// Aktuálny priečinok, v archíve ten, v ktorom archív je.
    fn here_dir(&self, pane: usize) -> PathBuf {
        let p = &self.panes[pane].tab().path;
        archive::split(p).and_then(|(f, _)| f.parent().map(Into::into)).unwrap_or_else(|| p.clone())
    }

    pub(super) fn ask_pack(&mut self) {
        let (pane, files) = (self.active, self.chosen(self.active));
        if files.is_empty() || self.sealed(pane) || self.on_server(pane) {
            return;
        }
        let here = self.panes[pane].tab().path.clone();
        let name = match &*files {
            [f] if f.is_dir() => label(f),
            [f] => f.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
            _ => label(&here).replace(':', ""),
        };
        let to = here.join("x").to_string_lossy().into_owned();
        let line = Line::new(&format!("{}{name}.zip", &to[..to.len() - 1]));
        // Vybratý je iba názov, priečinok a prípona sa menia málokedy.
        let end = line.text.len() - 4;
        let line = Line { caret: end, anchor: end - name.chars().count(), ..line };
        self.ask_form(
            Dialog {
                title: tr("Zabaliť do archívu").into(),
                text: names(&files),
                fields: vec![(tr("Archív, prípona .zip alebo .7z (menší, ale pomalší)"), line)],
                what: Ask::Pack(files, here),
                ..Default::default()
            },
            tr("Zabaliť"),
        );
    }

    pub(super) fn ask_unpack(&mut self) {
        if self.on_server(self.active) {
            return;
        }
        let here = self.panes[self.active].tab().path.clone();
        let files = match archive::split(&here) {
            Some((file, _)) => vec![file],
            None => self.chosen(self.active).into_iter().filter(|p| archive::known(p) && p.is_file()).collect(),
        };
        if files.is_empty() {
            return self.toast(tr("Najprv označ archív ZIP, 7z, RAR alebo TAR").into(), false);
        }
        let to = self.here_dir(self.active);
        self.ask_form(
            Dialog {
                title: tr("Rozbaliť do priečinka").into(),
                text: names(&files),
                fields: vec![("", Line::new(&to.to_string_lossy()))],
                checks: vec![(tr("Každý archív do vlastného priečinka"), true)],
                what: Ask::Unpack(files, to),
                ..Default::default()
            },
            tr("Rozbaliť"),
        );
    }

    fn ask_into(&mut self, what: What) {
        let (pane, files) = (self.active, self.chosen(self.active));
        if files.is_empty() {
            return;
        }
        let here = self.panes[pane].tab().path.clone();
        let what = if self.in_archive(pane) { What::Unpack } else { what };
        let to = if what == What::Unpack { self.here_dir(pane) } else { self.other_place(true) };
        let (title, button) = match what {
            What::Unpack => (tr("Rozbaliť do priečinka"), tr("Rozbaliť")),
            What::Copy => (tr("Kopírovať do priečinka"), tr("Kopírovať")),
            _ => (tr("Presunúť do priečinka"), tr("Presunúť")),
        };
        self.ask_line(title, names(&files), Line::new(&remote::shown(&to)), button, Ask::Into(what, files, here));
    }

    fn ask_folder(&mut self, dir: PathBuf, name: &str) {
        let text = vec![remote::shown(&dir)];
        self.ask_line(tr("Nový priečinok"), text, ending(name), tr("Vytvoriť"), Ask::Folder(dir));
    }

    fn ask_erase(&mut self, files: Vec<PathBuf>, no_bin: bool) {
        let was: Vec<PathBuf> = files.iter().map(|f| bin::origin(f).unwrap_or_else(|| f.clone())).collect();
        let mut text = names(&was);
        if no_bin {
            text.push(tr("Do Koša sa to nedá presunúť.").into());
        }
        text.push(tr("Zmazané natrvalo sa už nedá vrátiť.").into());
        let buttons = vec![(tr("Zmazať natrvalo"), true), (tr("Zrušiť"), false)];
        self.ask(tr("Zmazať natrvalo?").into(), text, buttons, 1, Ask::Erase(files));
    }

    /// Otázka je na obrazovke dosť dlho na to, aby na ňu odpoveď naozaj patrila.
    fn ready(&self) -> bool {
        self.dialog().is_some_and(|d| match (&d.what, d.since) {
            (Ask::Queue(..) | Ask::Erase(_) | Ask::Server(_), s) => {
                s.is_some_and(|s| s.elapsed() > Duration::from_millis(400))
            }
            _ => true,
        })
    }

    pub(super) fn dialog_shown(&mut self) {
        if self.dialog().is_some() {
            self.work.dialogs[0].since.get_or_insert_with(Instant::now);
        }
    }

    fn press_button(&mut self, i: usize) {
        if !self.ready() || i >= self.work.dialogs[0].buttons.len() || i == 0 && self.work.dialogs[0].bad {
            return;
        }
        let d = self.work.dialogs.remove(0);
        let (text, all, n) = (d.text(0), d.on(0), d.buttons.len());
        let (given, part) = (d.given_sum(), parse_size(&d.text(1)));
        let (query, plan) = (d.query(), if i == 0 { d.plan().unwrap_or_default() } else { Default::default() });
        match d.what {
            Ask::Queue(id, a) => {
                if d.secret && a[i] == Answer::Retry {
                    archive::add_key(&text);
                }
                self.work.queue.answer(id, a[i], all)
            }
            Ask::Sync(rows, left, right) => {
                if i < n - 1 {
                    let (job, bin) = sync(&rows, &left, &right, i, all);
                    self.taken(self.active, false);
                    self.submit(job);
                    self.submit(Job::remove(What::Bin, &bin));
                }
            }
            _ if i > 0 => {}
            Ask::Nothing => {}
            Ask::Server(reply) => _ = reply.send(text),
            Ask::Connect => {
                if let Some(to) = remote::typed(&server(&text)) {
                    self.visit(self.active, to);
                }
            }
            Ask::Twins(dir) => {
                if let Ok(t) = (Query { name: text, ..Default::default() }).compile() {
                    self.search(dir, Find::with(Seek::Twins(t)));
                }
            }
            Ask::Compare(left, other) => {
                self.active = 0;
                self.search(left, Find::with(Seek::Versus { other, content: all }));
            }
            Ask::Sums(files, root) => {
                self.taken(self.active, false);
                let job = match given {
                    Some(s) => (What::Check, PathBuf::from(s)),
                    None => (What::Sum, root.join(jobs::valid_name(&text).unwrap_or_default())),
                };
                let pairs = files.into_iter().map(|f| (f, job.1.clone())).collect();
                self.submit(Job { what: job.0, pairs, undo: false, seen: vec![] });
            }
            Ask::Split(file, _) => {
                let to = file.parent().and_then(|here| typed_path(&text, here));
                if let (Some(to), Some(size), Some(name)) = (to, part, file.file_name()) {
                    let pairs = vec![(file.clone(), to.join(name))];
                    self.submit(Job { what: What::Split(size), pairs, undo: false, seen: vec![] });
                }
            }
            Ask::Join(whole) => {
                if let Some(to) = whole.parent().and_then(|here| typed_path(&text, here)) {
                    self.submit(Job { what: What::Join, pairs: vec![(whole, to)], undo: false, seen: vec![] });
                }
            }
            Ask::Find(dir) => {
                if let Ok(f) = Find::new(query) {
                    self.search(dir, f);
                }
            }
            Ask::Rename(..) => {
                self.taken(self.active, false);
                self.submit(Job { what: What::Rename, pairs: plan.pairs, undo: false, seen: vec![] });
            }
            Ask::Erase(files) => _ = self.submit(Job::remove(What::Erase, &files)),
            Ask::Into(what, files, here) => match typed_path(&text, &here) {
                Some(to) => {
                    let pane = (0..2).find(|&p| self.panes[p].tab().path == here);
                    if let Some(p) = pane {
                        self.taken(p, what == What::Move);
                    }
                    self.submit(Job::into_dir(what, &files, &to));
                }
                None => self.toast(tr("Takáto cesta neexistuje").into(), false),
            },
            Ask::Folder(dir) => self.quick(Deed::Folder, dir, OsString::new(), &text),
            Ask::Pack(files, here) => {
                if let Some(to) = typed_path(&text, &here) {
                    self.taken(self.active, false);
                    let pairs = files.into_iter().map(|f| (f, to.clone())).collect();
                    self.submit(Job { what: What::Pack, pairs, undo: false, seen: vec![] });
                }
            }
            Ask::Unpack(files, here) => {
                if let Some(to) = typed_path(&text, &here) {
                    self.taken(self.active, false);
                    let one = |f: PathBuf| {
                        let to = if all { to.join(archive::stem(&f)) } else { to.clone() };
                        (f, to)
                    };
                    self.submit(Job {
                        what: What::Unpack,
                        pairs: files.into_iter().map(one).collect(),
                        undo: false,
                        seen: vec![],
                    });
                }
            }
        }
        if self.work.closing && self.work.dialogs.is_empty() && !self.work.queue.busy() {
            self.command(SC_CLOSE);
        }
    }

    /// Klávesy patria otázke, kým je otvorená.
    pub(super) fn dialog_key(&mut self, key: VIRTUAL_KEY, ctrl: bool, shift: bool) -> bool {
        if self.dialog().is_none() {
            return false;
        }
        let (hwnd, hidden) = (self.hwnd, self.hidden);
        let d = &mut self.work.dialogs[0];
        if d.at == 0 && !d.hints.is_empty() {
            let all = d.hints.len();
            match key {
                VK_ESCAPE => {
                    d.hints.clear();
                    return true;
                }
                VK_UP | VK_DOWN => {
                    let i = match (d.hint, key == VK_DOWN) {
                        (None, true) => 0,
                        (None, false) => all - 1,
                        (Some(i), true) => (i + 1) % all,
                        (Some(i), false) => (i + all - 1) % all,
                    };
                    d.hint = Some(i);
                    d.take_hint(i);
                    return true;
                }
                // Tab doplní a ponúkne, čo je ďalej.
                VK_TAB if !shift => {
                    d.take_hint(d.hint.unwrap_or(0));
                    d.suggest(hidden);
                    return true;
                }
                _ => {}
            }
        }
        let (n, first) = (d.buttons.len(), d.first_button());
        // V otázke bez polí sa chodí iba po tlačidlách, Enter na políčku by inak stlačil prvé, teda prepísať.
        let from = if d.fields.is_empty() { first } else { 0 };
        let turn = |d: &mut Dialog, back: bool| {
            let all = first + n - from;
            d.at = from + (d.at - from + if back { all - 1 } else { 1 }) % all;
        };
        match key {
            // Posledné tlačidlo nič ďalšie nezmení: zrušiť alebo zastaviť.
            VK_ESCAPE => self.press_button(n - 1),
            VK_RETURN => {
                let i = d.sel();
                self.press_button(i);
            }
            VK_TAB => turn(d, shift),
            VK_PRIOR => d.scroll(-5),
            VK_NEXT => d.scroll(5),
            // Pole je jeden riadok, šípka dole ide na ďalšie.
            VK_UP | VK_DOWN if from == 0 => turn(d, key == VK_UP),
            // Heslo nesmie skončiť v histórii schránky.
            VK_C | VK_X if ctrl && d.secret => {}
            _ if let Some(f) = d.fields.get_mut(d.at) => {
                let before = f.1.string();
                line_key(hwnd, &mut f.1, key, ctrl, shift);
                if f.1.string() != before {
                    d.suggest(hidden);
                }
                d.review();
            }
            VK_LEFT | VK_UP => turn(d, true),
            VK_RIGHT | VK_DOWN => turn(d, false),
            VK_SPACE if d.fields.is_empty() => d.toggle(0),
            VK_SPACE if d.at < first => d.toggle(d.at - d.fields.len()),
            _ => {}
        }
        true
    }

    /// Kliknutie na ponuku ju doplní a zavrie ponuky.
    pub(super) fn click_hint(&mut self, i: usize) {
        if let Some(d) = self.work.dialogs.first_mut() {
            d.take_hint(i);
            d.hints.clear();
        }
    }

    pub(super) fn dialog_scroll(&mut self, by: i32) {
        self.work.dialogs[0].scroll(by);
        self.dirty = true;
    }

    pub(super) fn dialog_letter(&mut self, c: char) -> bool {
        if self.dialog().is_none() {
            return false;
        }
        let d = &mut self.work.dialogs[0];
        if let Some(f) = d.fields.get_mut(d.at) {
            f.1.insert(c.encode_utf8(&mut [0; 4]));
            d.suggest(self.hidden);
            d.review();
        }
        true
    }

    // --- Premenovanie a nový priečinok ---

    fn rename(&mut self) {
        let pane = self.active;
        let t = self.panes[pane].tab();
        let Some(e) = t.current() else { return };
        let (name, dir) = (e.name.clone(), e.is_dir());
        let text = e.file().to_string_lossy().into_owned();
        let line = Line { caret: stem(&text, dir), anchor: 0, text: text.chars().collect() };
        self.edit = Some(Edit::new(pane, Goal::Name(name), line));
        self.cursor(self.panes[pane].tab().cursor, false);
    }

    /// Premenuje alebo vytvorí priečinok na vlákne, sieťový disk by inak zastavil okno.
    pub(super) fn quick(&mut self, deed: Deed, dir: PathBuf, old: OsString, text: &str) {
        let name = match jobs::valid_name(text) {
            Ok(n) => n,
            Err(e) => {
                self.toast(e, false);
                return self.again(deed, &dir, old, text);
            }
        };
        if old == *name {
            return;
        }
        let (from, to) = (dir.join(&old), dir.join(&name));
        if deed == Deed::Move {
            self.release(&Job::remove(What::Move, std::slice::from_ref(&from)));
        }
        let (tx, owner) = (self.tx.clone(), self.hwnd.0 as isize);
        std::thread::spawn(move || {
            let r = jobs::quick(HWND(owner as _), deed, &from, &to);
            tell(&tx, News::Named { deed, dir, old, new: name, r });
        });
    }

    pub(super) fn named(
        &mut self,
        deed: Deed,
        dir: PathBuf,
        old: OsString,
        new: String,
        r: std::result::Result<(), String>,
    ) {
        let (from, to) = (dir.join(&old), dir.join(&new));
        match r {
            Err(e) => {
                if !e.is_empty() {
                    self.toast(e, false);
                    self.again(deed, &dir, old, &new);
                }
            }
            Ok(()) => {
                self.work.toast = None;
                let folder = deed == Deed::Folder;
                let back = if folder {
                    Job { undo: true, ..Job::remove(What::Bin, std::slice::from_ref(&to)) }
                } else {
                    // Karty otvorené v premenovanom priečinku idú s ním.
                    for t in self.panes.iter_mut().flat_map(|p| &mut p.tabs) {
                        if let Ok(rest) = t.path.strip_prefix(&from) {
                            t.path = if rest.as_os_str().is_empty() { to.clone() } else { to.join(rest) };
                        }
                    }
                    Job { what: What::Move, pairs: vec![(to, from)], undo: true, seen: vec![] }
                };
                self.panes.iter_mut().flat_map(|p| &mut p.tabs).for_each(|t| t.follow(&back.pairs));
                // Do Koša sa zo servera nedá.
                self.work.remember(Some(back).filter(|b| !folder || !b.far()));
                for p in self.panes.iter_mut().filter(|p| same(&p.tab().path, &dir)) {
                    p.tab_mut().want(new.clone().into());
                }
                for i in 0..self.shown() {
                    if same(&self.panes[i].tab().path, &dir) {
                        self.refresh(i);
                    }
                }
                self.title();
            }
        }
        self.refresh_unwatched();
    }

    /// Napísaný názov sa nestratí, dá sa iba opraviť.
    fn again(&mut self, deed: Deed, dir: &Path, old: OsString, text: &str) {
        let pane = self.active;
        if deed == Deed::Folder {
            self.ask_folder(dir.into(), text);
        } else if self.edit.is_none()
            && let Ok(row) = dir.join(old).strip_prefix(&self.panes[pane].tab().path)
        {
            self.edit = Some(Edit::new(pane, Goal::Name(row.into()), ending(text)));
        }
    }

    /// Čo Windows nesleduje, sa po zmene prečíta znova.
    pub(super) fn refresh_unwatched(&mut self) {
        for i in 0..self.shown() {
            let t = self.panes[i].tab();
            // Server by sa po neúspechu pri každom návrate do okna znova pýtal na heslo.
            let waits = remote::is(&t.path) && (t.busy || matches!(t.state, State::Failed(_)));
            if t.watch.is_none() && t.state != State::Reading && !waits {
                self.refresh(i);
            }
        }
    }

    // --- Schránka a polica ---

    fn copy(&mut self, files: Vec<PathBuf>, cut: bool) {
        if files.is_empty() {
            return;
        }
        match clips::copy_files(self.hwnd, &files, cut) {
            Ok(()) => self.toast(tf("V schránke: {}", &[&files.len()]), false),
            Err(e) => self.toast(e.message(), false),
        }
    }

    fn paste(&mut self, dir: PathBuf) {
        let Some((files, cut)) = clips::files(self.hwnd) else { return };
        let what = if cut { What::Move } else { What::Copy };
        self.submit(Job::into_dir(what, &files, &dir));
        if cut {
            // Po presune by schránka ukazovala na miesto, kde už nič nie je.
            clips::clear(self.hwnd);
        }
    }

    fn shelve(&mut self, files: Vec<PathBuf>) {
        if files.is_empty() {
            return;
        }
        let n = files.len();
        if let Err(e) = shelve(&files) {
            return self.toast(e.to_string(), false);
        }
        self.toast(tf("Na polici: {}", &[&n]), false);
    }

    /// Ostrov ukazuje, čo sa deje, aj keď správcu nevidno. Prázdna správa = už nič.
    pub(super) fn tell_island(&self) {
        let v = &self.work.view;
        let asks = self.work.dialogs.iter().any(|d| matches!(d.what, Ask::Queue(..)));
        let text = v.now.as_ref().map_or_else(String::new, |p| {
            let how = if asks { "ask" } else { ["run", "pause"][usize::from(v.paused)] };
            let part = p.part().map_or(-1, |x| (x * 100.0) as i32);
            format!("{how}\n{part}\n{}", verb(p.what, p.undo))
        });
        if let Some(h) = island() {
            send(h, PROGRESS, &text);
        }
        if v.now.is_none() && !self.work.queue.busy() {
            unsafe { _ = KillTimer(Some(self.hwnd), T_ISLAND) };
        }
    }

    // --- Vstup ---

    pub(super) fn work_act(&mut self, a: Do) {
        let pane = self.active;
        match a {
            Do::Shade => {}
            Do::Button(i) => self.press_button(i),
            Do::Check(i) if self.ready() => self.work.dialogs[0].toggle(i),
            Do::Field(i) if self.ready() => self.work.dialogs[0].at = i,
            Do::Pause => {
                self.work.queue.pause(!self.work.view.paused);
                self.work.view.paused ^= true;
                self.tell_island();
            }
            Do::Stop => self.work.queue.stop(),
            // Pod otázkou sa nič nové nezačne.
            _ if self.dialog().is_some() => {}
            Do::Bin if self.in_bin(pane) => {
                let files = self.chosen(pane);
                if !files.is_empty() {
                    self.ask_erase(files, false);
                }
            }
            Do::Restore => self.restore(),
            Do::Empty => self.ask_empty(),
            Do::Rename | Do::View | Do::Edit | Do::Copy | Do::Move | Do::Folder if self.binned(pane) => {}
            Do::Rename | Do::Edit | Do::Move | Do::Folder | Do::Bin if self.sealed(pane) => {}
            Do::Edit if self.on_server(pane) => {}
            Do::Undo => self.undo(),
            Do::Sync => self.ask_sync(),
            Do::Copies => self.mark_copies(),
            Do::Use(3) => self.ask_twins(),
            Do::Use(i) => {
                let dir = self.panes[pane].tab().path.clone();
                let seek = match i {
                    0 => Seek::Space,
                    1 => Seek::Big(None),
                    _ => Seek::Big(Some(crate::find::year_ago())),
                };
                self.show_use(dir, seek);
            }
            Do::Rename => self.rename(),
            Do::View => self.view_file(),
            Do::Edit => {
                if let Some((p, false)) = self.full_path(pane, self.panes[pane].tab().cursor) {
                    self.edit_here(p);
                }
            }
            Do::Copy => self.ask_into(What::Copy),
            Do::Move => self.ask_into(What::Move),
            Do::Folder => {
                if let Some(dir) = self.place(pane) {
                    self.ask_folder(dir, "");
                }
            }
            Do::Bin => {
                self.taken_to_bin(self.chosen(pane));
            }
            Do::Check(_) | Do::Field(_) => {}
        }
    }

    /// Klávesy na prácu so súbormi. `false` = nepatrí sem.
    pub(super) fn work_key(&mut self, key: VIRTUAL_KEY, ctrl: bool, shift: bool) -> bool {
        let pane = self.active;
        if self.in_bin(pane) {
            match key {
                VK_R if ctrl && shift => self.restore(),
                VK_E if ctrl && shift => self.ask_empty(),
                VK_F8 | VK_DELETE if !ctrl => self.work_act(Do::Bin),
                VK_C | VK_X | VK_V | VK_M | VK_K | VK_J | VK_P | VK_INSERT if ctrl || shift && key == VK_INSERT => {
                    _ = self.binned(pane)
                }
                _ => return self.work_key_here(key, ctrl, shift),
            }
            return true;
        }
        self.work_key_here(key, ctrl, shift)
    }

    fn work_key_here(&mut self, key: VIRTUAL_KEY, ctrl: bool, shift: bool) -> bool {
        let pane = self.active;
        let changes = match key {
            VK_C => ctrl && !shift,
            VK_X | VK_V | VK_M | VK_K | VK_J => ctrl,
            VK_P => ctrl && !shift,
            VK_INSERT => ctrl || shift,
            VK_F8 | VK_DELETE => shift && !ctrl,
            _ => false,
        };
        if changes && self.sealed(pane) {
            return true;
        }
        // Vložiť a zmazať sa na serveri dá, ostatné potrebuje súbor v PC.
        let pastes = matches!(key, VK_V | VK_F8 | VK_DELETE) || key == VK_INSERT && !ctrl;
        if changes && !pastes && self.on_server(pane) {
            return true;
        }
        match key {
            VK_C if ctrl && shift => {
                let files = self.chosen(pane);
                let text = files.iter().map(|p| remote::shown(p)).collect::<Vec<_>>().join("\r\n");
                if !files.is_empty() {
                    match clips::copy_text(self.hwnd, &text) {
                        Ok(()) => self.toast(tf("V schránke: {}", &[&files.len()]), false),
                        Err(e) => self.toast(e.message(), false),
                    }
                }
            }
            VK_C | VK_INSERT if ctrl => self.copy(self.chosen(pane), false),
            VK_X if ctrl => self.copy(self.chosen(pane), true),
            VK_V if ctrl => _ = self.place(pane).map(|dir| self.paste(dir)),
            VK_INSERT if shift => _ = self.place(pane).map(|dir| self.paste(dir)),
            VK_Z if ctrl => self.undo(),
            VK_P if ctrl && !shift => self.shelve(self.chosen(pane)),
            VK_M if ctrl => self.ask_rename(),
            VK_K if ctrl => self.ask_sums(),
            VK_J if ctrl && shift => self.ask_split(),
            VK_J if ctrl => self.ask_join(),
            _ if ctrl => return false,
            VK_F8 | VK_DELETE if shift && self.careful() => {
                self.toast(tr("Tu sa maže iba do Koša (F8)").into(), false);
            }
            VK_F8 | VK_DELETE if shift => {
                let files = self.chosen(pane);
                if !files.is_empty() {
                    self.ask_erase(files, false);
                }
            }
            VK_DELETE => self.work_act(Do::Bin),
            VK_F2 | VK_F3 | VK_F4 | VK_F5 | VK_F6 | VK_F7 | VK_F8 => {
                let name = format!("F{}", key.0 - VK_F1.0 + 1);
                let k = KEYS.iter().find(|k| k.0 == name).expect("kláves v spodnom paneli");
                self.work_act(k.2);
            }
            _ => return false,
        }
        true
    }

    /// Stlačenie na riadku. Výber sa hneď zruší, iba ak riadok nie je jeho časťou.
    pub(super) fn grab(&mut self, at: (f32, f32), pane: usize, row: usize, clear: bool) {
        self.work.grab = Some(Grab { at, pane, row, clear });
    }

    pub(super) fn mouse_up(&mut self) {
        if let Some(g) = self.work.grab.take().filter(|g| g.clear) {
            let t = self.panes[g.pane].tab_mut();
            t.mark_all(false);
            self.clicked = (t.id, g.row);
            self.dirty = true;
        }
    }

    pub(super) fn maybe_drag(&mut self, at: (f32, f32), down: bool) {
        let far = |g: &Grab| (g.at.0 - at.0).hypot(g.at.1 - at.1) > 5.0 * self.k;
        if !down {
            self.work.grab = None;
        } else if self.work.grab.as_ref().is_some_and(far)
            && let Some(g) = self.work.grab.take()
            && !self.sealed(g.pane)
            && !self.on_server(g.pane)
        {
            let marked = self.panes[g.pane].tab().is_marked(g.row);
            let files = if marked {
                self.chosen(g.pane)
            } else {
                self.full_path(g.pane, g.row).map(|p| p.0).into_iter().collect()
            };
            self.work.later = Some(Later::Drag(files));
        }
    }

    pub(super) fn right_down(&mut self, m: (f32, f32)) {
        if matches!(self.under(m), Some(Act::Menu(_) | Act::MenuBack)) {
            return;
        }
        self.dirty |= self.context.take().is_some();
        let Some(Act::Body(p)) = self.under(m) else { return };
        (self.active, self.edit, self.popup) = (p, None, None);
        let row = self.row_at(p, m);
        let t = self.panes[p].tab_mut();
        if t.entry(row).is_none() || !t.is_marked(row) {
            t.mark_all(false);
        }
        if t.entry(row).is_some() {
            t.step_to(row, false);
        }
        self.title();
        self.dirty = true;
    }

    pub(super) fn ask_properties(&mut self) {
        let pane = self.active;
        if !self.sealed(pane)
            && !self.on_server(pane)
            && let Some((p, _)) = self.full_path(pane, self.panes[pane].tab().cursor)
        {
            self.work.later = Some(Later::Properties(p));
        }
    }

    /// Ponuka na mieste kliknutia, z klávesnice pri kurzore. So Shiftom hneď tá od Windows.
    pub(super) fn open_menu(&mut self, lp: LPARAM) {
        let (pane, keyboard) = (self.active, lp.0 as i32 == -1);
        let shift = !keyboard && unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
        let t = self.panes[pane].tab();
        let (x, y) = crate::mouse(lp);
        let (mut at, mut empty) = (POINT { x: x as i32, y: y as i32 }, t.order.is_empty());
        if keyboard {
            let Some(r) = &self.places().1[pane] else { return };
            let (x, y, _, h) = self.pixels(r.list);
            let row = ((t.cursor / t.wide) as f64 + 1.0) * self.row() - t.shown_top() as f64;
            at = POINT { x: x as i32 + (40.0 * self.k) as i32, y: y as i32 + (row as i32).clamp(0, h as i32) };
            unsafe { _ = ClientToScreen(self.hwnd, &mut at) };
        } else {
            let m = self.client(lp);
            match self.under(m) {
                Some(Act::Body(p)) if p == pane => empty |= t.entry(self.row_at(p, m)).is_none(),
                _ => return,
            }
        }
        let bin = self.in_bin(pane);
        if empty && t.find.is_some() || self.look.is_some() || !bin && (self.sealed(pane) || self.on_server(pane)) {
            return;
        }
        let t = self.panes[pane].tab();
        let picked = if empty { Vec::new() } else { self.chosen(pane) };
        let dir = t.path.clone();
        if shift && !bin {
            self.work.later = Some(Later::Menu { at, dir, picked, more: true });
            return;
        }
        let rows = self.menu_rows(pane, &picked);
        if !bin {
            shell::warm(picked.clone());
        }
        let mut c = at;
        unsafe { _ = ScreenToClient(self.hwnd, &mut c) };
        let at_window = (c.x as f32 / self.k, c.y as f32 / self.k);
        self.context = Some(Context { at: at_window, screen: at, rows, sel: 0, dir, picked });
        (self.popup, self.edit, self.dirty) = (None, None, true);
    }

    fn menu_rows(&self, pane: usize, picked: &[PathBuf]) -> Vec<&'static str> {
        if self.in_bin(pane) {
            return match picked {
                [] => vec!["Ctrl+Shift+E", "-", "Ctrl+A", "Ctrl+R"],
                _ => vec!["Ctrl+Shift+R", "Shift+F8", "-", "Ctrl+Shift+E"],
            };
        }
        if picked.is_empty() {
            return vec!["Ctrl+V", "F7", "-", "Ctrl+A", "Ctrl+R", "-", ""];
        }
        let folder = self.full_path(pane, self.panes[pane].tab().cursor).is_some_and(|p| p.1);
        let one = picked.len() == 1;
        let mut rows = Vec::new();
        if one {
            rows.push("Enter");
            if folder && self.dual {
                rows.push("Ctrl+Right");
            }
            if !folder {
                rows.extend(["F3", "F4"]);
            }
            rows.push("-");
        }
        rows.extend(["Ctrl+X", "Ctrl+C", "Ctrl+Shift+C", "-"]);
        if one {
            rows.push("F2");
        } else {
            rows.push("Ctrl+M");
        }
        rows.extend(["F8", "-", "Ctrl+P", "Alt+F5"]);
        if one && !folder && archive::known(&picked[0]) {
            rows.push("Alt+F9");
        }
        if one {
            rows.push("Alt+Enter");
        }
        rows.extend(["-", ""]);
        rows
    }

    fn menu_pick(&mut self, pick: Pick, dir: PathBuf, picked: Vec<PathBuf>) {
        self.dirty = true;
        let one = match &*picked {
            [p] if p.is_dir() => Some(p.clone()),
            _ => None,
        };
        // Kým bola ponuka otvorená, zoznam sa mohol zmeniť. Platí to, na čo sa kliklo.
        match pick {
            Pick::Nothing => {}
            Pick::Own => self.shelve(picked),
            Pick::Verb("cut") => self.copy(picked, true),
            Pick::Verb("copy") => self.copy(picked, false),
            Pick::Verb("paste") => self.paste(one.unwrap_or(dir)),
            Pick::Verb("delete") => self.taken_to_bin(picked),
            Pick::Verb("rename") => {
                let now = self.full_path(self.active, self.panes[self.active].tab().cursor);
                if now.is_some_and(|n| picked.contains(&n.0)) {
                    self.rename();
                }
            }
            Pick::Verb(_) => {
                if let Some(p) = one {
                    self.go(self.active, p, None);
                }
            }
        }
    }

    // --- Pustenie súborov v okne ---

    /// Kam by sa súbory pustili na tomto mieste.
    fn drop_place(&self, m: (f32, f32)) -> Option<(Act, Option<usize>, PathBuf)> {
        self.drop_target(m).filter(|t| archive::split(&t.2).is_none() && !bin::is(&t.2))
    }

    fn drop_target(&self, m: (f32, f32)) -> Option<(Act, Option<usize>, PathBuf)> {
        let a = self.under(m)?;
        let tab = |p: usize| self.panes[p].tab().path.clone();
        let (row, to) = match a {
            Act::Body(p) => match self.full_path(p, self.row_at(p, m)) {
                Some((dir, true)) => (Some(self.row_at(p, m)), dir),
                // Výsledky hľadania nie sú priečinok, nebolo by jasné, kam súbor padne.
                _ if self.panes[p].tab().find.is_some() => return None,
                _ => (None, tab(p)),
            },
            Act::Path(p) | Act::Sort(p, _) if self.panes[p].tab().find.is_some() => return None,
            Act::Path(p) | Act::Sort(p, _) => return Some((Act::Body(p), None, tab(p))),
            Act::Tab(p, i) => (None, self.panes[p].tabs[i].path.clone()),
            Act::Crumb(p, i) => (None, crumbs(&tab(p)).into_iter().nth(i)?.1),
            Act::Fav(i) => (None, self.stars().into_iter().nth(i)?),
            Act::Drive(i) => (None, self.drives.get(i)?.path.clone()),
            _ => return None,
        };
        Some((a, row, to))
    }

    fn drag_over(&mut self, at: POINT, keys: MODIFIERKEYS_FLAGS, allowed: DROPEFFECT) -> DROPEFFECT {
        let mut at = at;
        unsafe { _ = ScreenToClient(self.hwnd, &mut at) };
        let m = (at.x as f32, at.y as f32);
        self.mouse_moved(Some(m));
        self.scroll_edge(m);
        let before = self.work.aim;
        let e = self.aim(m, keys, allowed);
        if e == DROPEFFECT_NONE {
            self.work.aim = None;
        }
        self.dirty |= self.work.aim != before;
        e
    }

    fn aim(&mut self, m: (f32, f32), keys: MODIFIERKEYS_FLAGS, allowed: DROPEFFECT) -> DROPEFFECT {
        if self.covered() || self.look.is_some() {
            return DROPEFFECT_NONE;
        }
        let Some((mut a, mut row, mut to)) = self.drop_place(m) else { return DROPEFFECT_NONE };
        let Some(o) = &mut self.work.over else { return DROPEFFECT_NONE };
        let files = o.files.as_deref().unwrap_or_default();
        // Ťahaný priečinok sám nie je cieľ, pustenie na ňom patrí zoznamu okolo.
        if let Act::Body(p) = a
            && row.is_some()
            && files.iter().any(|f| same(f, &to))
        {
            (a, row, to) = (Act::Body(p), None, self.panes[p].tab().path.clone());
        }
        if o.to != to {
            o.same_disk = files.first().is_some_and(|f| jobs::same_disk(f, &to));
            o.to = to.clone();
        }
        let e = effect(keys.contains(MK_CONTROL), keys.contains(MK_SHIFT), o.same_disk, allowed);
        self.work.aim = Some((a, row));
        let here = files.iter().all(|f| f.parent().is_some_and(|d| same(d, &to))) && !files.is_empty();
        let into_itself = files.iter().any(|f| to.starts_with(f));
        if into_itself || here && e == DROPEFFECT_MOVE { DROPEFFECT_NONE } else { e }
    }

    /// Pri hornom a dolnom okraji sa zoznam pod ťahanými súbormi posúva.
    fn scroll_edge(&mut self, m: (f32, f32)) {
        let Some(o) = self.work.over.as_mut().filter(|o| o.scrolled.elapsed() > Duration::from_millis(60)) else {
            return;
        };
        o.scrolled = Instant::now();
        let Some(Act::Body(p)) = self.under(m) else { return };
        let Some((_, top, _, h)) = self.places().1[p].as_ref().map(|r| self.pixels(r.list)) else { return };
        let (y, edge, row) = (m.1 - top as f32, 26.0 * self.k, self.row());
        let by = if y < edge {
            -row
        } else if y > h as f32 - edge {
            row
        } else {
            return;
        };
        self.scroll(p, self.panes[p].tab().top + by, false);
    }

    /// Koniec ťahania nad oknom, aj keď sa nič nepustilo.
    fn drag_end(&mut self) {
        (self.work.over, self.work.aim) = (None, None);
        self.mouse_moved(None);
        self.dirty = true;
    }
}

fn question(id: u64, q: Question) -> Dialog {
    let (title, text, buttons, answers, sel) = match q {
        Question::Exists { path, new, old } => {
            let side = |s: &jobs::Side| {
                if s.dir { tr("priečinok").into() } else { format!("{} · {}", size(s.size), date(s.time)) }
            };
            let text = vec![remote::shown(&path), tf("Nový: {}", &[&side(&new)]), tf("Pôvodný: {}", &[&side(&old)])];
            let mut b = vec![
                (tr("Prepísať"), true),
                (tr("Iba novšie"), true),
                (tr("Ponechať oba"), false),
                (tr("Preskočiť"), false),
                (tr("Zastaviť"), false),
            ];
            let mut a = vec![Answer::Over, Answer::Newer, Answer::Both, Answer::Skip, Answer::Stop];
            if new.dir || old.dir {
                b.drain(..2);
                a.drain(..2);
            }
            let sel = a.len() - 2;
            (tr("Taký názov už v cieli je"), text, b, a, sel)
        }
        Question::Trouble { path, why } => {
            let b = vec![(tr("Skúsiť znova"), false), (tr("Preskočiť"), false), (tr("Zastaviť"), false)];
            let a = vec![Answer::Retry, Answer::Skip, Answer::Stop];
            (tr("Toto sa nepodarilo"), vec![remote::shown(&path), why], b, a, 1)
        }
        Question::Password { path, again } => {
            let title = if again { tr("Heslo nesedí") } else { tr("Archív chce heslo") };
            return Dialog {
                title: title.into(),
                text: vec![path.to_string_lossy().into()],
                fields: vec![("", Line::default())],
                buttons: vec![(tr("Rozbaliť"), false), (tr("Preskočiť"), false), (tr("Zastaviť"), false)],
                secret: true,
                what: Ask::Queue(id, vec![Answer::Retry, Answer::Skip, Answer::Stop]),
                ..Default::default()
            };
        }
    };
    let what = Ask::Queue(id, answers);
    let checks = vec![(tr("Pre všetky ďalšie"), false)];
    Dialog { title: title.into(), text, at: checks.len() + sel, checks, buttons, what, ..Default::default() }
}

/// Okno sa nemá zavrieť ani vypnúť, kým sa pracuje. `None` = môže.
pub(super) fn closing(m: &mut Manager, msg: u32) -> Option<isize> {
    if !m.work.queue.busy() {
        return None;
    }
    if msg == WM_QUERYENDSESSION {
        let why = HSTRING::from(tr("Ostro ešte pracuje so súbormi"));
        unsafe { _ = ShutdownBlockReasonCreate(m.hwnd, &why) };
        return Some(0);
    }
    if m.work.dialogs.is_empty() {
        m.work.closing = true;
        m.work.queue.pause(false);
        unsafe { _ = ShowWindowAsync(m.hwnd, SW_HIDE) };
    } else {
        // Bez odpovede by sa skryté okno nikdy nedokončilo.
        (m.edit, m.popup, m.palette, m.context) = (None, None, None, None);
        unsafe { _ = MessageBeep(MB_ICONASTERISK) };
    }
    Some(0)
}

/// Ťahanie a ponuka Windows. Hlavná slučka vtedy stojí, snímky poháňa časovač.
pub(super) fn later(hwnd: HWND) {
    let Some(l) = with(|m| m.work.later.take()).flatten() else { return };
    unsafe { SetTimer(Some(hwnd), T_LOOP, 16, None) };
    match l {
        Later::Drag(files) => {
            // Presunuté súbory zmaže ten, kto ich prevzal. Tu sa po ťahaní nemaže nikdy nič.
            if let Err(e) = files::drag(hwnd, &files, DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK) {
                eprintln!("ťahanie: {e:?}");
            }
        }
        Later::Properties(p) => {
            if let Err(e) = shell::execute(&p, w!("properties"), SEE_MASK_INVOKEIDLIST) {
                eprintln!("vlastnosti: {e:?}");
            }
        }
        Later::Kinds => {
            let rows = with(|m| m.pick_kinds()).unwrap_or_default();
            let lend: crate::menu::Lend = &|f| _ = with(|m| f(&m.g, &m.th));
            if let Some(i) = crate::menu::popup(hwnd, &rows, lend).checked_sub(1) {
                with(|m| m.pick_kind(i));
            }
            unsafe { _ = SetForegroundWindow(hwnd) };
        }
        Later::Menu { at, dir, picked, more } => {
            let own = (!picked.is_empty()).then(|| tr("Pridať na policu"));
            match shell::menu(hwnd, at, &dir, &picked, own, more) {
                Ok(pick) => _ = with(|m| m.menu_pick(pick, dir, picked)),
                Err(e) => eprintln!("ponuka Windows: {e:?}"),
            }
        }
    }
    unsafe { _ = KillTimer(Some(hwnd), T_LOOP) };
    with(|m| {
        m.mouse_moved(None);
        m.refresh_unwatched();
    });
}

/// Súbory pustené v okne.
#[implement(IDropTarget)]
struct Target {
    hwnd: isize,
    data: Mutex<bool>,
}

impl Target {
    fn over(&self, keys: MODIFIERKEYS_FLAGS, at: &POINTL, effect: *mut DROPEFFECT) -> DROPEFFECT {
        let at = POINT { x: at.x, y: at.y };
        let allowed = unsafe { *effect };
        let ok = *self.data.lock().unwrap();
        let e = if ok { with(|m| m.drag_over(at, keys, allowed)) } else { None };
        let e = e.unwrap_or(DROPEFFECT_NONE);
        unsafe { *effect = e };
        e
    }
}

impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(
        &self,
        data: Ref<IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        at: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        let ok = files::has_files(data.as_ref());
        *self.data.lock().unwrap() = ok;
        if ok {
            // Archivátor by pri čítaní zoznamu hneď rozbaľoval. Spozná sa podľa toho, že presun neponúka.
            let now = unsafe { *effect }.contains(DROPEFFECT_MOVE);
            let files = data.as_ref().filter(|_| now).and_then(|d| files::unpack(d).ok());
            let over = Over { files, to: PathBuf::new(), same_disk: false, scrolled: Instant::now() };
            with(|m| m.work.over = Some(over));
        }
        self.over(keys, at, effect);
        Ok(())
    }

    fn DragOver(&self, keys: MODIFIERKEYS_FLAGS, at: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        self.over(keys, at, effect);
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        with(|m| m.drag_end());
        Ok(())
    }

    fn Drop(
        &self,
        data: Ref<IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        at: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        let e = self.over(keys, at, effect);
        let to = with(|m| m.work.over.as_ref().map(|o| o.to.clone())).flatten();
        with(|m| m.drag_end());
        let files = match (data.as_ref(), to.is_some() && e != DROPEFFECT_NONE) {
            (Some(d), true) => files::unpack(d).unwrap_or_default(),
            _ => Vec::new(),
        };
        let what = if e == DROPEFFECT_MOVE { What::Move } else { What::Copy };
        // Po „presune“ by súbory zmazal aj zdroj, hoci ich presúva už správca.
        if e == DROPEFFECT_MOVE {
            unsafe { *effect = DROPEFFECT_NONE };
        }
        let temp = files.iter().any(|f| files::is_temp(f));
        let id = with(|m| m.submit(Job::into_dir(what, &files, &to.unwrap_or_default()))).unwrap_or(0);
        if temp {
            wait(HWND(self.hwnd as _), id);
        }
        Ok(())
    }
}

/// Archivátor po pustení zmaže rozbalené súbory, preto sa čaká, kým je kópia hotová. Okno medzitým žije.
fn wait(hwnd: HWND, id: u64) {
    let mut m = MSG::default();
    while with(|m| m.work.queue.has(id)).unwrap_or(false) {
        unsafe {
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                if m.message == WM_QUIT {
                    return PostQuitMessage(0);
                }
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
            if !IsWindow(Some(hwnd)).as_bool() {
                return;
            }
            with(|m| m.step());
            MsgWaitForMultipleObjectsEx(None, 50, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        }
    }
}

pub(super) fn accept(hwnd: HWND) {
    let t: IDropTarget = Target { hwnd: hwnd.0 as isize, data: Mutex::new(false) }.into();
    if let Err(e) = unsafe { RegisterDragDrop(hwnd, &t) } {
        eprintln!("ťahanie do okna: {e:?}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drop_copies_or_moves() {
        let all = DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK;
        let e = |ctrl, shift, same| effect(ctrl, shift, same, all);
        assert_eq!((e(false, false, true), e(false, false, false)), (DROPEFFECT_MOVE, DROPEFFECT_COPY));
        assert_eq!((e(true, false, true), e(false, true, false)), (DROPEFFECT_COPY, DROPEFFECT_MOVE));
        // Čo zdroj nedovolí, sa nestane.
        assert_eq!(effect(false, true, true, DROPEFFECT_COPY), DROPEFFECT_COPY);
        assert_eq!(effect(true, false, true, DROPEFFECT_MOVE), DROPEFFECT_NONE);
        assert_eq!(effect(false, false, true, DROPEFFECT_LINK), DROPEFFECT_NONE);
    }

    #[test]
    fn forms_say_what_is_wrong() {
        let line = |s: &str| ("", Line::new(s));
        let check = |on| ("", on);
        let find = |name: &str, text: &str, re| {
            let (fields, checks) = (vec![line(name), line(text)], vec![check(re), check(false)]);
            let mut d = Dialog { fields, checks, what: Ask::Find("C:\\".into()), ..Default::default() };
            d.review();
            (d.bad, d.note.is_empty())
        };
        assert_eq!(
            [find("", "", false), find("a", "", false), find("", "(", false)],
            [(true, true), (false, true), (false, true)]
        );
        assert_eq!(find("a", "(", true), (true, false));
        let connect = |s: &str| {
            let mut d = Dialog { fields: vec![line(s)], what: Ask::Connect, ..Default::default() };
            d.review();
            !d.bad
        };
        assert!(
            connect("ja@server")
                && connect("ftp://server:21/x")
                && !connect("")
                && !connect("http://x")
                && !connect("a b")
        );
        let files = vec![("C:\\a.x".into(), false), ("C:\\b.x".into(), false)];
        let mut d = Dialog {
            fields: vec![line(""), line("c{n}")],
            checks: vec![check(false); 3],
            what: Ask::Rename(files, HashSet::new()),
            ..Default::default()
        };
        d.review();
        assert!(!d.bad && d.rows.len() == 2 && d.rows[1].new == "c2.x" && d.plan().unwrap().pairs.len() == 2);
        d.fields[1].1 = Line::new("c");
        d.review();
        assert!(d.bad && d.rows[0].bad && !d.note.is_empty());
    }

    #[test]
    fn path_hints_keep_the_archive_name() {
        let d = std::env::temp_dir().join(format!("ostro-ponuky-{}", std::process::id()));
        std::fs::create_dir_all(d.join("Stiahnuté")).unwrap();
        std::fs::write(d.join("Stary.txt"), "").unwrap();
        let text = format!("{}\\Stmoje.zip", d.display());
        let caret = text.chars().count() - "moje.zip".len();
        let line = Line { caret, anchor: caret, ..Line::new(&text) };
        let mut q = Dialog { fields: vec![("", line)], what: Ask::Pack(vec![], d.clone()), ..Default::default() };
        q.suggest(false);
        assert_eq!(q.hints.len(), 1, "súbory sa neponúkajú");
        q.take_hint(0);
        assert_eq!(q.text(0), format!("{}\\Stiahnuté\\moje.zip", d.display()));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn sync_goes_only_where_asked() {
        let row = |i| Entry { name: format!("{i}").into(), size: 1, time: 2, attr: 0, tag: i, other: (3, 4) };
        let rows: Vec<_> = (1..=5).map(row).collect();
        let go = |way, extra| {
            let (job, bin) = sync(&rows, Path::new("L:\\"), Path::new("R:\\"), way, extra);
            // Ku každému páru to, čo bolo pri porovnaní práve na strane, kam sa kopíruje.
            for (p, seen) in job.pairs.iter().zip(&job.seen) {
                let (size, time) = if p.1.starts_with("R:\\") { (3, 4) } else { (1, 2) };
                let one_side = p.0.ends_with("1") || p.0.ends_with("5");
                assert_eq!(*seen, (!one_side).then_some(Side { size, time, dir: false }));
            }
            let pairs = job.pairs;
            let short = |p: &Path| p.to_string_lossy().replace(":\\", "");
            let pairs: Vec<_> = pairs.iter().map(|p| format!("{}{}", short(&p.0), &short(&p.1)[..1])).collect();
            (pairs.join(" "), bin.iter().map(|p| short(p)).collect::<Vec<_>>().join(" "))
        };
        let want = |a: &str, b: &str| (a.to_string(), b.to_string());
        // Značky: iba vľavo, novší vľavo, rozdielny, novší vpravo, iba vpravo.
        assert_eq!(go(0, true), want("L1R L2R R4L R5L", ""));
        assert_eq!((go(1, false), go(1, true)), (want("L1R L2R L3R L4R", ""), want("L1R L2R L3R L4R", "R5")));
        assert_eq!((go(2, false).1, go(2, true)), (String::new(), want("R2L R3L R4L R5L", "L1")));
    }

    #[test]
    fn sums_and_parts_are_checked_first() {
        let form = |a: &str, b: &str, what| {
            let mut d = Dialog { fields: vec![("", Line::new(a)), ("", Line::new(b))], what, ..Default::default() };
            d.review();
            (d.bad, d.note)
        };
        let sums = |a: &str, b: &str| form(a, b, Ask::Sums(vec![], PathBuf::new()));
        assert!(!sums("a.sha256", "").0 && sums("a.txt", "").0 && sums("", "").0 && sums("a/b.md5", "").0);
        assert!(!sums("", &format!(" {}  a.iso", "Ab".repeat(16))).0 && sums("a.md5", "123").0);
        let split = |s: &str| form("C:\\", s, Ask::Split(PathBuf::new(), 1000 << 10));
        assert_eq!(split("300 kB"), (false, "Počet častí: 4".into()));
        assert!(split("1000 kB").0 && split("1 kB").0 && split("x").0);
    }

    #[test]
    fn keys_have_names_in_every_language() {
        assert!(KEYS.iter().all(|k| crate::lang::tr_in(2, k.1) != k.1 || k.1 == "Priečinok"));
    }

    #[test]
    fn rename_picks_the_stem() {
        assert_eq!([stem("správa.tar.gz", false), stem(".git", false), stem("v1.2", true)], [10, 4, 4]);
    }

    #[test]
    fn time_left_is_readable() {
        assert_eq!([left(1.0), left(42.0)], ["zostáva 5 s", "zostáva 45 s"]);
        assert_eq!([left(58.0), left(600.0), left(7500.0)], ["zostáva 1 min", "zostáva 10 min", "zostáva 2 h 5 min"]);
    }

    #[test]
    fn question_starts_on_skip() {
        let side = jobs::Side { size: 1, time: 0, dir: false };
        let ask = |old| question(1, Question::Exists { path: "C:\\a".into(), new: side, old });
        for (d, n) in [(ask(side), 5), (ask(jobs::Side { dir: true, ..side }), 3)] {
            let Ask::Queue(_, a) = &d.what else { panic!() };
            assert!(d.buttons.len() == n && a.len() == n && a[d.sel()] == Answer::Skip && a[n - 1] == Answer::Stop);
        }
    }
}
