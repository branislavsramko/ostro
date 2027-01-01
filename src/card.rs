//! Obsah ostrova. Karta má vždy šírku 600 jednotiek, zväčšuje ju až volajúci.
use crate::bluetooth::Device;
use crate::controls::Cmd;
use crate::day;
use crate::gfx::*;
use crate::hook::Answer;
use crate::icons;
use crate::lang::tr;
use crate::manager::Act;
use crate::media::ART;
use crate::pages::{self, Desk};
use crate::panels::{self, Pill};
use crate::settings::Edge;
use crate::taskbar::Slot;
use crate::theme::*;
use crate::{agents, sound, web, widgets};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::Win32::System::SystemInformation::GetLocalTime;

pub const W: f32 = 600.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Action {
    Tab(usize),
    OpenSettings,
    /// Časť v poradí `settings::AREAS` a téma.
    SetTheme(usize, usize),
    /// Svetlý režim časti alebo všetkých naraz.
    Light(usize, bool),
    LightAll(bool),
    /// Časť sa vráti k vzhľadu ostrova.
    Follow(usize),
    /// Otvorí vlastné farby časti.
    LookArea(usize),
    /// Vlastný vzhľad: zapnúť, čo sa farbí, zložka farby v poradí `Hsv` a ostatné úpravy.
    Look,
    LookPart(usize),
    LookTone(usize),
    LookEdge,
    LookRound,
    LookAlpha,
    LookCover,
    LookProgress(usize),
    LookReset,
    Section(usize),
    /// Poradie v `lang::LANGS`.
    Language(usize),
    Shape(bool),
    Size,
    OpenSize,
    Motion(u8),
    Autostart,
    Take(crate::takeover::Take),
    PickFiles,
    FileProgress,
    Shot(crate::shot::Act),
    ShotDir,
    ShotJpg(bool),
    ShotCursor,
    ShotCopy(bool),
    /// Skratka: stlačením zmeniť, vypnúť, vrátiť predvolenú.
    KeyCatch(usize),
    KeyOff(usize),
    KeyReset(usize),
    /// Hlasitosť, jas a hudba v ostrove; Bluetooth zariadenia; bannery Windows; farba Windows.
    Levels,
    Bluetooth,
    Banners,
    Accent,
    Lyrics,
    Edge(Edge),
    Prev,
    Toggle,
    Next,
    Seek,
    Volume,
    /// Otvorí a zavrie zvuk na stránke Ovládanie.
    Sound,
    /// Otvorí a zavrie podstránku; jej riadky: hlavné tlačidlo, krížik, kôš a heslo.
    Page(crate::quick::Kind),
    Item(usize),
    ItemNo(usize),
    ItemForget(usize),
    Password,
    /// Sila nočného svetla.
    Warm,
    Output(usize),
    Input(usize),
    MicLevel,
    AppLevel(usize),
    AppMute(usize),
    KeepClips,
    Filter(usize),
    Clip(u64),
    ClipPin(u64),
    ClipRemove(u64),
    ClipsClear,
    ShelfItem(usize),
    ShelfRemove(usize),
    ShelfAll,
    ShelfClear,
    Scroll(bool),
    Control(Cmd),
    Bright,
    Mic,
    Search,
    ClipSearch,
    App(usize),
    AppPin(usize),
    /// Časť stránky pod zvončekom.
    Day(usize),
    Notes,
    NotesPrivacy,
    NotesClear,
    Note(u32),
    NoteRemove(u32),
    Draft,
    Chip(usize),
    RemindAdd,
    RemindDone(u64),
    RemindSnooze(u64),
    RemindRemove(u64),
    Month(bool),
    Pick(i64),
    PickAdd,
    FocusLen(u32),
    FocusStart(u32),
    FocusRest,
    FocusPause,
    FocusStop,
    Pin(widgets::Kind),
    /// Zadávanie mesta pre počasie.
    City,
    CityFind,
    CityOff,
    CityClose,
    Wallpaper(usize),
    PickVideo,
    OnBattery,
    /// Pole na adresu stránky.
    Address,
    Site(usize),
    SiteRemove(usize),
    WebClose,
    // Tlačidlá v paneli s webom.
    WebBack,
    WebReload,
    WebPin,
    WebBrowser,
    /// Odpoveď na otázku agenta s týmto číslom.
    AgentAnswer(u64, Answer),
    AgentShow(u64),
    /// Prepne do okna appky Claude.
    AgentOpen,
    AgentRemove(u64),
    /// Otvorí nastavenia s pripojením agentov.
    AgentSetup,
    AgentLink(usize),
    AgentApprove,
    AgentCopy,
    /// Kedy ukázať herný pás, poradie v `game::SHOW`.
    Game(u8),
    /// Panel úloh dole namiesto panela Windows.
    Taskbar,
    DockSize,
    DockZoom,
    DockHide,
    DockDots,
    DockStyle(u8),
    DockSide(u8),
    DockJoin,
    Bar(Slot),
    /// Služby Windows na stránke Ovládanie.
    Quick,
    Calendar,
    Tray(usize),
    /// Otvorí správcu súborov.
    Manager,
    /// Tlačidlá v okne správcu súborov.
    Files(Act),
    /// Otvorí Správcu úloh; tlačidlá v jeho okne; upozornenie na dlhú záťaž.
    Tasks,
    Task(crate::tasks_ui::Act),
    Strain,
}

pub struct Hit {
    pub r: Rect,
    pub a: Action,
}

/// Jednoduché rozhranie bez uloženého stavu: každé kreslenie nanovo zapíše klikateľné plochy.
#[derive(Default)]
pub struct Ui {
    pub hits: Vec<Hit>,
    pub mouse: Option<(f32, f32)>,
    pub focus: Option<Action>,
    /// Posun a mierka aktuálneho obsahu v pixeloch okna.
    pub at: (f32, f32, f32),
}

impl Ui {
    pub fn hot(&mut self, r: Rect, a: Action) -> bool {
        let (x, y, k) = self.at;
        let r = Rect { left: x + r.left * k, top: y + r.top * k, right: x + r.right * k, bottom: y + r.bottom * k };
        self.hits.push(Hit { r, a });
        self.mouse.is_some_and(|m| inside(&r, m))
    }

    pub fn under(&self, m: (f32, f32)) -> Option<&Hit> {
        self.hits.iter().rev().find(|h| inside(&h.r, m))
    }
}

fn inside(r: &Rect, (x, y): (f32, f32)) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

pub struct Tab {
    pub icon: &'static str,
    pub name: &'static str,
    pub soon: &'static str,
}

const fn tab(icon: &'static str, name: &'static str, soon: &'static str) -> Tab {
    Tab { icon, name, soon }
}

pub const TABS: [Tab; 10] = [
    tab(icons::MUSIC, "Hudba", "Spusti hudbu alebo video v hocijakej appke"),
    tab(icons::GLOBE, "Web", ""),
    tab(icons::BELL, "Notifikácie", ""),
    tab(icons::FOLDER, "Polica", "Pretiahni sem súbory a neskôr si ich odtiaľto zober"),
    tab(icons::CLIPBOARD, "Schránka", "Čo skopíruješ, objaví sa tu"),
    tab(icons::GRID, "Widgety", ""),
    tab(icons::SLIDERS, "Ovládanie", ""),
    tab(icons::DOTS, "Spúšťač", ""),
    tab(icons::HEADSET, "Hovor", ""),
    tab(icons::BOT, "Agenti", ""),
];

pub const WEB: usize = 1;
pub const BELL: usize = 2;
pub const SHELF: usize = 3;
pub const CLIPS: usize = 4;
pub const WIDGETS: usize = 5;
pub const CONTROLS: usize = 6;
pub const APPS: usize = 7;
pub const CALL: usize = 8;
pub const AGENTS: usize = 9;

const TAB_X: f32 = 128.0;
const TAB_STEP: f32 = 33.0;
const TAB_Y: f32 = 20.0;

pub fn tab_x(i: usize) -> f32 {
    TAB_X + TAB_STEP * i as f32
}

#[derive(Clone, Copy, PartialEq)]
pub enum Page {
    Tab(usize),
    /// Malé upozornenie, ktoré ostrov otvorí sám. Nemá rad ikon.
    Alert,
}

impl Page {
    /// Poradie zľava doprava, podľa neho sa pozná smer prechodu.
    pub fn order(self) -> usize {
        match self {
            Page::Tab(i) => 2 * i,
            Page::Alert => 0,
        }
    }
}

/// Strana, ktorú práve strieda iná, a jej posunutie zoznamu.
#[derive(Clone, Copy)]
pub struct Leaving {
    pub page: Page,
    pub scroll: f32,
    pub scroll_max: f32,
    /// 1.0 odchádza doľava, -1.0 doprava.
    pub dir: f32,
}

pub struct Track {
    pub title: String,
    pub artist: String,
    pub accent: Color,
    pub pos: f32,
    /// 0 = appka dĺžku nehlási, napríklad živé vysielanie.
    pub len: f32,
    pub volume: f32,
    pub playing: bool,
    pub seekable: bool,
    /// Obal a z neho vyrobené pozadie karty.
    pub art: Option<(ID2D1Bitmap1, ID2D1Bitmap1)>,
}

pub fn height(page: Page, has_track: bool, has_lyrics: bool) -> f32 {
    match page {
        Page::Tab(0) if has_track => 225.0 + if has_lyrics { 68.0 } else { 0.0 },
        _ => 180.0,
    }
}

/// Predošlý, aktuálny a ďalší riadok textu a sekundy od začiatku aktuálneho.
pub struct Lyric<'a> {
    pub lines: [&'a str; 3],
    pub t: f32,
}

/// `dot` je animovaná poloha bodky pod ikonou, `phase` posúva vlnu priebehu.
pub struct View<'a> {
    pub page: Page,
    pub theme: &'a Theme,
    pub track: Option<&'a Track>,
    pub dot: f32,
    pub phase: f32,
    pub lyric: Option<Lyric<'a>>,
    /// Kam používateľ práve ťahá priebeh skladby (0..1).
    pub scrub: Option<f32>,
    pub height: f32,
    /// Schránka a polica, v náhľade nastavení chýbajú.
    pub desk: Option<Desk<'a>>,
    pub leaving: Option<Leaving>,
}

/// `fresh` rastie do 1 a prináša obsah novej strany, rad ikon ostáva stáť. Pri rýchlom prepínaní môže začať aj pod nulou.
pub fn draw(p: &Painter, ui: &mut Ui, v: &mut View, fresh: f32) {
    if v.page == Page::Alert {
        if let Some(d) = &v.desk {
            match d.agents.alert {
                Some(j) => agents::alert(p, ui, j),
                None => day::alert(p, ui, &d.day, d.thumbs),
            }
        }
        return;
    }
    for (i, t) in TABS.iter().enumerate() {
        let x = tab_x(i);
        let on = v.page == Page::Tab(i);
        let hot = ui.hot(rect(x - TAB_STEP / 2.0, 0.0, TAB_STEP, 42.0), Action::Tab(i));
        let r = rect(x - 14.0, TAB_Y - 14.0, 28.0, 28.0);
        focus_ring(p, ui, r, ROUND_S, Action::Tab(i));
        if hot && !on {
            p.fill(r, ROUND_S, fade(WHITE, 0.1));
        }
        // Ikona rastie a svetlie podľa toho, ako blízko je k nej bodka.
        let near = if matches!(v.page, Page::Tab(_)) { (1.0 - (v.dot - x).abs() / TAB_STEP).max(0.0) } else { 0.0 };
        p.icon(t.icon, x, TAB_Y, 19.0 + 3.0 * near, 1.7, fade(WHITE, if hot { 1.0 } else { 0.55 + 0.45 * near }));
    }
    if v.desk.as_ref().is_some_and(|d| d.day.reminders.ringing(d.day.now).next().is_some()) {
        p.circle(tab_x(BELL) + 8.0, TAB_Y - 8.0, 3.5, day::ORANGE);
    }
    if v.desk.as_ref().is_some_and(|d| d.agents.jobs.waits()) {
        p.circle(tab_x(AGENTS) + 9.0, TAB_Y - 8.0, 3.5, day::ORANGE);
    }
    // Čas je iba v ostrove, preto aj v otvorenej karte.
    let now = unsafe { GetLocalTime() };
    let clock = format!("{}:{:02}", now.wHour, now.wMinute);
    p.text(&clock, rect(W - 85.0, TAB_Y - 10.0, 52.0, 20.0), Font::Semibold, 14.0, Align::Right, WHITE);
    let gear = tab_x(TABS.len()) + 14.0;
    p.fill(rect(gear - 24.5, TAB_Y - 8.0, 1.0, 16.0), 0.5, fade(WHITE, 0.25));
    let hot = ui.hot(rect(gear - 16.0, 0.0, 33.0, 42.0), Action::OpenSettings);
    p.icon(icons::GEAR, gear, TAB_Y, 19.0, 1.7, fade(WHITE, if hot { 1.0 } else { 0.55 }));
    if matches!(v.page, Page::Tab(_)) {
        p.fill(rect(v.dot - 2.0, 35.0, 4.0, 4.0), 1.4, WHITE);
    }
    if let Some(s) = v.desk.as_ref().and_then(|d| d.recording) {
        p.circle(37.0, TAB_Y, 4.0, panels::RED);
        p.text(&time(s), rect(45.0, TAB_Y - 10.0, 52.0, 20.0), Font::Semibold, 12.5, Align::Left, WHITE);
    }
    if let Some(b) = v.desk.as_ref().filter(|d| d.recording.is_none()).and_then(|d| d.widgets.data.sys.battery) {
        battery(p, 64.0, TAB_Y, b);
    }
    let base = p.alpha.get();
    if let Some(l) = v.leaving.filter(|_| fresh < 1.0) {
        let (x, y, k) = ui.at;
        // Obe strany idú vedľa seba, pri okraji karty sa strácajú.
        let slide = |ui: &mut Ui, off: f32| {
            ui.at.0 = x + off * W * k;
            p.place(ui.at.0, y, k);
            p.alpha.set(base * (1.0 - off * off).max(0.0));
        };
        let swap = |v: &mut View, to: (f32, f32)| {
            if let Some(d) = &mut v.desk {
                (d.scroll, d.scroll_max) = to;
            }
        };
        let now = v.desk.as_ref().map_or((0.0, 0.0), |d| (d.scroll, d.scroll_max));
        // Odchádzajúca strana sa už nedá kliknúť.
        let mut old = Ui { at: ui.at, ..Default::default() };
        swap(v, (l.scroll, l.scroll_max));
        slide(&mut old, -l.dir * fresh);
        content(p, &mut old, v, l.page);
        swap(v, now);
        slide(ui, l.dir * (1.0 - fresh));
        content(p, ui, v, v.page);
        ui.at = (x, y, k);
        p.place(x, y, k);
    } else {
        p.alpha.set(base * fresh.clamp(0.0, 1.0));
        content(p, ui, v, v.page);
    }
    if v.desk.as_ref().is_some_and(|d| d.dropping) {
        pages::drop_hint(p, v.height, v.theme.accent);
    }
    p.alpha.set(base);
}

/// Obsah jednej strany pod radom ikon.
fn content(p: &Painter, ui: &mut Ui, v: &View, page: Page) {
    let desk = v.desk.as_ref();
    let dropping = desk.is_some_and(|d| d.dropping);
    match (page, v.track) {
        (Page::Tab(i), _) if desk.is_some_and(|d| full_page(p, ui, i, d)) => {}
        (Page::Tab(SHELF), _) if dropping => empty_tab(p, tr("Pusti súbory sem"), SHELF, v.theme),
        (Page::Tab(0), Some(t)) => music(p, ui, t, v),
        (Page::Tab(0), None) => empty_tab(p, tr("Nič nehrá"), 0, v.theme),
        (Page::Alert, _) => {}
        (Page::Tab(i), _) => empty_tab(p, tr(TABS[i].name), i, v.theme),
    }
}

/// Stránky s vlastným obsahom. Vráti `false`, ak zatiaľ nie je čo ukázať.
fn full_page(p: &Painter, ui: &mut Ui, page: usize, d: &Desk) -> bool {
    match page {
        SHELF if !d.shelf.is_empty() => pages::shelf(p, ui, d),
        SHELF if !d.dropping => {
            empty(p, TABS[SHELF].icon, tr("Polica"), tr(TABS[SHELF].soon), 51.0, d.accent);
            pages::files_pill(p, ui, W - 24.0);
        }
        CLIPS if !d.clips.is_empty() => pages::clips(p, ui, d),
        WEB => {
            web::page(p, ui, &d.web, d.thumbs, d.scroll, d.panel.typing);
            pages::arrows(p, ui, d, 178.0);
        }
        BELL => day::draw(p, ui, &d.day, d.thumbs, d.scroll, d.panel.typing),
        WIDGETS => widgets::page(p, ui, &d.widgets, d.panel.typing),
        CONTROLS => match (d.panel.sound, d.panel.quick) {
            (Some(s), _) => sound::page(p, ui, s, d.panel.level, d.thumbs, d.scroll),
            (_, Some(q)) => crate::quick::page(p, ui, q, &d.panel, d.scroll),
            _ => panels::control(p, ui, &d.panel),
        },
        CALL => panels::call(p, ui, &d.panel),
        AGENTS => agents::page(p, ui, &d.agents, d.scroll),
        APPS => {
            panels::launcher(p, ui, &d.panel, d.thumbs, d.scroll);
            pages::arrows(p, ui, d, 178.0);
        }
        _ => return false,
    }
    true
}

pub fn text_button(p: &Painter, ui: &mut Ui, r: Rect, name: &str, a: Action) {
    let hot = ui.hot(r, a);
    p.fill(r, 16.0, fade(WHITE, if hot { 0.24 } else { 0.14 }));
    p.text(name, r, Font::Semibold, 14.0, Align::Center, WHITE);
    focus_ring(p, ui, r, 16.0, a);
}

pub fn focus_ring(p: &Painter, ui: &Ui, r: Rect, radius: f32, a: Action) {
    if ui.focus == Some(a) {
        p.stroke(r, radius, 2.0, fade(WHITE, 0.85));
    }
}

fn empty_tab(p: &Painter, title: &str, i: usize, theme: &Theme) {
    empty(p, TABS[i].icon, title, tr(TABS[i].soon), 51.0, theme.accent);
}

/// Stránka, na ktorej sa práve nič nedeje: ikona v kruhoch a pod ňou text, všetko v strede. Vysoké je to 106.
pub fn empty(p: &Painter, icon: &'static str, title: &str, text: &str, top: f32, c: Color) {
    let (x, y) = (W / 2.0, top + 30.0);
    for (r, a) in [(30.0, 0.07), (22.0, 0.14)] {
        p.circle(x, y, r, fade(c, a));
    }
    p.icon(icon, x, y, 23.0, 1.7, c);
    p.text(title, rect(33.0, top + 64.0, W - 66.0, 24.0), Font::Semibold, 17.0, Align::Center, WHITE);
    p.text(text, rect(33.0, top + 87.0, W - 66.0, 19.0), Font::Regular, 13.5, Align::Center, fade(WHITE, 0.6));
}

pub fn swatch(p: &Painter, ui: &mut Ui, r: Rect, i: usize, current: &Theme) {
    // Svetlá téma má vlastný okraj, tmavá hotová nie.
    let t = &if current.id.is_empty() || current.edge.is_none() { THEMES[i] } else { THEMES[i].light() };
    let hot = ui.hot(Rect { bottom: r.bottom + 24.0, ..r }, Action::SetTheme(0, i));
    p.fill(r, ROUND_L, t.bg);
    let (x0, x1, y) = (r.left + 11.0, r.right - 11.0, (r.top + r.bottom) / 2.0);
    progress(p, t.progress, t.accent, (x0, x1, y), 0.6, 0.0, 0.55);
    let on = t.id == current.id;
    let edge = if on {
        1.0
    } else if hot {
        0.55
    } else {
        0.18
    };
    p.stroke(r, ROUND_L, if on { 2.0 } else { 1.0 }, fade(WHITE, edge));
    focus_ring(
        p,
        ui,
        rect(r.left - 4.0, r.top - 4.0, r.right - r.left + 8.0, r.bottom - r.top + 8.0),
        ROUND_L + 4.0,
        Action::SetTheme(0, i),
    );
    let name = rect(r.left - 6.0, r.bottom + 5.0, r.right - r.left + 12.0, 18.0);
    p.text(tr(t.name), name, Font::Regular, 12.0, Align::Center, fade(WHITE, if on { 1.0 } else { 0.62 }));
}

/// Farba prvkov: pri témach s farbami obalu z obalu, inak z témy.
pub fn tint(th: &Theme, t: &Track) -> Color {
    if th.art && t.art.is_some() { t.accent } else { th.accent }
}

fn artwork(p: &Painter, t: &Track, r: Rect, radius: f32, c: Color) {
    if let Some((art, _)) = &t.art {
        return p.rounded_image(art, r, radius);
    }
    let w = r.right - r.left;
    p.fill(r, radius, fade(c, 0.2));
    p.icon(icons::MUSIC, (r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0, w * 0.45, 1.6, c);
}

fn button(p: &Painter, ui: &mut Ui, icon: &'static str, x: f32, size: f32, a: Action) {
    let r = rect(x - 29.0, 76.0, 58.0, 58.0);
    if ui.hot(r, a) {
        p.fill(r, 19.0, fade(WHITE, 0.16));
    }
    p.icon(icon, x, 105.0, size, 0.0, WHITE);
}

pub fn time(s: f32) -> String {
    let s = s as u32;
    let (h, m) = (s / 3600, s / 60 % 60);
    if h > 0 { format!("{h}:{m:02}:{:02}", s % 60) } else { format!("{m}:{:02}", s % 60) }
}

pub const SEEK: (f32, f32) = (33.0, 569.0);

fn music(p: &Painter, ui: &mut Ui, t: &Track, v: &View) {
    let th = v.theme;
    let accent = tint(th, t);
    artwork(p, t, rect(33.0, 48.0, 111.0, 111.0), 24.0, accent);
    // Odznak zdroja s výrezom okolo.
    p.fill(rect(114.0, 129.0, 44.0, 44.0), 15.0, rgb(0x0a0a0a));
    p.fill(rect(118.0, 133.0, 36.0, 36.0), 11.0, accent);
    p.icon(icons::MUSIC, 136.0, 151.0, 21.0, 1.9, rgb(0x141414));

    // Dlhší názov dostane menšie písmo, až potom sa skráti.
    let size = (25.0 * 16.0 / t.title.chars().count() as f32).clamp(18.0, 25.0);
    p.text(&t.title, rect(168.0, 63.0, 208.0, 36.0), Font::Semibold, size, Align::Left, WHITE);
    p.text(
        &t.artist,
        rect(168.0, 98.0, 208.0, 30.0),
        Font::Regular,
        19.5,
        Align::Left,
        mix(accent, p.tone(WHITE), 0.25),
    );

    button(p, ui, icons::PREV, 407.0, 29.0, Action::Prev);
    button(p, ui, if t.playing { icons::PAUSE } else { icons::PLAY }, 477.0, 40.0, Action::Toggle);
    button(p, ui, icons::NEXT, 547.0, 29.0, Action::Next);

    let (x0, x1) = SEEK;
    let at = v.scrub.unwrap_or(if t.len > 0.0 { t.pos / t.len } else { 0.0 });
    progress(p, th.progress, accent, (x0, x1, 183.0), at, v.phase, 1.0);
    let dim = fade(WHITE, 0.62);
    if t.len > 0.0 {
        let pos = at * t.len;
        p.text(&time(pos), rect(33.0, 192.0, 120.0, 22.0), Font::Mono, 17.0, Align::Left, dim);
        let left = format!("-{}", time(t.len - pos));
        p.text(&left, rect(449.0, 192.0, 120.0, 22.0), Font::Mono, 17.0, Align::Right, dim);
        if t.seekable {
            ui.hot(rect(x0, 172.0, x1 - x0, 22.0), Action::Seek);
        }
        if v.scrub.is_some() {
            let r = rect((x0 + (x1 - x0) * at - 32.0).clamp(20.0, W - 84.0), 143.0, 64.0, 26.0);
            p.fill(r, 9.0, rgb(0xf2f1ed));
            p.text(&time(pos), r, Font::Mono, 14.5, Align::Center, rgb(0x111111));
        }
    }
    let hot = ui.hot(rect(VOLUME.0, 192.0, VOLUME.1 - VOLUME.0, 20.0), Action::Volume);
    p.icon(icons::SPEAKER, 233.0, 201.0, 23.0, 1.6, dim);
    p.fill(rect(255.0, 198.5, 126.0, 5.0), 2.5, fade(WHITE, 0.2));
    p.fill(rect(255.0, 198.5, 126.0 * t.volume, 5.0), 2.5, WHITE);
    if hot {
        p.circle(255.0 + 126.0 * t.volume, 201.0, 6.5, WHITE);
    }
    if let Some(l) = &v.lyric {
        lyrics(p, l);
    }
}

pub const VOLUME: (f32, f32) = (255.0, 381.0);

/// Riadky sa pri zmene posunú o jeden vyššie.
fn lyrics(p: &Painter, l: &Lyric) {
    let e = crate::anim::smooth(0.0, 0.32, l.t);
    let y = 226.0 + (1.0 - e) * 27.0;
    let [prev, now, next] = l.lines.map(|s| if s.is_empty() { "♪" } else { s });
    let line = |s: &str, y: f32, size: f32, a: f32| {
        p.text(s, rect(33.0, y, W - 66.0, 30.0), Font::Semibold, size, Align::Left, fade(WHITE, a));
    };
    line(prev, y - 27.0, 20.0, 0.9 * (1.0 - e) * (1.0 - e));
    line(now, y, 16.0 + 4.0 * e, 0.45 + 0.55 * e);
    line(next, y + 27.0, 16.0, 0.45 * e);
}

/// Rozmery v pokoji: šírka, výška a polomer rohov. Na boku stojí ostrov na výšku.
pub const REST: (f32, f32, f32) = (230.0, 36.0, 17.0);
pub const REST_SIDE: (f32, f32, f32) = (36.0, 150.0, 17.0);

/// Percentá batérie a či je v zásuvke.
pub type Charge = (u8, bool);

/// Obrys batérie so stredom v (`x`, `y`): zelená v zásuvke, červená od 15 % nižšie.
fn battery_small(p: &Painter, x: f32, y: f32, (percent, plugged): Charge) {
    let c = match percent {
        _ if plugged => rgb(0x5fbf8f),
        0..=15 => panels::RED,
        _ => WHITE,
    };
    p.stroke(rect(x - 11.0, y - 5.5, 20.0, 11.0), 3.4, 1.2, fade(WHITE, 0.5));
    p.fill(rect(x + 10.2, y - 2.0, 1.6, 4.0), 0.8, fade(WHITE, 0.5));
    p.fill(rect(x - 9.0, y - 3.5, 16.0 * percent as f32 / 100.0, 7.0), 1.8, c);
    if plugged {
        p.icon(icons::BOLT, x - 1.0, y, 10.0, 0.0, WHITE);
    }
}

/// Batéria s percentami vedľa nej, spolu 62 na šírku.
fn battery(p: &Painter, x: f32, y: f32, b: Charge) {
    battery_small(p, x - 20.0, y, b);
    p.text(
        &format!("{} %", b.0),
        rect(x - 5.0, y - 9.0, 40.0, 18.0),
        Font::Semibold,
        12.5,
        Align::Left,
        fade(WHITE, 0.85),
    );
}

/// Obsah v pokoji: obal a ekvalizér, inak hodiny a dátum.
/// `dot` je červená bodka nahrávania, keď ostrov ukazuje niečo dôležitejšie. `charge` má iba notebook.
#[allow(clippy::too_many_arguments)]
pub fn rest(
    p: &Painter,
    side: bool,
    track: Option<&Track>,
    live: Option<Pill>,
    dot: bool,
    charge: Option<Charge>,
    th: &Theme,
    t: f32,
) {
    if let Some(l) = live {
        panels::pill(p, side, &l, REST.0);
        if dot {
            let (x, y) = if side { (29.0, 10.0) } else { (30.0, 7.5) };
            p.circle(x, y, 5.5, th.bg);
            p.circle(x, y, 3.8, panels::RED);
        }
        return;
    }
    if let Some(b) = charge {
        if side { battery_small(p, 18.0, 75.0, b) } else { battery(p, REST.0 / 2.0, 17.5, b) }
    }
    let now = unsafe { GetLocalTime() };
    let day = [tr("ne"), tr("po"), tr("ut"), tr("st"), tr("št"), tr("pi"), tr("so")][now.wDayOfWeek as usize % 7];
    let (hour, minute) = (now.wHour.to_string(), format!("{:02}", now.wMinute));
    let dim = fade(WHITE, 0.65);
    if let Some(song) = track {
        artwork(
            p,
            song,
            rect(if side { 6.0 } else { 7.0 }, if side { 9.0 } else { 6.0 }, 24.0, 24.0),
            7.0,
            tint(th, song),
        );
    }
    match track {
        Some(song) if song.playing => {
            if side {
                p.text(&hour, rect(0.0, 36.0, 36.0, 18.0), Font::Semibold, 15.0, Align::Center, WHITE);
                p.text(&minute, rect(0.0, 53.0, 36.0, 18.0), Font::Semibold, 15.0, Align::Center, WHITE);
            } else {
                let r = rect(REST.0 - 90.0, 0.0, 48.0, 35.0);
                p.text(&format!("{hour}:{minute}"), r, Font::Semibold, 15.0, Align::Right, WHITE);
            }
            let (x, y) = if side { (7.2, 137.0) } else { (REST.0 - 35.0, 23.0) };
            equalizer(p, x, y, tint(th, song), t);
        }
        _ if side => {
            // Pri pozastavenej hudbe je hore obal, hodiny sa posunú pod neho.
            let y = if track.is_some() { 98.0 } else { 14.0 };
            p.text(&hour, rect(0.0, y, 36.0, 18.0), Font::Semibold, 15.0, Align::Center, WHITE);
            p.text(&minute, rect(0.0, y + 17.0, 36.0, 18.0), Font::Semibold, 15.0, Align::Center, WHITE);
            if track.is_none() {
                p.text(day, rect(0.0, 104.0, 36.0, 16.0), Font::Regular, 12.5, Align::Center, dim);
                p.text(
                    &format!("{}.", now.wDay),
                    rect(0.0, 119.0, 36.0, 16.0),
                    Font::Regular,
                    12.5,
                    Align::Center,
                    dim,
                );
            }
        }
        Some(_) => {
            let r = rect(REST.0 - 106.0, 0.0, 90.0, 35.0);
            p.text(&format!("{hour}:{minute}"), r, Font::Semibold, 15.0, Align::Right, WHITE);
        }
        None => {
            p.text(&format!("{hour}:{minute}"), rect(16.0, 0.0, 90.0, 35.0), Font::Semibold, 15.0, Align::Left, WHITE);
            let date = format!("{day} {}. {}.", now.wDay, now.wMonth);
            p.text(&date, rect(REST.0 - 116.0, 0.0, 100.0, 35.0), Font::Regular, 13.0, Align::Right, dim);
        }
    }
}

/// Čo zavretý ostrov ukáže iba na chvíľu.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Flash {
    /// 0 = stlmené.
    Volume(f32),
    Bright(f32),
    Song,
    Device,
}

/// Šírka ostrova, kým niečo takto ukazuje. Na boku sa nemení.
pub const FLASH_W: f32 = 300.0;

pub fn flash(
    p: &Painter,
    side: bool,
    f: Flash,
    track: Option<&Track>,
    device: Option<&Device>,
    th: &Theme,
    t: f32,
) {
    let (icon, v) = match f {
        Flash::Volume(v) => (if v > 0.0 { icons::SPEAKER } else { icons::SPEAKER_OFF }, v),
        Flash::Bright(v) => (icons::SUN, v),
        Flash::Device => {
            let Some(h) = device else { return };
            let icon = h.kind.icon();
            let charge = h.battery.map(|b| (b, false));
            if side {
                p.icon(icon, 18.0, if charge.is_some() { 48.0 } else { 75.0 }, 20.0, 1.7, WHITE);
                if let Some(c) = charge {
                    battery_small(p, 18.0, 78.0, c);
                    p.text(&c.0.to_string(), rect(0.0, 88.0, 36.0, 18.0), Font::Semibold, 13.0, Align::Center, WHITE);
                }
                return;
            }
            p.icon(icon, 22.0, 17.5, 20.0, 1.7, WHITE);
            let end = if charge.is_some() { 90.0 } else { 16.0 };
            p.text(&h.name, rect(42.0, 0.0, FLASH_W - 42.0 - end, 35.0), Font::Semibold, 13.5, Align::Left, WHITE);
            if let Some(c) = charge {
                battery(p, FLASH_W - 48.0, 17.5, c);
            }
            return;
        }
        Flash::Song => {
            let Some(song) = track else { return };
            let c = tint(th, song);
            artwork(p, song, rect(if side { 6.0 } else { 7.0 }, if side { 9.0 } else { 6.0 }, 24.0, 24.0), 7.0, c);
            if side {
                return equalizer(p, 7.2, 137.0, c, t);
            }
            let text = if song.artist.is_empty() { &song.title } else { &format!("{} · {}", song.title, song.artist) };
            p.text(text, rect(40.0, 0.0, FLASH_W - 84.0, 35.0), Font::Semibold, 13.5, Align::Left, WHITE);
            return equalizer(p, FLASH_W - 35.0, 23.0, c, t);
        }
    };
    let (v, back) = (v.clamp(0.0, 1.0), fade(WHITE, 0.2));
    let n = format!("{:.0}", v * 100.0);
    if side {
        p.icon(icon, 18.0, 20.0, 20.0, 1.7, WHITE);
        p.fill(rect(15.0, 38.0, 6.0, 78.0), 3.0, back);
        p.fill(rect(15.0, 116.0 - 78.0 * v, 6.0, 78.0 * v), 3.0, WHITE);
        return p.text(&n, rect(0.0, 121.0, 36.0, 18.0), Font::Semibold, 13.0, Align::Center, WHITE);
    }
    let w = FLASH_W - 98.0;
    p.icon(icon, 22.0, 17.5, 20.0, 1.7, WHITE);
    p.fill(rect(42.0, 14.5, w, 6.0), 3.0, back);
    p.fill(rect(42.0, 14.5, w * v, 6.0), 3.0, WHITE);
    p.text(&n, rect(FLASH_W - 56.0, 0.0, 40.0, 35.0), Font::Semibold, 14.0, Align::Right, WHITE);
}

pub fn mix(a: Color, b: Color, t: f32) -> Color {
    Color { r: a.r + (b.r - a.r) * t, g: a.g + (b.g - a.g) * t, b: a.b + (b.b - a.b) * t, a: 1.0 }
}

/// Priebeh skladby v štýle témy. `k` zmenšuje kresbu pre náhľady.
fn progress(p: &Painter, kind: Progress, c: Color, (x0, x1, y): (f32, f32, f32), at: f32, phase: f32, k: f32) {
    let x = x0 + (x1 - x0) * at.clamp(0.0, 1.0);
    let rest = fade(WHITE, 0.2);
    match kind {
        Progress::Wave | Progress::Line => {
            p.fill(rect(x + 8.0 * k, y - 2.0 * k, (x1 - x - 8.0 * k).max(0.0), 4.0 * k), 2.0 * k, rest);
            let amp = if kind == Progress::Wave { 4.6 * k } else { 0.0 };
            let len = 28.0 * k;
            let mut pts = Vec::new();
            let mut a = x0;
            while a < x - 3.0 * k {
                // Na začiatku a pri jazdci sa vlna stíši, aby nekončila schodom.
                let calm = crate::anim::smooth(0.0, 10.0 * k, a - x0);
                pts.push((a, y + amp * calm * ((a - x0) / len * std::f32::consts::TAU - phase).sin()));
                a += 2.0 * k;
            }
            p.line(&pts, 4.0 * k, c);
            p.fill(rect(x - 2.5 * k, y - 8.5 * k, 5.0 * k, 17.0 * k), 2.2 * k, WHITE);
        }
        Progress::Hearts | Progress::Beads => {
            let step = if kind == Progress::Hearts { 20.0 * k } else { 14.0 * k };
            let n = ((x1 - x0) / step).round().max(1.0);
            let step = (x1 - x0) / n;
            let now = (at.clamp(0.0, 1.0) * n).floor();
            for i in 0..=n as u32 {
                let i = i as f32;
                let (cx, here) = (x0 + i * step, i == now);
                let col = if here {
                    WHITE
                } else if i < now {
                    c
                } else {
                    rest
                };
                let bob = if i < now { (i * 0.9 - phase).sin() * 1.6 * k } else { 0.0 };
                if kind == Progress::Hearts {
                    p.icon(icons::HEART, cx, y + bob, if here { 17.0 * k } else { 11.0 * k }, 0.0, col);
                } else {
                    p.circle(cx, y + bob, if here { 6.0 * k } else { 3.0 * k }, col);
                }
            }
        }
    }
}

/// Stĺpce ekvalizéra z malých bodiek, ako v kľudovom ostrove.
fn equalizer(p: &Painter, x: f32, y: f32, c: Color, t: f32) {
    for col in 0..5 {
        let f = col as f32;
        let level = ((t * (3.1 + f * 0.7) + f * 1.7).sin() * 0.5 + 0.5) * (0.65 + 0.35 * (t * 1.3 + f).cos());
        let lit = 1 + (level * 3.4) as i32;
        for row in 0..4 {
            let on = row < lit;
            p.fill(rect(x + f * 4.6, y - row as f32 * 4.6, 3.2, 3.2), 0.7, fade(c, if on { 0.95 } else { 0.0 }));
        }
    }
}

/// Vlastná ukážková skladba na porovnanie dizajnu, spustená cez `--ukazka`.
pub fn sample(p: &Painter) -> windows::core::Result<Track> {
    const N: u32 = ART as u32;
    let mut px = Vec::with_capacity((N * N * 4) as usize);
    let sm = crate::anim::smooth;
    for y in 0..N {
        for x in 0..N {
            let (u, v) = ((x as f32 + 0.5) / N as f32, (y as f32 + 0.5) / N as f32);
            let mut c = mix(rgb(0x0f3b3a), rgb(0x1d6b57), v);
            for (cx, cy, r, col) in [
                (0.30, 0.34, 0.20, 0xffc45e),
                (0.62, 0.52, 0.27, 0xf0795b),
                (0.34, 0.76, 0.16, 0x9bd6a4),
                (0.80, 0.22, 0.10, 0xf6e7c8),
            ] {
                let d = ((u - cx).powi(2) + (v - cy).powi(2)).sqrt();
                c = mix(c, rgb(col), 0.92 * (1.0 - sm(r - 0.006, r + 0.006, d)));
                c = mix(c, rgb(0x0f3b3a), 0.5 * (1.0 - sm(0.0, 0.012, (d - r - 0.035).abs())));
            }
            px.extend([c.b, c.g, c.r, 1.0].map(|v| (v * 255.0) as u8));
        }
    }
    Ok(Track {
        title: "Tichý prístav".into(),
        artist: "Ostro".into(),
        accent: rgb(0xf0b27a),
        pos: 67.0,
        len: 186.0,
        volume: 0.65,
        playing: true,
        seekable: true,
        art: Some(images(p, &px)?),
    })
}

/// Obal a pozadie karty z pixelov `ART`×`ART`.
pub fn images(p: &Painter, px: &[u8]) -> windows::core::Result<(ID2D1Bitmap1, ID2D1Bitmap1)> {
    let art = p.bitmap(ART as u32, ART as u32, px)?;
    let small = p.bitmap(COVER_W as u32, COVER_H as u32, &cover(px, ART))?;
    Ok((art, p.enlarged(&small, 4 * COVER_W as u32, 4 * COVER_H as u32)?))
}

const COVER_W: usize = 75;
const COVER_H: usize = 28;

/// Pozadie karty: obal roztiahnutý do šírky, vodorovne rozmazaný a dole stmavený.
/// Stačí mu pár pixelov, `images` ho plynule zväčší.
fn cover(art: &[u8], n: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(COVER_W * COVER_H * 4);
    for y in 0..COVER_H {
        let row = &art[y * n / COVER_H * n * 4..][..n * 4];
        let shade = 0.62 * (1.0 - crate::anim::smooth(0.55, 1.0, y as f32 / COVER_H as f32));
        for x in 0..COVER_W {
            let at = x as f32 / COVER_W as f32 * n as f32;
            let (mut sum, mut total) = ([0.0f32; 3], 0.0);
            for (i, q) in row.as_chunks::<4>().0.iter().enumerate() {
                let d = (i as f32 - at) / (n as f32 * 0.11);
                let w = (-0.5 * d * d).exp();
                total += w;
                for k in 0..3 {
                    sum[k] += q[k] as f32 * w;
                }
            }
            out.extend(sum.map(|s| (s / total * shade) as u8));
            out.push(255);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bluetooth::Kind;
    use crate::gfx::{Gfx, Surface};
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::w;

    /// Odfotí ukazovatele v ostrove a stránku Windows v nastaveniach.
    #[test]
    #[ignore]
    fn pc_flash_preview() {
        use windows::Win32::Foundation::RECT;
        const K: f32 = 1.3;
        unsafe {
            _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
            _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
                windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            );
            let (w, h) = ((crate::settings_ui::W * K) as i32, 1080);
            let ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
            let hwnd =
                CreateWindowExW(ex, w!("STATIC"), None, WS_POPUP, 40, 40, w, h, None, None, None, None).unwrap();
            let g = Gfx::new(false).unwrap();
            let s = Surface::new(&g, hwnd, w as u32, h as u32).unwrap();
            let song = sample(&s.painter(&g)).unwrap();
            let set = crate::settings::Settings { levels: true, accent: true, ..Default::default() };
            let p = s.begin(&g);
            let mut ui = Ui::default();
            let st = crate::settings_ui::State {
                settings: &set,
                section: 10,
                part: 0,
                area: 0,
                autostart: true,
                takes: [true; 2],
                sample: None,
                k: K,
                previews: &[],
                links: &[],
                taken: Default::default(),
                catch: None,
            };
            crate::settings_ui::draw(&p, &mut ui, &st);
            let device = |kind, name: &str, battery| Device { kind, name: name.into(), battery };
            let devices = [
                device(Kind::Headphones, "AirPods Pro 2", None),
                device(Kind::Mouse, "Mi Silent Mouse", Some(80)),
                device(Kind::Headphones, "Sennheiser MOMENTUM 4 Wireless", Some(100)),
                device(Kind::Keyboard, "MX Keys", Some(10)),
                device(Kind::Phone, "iPhone 12", None),
                device(Kind::Speaker, "JBL Flip 6", Some(55)),
                device(Kind::Gamepad, "Xbox Wireless Controller", Some(70)),
                device(Kind::Other, "Hodinky", None),
            ];
            let levels = [Flash::Volume(0.6), Flash::Volume(0.0), Flash::Bright(1.0), Flash::Song].map(|f| (f, None));
            let all: Vec<_> = levels.into_iter().chain(devices.iter().map(|d| (Flash::Device, Some(d)))).collect();
            for (i, (f, h)) in all.into_iter().enumerate() {
                p.place((210.0 + 310.0 * (i % 2) as f32) * K, (420.0 + 42.0 * (i / 2) as f32) * K, K);
                p.fill(rect(0.0, 0.0, FLASH_W, REST.1), REST.2, THEMES[0].bg);
                p.stroke(rect(0.0, 0.0, FLASH_W, REST.1), REST.2, 1.0, fade(WHITE, 0.2));
                flash(&p, false, f, Some(&song), h, &THEMES[0], 1.0);
                p.place((240.0 + 45.0 * i as f32) * K, 670.0 * K, K * 0.8);
                p.fill(rect(0.0, 0.0, REST_SIDE.0, REST_SIDE.1), REST_SIDE.2, THEMES[0].bg);
                flash(&p, true, f, Some(&song), h, &THEMES[0], 1.0);
            }
            s.end(1).unwrap();
            _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            std::thread::sleep(std::time::Duration::from_millis(400));
            let wic = crate::picture::factory().unwrap();
            crate::taskbar::shoot(&wic, "flash", RECT { left: 40, top: 40, right: 40 + w, bottom: 40 + h });
            _ = DestroyWindow(hwnd);
        }
    }

    /// Odfotí zavretý ostrov pri práci správcu a stránku Súbory v nastaveniach.
    #[test]
    #[ignore]
    fn pc_work_preview() {
        use windows::Win32::Foundation::RECT;
        const K: f32 = 1.5;
        unsafe {
            _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
            _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
                windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            );
            let (w, h) = ((crate::settings_ui::W * K) as i32, (crate::settings_ui::H * K) as i32);
            let ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
            let hwnd =
                CreateWindowExW(ex, w!("STATIC"), None, WS_POPUP, 40, 40, w, h, None, None, None, None).unwrap();
            let g = Gfx::new(false).unwrap();
            let s = Surface::new(&g, hwnd, w as u32, h as u32).unwrap();
            let set = crate::settings::Settings::default();
            let p = s.begin(&g);
            let st = crate::settings_ui::State {
                settings: &set,
                section: 7,
                part: 0,
                area: 0,
                autostart: true,
                takes: [true; 2],
                sample: None,
                k: K,
                previews: &[],
                links: &[],
                taken: Default::default(),
                catch: None,
            };
            crate::settings_ui::draw(&p, &mut Ui::default(), &st);
            let all = ["run\n45\nKopírujem", "run\n100\nRozbaľujem", "run\n-1\nPresúvam", "pause\n7\nKopírujem", "ask\n7\nx"];
            for (i, d) in all.into_iter().enumerate() {
                let d = crate::manager::Doing::parse(d).unwrap();
                p.place((240.0 + 250.0 * (i % 2) as f32) * K, (440.0 + 46.0 * (i / 2) as f32) * K, K);
                p.fill(rect(0.0, 0.0, REST.0, REST.1), REST.2, THEMES[0].bg);
                rest(&p, false, None, Some(d.pill()), false, None, &THEMES[0], 0.0);
                p.place((500.0 + 45.0 * i as f32) * K, 535.0 * K, K * 0.8);
                p.fill(rect(0.0, 0.0, REST_SIDE.0, REST_SIDE.1), REST_SIDE.2, THEMES[0].bg);
                rest(&p, true, None, Some(d.pill()), false, None, &THEMES[0], 0.0);
            }
            s.end(1).unwrap();
            _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            std::thread::sleep(std::time::Duration::from_millis(400));
            let wic = crate::picture::factory().unwrap();
            crate::taskbar::shoot(&wic, "praca", RECT { left: 40, top: 40, right: 40 + w, bottom: 40 + h });
            _ = DestroyWindow(hwnd);
        }
    }

    /// Koľko milisekúnd trvá nakresliť hudobnú kartu procesorom na displeji 2880×1800 pri 175 %.
    #[test]
    #[ignore]
    fn music_frame_cost() {
        const K: f32 = 1.75;
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP,
                w!("STATIC"),
                None,
                WS_POPUP,
                0,
                0,
                1200,
                560,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let g = Gfx::new(false).unwrap();
            let s = Surface::new(&g, hwnd, 1200, 560).unwrap();
            let t = sample(&s.painter(&g)).unwrap();
            let bare = Track { art: None, ..sample(&s.painter(&g)).unwrap() };
            let mut q = None;
            let d = D3D11_QUERY_DESC { Query: D3D11_QUERY_EVENT, MiscFlags: 0 };
            g.d3d.CreateQuery(&d, Some(&mut q)).unwrap();
            let q = q.unwrap();
            let all = rect(0.0, 0.0, W * K, 225.0 * K);
            for (name, page, track, back) in [
                ("prazdna strana", 3, &bare, false),
                ("hudba bez obalu", 0, &bare, false),
                ("hudba s obalom", 0, &t, false),
                ("prazdna + pozadie", 3, &t, true),
                ("hudba + pozadie", 0, &t, true),
                ("prechod na hudbu", 0, &t, true),
            ] {
                // Čaká sa až na konci dávky, jednu snímku by skreslil časovač Windows (15,6 ms).
                const N: u32 = 100;
                let from = std::time::Instant::now();
                for i in 0..N {
                    let p = s.begin(&g);
                    p.fill(all, 0.0, THEMES[0].bg);
                    if back {
                        p.backdrop(&track.art.as_ref().unwrap().1, all, 1.0);
                    }
                    p.place(0.0, 0.0, K);
                    let mut v = View {
                        page: Page::Tab(page),
                        theme: &THEMES[0],
                        track: Some(track),
                        dot: tab_x(page),
                        phase: i as f32 * 0.03,
                        lyric: None,
                        scrub: None,
                        height: 225.0,
                        desk: None,
                        leaving: (name == "prechod na hudbu").then_some(Leaving {
                            page: Page::Tab(SHELF),
                            scroll: 0.0,
                            scroll_max: 0.0,
                            dir: -1.0,
                        }),
                    };
                    let fresh = if v.leaving.is_some() { 0.5 } else { 1.0 };
                    draw(&p, &mut Ui::default(), &mut v, fresh);
                    s.dc.EndDraw(None, None).unwrap();
                }
                g.d3d_ctx.End(&q);
                g.d3d_ctx.Flush();
                let mut done = 0i32;
                while done == 0 {
                    _ = g.d3d_ctx.GetData(&q, Some((&raw mut done).cast()), 4, 0);
                    std::thread::yield_now();
                }
                println!("{name:18} {:.1} ms na snímku", from.elapsed().as_secs_f32() * 1e3 / N as f32);
            }
        }
    }
}
