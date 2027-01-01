#![windows_subsystem = "windows"]

mod accent;
mod agents;
mod anim;
mod apps;
mod archive;
#[cfg(test)]
mod bench;
mod banners;
mod bin;
mod bluetooth;
mod browse;
mod card;
mod clips;
mod controls;
mod day;
mod drawer;
mod editor;
mod files;
mod find;
mod ftp;
mod game;
mod gfx;
mod glass;

mod hook;
mod icons;
mod keys;
mod install;
mod jobs;
mod json;
mod lang;
mod launcher;
mod links;
mod lyrics;
mod manager;
mod manager_ui;
mod media;
mod menu;
mod mic;
mod net;
mod notes;
mod obs;
mod pair;
mod pages;
mod panels;
mod pick;
mod picture;
mod plan;
mod preview;
mod quick;
mod remote;
mod rename;
mod settings;
mod settings_ui;
mod sftp;
mod shell;
mod shot;
mod sources;
mod sums;
mod takeover;
mod taskbar;
mod tasks;
mod tasks_ui;
mod theme;
mod tls;
mod tray;
mod volume;
mod sound;
mod wallpaper;
mod weather;
mod web;
mod widgets;
mod wifi;

use agents::{Jobs, Tell};
use anim::{Spring, Swipe, smooth};
use apps::Apps;
use card::{AGENTS, APPS, Action, BELL, CALL, CLIPS, CONTROLS, Flash, Lyric, Page, SHELF, Track, Ui, View, WEB, WIDGETS};
use clips::{Clipboard, Clips};
use controls::Controls;
use day::{Alert, Day};
use files::{Shelf, Thumbs};
use gfx::*;
use icons::Seg;
use lang::tr;
use lyrics::Lyrics;
use media::{Cmd, Media, Now};
use mic::{Call, Mic, Mute};
use notes::{Inbox, Notes};
use obs::Obs;
use panels::Live;
use plan::{Reminders, Run, Stats};
use settings::{Edge, Look, Motion, Settings};
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use taskbar::Pick;
use theme::*;
use wallpaper::Wallpaper;
use weather::Weather;
use widgets::{DESK_SCALE, Sys, TILE};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::System::LibraryLoader::{
    GetModuleHandleW,
};
use windows::Win32::System::Ole::{DROPEFFECT_COPY, DROPEFFECT_LINK, OleInitialize};
use windows::Win32::System::Power::*;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::SystemServices::GUID_DEVICE_POWER_POLICY_VIDEO_BRIGHTNESS as BRIGHTNESS;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Input::{RAWINPUTDEVICE, RIDEV_INPUTSINK, RIDEV_REMOVE, RegisterRawInputDevices};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PCWSTR, Result, w};

const MSG_TRAY: u32 = WM_APP + 1;
const MSG_BAR: u32 = WM_APP + 2;
const MSG_GLASS: u32 = WM_APP + 3;
const MSG_LAYOUT: u32 = WM_APP + 4;
const MSG_SETTINGS: u32 = WM_APP + 5;
const MSG_MEDIA: u32 = WM_APP + 6;
const MSG_LYRICS: u32 = WM_APP + 7;
const MSG_CLIPS: u32 = WM_APP + 8;
const MSG_THUMBS: u32 = WM_APP + 9;
const MSG_DRAG: u32 = WM_APP + 10;
const MSG_CONTROLS: u32 = WM_APP + 11;
const MSG_MIC: u32 = WM_APP + 12;
const MSG_CALL: u32 = WM_APP + 13;
const MSG_APPS: u32 = WM_APP + 14;
const MSG_NOTES: u32 = WM_APP + 15;
const MSG_WEATHER: u32 = WM_APP + 16;
const MSG_VIDEO: u32 = WM_APP + 17;
const MSG_WEB: u32 = WM_APP + 18;
const MSG_PANEL: u32 = WM_APP + 20;
/// Ikona Štart na docku a načítané ikony otvorenej ponuky.
pub const MSG_MENU: u32 = WM_APP + 21;
const MSG_ICONS: u32 = WM_APP + 22;
const MSG_LEVEL: u32 = WM_APP + 23;
const MSG_STRAIN: u32 = WM_APP + 24;
const MSG_FOLDER: u32 = WM_APP + 25;
const MSG_BLUETOOTH: u32 = WM_APP + 26;
const MSG_QUICK: u32 = WM_APP + 27;

const T_CLOCK: usize = 1;
const T_OPEN: usize = 2;
const T_CLOSE: usize = 3;
const T_EQ: usize = 4;
const T_RECOVER: usize = 5;
const T_COPIED: usize = 6;
const T_DRAG: usize = 7;
const T_NOTICE: usize = 8;
const T_CALL: usize = 9;
const T_TRIM: usize = 10;
const T_FOCUS: usize = 11;
const T_ALERT: usize = 12;
const T_STATS: usize = 13;
const T_OBS: usize = 14;
const T_AGENTS: usize = 15;
const T_GAME: usize = 16;
const T_PANEL: usize = 17;
/// Obnovuje otvorený zmiešavač. 18, 19 a 23 patria docku.
const T_SOUND: usize = 24;
// 18 a 19 má panel úloh.
const T_WORK: usize = 20;
/// Nový dialóg ešte nemá svoje prvky, skúsi sa o chvíľu.
const T_FLASH: usize = 25;
// 18 a 19 sú `taskbar::T_PEEK` a `T_BIG`.

/// Kto práve klikal inam, nesmie omylom potvrdiť otázku, ktorá sa mu pod myšou objavila.
const THINK: Duration = Duration::from_millis(700);

const OPEN_RADIUS: f32 = 50.0;
/// Miesto po stranách okna na oblúky, ktorými notch prechádza do okraja.
const SIDE: f32 = 24.0;
const FLOAT_GAP: f32 = 8.0;
/// Najvyššia karta plus rezerva na prekmit pružiny.
const MAX_H: f32 = sound::MAX_H + 20.0;

thread_local!(static APP: RefCell<Option<App>> = const { RefCell::new(None) });

struct SettingsWindow {
    hwnd: HWND,
    surf: Surface,
    ui: Ui,
    sample: Option<Track>,
    previews: Vec<ID2D1Bitmap1>,
    section: usize,
    /// Farba, ktorá sa práve upravuje.
    part: usize,
    /// Časť Ostra, ktorej farby sa upravujú, poradie v `settings::AREAS`.
    area: usize,
    k: f32,
    drag: Option<Action>,
    /// Skratka, ktorá čaká na stlačenie, a či bol posledný pokus nevhodný.
    catch: Option<(usize, bool)>,
    dirty: bool,
}

/// Okno jedného widgetu na ploche.
struct DeskTile {
    kind: widgets::Kind,
    hwnd: HWND,
    surf: Surface,
    ui: Ui,
    k: f32,
    dirty: bool,
}

impl Drop for DeskTile {
    fn drop(&mut self) {
        unsafe { _ = DestroyWindow(self.hwnd) };
    }
}

struct App {
    g: Gfx,
    /// Kreslí celý ostrov a prepúšťa kliknutia.
    view: HWND,
    /// Neviditeľné okno presne pod tvarom ostrova, chytá myš.
    input: HWND,
    surf: Surface,
    settings: Settings,
    dpi: f32,
    hz: u32,
    mon: (HMONITOR, RECT),
    /// Ľavý horný roh a veľkosť okna na kreslenie.
    origin: (i32, i32),
    size: (i32, i32),
    input_at: (i32, i32),

    open: bool,
    pinned: bool,
    w: Spring,
    h: Spring,
    r: Spring,
    /// 0 = pokoj, 1 = otvorená karta.
    o: Spring,
    dot: Spring,
    page_in: Spring,
    page: Page,
    leaving: Option<card::Leaving>,
    ui: Ui,

    demo: bool,
    media: Option<Media>,
    now: Option<Now>,
    track: Option<Track>,
    lyrics: Option<Lyrics>,
    /// Ťahaný posuvník na karte a jeho hodnota 0..1.
    drag: Option<(Action, f32)>,
    volume_read: Instant,
    /// Otvorený zvuk na stránke Ovládanie.
    sound: Option<sound::Sound>,
    /// Otvorená podstránka Ovládania, napríklad Wi‑Fi.
    quick: Option<quick::Quick>,

    clips: Clips,
    clipboard: Option<Clipboard>,
    filter: usize,
    clip_query: String,
    copied: Option<u64>,
    shelf: Shelf,
    thumbs: Thumbs,
    scroll: Spring,
    /// Nad ostrovom sú ťahané súbory.
    dropping: bool,
    /// Stlačený súbor na polici, z ktorého sa pohybom stane ťahanie.
    press: Option<(Action, (f32, f32))>,
    swipe: Swipe,
    /// Po prepnutí potiahnutím drží okno aj miesto pod myšou, hoci je nová karta nižšia. Inak by sa ostrov zavrel.
    held: bool,
    drag_out: Vec<PathBuf>,

    /// Hlavná hlasitosť 0..1.
    level: f32,
    levels: Option<volume::Levels>,
    bluetooth: Option<bluetooth::Bluetooth>,
    /// Naposledy pripojené Bluetooth zariadenie.
    device: Option<bluetooth::Device>,
    /// Prvú hodnotu Windows pošle hneď po prihlásení, tá sa neukazuje.
    bright: Option<u8>,
    bright_watch: Option<HPOWERNOTIFY>,
    flash: Option<Flash>,
    controls: Option<Controls>,
    state: controls::State,
    mic: Option<Mic>,
    muted: Mute,
    /// Chvíľu po stlmení ostrov ukazuje mikrofón aj mimo hovoru.
    notice: bool,
    call_line: mic::Line,
    call: Option<Call>,
    apps: Apps,
    launcher: Option<launcher::Launcher>,
    /// Píše sa do hľadania. Okno, ktoré malo klávesnicu predtým, ju potom dostane späť.
    typing: Option<HWND>,

    /// Ktorá časť stránky pod zvončekom je vybratá.
    section: usize,
    notes: Option<Notes>,
    inbox: Inbox,
    reminders: Reminders,
    /// Rozpísaná pripomienka.
    draft: String,
    /// Zobrazený mesiac a vybratý deň v kalendári.
    month: (i64, i64),
    picked: i64,
    run: Option<Run>,
    /// Dĺžka sústredenia v minútach.
    focus: u32,
    stats: Stats,
    alert: Option<Alert>,
    /// Stránka, na ktorú sa karta vráti po upozornení.
    back: Page,
    /// Minúta, po ktorú už pripomienky zazneli.
    rung: i64,

    sys: Sys,
    weather: Weather,
    /// Rozpísané mesto pre počasie.
    city: Option<String>,
    desk: Vec<DeskTile>,
    /// Sleduje, kedy Windows ukáže plochu.
    desk_hook: Option<HWINEVENTHOOK>,
    /// Preberá okná Windows na výber súboru, kým je to zapnuté.
    picker: Option<pick::Watch>,
    wallpaper: Option<Wallpaper>,
    /// Sem príde cesta z okna na výber videa.
    video: Arc<Mutex<Option<String>>>,
    /// Práve vybraný priečinok na snímky.
    folder: Arc<Mutex<Option<String>>>,

    sites: Vec<web::Site>,
    /// Rozpísaná adresa stránky.
    address: String,
    web: Option<web::Drawer>,
    /// Kde bol panel naposledy, skratka ho tam znova otvorí.
    last_page: Option<String>,
    /// Skratky, ktoré už má iná appka.
    taken: [bool; keys::N],
    obs: Obs,

    agents: Jobs,
    /// Čo práve robí správca súborov.
    work: Option<manager::Doing>,
    links: Vec<links::Status>,
    /// Otázka agenta na karte a odkedy ju vidno.
    shown: (u64, Instant),

    strip: Option<game::Strip>,
    /// Vlastný panel úloh.
    bar: Option<taskbar::Bar>,
    cpu_trail: Vec<f32>,
    strain: std::sync::Arc<std::sync::Mutex<tasks::Strain>>,
    glass: Option<glass::Glass>,
    win: Option<SettingsWindow>,
    hidden: bool,
    still: bool,
    dirty: bool,
    last: Instant,
    born: Instant,
    taskbar_created: u32,
    shell_hook: u32,
}

fn main() -> Result<()> {
    if let Some(pipe) = std::env::var_os(remote::ASKPASS) {
        remote::helper(&pipe);
        return Ok(());
    }
    lang::load();
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "--agent") {
        hook::serve(&args[1..]);
        return Ok(());
    }
    let arg = |a: &str| std::env::args().any(|x| x == a);
    if arg("--appky") {
        apps::serve();
        return Ok(());
    }
    if arg("--video") || arg("--priecinok") {
        let folder = arg("--priecinok");
        wallpaper::pick(std::env::args().next_back().and_then(|a| a.parse().ok()).unwrap_or(0), folder);
        return Ok(());
    }
    if arg("--web") {
        drawer::serve(&std::env::args().skip_while(|a| a != "--web").skip(1).collect::<Vec<_>>());
        return Ok(());
    }
    if arg("--tapeta") {
        let what = std::env::args_os().skip_while(|a| a != "--tapeta").nth(1).unwrap_or_default();
        wallpaper::serve(what, arg("--bateria"));
        return Ok(());
    }
    unsafe { _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    if arg("--predvolit") {
        install::make_default();
        return Ok(());
    }
    if arg("--snimka") {
        shot::serve(arg("cela"), arg("text"));
        return Ok(());
    }
    if arg("--ulohy") {
        tasks_ui::serve(arg("--pamat"));
        return Ok(());
    }
    if arg("--vyber") {
        let h = std::env::args().skip_while(|a| a != "--vyber").nth(1).and_then(|a| a.parse::<isize>().ok());
        if let Some(h) = h {
            manager::serve_pick(HWND(h as *mut _));
        }
        return Ok(());
    }
    // Samostatná appka sa spúšťa aj bez parametra, prípadne iba s cestou.
    let alone = std::env::current_exe().is_ok_and(|e| install::is_manager(&e))
        && args.first().is_none_or(|a| !a.starts_with("--"));
    if arg("--subory") || alone {
        let path = std::env::args().skip_while(|a| a != "--subory").nth(1);
        let path = path.or_else(|| args.first().filter(|_| alone).cloned());
        // Z `"C:\"` príde koreň disku s úvodzovkou namiesto lomky.
        let path = path.map(|p| p.strip_suffix('"').map(|d| format!("{d}\\")).unwrap_or(p));
        // `--subory` posiela iba register a ostrov. Bez bežiaceho ostrova patrí priečinok Prieskumníkovi.
        if arg("--subory") && !manager::island_runs() {
            takeover::explorer(path.as_deref());
        } else {
            manager::serve(path);
        }
        return Ok(());
    }
    if arg("--straz") {
        taskbar::guard();
        return Ok(());
    }
    if arg("--odinstaluj") {
        install::uninstall();
        return Ok(());
    }
    if std::env::current_exe().is_ok_and(|e| install::is_installer(&e)) {
        install::install();
        return Ok(());
    }
    unsafe {
        let _one = CreateMutexW(None, false, w!("Local\\OstroJedinaInstancia"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if let Ok(h) = FindWindowW(w!("OstroView"), None) {
                let _ = PostMessageW(Some(h), MSG_SETTINGS, WPARAM(0), LPARAM(0));
            }
            return Ok(());
        }
        // Ťahanie súborov potrebuje OLE, obyčajné COM nestačí.
        let _ = OleInitialize(None);
        let fresh = arg("--nainstalovane");
        if fresh {
            install::register();
        }
        let app = App::new(arg("--ukazka"), arg("--otvorene")).inspect_err(|e| {
            // Bez okna by sa inak zdalo, že sa po dvojkliku nič nestalo.
            let text = windows::core::HSTRING::from(lang::tf("Ostro sa nepodarilo spustiť: {}", &[&e]));
            MessageBoxW(None, &text, w!("Ostro"), MB_ICONERROR);
        })?;
        let view = app.view;
        APP.set(Some(app));
        with(|a| a.start());
        if fresh || arg("--nastavenia") {
            let _ = PostMessageW(Some(view), MSG_SETTINGS, WPARAM(0), LPARAM(0));
        }

        let mut m = MSG::default();
        loop {
            // V pokoji vlákno spí v GetMessage, kreslí sa len keď sa niečo hýbe.
            if with(|a| a.busy()).unwrap_or(false) {
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    if m.message == WM_QUIT {
                        break;
                    }
                    let _ = TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
                if m.message == WM_QUIT {
                    break;
                }
                with(|a| a.frame());
            } else {
                if !GetMessageW(&mut m, None, 0, 0).as_bool() {
                    break;
                }
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        if let Some(mut a) = APP.take() {
            a.tray(NIM_DELETE);
            a.end_focus();
            banners::give_back();
            // Nepripnuté obrázky ukončenie neprežijú.
            a.clips.clear();
            let mut d = a.appbar();
            SHAppBarMessage(ABM_REMOVE, &mut d);
        }
    }
    Ok(())
}

/// Správy, ktoré prídu počas práce s appkou (napr. zo SetWindowPos), sa nechajú Windowsu.
fn with<T>(f: impl FnOnce(&mut App) -> T) -> Option<T> {
    APP.with(|a| a.try_borrow_mut().ok()?.as_mut().map(f))
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == MSG_TRAY && matches!(lp.0 as u32 & 0xffff, WM_RBUTTONUP | WM_CONTEXTMENU) {
        tray_menu(hwnd);
        return LRESULT(0);
    }
    if msg == MSG_DRAG {
        // Mimo `with`: ťahanie trvá až do pustenia a appka medzitým musí vybavovať správy.
        let files = with(|a| a.drag_files()).unwrap_or_default();
        if let Err(e) = files::drag(hwnd, &files, DROPEFFECT_COPY | DROPEFFECT_LINK) {
            eprintln!("ťahanie: {e:?}");
        }
        with(|a| a.drag_done());
        return LRESULT(0);
    }
    if msg == WM_NCRBUTTONUP
        && let Some(kind) = with(|a| a.desk.iter().find(|t| t.hwnd == hwnd).map(|t| t.kind)).flatten()
    {
        if popup(hwnd, &[menu::Row::new(1, icons::CLOSE, tr("Odstrániť z plochy"))]) == 1 {
            with(|a| a.act(Action::Pin(kind)));
        }
        return LRESULT(0);
    }
    if let WM_LBUTTONUP | WM_RBUTTONUP = msg
        && let Some(menu) = with(|a| a.bar_click(hwnd, mouse(lp), msg == WM_LBUTTONUP)).flatten()
    {
        // Mimo `with`: ponuka je otvorená, kým si používateľ nevyberie.
        let n = popup(hwnd, &dock_rows(&menu));
        if let Some((pick, _)) = menu.into_iter().nth(n.wrapping_sub(1)) {
            with(|a| a.bar_pick(pick));
        }
        return LRESULT(0);
    }
    match with(|a| a.message(hwnd, msg, wp, lp)).flatten() {
        Some(r) => LRESULT(r),
        None => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

fn tray_menu(hwnd: HWND) {
    let items = [
        menu::Row::new(3, icons::FOLDER, tr("Súbory")),
        menu::Row::new(4, icons::GAUGE, tr("Správca úloh")),
        menu::Row::new(1, icons::GEAR, tr("Nastavenia")),
        menu::Row::default(),
        menu::Row::new(2, icons::POWER, tr("Ukončiť Ostro")),
    ];
    match popup(hwnd, &items) {
        3 => _ = with(|a| a.act(Action::Manager)),
        4 => _ = with(|a| a.act(Action::Tasks)),
        1 => unsafe { _ = PostMessageW(Some(hwnd), MSG_SETTINGS, WPARAM(0), LPARAM(0)) },
        2 => unsafe { PostQuitMessage(0) },
        _ => {}
    }
}

/// Sklo sníma obrazovku a to bez grafickej karty nejde. Treba ho pre sklenú tému aj pre Apple dock.
fn wants_gpu(s: &Settings) -> bool {
    s.theme().glass || (s.taskbar && s.dock.style == settings::Style::Apple)
}

/// Jednotná ponuka vo vzhľade docku.
fn popup(hwnd: HWND, rows: &[menu::Row]) -> usize {
    menu::popup(hwnd, rows, &|f| _ = with(|a| f(&a.g, &a.settings.theme_of(settings::DOCK))))
}

/// Riadky ponuky docku s ikonami.
fn dock_rows(m: &taskbar::Menu) -> Vec<menu::Row> {
    m.iter()
        .enumerate()
        .map(|(i, (pick, text))| {
            let icon = match pick {
                Pick::Launch(_) => icons::OPEN,
                Pick::Open(_) | Pick::Show(_) => icons::PAGE,
                Pick::Admin(_) => icons::LOCK,
                Pick::Reveal(_) => icons::FOLDER,
                Pick::Pin(..) => icons::PIN,
                Pick::Add => icons::PLUS,
                Pick::Tasks => icons::GAUGE,
                Pick::Settings => icons::GEAR,
                Pick::Off => icons::DESKTOP,
                Pick::Close(_) => icons::CLOSE,
                Pick::Empty => icons::TRASH,
                Pick::Line | Pick::Head => "",
            };
            let id = if matches!(pick, Pick::Line) { 0 } else { i + 1 };
            let (head, danger) = (matches!(pick, Pick::Head), matches!(pick, Pick::Close(_) | Pick::Empty));
            menu::Row { id, text: text.clone(), icon: (!icon.is_empty()).then_some(icon), key: "", danger, head }
        })
        .collect()
}

extern "system" fn foreground(_: HWINEVENTHOOK, _: u32, hwnd: HWND, _: i32, _: i32, _: u32, _: u32) {
    with(|a| a.desk_order(hwnd));
}

/// Pracovná plocha monitora, na ktorom je `r`, bez panela úloh.
fn work_area(r: &RECT) -> RECT {
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe { _ = GetMonitorInfoW(MonitorFromRect(r, MONITOR_DEFAULTTONEAREST), &mut mi) };
    mi.rcWork
}

/// Ukážky živých tapiet pre nastavenia.
fn previews(p: &Painter) -> Result<Vec<ID2D1Bitmap1>> {
    let wic = picture::factory()?;
    let one = |b: &&[u8]| {
        let px = picture::from_bytes(&wic, b, |f| picture::cover(&wic, f, 320, 180, picture::MAX_SIDE))?;
        p.bitmap(320, 180, &px)
    };
    wallpaper::PREVIEWS.iter().map(one).collect()
}

const FILES_ICO: &[u8] = include_bytes!("../assets/files.ico");

/// Obrázok z `.ico` pre danú veľkosť.
fn ico_image(ico: &[u8], size: i32) -> &[u8] {
    // V .ico sú obrázky zoradené podľa veľkosti, vezme sa prvý dosť veľký.
    let n = ico[4] as usize;
    let entry = |i: usize| &ico[6 + 16 * i..][..16];
    let i = (0..n).find(|&i| entry(i)[0] == 0 || entry(i)[0] as i32 >= size).unwrap_or(n - 1);
    let at = |o: usize| u32::from_le_bytes(entry(i)[o..o + 4].try_into().unwrap()) as usize;
    &ico[at(12)..at(12) + at(8)]
}

fn icon_of(ico: &[u8], size: i32) -> HICON {
    unsafe {
        CreateIconFromResourceEx(ico_image(ico, size), true, 0x00030000, size, size, LR_DEFAULTCOLOR)
            .unwrap_or_default()
    }
}

fn app_icon(size: i32) -> HICON {
    icon_of(include_bytes!("../assets/app.ico"), size)
}

/// Obrys ostrova. Notch (`edge`) má pri okraji obrazovky oblúky, ktorými z neho plynule vychádza.
pub fn shape(b: Rect, r: f32, s: f32, edge: Option<Edge>) -> Vec<Seg> {
    let (w, h) = (b.right - b.left, b.bottom - b.top);
    let r = r.min(h / 2.0).min(w / 2.0);
    let Some(edge) = edge else {
        return icons::parse(&format!("R {} {} {w} {h} {r}", b.left, b.top));
    };
    // Počíta sa ako horný notch, bočné sa preklopia.
    let (w, h) = if edge == Edge::Top { (w, h) } else { (h, w) };
    let at = |x: f32, y: f32| match edge {
        Edge::Top => (b.left + x, b.top + y),
        Edge::Left => (b.left + y, b.top + x),
        Edge::Right => (b.right - y, b.top + x),
    };
    let line = |x, y| {
        let (x, y) = at(x, y);
        Seg::Line(x, y)
    };
    let curve = |p: [f32; 6]| {
        let (a, b, c) = (at(p[0], p[1]), at(p[2], p[3]), at(p[4], p[5]));
        Seg::Curve([a.0, a.1, b.0, b.1, c.0, c.1])
    };
    let (kr, ks) = (r * 0.4477, s * 0.4477);
    let start = at(-s, 0.0);
    vec![
        Seg::Move(start.0, start.1),
        curve([-ks, 0.0, 0.0, ks, 0.0, s]),
        line(0.0, h - r),
        curve([0.0, h - kr, kr, h, r, h]),
        line(w - r, h),
        curve([w - kr, h, w, h - kr, w, h - r]),
        line(w, s),
        curve([w, ks, w + ks, 0.0, w + s, 0.0]),
        Seg::Close,
    ]
}

/// Iba ladiaca verzia: sklo sníma miesto nižšie na obrazovke, takže sa dá odfotiť.
fn glass_test() -> bool {
    cfg!(debug_assertions) && std::env::var_os("OSTRO_SKLO_TEST").is_some()
}

fn mouse(lp: LPARAM) -> (f32, f32) {
    ((lp.0 & 0xffff) as i16 as f32, (lp.0 >> 16 & 0xffff) as i16 as f32)
}

/// Presunie okno v poradí okien, miesto na obrazovke ostáva.
fn sink(hwnd: HWND, after: HWND) {
    unsafe { _ = SetWindowPos(hwnd, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
}

fn desk_tile(g: &Gfx, kind: widgets::Kind, x: i32, y: i32) -> Result<DeskTile> {
    unsafe {
        let ex = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP;
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        // Uložené miesto mohlo byť na monitore, ktorý už nie je pripojený.
        let m = work_area(&RECT { left: x, top: y, right: x + 1, bottom: y + 1 });
        let (x, y) = (x.clamp(m.left, m.right - 1), y.clamp(m.top, m.bottom - 1));
        let hwnd =
            CreateWindowExW(ex, w!("OstroWidget"), w!("Ostro"), WS_POPUP, x, y, 1, 1, None, None, Some(inst), None)?;
        let k = GetDpiForWindow(hwnd) as f32 / 96.0 * DESK_SCALE;
        let (w, h) = ((TILE.0 * k) as i32, (TILE.1 * k) as i32);
        let surf = Surface::new(g, hwnd, w as u32, h as u32).inspect_err(|_| _ = DestroyWindow(hwnd))?;
        let (x, y) = (x.min(m.right - w).max(m.left), y.min(m.bottom - h).max(m.top));
        SetWindowPos(hwnd, Some(HWND_BOTTOM), x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW)?;
        Ok(DeskTile { kind, hwnd, surf, ui: Ui::default(), k, dirty: true })
    }
}

impl App {
    fn new(demo: bool, pinned: bool) -> Result<Self> {
        unsafe {
            let inst: HINSTANCE = GetModuleHandleW(None)?.into();
            let class = |name: PCWSTR, brush: HBRUSH, icon: HICON, style| {
                RegisterClassExW(&WNDCLASSEXW {
                    cbSize: size_of::<WNDCLASSEXW>() as u32,
                    style,
                    lpfnWndProc: Some(wndproc),
                    hInstance: inst,
                    hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                    hbrBackground: brush,
                    hIcon: icon,
                    hIconSm: icon,
                    lpszClassName: name,
                    ..Default::default()
                })
            };
            let none = WNDCLASS_STYLES(0);
            class(w!("OstroView"), HBRUSH::default(), HICON::default(), none);
            class(w!("OstroInput"), HBRUSH(GetStockObject(BLACK_BRUSH).0), HICON::default(), CS_DBLCLKS);
            // Dvojklik potrebujú ikony pri hodinách.
            class(w!("OstroWidget"), HBRUSH::default(), HICON::default(), CS_DBLCLKS);
            class(w!("OstroSettings"), HBRUSH::default(), app_icon(32), none);

            let top = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED;
            let make =
                |ex, class| CreateWindowExW(ex, class, w!("Ostro"), WS_POPUP, 0, 0, 1, 1, None, None, Some(inst), None);
            let view = make(top | WS_EX_TRANSPARENT | WS_EX_NOREDIRECTIONBITMAP, w!("OstroView"))?;
            let input = make(top, w!("OstroInput"))?;
            SetLayeredWindowAttributes(view, COLORREF(0), 255, LWA_ALPHA)?;
            // Takmer nulová, ale nie nulová: úplne priehľadné okno by myš nedostalo.
            SetLayeredWindowAttributes(input, COLORREF(0), 1, LWA_ALPHA)?;

            let settings = Settings::load();
            let g = Gfx::new(wants_gpu(&settings))?;
            let surf = Surface::new(&g, view, 8, 8)?;
            let s = |x| Spring::new(x, 0.38, 0.8);
            Ok(Self {
                g,
                view,
                input,
                surf,
                settings,
                dpi: 1.0,
                hz: 60,
                mon: Default::default(),
                origin: (0, 0),
                size: (0, 0),
                input_at: (0, 0),
                open: false,
                pinned,
                w: s(1.0),
                h: s(1.0),
                r: s(1.0),
                o: Spring::new(0.0, 0.34, 1.0),
                dot: Spring::new(card::tab_x(0), 0.3, 0.8),
                page_in: Spring::new(1.0, 0.4, 1.0),
                page: Page::Tab(0),
                leaving: None,
                ui: Ui::default(),
                demo,
                media: None,
                now: None,
                track: None,
                lyrics: None,
                drag: None,
                volume_read: Instant::now(),
                sound: None,
                quick: None,
                clips: Clips::load(settings::dir().join("schranka")),
                clipboard: None,
                filter: 0,
                clip_query: String::new(),
                copied: None,
                shelf: Shelf::load(),
                thumbs: Thumbs::start(view, MSG_THUMBS),
                scroll: Spring::new(0.0, 0.3, 1.0),
                dropping: false,
                press: None,
                swipe: Swipe::default(),
                held: false,
                drag_out: Vec::new(),
                level: 0.0,
                levels: None,
                bluetooth: None,
                device: None,
                bright: None,
                bright_watch: None,
                flash: None,
                controls: None,
                state: Default::default(),
                mic: None,
                muted: Mute::Off,
                notice: false,
                call_line: Default::default(),
                call: None,
                apps: Apps::new(),
                launcher: None,
                typing: None,
                section: day::NOTES,
                notes: None,
                inbox: Inbox::default(),
                reminders: Reminders::load(),
                draft: String::new(),
                month: (1970, 1),
                picked: 0,
                run: None,
                focus: day::LENGTHS[1],
                stats: Stats::load(),
                alert: None,
                back: Page::Tab(0),
                rung: i64::MIN,
                sys: Sys::default(),
                weather: Weather::default(),
                city: None,
                desk: Vec::new(),
                desk_hook: None,
                picker: None,
                wallpaper: None,
                video: Default::default(),
                folder: Default::default(),
                sites: web::load(),
                address: String::new(),
                web: None,
                last_page: None,
                taken: Default::default(),
                obs: Obs::default(),
                agents: Jobs::default(),
                work: None,
                links: Vec::new(),
                shown: (0, Instant::now()),
                strip: None,
                bar: None,
                cpu_trail: Vec::new(),
                strain: Default::default(),
                glass: None,
                win: None,
                hidden: false,
                still: false,
                dirty: true,
                last: Instant::now(),
                born: Instant::now(),
                taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
                shell_hook: RegisterWindowMessageW(w!("SHELLHOOK")),
            })
        }
    }

    fn start(&mut self) {
        self.read_motion();
        if self.demo {
            self.load_track();
        } else {
            self.media = Some(Media::start(self.view, MSG_MEDIA));
        }
        self.listen();
        self.start_mic();
        self.hold_keys();
        self.watch_notes();
        self.watch_levels();
        self.watch_bluetooth();
        self.sync_accent();
        self.watch_obs();
        self.read_links();
        if let Err(e) = files::accept(self.input) {
            eprintln!("polica nebude prijímať súbory: {e:?}");
        }
        self.layout();
        self.tray(NIM_ADD);
        unsafe {
            let mut d = self.appbar();
            SHAppBarMessage(ABM_NEW, &mut d);
            let _ = ShowWindow(self.view, SW_SHOWNOACTIVATE);
            let _ = ShowWindow(self.input, SW_SHOWNOACTIVATE);
        }
        self.sync_desk();
        self.sync_pick();
        self.start_wallpaper();
        self.sync_bar();
        self.clock_timer();
        if self.pinned {
            self.set_open(true);
        }
        self.ring();
    }

    // --- Ponuka a hľadanie ---

    /// Druhé stlačenie toho istého ju zavrie.
    fn toggle_launcher(&mut self, menu: bool) {
        if self.launcher.take().is_some_and(|l| l.is_menu() == menu) {
            return;
        }
        match launcher::Launcher::open(&self.g, self.view, MSG_ICONS, &self.mon.1, self.dpi, menu) {
            Ok(mut l) => {
                l.set_clips(&self.clips.items);
                l.refresh(&self.apps.all);
                self.launcher = Some(l);
                self.draw_launcher();
                if let Some(l) = &self.launcher {
                    l.show();
                }
                // Zoznam mohol medzitým pribudnúť, príde ako `MSG_APPS`.
                self.apps.load(self.view, MSG_APPS);
            }
            Err(e) => eprintln!("ponuka: {e:?}"),
        }
    }

    fn draw_launcher(&mut self) {
        if let Some(l) = &mut self.launcher {
            let r = l.draw(&self.g, &self.settings.theme_of(settings::LAUNCHER));
            self.check(r);
        }
    }

    fn launcher_message(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<isize> {
        match self.launcher.as_mut()?.message(msg, wp, lp, &self.apps.all)? {
            launcher::Done::Keep => self.draw_launcher(),
            launcher::Done::Close => self.launcher = None,
            launcher::Done::Copy(id) => {
                if let (Some(b), Some(c)) = (&self.clipboard, self.clips.items.iter().find(|c| c.id == id)) {
                    b.copy(&c.data);
                }
                self.launcher = None;
            }
        }
        Some(0)
    }

    // --- Panel úloh ---

    fn sync_bar(&mut self) {
        if !self.settings.taskbar {
            self.bar = None;
            self.watch_stats();
        } else if self.bar.is_none() {
            // Bez vlastného panela ostane ten od Windows.
            match taskbar::Bar::new(&self.g, self.view, MSG_PANEL, &self.mon.1, self.dpi, self.settings.dock_look()) {
                Ok(mut b) => {
                    b.show(!self.hidden);
                    self.bar = Some(b);
                    self.watch_stats();
                    self.refresh_weather();
                    // Názvy a pripnuté appky pozná iba Windows.
                    self.apps.load(self.view, MSG_APPS);
                    self.refresh_bar();
                    self.timer(T_TRIM, 4000);
                }
                Err(e) => eprintln!("panel úloh: {e:?}"),
            }
        }
    }

    fn place_bar(&mut self) {
        if let Some(b) = &mut self.bar {
            b.place(&self.mon.1, self.dpi, self.settings.dock_look());
        }
    }

    fn refresh_bar(&mut self) {
        if let Some(b) = &mut self.bar {
            b.refresh(&self.apps);
            if self.apps.outdated() {
                self.apps.load(self.view, MSG_APPS);
            }
        }
        // Karta služieb je taká vysoká, koľko je ikon.
        if self.quick.is_some() {
            self.scroll_by(0.0);
            self.retarget();
        }
    }

    fn redraw_bar(&mut self) {
        if let Some(b) = &mut self.bar {
            b.dirty = true;
        }
    }

    fn bar_click(&mut self, hwnd: HWND, m: (f32, f32), left: bool) -> Option<taskbar::Menu> {
        self.bar.as_mut().filter(|b| b.owns(hwnd)).map(|b| b.click(hwnd, m, left))
    }

    fn bar_pick(&mut self, p: Pick) {
        match p {
            Pick::Line => {}
            Pick::Empty => taskbar::empty_bin(),
            Pick::Open(path) => apps::open_file(path),
            Pick::Launch(path) => apps::launch(path),
            Pick::Head => {}
            Pick::Admin(path) => apps::launch_admin(path),
            Pick::Reveal(file) => apps::reveal(&file),
            Pick::Show(h) => taskbar::raise(h),
            Pick::Close(wins) => taskbar::close(&wins),
            Pick::Pin(path, on) => {
                let r = self.apps.dock_pin(&path, on);
                self.pins_changed(r);
            }
            Pick::Add => {
                self.set_page(Page::Tab(APPS));
                self.set_open(true);
                // Kým sa píše, karta sa nezavrie, hoci je myš ešte dole.
                self.start_typing();
            }
            Pick::Tasks => self.act(Action::Tasks),
            Pick::Settings => self.act(Action::OpenSettings),
            Pick::Off => self.act(Action::Taskbar),
        }
    }

    fn pins_changed(&mut self, r: std::io::Result<()>) {
        self.stored(r);
        self.refresh_bar();
    }

    fn bar_message(&mut self, hwnd: HWND, msg: u32, lp: LPARAM) -> Option<isize> {
        if !self.busy() {
            self.last = Instant::now();
        }
        if msg == WM_MOUSELEAVE {
            self.timer(T_TRIM, 2000);
        }
        let b = self.bar.as_mut()?;
        match msg {
            WM_MOUSEMOVE => b.hover(hwnd, Some(mouse(lp))),
            WM_MOUSELEAVE => b.hover(hwnd, None),
            // Windows sem dá platnú štruktúru, kým trvá správa.
            WM_NOTIFY if b.place_tip(unsafe { &*(lp.0 as *const _) }) => return Some(1),
            WM_MOUSEACTIVATE => return Some(MA_NOACTIVATE as isize),
            _ => return None,
        }
        Some(0)
    }

    // --- Widgety a živá tapeta ---

    /// Okná widgetov podľa nastavení.
    fn sync_desk(&mut self) {
        let pins = &self.settings.widgets;
        self.desk.retain(|t| pins.iter().any(|p| p.0 == t.kind));
        for &(kind, x, y) in pins {
            if self.desk.iter().any(|t| t.kind == kind) {
                continue;
            }
            match desk_tile(&self.g, kind, x, y) {
                Ok(t) => self.desk.push(t),
                Err(e) => eprintln!("widget: {e:?}"),
            }
        }
        unsafe {
            if let (true, Some(h)) = (self.desk.is_empty(), self.desk_hook) {
                let _ = UnhookWinEvent(h);
                self.desk_hook = None;
            } else if !self.desk.is_empty() && self.desk_hook.is_none() {
                let (e, flags) = (EVENT_SYSTEM_FOREGROUND, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);
                self.desk_hook = Some(SetWinEventHook(e, e, None, Some(foreground), 0, 0, flags));
            }
        }
        self.watch_stats();
        self.refresh_weather();
    }

    // --- Dialógy Windows ---

    fn sync_pick(&mut self) {
        if !self.settings.pick {
            self.picker = None;
        } else if self.picker.is_none() {
            self.picker = Some(pick::Watch::start());
        }
    }

    /// Widgety sú pod všetkými oknami. „Zobraziť plochu“ (Win+D) však plochu zdvihne nad ne,
    /// vtedy idú na chvíľu navrch.
    fn desk_order(&self, front: HWND) {
        let mut name = [0u16; 32];
        let n = unsafe { GetClassNameW(front, &mut name) } as usize;
        let desktop = matches!(String::from_utf16_lossy(&name[..n]).as_str(), "Progman" | "WorkerW");
        let below = |t: &DeskTile| {
            let mut h = unsafe { GetWindow(front, GW_HWNDNEXT) };
            while let Ok(w) = h {
                if w == t.hwnd {
                    return true;
                }
                h = unsafe { GetWindow(w, GW_HWNDNEXT) };
            }
            false
        };
        if desktop && !self.desk.iter().any(below) {
            return;
        }
        for t in &self.desk {
            sink(t.hwnd, if desktop { HWND_TOPMOST } else { HWND_BOTTOM });
        }
    }

    fn redraw_desk(&mut self) {
        self.desk.iter_mut().for_each(|t| t.dirty = true);
    }

    fn widget_shown(&self, kind: widgets::Kind) -> bool {
        (self.open && self.page == Page::Tab(WIDGETS)) || self.desk.iter().any(|t| t.kind == kind)
    }

    /// Ostrovčeky ukazujú počítač aj počasie stále.
    fn islands(&self) -> bool {
        self.settings.taskbar && self.settings.dock.style == settings::Style::Islands
    }

    fn bar_info(&self) -> taskbar::Info {
        let sky = self.settings.place.as_ref().and_then(|_| self.weather.sky()).map(|s| {
            let (icon, c) = widgets::look(s.code, s.day);
            (s.now, icon, c)
        });
        // Kód po piatich minútach zmizne, ako jeho platnosť.
        let code = self.clips.items.first().filter(|c| clips::now().saturating_sub(c.at) < 300_000);
        let code = code.and_then(|c| match &c.data {
            clips::Data::Text(s) => taskbar::code_in(s),
            _ => None,
        });
        taskbar::Info {
            cpu: self.sys.cpu,
            trail: self.cpu_trail.clone(),
            ram: self.sys.ram,
            sky,
            muted: self.mic.as_ref().filter(|m| m.available()).map(|_| self.muted != Mute::Off),
            code,
            now: plan::now(),
        }
    }

    /// Procesor a pamäť sa merajú, iba kým je ich kde vidieť.
    fn watch_stats(&mut self) {
        if !self.widget_shown(widgets::Kind::System) && !self.islands() {
            self.stop(T_STATS);
            self.sys = Sys::default();
            self.sys.read_battery();
        } else if !self.sys.running() {
            self.sys.read();
            self.timer(T_STATS, 2000);
        }
    }

    fn refresh_weather(&mut self) {
        if let Some(p) = &self.settings.place
            && !self.weather.searching
            && (self.widget_shown(widgets::Kind::Weather) || self.islands())
        {
            self.weather.refresh(p, self.view, MSG_WEATHER);
        }
    }

    fn find_city(&mut self) {
        if let Some(c) = self.city.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
            self.weather.search(c, self.view, MSG_WEATHER);
            self.wake();
        }
    }

    fn weather_arrived(&mut self) {
        if let Some(p) = self.weather.collect() {
            self.settings.place = Some(p);
            self.city = None;
            self.stop_typing(true);
            self.save();
        }
        self.redraw_desk();
        self.wake();
    }

    /// Pripne widget na plochu alebo ho z nej odoberie.
    fn toggle_pin(&mut self, kind: widgets::Kind) {
        let pins = &mut self.settings.widgets;
        if let Some(i) = pins.iter().position(|p| p.0 == kind) {
            pins.remove(i);
        } else {
            // Stĺpec pri pravom okraji, každý widget v ňom má svoje miesto.
            let i = widgets::ALL.iter().position(|a| a.0 == kind).unwrap_or(0) as f32;
            let k = self.dpi * DESK_SCALE;
            let m = work_area(&self.mon.1);
            let edge = if self.settings.edge == Edge::Right { 64.0 } else { 24.0 } * self.dpi;
            let x = m.right - (TILE.0 * k + edge) as i32;
            pins.push((kind, x, m.top + (24.0 * self.dpi + (TILE.1 * k + 12.0 * self.dpi) * i) as i32));
        }
        self.sync_desk();
    }

    fn start_wallpaper(&mut self) {
        self.wallpaper = None;
        let s = &self.settings;
        if s.wallpaper == 0 || (s.wallpaper == wallpaper::VIDEO && s.video.is_empty()) {
            return;
        }
        match Wallpaper::start(s.wallpaper, &s.video, s.on_battery) {
            Ok(w) => self.wallpaper = Some(w),
            Err(e) => eprintln!("živá tapeta: {e}"),
        }
    }

    fn video_picked(&mut self) {
        let Some(path) = self.video.lock().unwrap().take() else { return };
        self.settings.video = path;
        self.settings.wallpaper = wallpaper::VIDEO;
        self.start_wallpaper();
        self.save();
        if let Some(w) = &mut self.win {
            w.dirty = true;
        }
    }

    fn desk_message(&mut self, i: usize, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<isize> {
        let t = &mut self.desk[i];
        let mut r = RECT::default();
        unsafe { _ = GetWindowRect(t.hwnd, &mut r) };
        match msg {
            WM_NCHITTEST => {
                let (x, y) = mouse(lp);
                // Mimo tlačidiel sa celý widget chová ako titulok okna, takže ho Windows sám ťahá.
                let hit = t.ui.under((x - r.left as f32, y - r.top as f32)).is_some();
                return Some(if hit { HTCLIENT } else { HTCAPTION } as isize);
            }
            WM_LBUTTONUP => {
                if let Some(a) = t.ui.under(mouse(lp)).map(|h| h.a) {
                    self.act(a);
                }
            }
            WM_EXITSIZEMOVE => {
                sink(t.hwnd, HWND_BOTTOM);
                let kind = t.kind;
                if let Some(p) = self.settings.widgets.iter_mut().find(|p| p.0 == kind) {
                    (p.1, p.2) = (r.left, r.top);
                }
                self.save();
            }
            WM_DPICHANGED => {
                t.k = (wp.0 & 0xffff) as f32 / 96.0 * DESK_SCALE;
                let (w, h) = ((TILE.0 * t.k) as i32, (TILE.1 * t.k) as i32);
                let resized = t.surf.resize(w as u32, h as u32);
                t.dirty = true;
                unsafe { _ = SetWindowPos(t.hwnd, None, 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE) };
                self.check(resized);
            }
            WM_MOUSEACTIVATE => return Some(MA_NOACTIVATE as isize),
            WM_NCLBUTTONDBLCLK => {}
            _ => return None,
        }
        Some(0)
    }

    fn render_desk(&mut self) -> Result<()> {
        let data = widgets::Data {
            now: plan::now(),
            sys: &self.sys,
            place: self.settings.place.as_ref(),
            weather: &self.weather,
            track: self.track.as_ref(),
            reminders: &self.reminders,
            theme: &self.settings.theme_of(settings::WIDGETS),
        };
        for t in self.desk.iter_mut().filter(|t| t.dirty) {
            t.dirty = false;
            t.ui.hits.clear();
            t.ui.at = (0.0, 0.0, t.k);
            let p = t.surf.begin(&self.g);
            p.place(0.0, 0.0, t.k);
            widgets::window(&p, &mut t.ui, t.kind, &data);
            t.surf.end(0)?;
        }
        Ok(())
    }

    // --- Pripomienky, notifikácie a sústredenie ---

    fn watch_notes(&mut self) {
        self.notes = self.settings.notes.then(|| Notes::start(self.view, MSG_NOTES));
        self.inbox = Inbox::default();
        self.sync_banners();
    }

    /// Bannery Windows sa vypnú, až keď sa notifikácie naozaj dajú čítať, inak by ich neukázal nikto.
    fn sync_banners(&self) {
        if !self.settings.banners || !self.settings.notes || self.inbox.denied {
            banners::give_back();
        } else if self.inbox.ready {
            banners::hide();
        }
    }

    fn sync_accent(&self) {
        let s = &self.settings;
        if s.accent {
            // Podľa tmavej podoby témy, aby prepnutie režimu Ostra nezmenilo vo Windowse nič.
            let th = Settings { skin: settings::Skin { light: false, ..s.skin }, ..Settings::default() }.theme();
            accent::apply(taskbar::accent(&th, false));
        } else {
            accent::give_back();
        }
    }

    /// Hlasitosť aj jas hlási Windows, v pokoji to nestojí nič.
    fn watch_levels(&mut self) {
        (self.levels, self.bright) = (None, None);
        if let Some(h) = self.bright_watch.take() {
            unsafe { _ = UnregisterPowerSettingNotification(h) };
        }
        if self.settings.levels {
            self.levels = volume::Levels::start(self.view, MSG_LEVEL).inspect_err(|e| eprintln!("hlasitosť: {e:?}")).ok();
            let to = HANDLE(self.view.0);
            self.bright_watch =
                unsafe { RegisterPowerSettingNotification(to, &BRIGHTNESS, DEVICE_NOTIFY_WINDOW_HANDLE) }.ok();
        }
    }

    fn watch_bluetooth(&mut self) {
        self.bluetooth = self.settings.bluetooth.then(|| bluetooth::Bluetooth::start(self.view, MSG_BLUETOOTH));
    }

    /// Zavretý ostrov na chvíľu ukáže úroveň, skladbu alebo pripojené zariadenie. Nad appkou na celej obrazovke vidno iba úrovne.
    fn show_flash(&mut self, f: Flash) {
        let song = f == Flash::Song;
        let long = song || f == Flash::Device;
        if self.open || (long && self.hidden) || (song && self.flash.is_some_and(|f| f != Flash::Song)) {
            return self.wake();
        }
        if self.hidden && self.flash.is_none() {
            unsafe { _ = ShowWindow(self.view, SW_SHOWNOACTIVATE) };
        }
        self.flash = Some(f);
        self.timer(T_FLASH, if long { 3500 } else { 1500 });
        self.retarget();
    }

    fn end_flash(&mut self) {
        self.stop(T_FLASH);
        if self.flash.take().is_some() && self.hidden {
            unsafe { _ = ShowWindow(self.view, SW_HIDE) };
        }
        self.retarget();
    }

    /// Nie je čo kresliť: beží niečo na celej obrazovke.
    fn asleep(&self) -> bool {
        self.hidden && self.flash.is_none()
    }

    /// Volá sa každú minútu. Čo zmeškal vypnutý alebo uspatý počítač, zaznie hneď po zapnutí.
    fn ring(&mut self) {
        let now = plan::now();
        let new = self.reminders.ringing(now).filter(|r| r.due > self.rung).last().map(|r| r.id);
        self.rung = now;
        if let Some(id) = new {
            unsafe { _ = MessageBeep(MB_ICONASTERISK) };
            self.raise(Alert::Remind(id), 20_000);
        }
    }

    /// Zavretý ostrov sa na chvíľu otvorí s upozornením. Kto má kartu otvorenú, toho nevyruší.
    fn raise(&mut self, a: Alert, ms: u32) {
        let only_note = self.page == Page::Alert
            && match self.alert {
                Some(Alert::Note(_)) => true,
                Some(Alert::Agent(id)) => self.agents.get(id).is_none_or(|j| j.asks.is_empty()),
                _ => false,
            };
        if self.hidden || (self.open && !only_note) {
            return self.wake();
        }
        if self.page != Page::Alert {
            self.back = self.page;
        }
        (self.page, self.alert) = (Page::Alert, Some(a));
        self.page_in.snap(1.0);
        self.set_open(true);
        self.retarget();
        self.timer(T_ALERT, ms);
    }

    fn end_alert(&mut self) {
        if self.page == Page::Alert {
            self.page = self.back;
            self.alert = None;
        }
    }

    /// Otvorenie myšou. Kým čaká pripomienka, otvorí sa rovno pri nej.
    fn open_by_hand(&mut self) {
        if self.open {
            return;
        }
        self.end_alert();
        if self.reminders.ringing(plan::now()).next().is_some() {
            self.section = day::REMIND;
            self.set_page(Page::Tab(BELL));
        } else if let Some(id) = self.agents.asking() {
            self.back = self.page;
            (self.page, self.alert) = (Page::Alert, Some(Alert::Agent(id)));
            self.page_in.snap(1.0);
        } else if self.agents.waits() {
            self.set_page(Page::Tab(AGENTS));
        }
        self.set_open(true);
    }

    /// Po kliknutí na tlačidlo upozornenia netreba nechávať otvorenú kartu.
    fn answered(&mut self, r: std::io::Result<()>) {
        self.stored(r);
        if self.page == Page::Alert {
            self.set_open(false);
        }
    }

    fn show_day(&mut self, section: usize) {
        self.section = section;
        let today = plan::now().div_euclid(plan::DAY);
        self.picked = today;
        let (y, m, _) = plan::date(today);
        self.month = (y, m);
        if self.page == Page::Tab(BELL) {
            self.scroll.snap(0.0);
            self.fade_in();
            self.page_shown();
            self.retarget();
        } else {
            self.alert = None;
            self.set_page(Page::Tab(BELL));
        }
    }

    fn add_reminder(&mut self) {
        let now = plan::now();
        let d = plan::read(&self.draft, now);
        if d.at.is_some_and(|t| t > now) {
            self.draft.clear();
            let r = self.reminders.add(&d);
            self.stored(r);
        }
    }

    fn start_focus(&mut self, minutes: u32, rest: bool) {
        self.end_focus();
        self.run = Some(Run::new(minutes, rest));
        self.timer(T_FOCUS, 1000);
        self.answered(Ok(()));
    }

    /// Aj predčasne ukončené sústredenie sa ráta, v celých minútach.
    fn end_focus(&mut self) {
        self.stop(T_FOCUS);
        if let Some(r) = self.run.take().filter(|r| !r.rest) {
            let today = plan::now().div_euclid(plan::DAY);
            let r = self.stats.add(today, (r.done().as_secs() / 60) as u32);
            self.stored(r);
        }
    }

    fn focus_tick(&mut self) {
        let Some(run) = &self.run else { return self.stop(T_FOCUS) };
        if run.left().is_zero() {
            let rest = run.rest;
            self.end_focus();
            unsafe { _ = MessageBeep(MB_ICONASTERISK) };
            self.raise(Alert::Focus(rest), 20_000);
        } else if !self.open || (self.page == Page::Tab(BELL) && self.section == day::FOCUS) {
            self.wake();
        }
    }

    /// Zavretý ostrov ukazuje niečo iné než hudbu alebo hodiny.
    fn special(&self) -> bool {
        let rings = self.reminders.ringing(plan::now()).next().is_some();
        let busy =
            self.call.is_some() || self.notice || self.run.is_some() || self.agents.waits() || self.work.is_some();
        busy || rings || self.obs.seconds().is_some()
    }

    fn load_track(&mut self) {
        self.track = None;
        if self.demo {
            self.track = card::sample(&self.surf.painter(&self.g)).ok();
        } else {
            self.media_changed();
        }
    }

    /// Vlákno hudby hlási inú skladbu, pauzu alebo novú polohu.
    fn media_changed(&mut self) {
        let new = self.media.as_ref().and_then(|m| m.now()).filter(|n| !n.title.is_empty());
        let same_art = match (&self.now, &new) {
            (Some(a), Some(b)) => match (&a.art, &b.art) {
                (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
                (a, b) => a.is_none() && b.is_none(),
            },
            _ => false,
        };
        let same_song = matches!((&self.track, &new), (Some(t), Some(n)) if t.title == n.title && t.artist == n.artist);
        match &new {
            None => self.track = None,
            Some(n) => {
                let old = self.track.take();
                let volume = old.as_ref().map_or_else(|| volume::get().unwrap_or(0.0), |t| t.volume);
                let art = match old {
                    Some(t) if same_art => t.art,
                    _ => n.art.as_ref().and_then(|a| card::images(&self.surf.painter(&self.g), &a.px).ok()),
                };
                self.track = Some(Track {
                    title: n.title.clone(),
                    artist: n.artist.clone(),
                    accent: n.art.as_ref().map_or(WHITE, |a| a.accent),
                    pos: n.position(),
                    len: n.len,
                    volume,
                    playing: n.playing,
                    seekable: n.seekable,
                    art,
                });
            }
        }
        self.now = new;
        self.redraw_desk();
        if !same_song && self.open && self.page == Page::Tab(0) {
            self.fade_in();
        }
        self.find_lyrics();
        self.retarget();
        if !same_song && self.settings.levels && self.playing() {
            self.show_flash(Flash::Song);
        }
    }

    fn start_mic(&mut self) {
        self.mic = Mic::start(self.view, MSG_MIC).inspect_err(|e| eprintln!("mikrofón: {e:?}")).ok();
        self.muted = self.mic.as_ref().map_or(Mute::Off, |m| m.muted());
        self.call_line = mic::watch_calls(self.view, MSG_CALL);
    }

    /// Zaberie skratky podľa nastavení a ukončí prípadné čakanie na novú.
    fn hold_keys(&mut self) {
        self.taken = keys::hold(self.view, &self.settings.keys);
        if let Some(w) = &mut self.win {
            (w.catch, w.dirty) = (None, true);
        }
        self.wake();
    }

    /// Stlačená skratka na stránke Skratky.
    fn caught(&mut self, vk: u32, scan: u32) {
        let Some((i, _)) = self.win.as_ref().and_then(|w| w.catch) else { return };
        let key = match keys::held() {
            mods if scan == keys::CORNER_SCAN => (mods, keys::CORNER),
            mods => (mods, vk),
        };
        if vk == VK_ESCAPE.0 as u32 && key.0 == 0 {
            return self.hold_keys();
        }
        // Samotné Ctrl je iba začiatok skratky.
        if matches!(VIRTUAL_KEY(vk as u16), VK_SHIFT | VK_CONTROL | VK_MENU | VK_LWIN | VK_RWIN) {
            return;
        }
        if keys::usable(key) {
            self.settings.keys[i] = key;
            self.hold_keys();
            self.save();
        } else if let Some(w) = &mut self.win {
            (w.catch, w.dirty) = (Some((i, true)), true);
        }
    }

    fn watch_obs(&mut self) {
        let changed = self.obs.poll();
        let on = self.obs.seconds().is_some();
        self.timer(T_OBS, if on { 1000 } else { obs::EVERY });
        if changed || on {
            self.wake();
        }
    }

    // --- AI agenti ---

    fn read_links(&mut self) {
        self.links = (0..links::AGENTS.len()).map(links::status).collect();
    }

    /// Riadok od pomocného procesu, ktorý spustil agent. Vráti, či má čakať na odpoveď.
    fn agent_news(&mut self, from: WPARAM, lp: LPARAM) -> Option<isize> {
        let d = unsafe { (lp.0 as *const COPYDATASTRUCT).as_ref()? };
        if d.dwData != hook::MAGIC || d.lpData.is_null() || d.cbData > 64 << 10 {
            return None;
        }
        let b = unsafe { std::slice::from_raw_parts(d.lpData as *const u8, d.cbData as usize) };
        let Some(n) = hook::News::parse(&String::from_utf8_lossy(b)) else { return Some(hook::TAKEN) };
        // Pod hrou či videom ostrov nevidno, vtedy sa agent opýta sám.
        let may_ask = self.settings.approve && !self.hidden;
        let waits = |app: &Self| app.agent_alert().is_some_and(|j| j.state == agents::State::Waits);
        let waited = waits(self);
        let tell = self.agents.news(n, from.0 as isize, may_ask, Instant::now());
        self.watch_agents();
        match tell {
            Tell::Ask(id) | Tell::Wait(id) => {
                unsafe { _ = MessageBeep(MB_ICONASTERISK) };
                self.raise(Alert::Agent(id), 20_000);
            }
            Tell::Finish(id) if !controls::do_not_disturb() => self.raise(Alert::Agent(id), 6000),
            // Na otázku odpovedali v okne agenta a krátka práca sa už stihla aj skončiť.
            _ if waited && !waits(self) => self.next_ask(),
            _ => {}
        }
        Some(if matches!(tell, Tell::Ask(_)) { hook::WAIT } else { hook::TAKEN })
    }

    /// Správca súborov hlási priebeh alebo posiela súbory na policu.
    fn manager_news(&mut self, lp: LPARAM) -> Option<isize> {
        let d = unsafe { (lp.0 as *const COPYDATASTRUCT).as_ref()? };
        if !matches!(d.dwData, manager::PROGRESS | manager::SHELF) || d.cbData > 1 << 20 {
            return None;
        }
        let b = match d.cbData {
            0 => &[][..],
            _ if d.lpData.is_null() => return None,
            n => unsafe { std::slice::from_raw_parts(d.lpData as *const u8, n as usize) },
        };
        let text = String::from_utf8_lossy(b);
        if d.dwData == manager::PROGRESS {
            self.file_work(manager::Doing::parse(&text));
        } else {
            let files: Vec<PathBuf> = text.lines().map(PathBuf::from).filter(|p| p.has_root()).collect();
            if files.is_empty() || !self.drag_enter() {
                return None;
            }
            self.dropped(files);
        }
        Some(1)
    }

    fn file_work(&mut self, w: Option<manager::Doing>) {
        let w = w.filter(|_| self.settings.progress);
        match w {
            Some(_) => self.timer(T_WORK, 5000),
            None => self.stop(T_WORK),
        }
        if self.work != w {
            self.work = w;
            self.wake();
        }
    }

    /// Časovač beží, iba kým niekto pracuje alebo čaká.
    fn watch_agents(&mut self) {
        self.agents.tick(Instant::now(), agents::alive);
        if self.agents.active() {
            self.timer(T_AGENTS, 1000);
        } else {
            self.stop(T_AGENTS);
        }
        if self.page == Page::Alert
            && let Some(Alert::Agent(id)) = self.alert
            && self.agents.get(id).is_none_or(|j| j.state == agents::State::Works)
        {
            // Odpoveď prišla v okne agenta.
            self.next_ask();
        } else if self.open && (self.page == Page::Tab(AGENTS) || self.page == Page::Alert) {
            self.stored(Ok(()));
        } else if !self.open {
            self.wake();
        }
    }

    /// Ukáže ďalšiu otázku, a ak žiadna nie je, zavrie upozornenie.
    fn next_ask(&mut self) {
        if let Some(id) = self.agents.asking() {
            self.alert = Some(Alert::Agent(id));
            self.retarget();
        } else if self.page == Page::Alert {
            self.set_open(false);
        }
    }

    /// Úloha, ktorú práve ukazuje upozornenie.
    fn agent_alert(&self) -> Option<&agents::Job> {
        match self.alert {
            Some(Alert::Agent(id)) if self.page == Page::Alert => self.agents.get(id),
            _ => None,
        }
    }

    // --- Web ---

    fn open_page(&mut self, url: &str) {
        if let Some(w) = &mut self.web {
            w.go(url);
        } else {
            match web::Drawer::open(url, self.view, MSG_WEB, self.web_place()) {
                Ok(w) => self.web = Some(w),
                Err(e) => eprintln!("panel s webom: {e}"),
            }
        }
        // Klávesnicu si vezme panel.
        self.stop_typing(false);
        self.set_open(false);
    }

    fn open_address(&mut self) {
        if let Some(url) = web::address(&self.address) {
            self.open_page(&url);
        }
    }

    /// Skratka: zavrie panel alebo ho otvorí tam, kde bol naposledy.
    fn toggle_web(&mut self) {
        if self.web.take().is_some() {
            return self.wake();
        }
        let first = || self.sites.first().map(|s| s.url.clone());
        if let Some(url) = self.last_page.clone().or_else(first) {
            self.open_page(&url);
        } else if !self.hidden {
            self.end_alert();
            self.set_page(Page::Tab(WEB));
            self.set_open(true);
            self.start_typing();
        }
    }

    /// Panel hlási inú stránku, zmenu pripnutých alebo koniec.
    fn web_changed(&mut self) {
        let Some(w) = &self.web else { return };
        let closed = {
            let s = w.state.lock().unwrap();
            self.last_page = Some(s.url.clone());
            s.closed
        };
        if closed {
            self.web = None;
        }
        self.sites = web::load();
        self.stored(Ok(()));
    }

    /// Miesto panela: pod zavretým ostrovom, pri bočnom ostrove vedľa neho.
    fn web_place(&self) -> RECT {
        let (d, m, a) = (self.dpi, self.mon.1, work_area(&self.mon.1));
        let (rw, rh, _) = if self.on_side() { card::REST_SIDE } else { card::REST };
        let far = |size: f32| (self.gap() + size * self.rest_k() + 10.0 * d) as i32;
        let edge = (16.0 * d) as i32;
        let mut r = RECT { left: a.left + edge, top: a.top + edge, right: a.right - edge, bottom: a.bottom - edge };
        match self.settings.edge {
            Edge::Top => r.top = m.top + far(rh),
            Edge::Left => r.left = m.left + far(rw),
            Edge::Right => r.right = m.right - far(rw),
        }
        let w = ((1080.0 * d) as i32).min(r.right - r.left);
        let h = ((700.0 * d) as i32).min(r.bottom - r.top);
        let (left, top) = match self.settings.edge {
            Edge::Top => ((m.left + m.right - w) / 2, r.top),
            Edge::Left => (r.left, (r.top + r.bottom - h) / 2),
            Edge::Right => (r.right - w, (r.top + r.bottom - h) / 2),
        };
        RECT { left, top, right: left + w, bottom: top + h }
    }

    fn toggle_mic(&mut self) {
        let Some(m) = &mut self.mic else { return };
        m.set(m.muted() == Mute::Off);
        self.muted = m.muted();
        self.redraw_bar();
        self.notice = true;
        self.timer(T_NOTICE, 2500);
        self.wake();
    }

    /// Vlákna a zoznamy stránky existujú iba kým je na ňu vidno.
    fn page_shown(&mut self) {
        let (open, page) = (self.open, self.page);
        let on = |i| open && page == Page::Tab(i);
        if !on(CONTROLS) {
            self.controls = None;
            self.close_sound();
            self.quick = None;
        } else if self.controls.is_none() {
            self.controls = Some(Controls::start(self.mon.0, self.view, MSG_CONTROLS));
            if let Some(b) = &self.bar {
                b.ask_tray();
            }
        }
        if !on(CLIPS) {
            self.clip_query.clear();
        }
        if !on(APPS) && !on(CLIPS) && !on(WIDGETS) && !on(WEB) && !(on(BELL) && self.section == day::REMIND) {
            self.stop_typing(true);
        }
        if !on(WIDGETS) {
            self.city = None;
        }
        if !on(WEB) {
            self.address.clear();
        }
        self.watch_stats();
        self.refresh_weather();
        if on(APPS) {
            self.apps.load(self.view, MSG_APPS);
        } else {
            if !self.apps.query.is_empty() {
                self.apps.query.clear();
                self.apps.filter();
            }
        }
        self.read_volume();
    }

    fn close_sound(&mut self) {
        if self.sound.take().is_some() {
            self.stop(T_SOUND);
        }
    }

    fn read_sound(&mut self) {
        // Počas ťahania posuvníka sa zoznam pod myšou nemení.
        if self.sound.is_none() || self.drag.is_some() {
            return;
        }
        self.sound = Some(sound::Sound::read());
        self.read_volume();
        self.scroll_by(0.0);
        self.retarget();
    }

    fn start_typing(&mut self) {
        unsafe {
            let before = GetForegroundWindow();
            if before != self.input && SetForegroundWindow(self.input).as_bool() {
                let _ = SetFocus(Some(self.input));
                self.typing = Some(before);
            }
        }
        self.wake();
    }

    fn stop_typing(&mut self, give_back: bool) {
        if let Some(w) = self.typing.take()
            && give_back
        {
            unsafe { _ = SetForegroundWindow(w) };
        }
    }

    fn typed(&mut self, key: u32) {
        let apps = self.page == Page::Tab(APPS);
        let password = self.quick.as_mut().and_then(|q| q.password());
        let secret = password.is_some();
        let (q, max) = match &mut self.city {
            _ if let Some(p) = password => (p, 64),
            Some(c) => (c, 60),
            None if apps => (&mut self.apps.query, 60),
            None if self.page == Page::Tab(CLIPS) => (&mut self.clip_query, 60),
            None if self.page == Page::Tab(WEB) => (&mut self.address, 2000),
            None => (&mut self.draft, 120),
        };
        match key {
            0x0d | 0x1b if secret => {
                if let Some(q) = &mut self.quick {
                    if key == 0x1b {
                        q.cancel();
                    } else if !q.submit() {
                        return;
                    }
                }
                return self.stop_typing(true);
            }
            0x0d if self.page == Page::Tab(WIDGETS) => return self.find_city(),
            0x0d if self.page == Page::Tab(WEB) => return self.open_address(),
            0x0d if self.page == Page::Tab(CLIPS) => {
                let first = pages::shown(&self.clips.items, self.filter, &self.clip_query).first().map(|c| c.id);
                if let Some(id) = first {
                    self.act(Action::Clip(id));
                }
                return;
            }
            0x0d if !apps => return self.add_reminder(),
            0x0d => {
                if let Some(&i) = self.apps.shown.first() {
                    self.act(Action::App(i));
                }
                return;
            }
            0x1b if q.is_empty() => {
                self.stop_typing(true);
                return self.set_open(false);
            }
            0x1b => q.clear(),
            0x08 => _ = q.pop(),
            // Ctrl+V
            0x16 => {
                let room = max - q.chars().count().min(max);
                q.extend(clips::to_paste(self.input).chars().filter(|c| !c.is_control()).take(room));
            }
            _ => match char::from_u32(key) {
                Some(c) if !c.is_control() && q.chars().count() < max => q.push(c),
                _ => return,
            },
        }
        if apps {
            self.apps.filter();
        }
        if apps || self.page == Page::Tab(CLIPS) {
            self.scroll.snap(0.0);
        }
        self.wake();
    }

    fn listen(&mut self) {
        // Najprv ukončiť staré vlákno, inak by sa kopírovanie zaznamenalo dvakrát.
        self.clipboard = None;
        let dir = settings::dir().join("schranka");
        self.clipboard = Clipboard::start(dir, self.settings.clipboard, self.view, MSG_CLIPS);
    }

    fn find_lyrics(&mut self) {
        let Some(n) = self.now.as_ref().filter(|_| self.settings.lyrics) else {
            self.lyrics = None;
            return;
        };
        if self.lyrics.as_ref().is_none_or(|l| l.song.0 != n.title || l.song.1 != n.artist) {
            self.lyrics = Some(Lyrics::fetch(&n.title, &n.artist, self.view, MSG_LYRICS));
        }
        if let Some(l) = &mut self.lyrics {
            l.choose(n.len);
        }
    }

    // --- Windows okolo ---

    fn tray(&self, what: NOTIFY_ICON_MESSAGE) {
        let mut d = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.view,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: MSG_TRAY,
            hIcon: if what == NIM_ADD { app_icon(unsafe { GetSystemMetrics(SM_CXSMICON) }) } else { HICON::default() },
            ..Default::default()
        };
        for (d, s) in d.szTip.iter_mut().zip("Ostro".encode_utf16()) {
            *d = s;
        }
        unsafe {
            let _ = Shell_NotifyIconW(what, &d);
            if !d.hIcon.is_invalid() {
                let _ = DestroyIcon(d.hIcon);
            }
        }
    }

    fn appbar(&self) -> APPBARDATA {
        APPBARDATA {
            cbSize: size_of::<APPBARDATA>() as u32,
            hWnd: self.view,
            uCallbackMessage: MSG_BAR,
            ..Default::default()
        }
    }

    fn read_motion(&mut self) {
        self.still = !settings::animations();
    }

    fn clock_timer(&self) {
        let ms = 60_000 - unsafe { GetLocalTime() }.wSecond as u32 * 1000;
        unsafe { SetTimer(Some(self.view), T_CLOCK, ms + 50, None) };
    }

    fn timer(&self, id: usize, ms: u32) {
        unsafe { SetTimer(Some(self.view), id, ms, None) };
    }

    fn stop(&self, id: usize) {
        unsafe { _ = KillTimer(Some(self.view), id) };
    }

    // --- Rozmery ---

    fn rest_k(&self) -> f32 {
        self.dpi * self.settings.size
    }

    fn open_k(&self) -> f32 {
        self.dpi * self.settings.open_size
    }

    /// Medzera medzi okrajom obrazovky a plávajúcim ostrovom.
    fn gap(&self) -> f32 {
        if self.settings.notch { 0.0 } else { (FLOAT_GAP * self.rest_k()).round() }
    }

    fn on_side(&self) -> bool {
        self.settings.edge != Edge::Top
    }

    /// Ľavý horný roh tvaru `w`×`h` v okne na kreslenie.
    fn spot(&self, w: f32, h: f32) -> (f32, f32) {
        let (sw, sh) = (self.size.0 as f32, self.size.1 as f32);
        match self.settings.edge {
            Edge::Top => ((sw - w) / 2.0, self.gap()),
            Edge::Left => (self.gap(), (sh - h) / 2.0),
            Edge::Right => (sw - self.gap() - w, (sh - h) / 2.0),
        }
    }

    fn card_width(&self) -> f32 {
        match self.page {
            Page::Alert => self.agent_alert().map_or(day::ALERT, agents::alert_size).0,
            _ => card::W,
        }
    }

    /// Počet ikon pri hodinách, bez docku žiadna.
    fn services(&self) -> usize {
        self.bar.as_ref().map_or(0, |b| b.tray_count())
    }

    fn card_height(&self) -> f32 {
        match self.page {
            Page::Alert => return self.agent_alert().map_or(day::ALERT, agents::alert_size).1,
            Page::Tab(AGENTS) => return agents::height(self.agents.list.len()),
            Page::Tab(BELL) => return day::height(self.section, self.settings.notes.then_some(&self.inbox)),
            Page::Tab(SHELF) if !self.shelf.items.is_empty() => return pages::SHELF_H,
            Page::Tab(CLIPS) if !self.clips.items.is_empty() => return pages::CLIPS_H,
            Page::Tab(WIDGETS) => return widgets::PAGE_H,
            Page::Tab(CONTROLS) if let Some(s) = &self.sound => return s.height(),
            Page::Tab(CONTROLS) if let Some(q) = &self.quick => return q.height(self.services()),
            Page::Tab(CONTROLS) => return panels::CONTROL_H,
            Page::Tab(APPS) => return panels::APPS_H,
            Page::Tab(WEB) => return web::height(self.sites.len()),
            _ => {}
        }
        let lyrics = self.lyrics.as_ref().is_some_and(|l| !l.lines.is_empty());
        card::height(self.page, self.track.is_some(), lyrics)
    }

    fn goal(&self) -> (f32, f32, f32) {
        let round = self.settings.theme().round;
        if self.open {
            let k = self.open_k();
            (self.card_width() * k, self.card_height() * k, OPEN_RADIUS * k * round)
        } else {
            let k = self.rest_k();
            let (w, h, r) = if self.on_side() { card::REST_SIDE } else { card::REST };
            let w = if self.flash.is_some() && !self.on_side() { card::FLASH_W } else { w };
            (w * k, h * k, r * k * round)
        }
    }

    /// Po zmene monitora, mierky alebo nastavení: nová poloha okna aj plocha na kreslenie.
    fn layout(&mut self) {
        let before = self.mon.1;
        unsafe {
            let mon = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(mon, &mut mi);
            let (mut dx, mut dy) = (96, 96);
            let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            let mut mode = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
            let _ = EnumDisplaySettingsW(None, ENUM_CURRENT_SETTINGS, &mut mode);
            self.hz = mode.dmDisplayFrequency.max(30);
            self.mon = (mon, mi.rcMonitor);
            self.dpi = dx as f32 / 96.0;
        }
        let k = self.open_k().max(self.rest_k());
        let m = self.mon.1;
        let gap = self.gap();
        let (w, h) = if self.on_side() {
            ((card::W + SIDE) * k + gap, (MAX_H + 2.0 * SIDE) * k)
        } else {
            ((card::W + 2.0 * SIDE) * k, MAX_H * k + gap)
        };
        // Párne rozmery, aby stred ležal presne na pixeli.
        let w = (w as i32 & !1).min(m.right - m.left);
        let h = (h as i32 & !1).min(m.bottom - m.top);
        self.size = (w, h);
        // Pás sa o chvíľu vytvorí nanovo v správnej veľkosti.
        self.strip = None;
        self.origin = match self.settings.edge {
            Edge::Top => (m.left + (m.right - m.left - w) / 2, m.top),
            Edge::Left => (m.left, m.top + (m.bottom - m.top - h) / 2),
            Edge::Right => (m.right - w, m.top + (m.bottom - m.top - h) / 2),
        };
        self.place_bar();
        let (x, y) = self.origin;
        unsafe {
            let _ = SetWindowPos(self.view, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE);
        }
        let resized = self.surf.resize(w as u32, h as u32);
        self.check(resized);
        let (gw, gh, gr) = self.goal();
        self.w.snap(gw);
        self.h.snap(gh);
        self.r.snap(gr);
        self.o.snap(self.open as u8 as f32);
        self.place_input();
        self.start_glass();
        self.dirty = true;
        if before != self.mon.1 && before != RECT::default() {
            self.new_desktop();
        }
    }

    /// Iné rozlíšenie, reštart Prieskumníka alebo grafiky: okná na ploche treba vytvoriť nanovo.
    fn new_desktop(&mut self) {
        self.desk.clear();
        self.sync_desk();
        self.start_wallpaper();
    }

    fn start_glass(&mut self) {
        self.glass = None;
        let on = self.settings.theme().glass;
        unsafe {
            // Ostrov nesmie snímať sám seba, preto ho sklo skrýva aj pred screenshotmi.
            let hide = on && !glass_test();
            let _ = SetWindowDisplayAffinity(self.view, if hide { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE });
        }
        if on && !self.hidden {
            let (w, h) = self.size;
            let m = self.mon.1;
            let left = self.origin.0 - m.left;
            let top = self.origin.1 - m.top + if glass_test() { 420 } else { 0 };
            let area = RECT { left, top, right: left + w, bottom: top + h };
            self.glass = glass::Glass::new(&self.g, &self.surf.dc, self.mon.0, area, self.view, MSG_GLASS).ok();
        }
    }

    fn place_input(&mut self) {
        let (w, h, _) = self.goal();
        let (x, y) = self.spot(w, h);
        let mut r = RECT { left: x as i32, top: y as i32, right: x as i32 + w as i32, bottom: y as i32 + h as i32 };
        if let Some((x, y)) = self.ui.mouse.filter(|_| self.held && self.open) {
            r.left = r.left.min(x as i32);
            r.top = r.top.min(y as i32);
            r.right = r.right.max(x as i32 + 1);
            r.bottom = r.bottom.max(y as i32 + 1);
        }
        self.input_at = (r.left, r.top);
        let (x, y, w, h) = (self.origin.0 + r.left, self.origin.1 + r.top, r.right - r.left, r.bottom - r.top);
        unsafe {
            let _ = SetWindowPos(self.input, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE);
        }
    }

    fn retarget(&mut self) {
        let (w, h, r) = self.goal();
        let (response, damping) = if self.open { (0.38, 0.8) } else { (0.3, 1.0) };
        for (s, t) in [(&mut self.w, w), (&mut self.h, h), (&mut self.r, r)] {
            s.tune(response, damping);
            s.target = t;
        }
        self.o.target = self.open as u8 as f32;
        self.place_input();
        self.wake();
    }

    fn set_open(&mut self, open: bool) {
        if self.open == open || (!open && self.pinned) {
            return;
        }
        self.open = open;
        if open {
            self.stop(T_EQ);
        } else {
            self.ui.focus = None;
            self.timer(T_TRIM, 2000);
        }
        self.watch_fingers(open);
        self.page_shown();
        self.retarget();
    }

    /// Otvorená karta chce vedieť, kedy sa prsty položia na touchpad. Bez touchpadu nič nepríde.
    fn watch_fingers(&self, on: bool) {
        // Stránka 0x0D, použitie 5 je v norme HID presný touchpad.
        let (flags, target) = if on { (RIDEV_INPUTSINK, self.view) } else { (RIDEV_REMOVE, HWND::default()) };
        let pad = RAWINPUTDEVICE { usUsagePage: 0x0d, usUsage: 5, dwFlags: flags, hwndTarget: target };
        unsafe { _ = RegisterRawInputDevices(&[pad], size_of::<RAWINPUTDEVICE>() as u32) };
    }

    /// Hlasitosť môže zmeniť aj klávesnica, preto sa pri otvorenej karte občas prečíta.
    fn read_volume(&mut self) {
        self.volume_read = Instant::now();
        if self.demo || self.drag.is_some() {
            return;
        }
        self.level = volume::get().unwrap_or(self.level);
        if let Some(t) = &mut self.track {
            t.volume = self.level;
        }
    }

    fn set_page(&mut self, page: Page) {
        if self.page == page {
            return;
        }
        let old = self.page;
        // O koľko je doterajšia strana ešte mimo svojho miesta, nová na ňu nadviaže bez skoku.
        let off = self.leaving.map_or(0.0, |l| (1.0 - self.page_in.x) * l.dir);
        let scroll_max = self.scroll_max();
        self.page = page;
        if self.open && old != Page::Alert && page != Page::Alert {
            let dir = if page.order() > old.order() { 1.0 } else { -1.0 };
            self.leaving = Some(card::Leaving { page: old, scroll: self.scroll.x, scroll_max, dir });
            (self.page_in.x, self.page_in.target) = (-dir * off, 1.0);
        } else {
            self.fade_in();
        }
        self.scroll.snap(0.0);
        if let Page::Tab(i) = page {
            self.dot.target = card::tab_x(i);
        }
        self.page_shown();
        self.retarget();
    }

    /// Obsah sa iba rozsvieti na mieste.
    fn fade_in(&mut self) {
        self.leaving = None;
        self.page_in.snap(0.0);
        self.page_in.target = 1.0;
    }

    // --- Kreslenie ---

    fn springs(&mut self) -> [&mut Spring; 7] {
        [&mut self.w, &mut self.h, &mut self.r, &mut self.o, &mut self.dot, &mut self.page_in, &mut self.scroll]
    }

    fn playing(&self) -> bool {
        self.track.as_ref().is_some_and(|t| t.playing)
    }

    fn busy(&mut self) -> bool {
        let win = self.win.as_ref().is_some_and(|w| w.dirty) || self.desk.iter().any(|t| t.dirty);
        let win = win || self.bar.as_ref().is_some_and(|b| b.busy());
        win || (!self.asleep() && (self.dirty || self.springs().iter().any(|s| s.moving())))
    }

    fn wake(&mut self) {
        if !self.busy() {
            self.last = Instant::now();
        }
        self.dirty = true;
    }

    fn frame(&mut self) {
        let dt = self.last.elapsed().as_secs_f32().min(0.05);
        self.last = Instant::now();
        let still = self.still;
        let island = self.dirty || self.springs().iter().any(|s| s.moving());
        for s in self.springs() {
            if still { s.snap(s.target) } else { s.step(dt) }
        }
        self.dirty = false;
        if self.open && self.volume_read.elapsed().as_secs() >= 1 {
            self.read_volume();
        }
        if !self.open && !self.o.moving() {
            // Zavretý ostrov náhľady nepotrebuje, pri otvorení sa načítajú znova.
            self.thumbs.clear();
            self.scroll.snap(0.0);
            self.end_alert();
        }
        if island && !self.asleep() {
            let r = self.render();
            self.check(r);
        }
        let r = self.render_desk();
        self.check(r);
        if let Some(b) = &mut self.bar {
            b.step(dt, still);
        }
        let info = self.bar.as_ref().filter(|b| b.dirty).map(|_| self.bar_info());
        if let Some((b, info)) = self.bar.as_mut().zip(info) {
            let r = b.render(&self.g, &self.settings.theme_of(settings::DOCK), info);
            self.check(r);
        }
        let r = self.render_settings();
        self.check(r);
        // Vlna a ekvalizér sa hýbu pomaly, stačí im málo snímok a procesor medzi nimi spí.
        if self.playing() && !self.hidden && !self.busy() {
            let ms = match self.page {
                _ if !self.open => (!self.still && !self.special()).then_some(90),
                Page::Tab(0) if self.still => Some(1000),
                Page::Tab(0) => Some(if self.settings.motion == Motion::Saver { 66 } else { 33 }),
                _ => None,
            };
            if let Some(ms) = ms {
                self.timer(T_EQ, ms);
            }
        }
    }

    /// Ovládač grafiky sa môže reštartovať, vtedy treba všetko vytvoriť nanovo.
    fn check(&mut self, r: Result<()>) {
        if let Err(e) = r {
            // Vidno iba pri spustení s presmerovaným chybovým výstupom.
            eprintln!("kreslenie zlyhalo: {e:?}");
            self.hidden = true;
            self.timer(T_RECOVER, 700);
        }
    }

    fn recover(&mut self) -> Result<()> {
        self.glass = None;
        self.launcher = None;
        self.strip = None;
        self.track = None;
        self.thumbs.clear();
        self.desk.clear();
        self.g = Gfx::new(wants_gpu(&self.settings))?;
        self.surf.detach();
        self.surf = Surface::new(&self.g, self.view, 8, 8)?;
        if let Some(b) = &mut self.bar {
            b.new_graphics(&self.g)?;
        }
        self.refresh_bar();
        if let Some(w) = self.win.take() {
            unsafe { DestroyWindow(w.hwnd)? };
            self.open_settings()?;
            if let Some(new) = &mut self.win {
                (new.section, new.part, new.area) = (w.section, w.part, w.area);
            }
        }
        self.stop(T_RECOVER);
        // Pod appkou na celej obrazovke ostane skrytý.
        self.hidden = unsafe { !IsWindowVisible(self.view).as_bool() };
        self.load_track();
        self.layout();
        self.new_desktop();
        Ok(())
    }

    fn render(&mut self) -> Result<()> {
        let th = &self.settings.theme();
        let (rk, ok) = (self.rest_k(), self.open_k());
        let o = self.o.x.clamp(0.0, 1.0);
        let (w, h, r) = (self.w.x, self.h.x, self.r.x);
        let edge = self.settings.notch.then_some(self.settings.edge);
        let side = self.on_side();
        let (l, t) = self.spot(w, h);
        let shoulder = (9.0 * rk) * (1.0 - o) + (14.0 * ok) * o;
        let time = self.born.elapsed().as_secs_f32();
        let fresh = self.page_in.x;
        // Obal ako pozadie patrí iba k hudbe, pri prechode sa rozsvieti alebo zhasne.
        let music = |page| page == Page::Tab(0);
        let cover_in = match self.leaving {
            _ if music(self.page) => fresh.clamp(0.0, 1.0),
            Some(l) if music(l.page) => (1.0 - fresh).clamp(0.0, 1.0),
            _ => 0.0,
        };
        let (card_w, card_h) = (self.card_width(), self.card_height());
        let now = plan::now();
        let scroll_max = self.scroll_max();
        let recording = self.obs.seconds();
        let ask = self.agent_alert().and_then(|j| j.asks.first()).map_or(0, |a| a.id);
        if ask != self.shown.0 {
            self.shown = (ask, Instant::now());
        }
        let playing = self.playing();
        if let (Some(t), Some(n)) = (&mut self.track, &self.now) {
            t.pos = n.position();
        }

        let bounds = rect(l, t, w, h);
        let outline = shape(bounds, r, shoulder, edge);
        let geo = self.g.path(&outline, true)?;
        let (sx, sy) = if side { (0.0, shoulder) } else { (shoulder, 0.0) };
        let all = rect(l - sx, t - sy, w + 2.0 * sx, h + 2.0 * sy);
        let tray = self.bar.as_ref().map(|b| b.tray()).unwrap_or_default();
        let p = self.surf.begin(&self.g);
        let mut glass_ok = Ok(());
        p.clip(&geo, || {
            if let Some(gl) = &mut self.glass {
                glass_ok = gl.draw(&p, bounds, r.min(h / 2.0).min(w / 2.0), edge, rk);
                // Stmavenie drží biely text čitateľný aj na bielom pozadí.
                p.fill(all, 0.0, fade(th.bg, 0.66 * th.alpha));
            } else {
                p.fill(all, 0.0, fade(th.bg, th.alpha));
            }
            if th.cover
                && cover_in > 0.0
                && let Some((_, cover)) = self.track.as_ref().and_then(|t| t.art.as_ref())
            {
                p.backdrop(cover, all, smooth(0.3, 1.0, o) * cover_in * th.alpha);
            }

            p.wear(Some(th));
            let rest = 1.0 - smooth(0.0, 0.3, o);
            if rest > 0.0 {
                let call = self.call.is_some() || self.notice;
                let live = call.then(|| panels::live(Live { call: self.call.as_ref(), muted: self.muted }));
                let run = self.run.as_ref().filter(|_| recording.is_none());
                let live = live.or_else(|| self.agents.live(agents::State::Waits));
                let live = live.or_else(|| day::live(&self.reminders, run, now));
                let live = live.or_else(|| self.work.as_ref().map(manager::Doing::pill));
                let dot = recording.is_some() && live.is_some();
                let live = live.or_else(|| recording.map(panels::recording));
                // Prácu agenta hudba prekryje, čakanie na človeka nie.
                let live = live.or_else(|| self.agents.live(agents::State::Works).filter(|_| !playing));
                p.alpha.set(rest);
                let (rw, rh, _) = if side { card::REST_SIDE } else { card::REST };
                let rw = if self.flash.is_some() && !side { card::FLASH_W } else { rw };
                let y = if side { t + (h - rh * rk) / 2.0 } else { t };
                p.place(l + (w - rw * rk) / 2.0, y, rk);
                match self.flash {
                    Some(f) => card::flash(&p, side, f, self.track.as_ref(), self.device.as_ref(), th, time),
                    None => card::rest(&p, side, self.track.as_ref(), live, dot, self.sys.battery, th, time),
                }
            }
            self.ui.hits.clear();
            let full = smooth(0.45, 0.95, o);
            if full > 0.0 {
                p.alpha.set(full);
                // Obsah pri otváraní mierne dorastie spolu s kartou.
                let k = ok * (0.94 + 0.06 * full);
                let (cw, ch) = (card_w * k, card_h * k);
                let (x, y) = match self.settings.edge {
                    Edge::Top => (l + (w - cw) / 2.0, t),
                    Edge::Left => (l, t + (h - ch) / 2.0),
                    Edge::Right => (l + w - cw, t + (h - ch) / 2.0),
                };
                self.ui.at = (x, y, k);
                p.place(x, y, k);
                let lyric =
                    self.lyrics.as_ref().filter(|l| !l.lines.is_empty()).zip(self.track.as_ref()).map(|(l, t)| {
                        let line = |i: Option<usize>| i.and_then(|i| l.lines.get(i)).map_or("", |l| l.1.as_str());
                        let at = l.at(t.pos);
                        let lines =
                            [line(at.and_then(|i| i.checked_sub(1))), line(at), line(Some(at.map_or(0, |i| i + 1)))];
                        Lyric { lines, t: t.pos - at.map_or(0.0, |i| l.lines[i].0) }
                    });
                let mut v = View {
                    page: self.page,
                    theme: th,
                    track: self.track.as_ref(),
                    dot: self.dot.x,
                    phase: if self.still { 0.0 } else { time * 2.2 },
                    lyric,
                    scrub: self.drag.filter(|d| d.0 == Action::Seek).map(|d| d.1),
                    height: card_h,
                    leaving: self.leaving,
                    desk: Some(pages::Desk {
                        accent: th.accent,
                        clips: &self.clips.items,
                        filter: self.filter,
                        query: &self.clip_query,
                        shelf: &self.shelf.items,
                        thumbs: &self.thumbs,
                        scroll: self.scroll.x,
                        scroll_max,
                        copied: self.copied,
                        dropping: self.dropping,
                        panel: panels::Panel {
                            level: self.level,
                            sound: self.sound.as_ref(),
                            quick: self.quick.as_ref(),
                            state: &self.state,
                            mic: self.mic.as_ref().is_some_and(|m| m.available()),
                            muted: self.muted,
                            hotkey: keys::label(self.settings.keys[keys::MIC]),
                            taken: self.taken[keys::MIC],
                            call: self.call.as_ref(),
                            apps: &self.apps,
                            typing: self.typing.is_some(),
                            tray: &tray,
                        },
                        day: Day {
                            section: self.section,
                            now,
                            inbox: self.settings.notes.then_some(&self.inbox),
                            reminders: &self.reminders,
                            draft: &self.draft,
                            month: self.month,
                            picked: self.picked,
                            run: self.run.as_ref(),
                            len: self.focus,
                            stats: &self.stats,
                            alert: self.alert.as_ref(),
                        },
                        widgets: widgets::Page {
                            data: widgets::Data {
                                now,
                                sys: &self.sys,
                                place: self.settings.place.as_ref(),
                                weather: &self.weather,
                                track: self.track.as_ref(),
                                reminders: &self.reminders,
                                theme: th,
                            },
                            pins: &self.settings.widgets,
                            city: self.city.as_deref(),
                        },
                        web: web::Page {
                            sites: &self.sites,
                            address: &self.address,
                            open: self.web.is_some(),
                            hotkey: Some(keys::label(self.settings.keys[keys::WEB]))
                                .filter(|k| !k.is_empty() && !self.taken[keys::WEB]),
                        },
                        agents: agents::Page {
                            jobs: &self.agents,
                            linked: self.links.iter().any(|l| matches!(l, links::Status::On | links::Status::Old)),
                            // `self.surf` je práve požičaný na kreslenie, preto nie cez `agent_alert`.
                            alert: match self.alert {
                                Some(Alert::Agent(id)) if self.page == Page::Alert => self.agents.get(id),
                                _ => None,
                            },
                        },
                        recording,
                    }),
                };
                card::draw(&p, &mut self.ui, &mut v, fresh);
            }
            p.alpha.set(1.0);
        });
        p.place(0.0, 0.0, 1.0);
        if let Some((c, width)) = th.edge {
            // Notch pri okraji obrazovky čiaru nemá, vychádza z neho.
            let line = if edge.is_some() { &outline[..outline.len() - 1] } else { &outline[..] };
            let line = self.g.path(line, false)?;
            if width > 0.0 {
                unsafe { p.dc.DrawGeometry(&line, p.ink(c), width * self.dpi, None) };
            }
        } else if self.glass.is_some() {
            glass_ok = glass_ok.and(p.rim(&geo, bounds, 1.5 * self.dpi));
        } else {
            unsafe { p.dc.DrawGeometry(&geo, p.ink(fade(WHITE, 0.1)), self.dpi.max(1.0), None) };
        }

        let sync = match self.settings.motion {
            Motion::Fluid => 1,
            Motion::Balanced => (self.hz as f32 / 60.0).round() as u32,
            Motion::Saver => (self.hz as f32 / 30.0).round() as u32,
        };
        self.surf.end(sync.clamp(1, 4)).and(glass_ok)
    }

    fn render_settings(&mut self) -> Result<()> {
        let Some(win) = &mut self.win else { return Ok(()) };
        if !win.dirty {
            return Ok(());
        }
        win.dirty = false;
        let p = win.surf.begin(&self.g);
        let st = settings_ui::State {
            settings: &self.settings,
            section: win.section,
            part: win.part,
            area: win.area,
            autostart: settings::autostart(),
            takes: [takeover::Take::Folders, takeover::Take::WinE].map(takeover::on),
            sample: win.sample.as_ref(),
            previews: &win.previews,
            k: win.k,
            links: &self.links,
            taken: self.taken,
            catch: win.catch,
        };
        settings_ui::draw(&p, &mut win.ui, &st);
        win.surf.end(1)
    }

    // --- Vstup ---

    fn act(&mut self, a: Action) {
        let old = self.settings.clone();
        let area = self.win.as_ref().map_or(0, |w| w.area);
        match a {
            Action::Quick => taskbar::press(&[VK_LWIN, VK_A]),
            Action::Calendar => taskbar::press(taskbar::calendar_keys(taskbar::windows_build())),
            Action::Tray(i) => {
                if let Some(b) = &self.bar {
                    b.tray_click(i, &[WM_LBUTTONDOWN, WM_LBUTTONUP, NIN_SELECT]);
                }
            }
            Action::Sound => {
                if self.sound.is_some() {
                    self.close_sound();
                } else {
                    self.sound = Some(sound::Sound::read());
                    self.timer(T_SOUND, 1000);
                }
                self.scroll.snap(0.0);
                self.fade_in();
                self.retarget();
                self.wake();
            }
            Action::Page(kind) => {
                self.stop_typing(true);
                self.quick = match self.quick.take() {
                    Some(_) => None,
                    None => Some(quick::Quick::start(kind, self.view, MSG_QUICK)),
                };
                self.scroll.snap(0.0);
                self.fade_in();
                self.retarget();
            }
            Action::Item(_) | Action::ItemNo(_) | Action::ItemForget(_) => {
                let Some(q) = &mut self.quick else { return };
                let write = match a {
                    Action::Item(i) => q.press(i) || q.password().is_some(),
                    Action::ItemNo(i) => {
                        q.no(i);
                        false
                    }
                    Action::ItemForget(i) => {
                        q.forget(i);
                        false
                    }
                    _ => false,
                };
                if write { self.start_typing() } else { self.stop_typing(true) }
                self.wake();
            }
            Action::Output(i) | Action::Input(i) => {
                if let Some(s) = &self.sound {
                    s.select(matches!(a, Action::Input(_)), i);
                    self.read_sound();
                    self.wake();
                }
            }
            Action::AppMute(i) => {
                if let Some(s) = &mut self.sound {
                    s.mute_app(i);
                    self.wake();
                }
            }
            Action::Tab(BELL) => self.show_day(self.section),
            Action::Tab(i) => self.set_page(Page::Tab(i)),
            Action::OpenSettings => {
                let r = self.open_settings();
                self.check(r);
            }
            Action::Section(i) => {
                if i == settings_ui::AGENTS_AT {
                    self.read_links();
                }
                if let Some(w) = &mut self.win {
                    w.section = i;
                }
            }
            Action::Manager => {
                if let Err(e) = manager::open("") {
                    eprintln!("správca súborov: {e}");
                }
            }
            Action::Tasks => {
                let heavy = match &self.alert {
                    Some(Alert::Heavy(h)) if self.page == Page::Alert => Some(h.cpu.is_none()),
                    _ => None,
                };
                tasks_ui::open(heavy == Some(true));
                if heavy.is_some() {
                    self.set_open(false);
                }
            }
            Action::Strain => {
                self.settings.strain = !self.settings.strain;
                self.strain = Default::default();
            }
            Action::SetTheme(area, i) => {
                let s = self.settings.skin_mut(area);
                s.theme = i;
                s.looks.iter_mut().for_each(|l| l.on = false);
            }
            Action::Light(area, on) => self.settings.set_light(area, on),
            Action::LightAll(on) => (0..settings::AREAS.len()).for_each(|a| self.settings.set_light(a, on)),
            Action::Follow(area) => self.settings.skins[area - 1].0 = false,
            Action::LookArea(area) => {
                if let Some(w) = &mut self.win {
                    (w.area, w.section) = (area, settings_ui::COLORS_AT);
                }
            }
            Action::Language(i) => {
                self.settings.language = i;
                lang::set(i);
                if let Some(w) = &self.win {
                    let _ =
                        unsafe { SetWindowTextW(w.hwnd, &windows::core::HSTRING::from(tr("Ostro – nastavenia"))) };
                }
            }
            Action::Look => {
                let on = !self.settings.custom(area);
                let s = self.settings.skin_mut(area);
                if *s.look() == settings::Skin::default().looks[usize::from(s.light)] {
                    *s.look_mut() = Look::of(&s.base());
                }
                s.look_mut().on = on;
            }
            Action::LookReset => {
                let s = self.settings.skin_mut(area);
                *s.look_mut() = Look { on: true, ..Look::of(&s.base()) };
            }
            Action::LookCover => {
                let l = self.settings.skin_mut(area).look_mut();
                l.cover = !l.cover;
            }
            Action::LookProgress(i) => self.settings.skin_mut(area).look_mut().progress = i,
            Action::LookPart(i) => {
                if let Some(w) = &mut self.win {
                    w.part = i;
                }
            }
            Action::LookTone(_) | Action::LookEdge | Action::LookRound | Action::LookAlpha => {}
            Action::Shape(notch) => self.settings.notch = notch,
            Action::Motion(m) => self.settings.motion = [Motion::Fluid, Motion::Balanced, Motion::Saver][m as usize],
            Action::Autostart => settings::set_autostart(!settings::autostart()),
            Action::Take(t) => takeover::set(t, !takeover::on(t)),
            Action::PickFiles => {
                self.settings.pick = !self.settings.pick;
                self.sync_pick();
            }
            Action::FileProgress => {
                self.settings.progress = !self.settings.progress;
                self.file_work(None);
            }
            Action::Levels => {
                self.settings.levels = !self.settings.levels;
                self.watch_levels();
            }
            Action::Bluetooth => {
                self.settings.bluetooth = !self.settings.bluetooth;
                self.watch_bluetooth();
            }
            Action::Banners => {
                let on = !(self.settings.banners && self.settings.notes);
                self.settings.banners = on;
                // Bez nich by notifikácie nemal kto ukázať.
                if on && !self.settings.notes {
                    self.settings.notes = true;
                    self.watch_notes();
                }
                self.sync_banners();
            }
            // Farbu zmení uloženie.
            Action::Accent => self.settings.accent = !self.settings.accent,
            Action::Edge(e) => self.settings.edge = e,
            Action::Lyrics => {
                self.settings.lyrics = !self.settings.lyrics;
                self.find_lyrics();
            }
            Action::Toggle => self.command(Cmd::Toggle),
            Action::Next => self.command(Cmd::Next),
            Action::Prev => self.command(Cmd::Prev),
            Action::KeepClips => {
                self.settings.clipboard = !self.settings.clipboard;
                self.listen();
                if !self.settings.clipboard {
                    self.clips.clear();
                }
                self.retarget();
            }
            Action::Filter(i) => {
                self.filter = i;
                self.scroll.snap(0.0);
                self.wake();
            }
            Action::Clip(id) => {
                if let (Some(b), Some(c)) = (&self.clipboard, self.clips.items.iter().find(|c| c.id == id)) {
                    b.copy(&c.data);
                    self.copied = Some(id);
                    self.timer(T_COPIED, 1200);
                    self.wake();
                }
            }
            Action::ClipPin(id) => {
                let r = self.clips.toggle_pin(id);
                self.stored(r);
            }
            Action::ClipRemove(id) => {
                self.clips.remove(id);
                self.stored(Ok(()));
            }
            Action::ClipsClear => {
                self.clips.clear();
                self.stored(Ok(()));
            }
            Action::ShelfRemove(i) => {
                let r = self.shelf.remove(i);
                self.stored(r);
            }
            Action::ShelfClear => {
                let r = self.shelf.clear();
                self.stored(r);
            }
            Action::Scroll(right) => {
                let step = match self.page {
                    Page::Tab(APPS | WEB) => panels::APPS_STEP,
                    page => pages::page_step(page == Page::Tab(SHELF)),
                };
                self.scroll_by(if right { step } else { -step });
            }
            Action::Control(c) => {
                if let Some(t) = &self.controls {
                    t.send(c);
                    self.state.expect(c);
                    self.wake();
                }
            }
            Action::Mic => self.toggle_mic(),
            Action::Search | Action::ClipSearch | Action::Address | Action::Password => self.start_typing(),
            Action::App(i) => {
                if let Some(a) = self.apps.all.get(i) {
                    apps::launch(a.path.clone());
                    // Klávesnicu si vezme spustená appka.
                    self.stop_typing(false);
                    self.set_open(false);
                }
            }
            Action::AppPin(i) => {
                let r = self.apps.toggle_pin(i);
                self.pins_changed(r);
            }
            Action::Day(i) => self.show_day(i),
            Action::Notes => {
                self.settings.notes = !self.settings.notes;
                self.watch_notes();
                self.stored(Ok(()));
            }
            Action::NotesPrivacy => {
                // Po návrate z nastavení sa zapínajú znova, preto sa tu vypnú.
                self.settings.notes = false;
                self.watch_notes();
                apps::launch("ms-settings:privacy-notifications".into());
                self.retarget();
            }
            Action::NotesClear => self.note_command(notes::Cmd::Clear),
            Action::NoteRemove(id) => self.note_command(notes::Cmd::Remove(id)),
            Action::Note(id) => {
                if let Some(n) = self.inbox.list.iter().find(|n| n.id == id) {
                    apps::launch(n.path.clone());
                    self.set_open(false);
                }
            }
            Action::Draft => self.start_typing(),
            Action::Chip(i) => {
                let d = plan::read(&self.draft, plan::now());
                // Nový čas nahradí starý, opakovanie sa iba pridá.
                let old = if i < 4 { d.text.as_str() } else { self.draft.trim() };
                self.draft = format!("{old} {}", tr(day::CHIPS[i])).trim_start().into();
                self.start_typing();
            }
            Action::RemindAdd => self.add_reminder(),
            Action::RemindDone(id) => {
                let r = self.reminders.done(id, plan::now());
                self.answered(r);
            }
            Action::RemindSnooze(id) => {
                let r = self.reminders.snooze(id, plan::now());
                self.answered(r);
            }
            Action::RemindRemove(id) => {
                let r = self.reminders.remove(id);
                self.stored(r);
            }
            Action::Month(next) => {
                let (y, m) = self.month;
                self.month = match (m, next) {
                    (12, true) => (y + 1, 1),
                    (1, false) => (y - 1, 12),
                    _ => (y, if next { m + 1 } else { m - 1 }),
                };
                self.wake();
            }
            Action::Pick(day) => {
                self.picked = day;
                self.wake();
            }
            Action::PickAdd => {
                let (y, m, d) = plan::date(self.picked);
                self.show_day(day::REMIND);
                self.draft = format!("{d}.{m}.{y} ");
                self.start_typing();
            }
            Action::FocusLen(n) => {
                self.focus = n;
                self.wake();
            }
            Action::FocusStart(n) => self.start_focus(n, false),
            Action::FocusRest => self.start_focus(day::BREAK, true),
            Action::FocusPause => {
                if let Some(r) = &mut self.run {
                    r.toggle();
                    if r.paused() {
                        self.stop(T_FOCUS)
                    } else {
                        self.timer(T_FOCUS, 1000)
                    }
                    self.wake();
                }
            }
            Action::FocusStop => {
                self.end_focus();
                self.wake();
            }
            Action::Pin(kind) => {
                self.toggle_pin(kind);
                self.wake();
            }
            Action::City => {
                self.weather.note = "";
                self.city.get_or_insert_default();
                self.start_typing();
            }
            Action::CityFind => self.find_city(),
            Action::CityOff | Action::CityClose => {
                if a == Action::CityOff {
                    self.settings.place = None;
                    self.weather = Weather::default();
                }
                self.city = None;
                self.stop_typing(true);
                self.wake();
            }
            Action::Wallpaper(wallpaper::VIDEO) if self.settings.video.is_empty() => self.act(Action::PickVideo),
            Action::Wallpaper(i) => {
                self.settings.wallpaper = i;
                self.start_wallpaper();
            }
            Action::PickVideo => {
                let owner = self.win.as_ref().map_or(HWND::default(), |w| w.hwnd);
                wallpaper::ask("--video", owner, self.video.clone(), self.view, MSG_VIDEO);
            }
            Action::Shot(_) => {}
            Action::ShotDir => {
                let owner = self.win.as_ref().map_or(HWND::default(), |w| w.hwnd);
                wallpaper::ask("--priecinok", owner, self.folder.clone(), self.view, MSG_FOLDER);
            }
            Action::ShotJpg(on) => self.settings.shot.jpg = on,
            Action::ShotCopy(on) => self.settings.shot.copy = on,
            Action::ShotCursor => self.settings.shot.cursor = !self.settings.shot.cursor,
            Action::KeyCatch(i) => {
                // Zabratú skratku by Windows do okna neposlal, preto sa na chvíľu pustia všetky.
                keys::release(self.view);
                if let Some(w) = &mut self.win {
                    w.catch = Some((i, false));
                }
            }
            Action::KeyOff(i) | Action::KeyReset(i) => {
                self.settings.keys[i] = if matches!(a, Action::KeyOff(_)) { (0, 0) } else { keys::KEYS[i].1 };
                self.hold_keys();
            }
            Action::OnBattery => {
                self.settings.on_battery = !self.settings.on_battery;
                self.start_wallpaper();
            }
            Action::Size | Action::OpenSize | Action::Seek | Action::Volume | Action::Bright => {}
            Action::MicLevel | Action::AppLevel(_) | Action::Warm => {}
            Action::ShelfItem(_) | Action::ShelfAll => {}
            Action::Site(i) => {
                if let Some(s) = self.sites.get(i) {
                    self.open_page(&s.url.clone());
                }
            }
            Action::SiteRemove(i) => {
                if let Some(s) = self.sites.get(i) {
                    let r = web::toggle(&s.url, &s.name);
                    self.sites = web::load();
                    self.stored(r);
                }
            }
            Action::WebClose => {
                self.web = None;
                self.wake();
            }
            Action::AgentAnswer(ask, answer) => {
                if self.shown.0 == ask && self.shown.1.elapsed() >= THINK {
                    if answer == hook::Answer::Later && self.agents.in_claude(ask) {
                        agents::open_claude();
                    }
                    self.agents.answer(ask, answer, Instant::now());
                    self.next_ask();
                }
            }
            Action::AgentOpen => agents::open_claude(),
            Action::AgentShow(id) => {
                self.back = self.page;
                (self.page, self.alert) = (Page::Alert, Some(Alert::Agent(id)));
                self.retarget();
            }
            Action::AgentRemove(id) => {
                self.agents.remove(id);
                self.watch_agents();
            }
            Action::AgentSetup => {
                self.act(Action::OpenSettings);
                self.act(Action::Section(settings_ui::AGENTS_AT));
                self.set_open(false);
            }
            Action::AgentLink(i) => {
                let on = self.links.get(i) != Some(&links::Status::On);
                if let Some(l) = self.links.get_mut(i) {
                    *l = links::set(i, on);
                }
            }
            Action::AgentApprove => {
                self.settings.approve = !self.settings.approve;
                if !self.settings.approve {
                    self.agents.release();
                    self.watch_agents();
                }
            }
            Action::AgentCopy => {
                if let Some(b) = &self.clipboard {
                    b.copy(&clips::Data::Text(links::example().into()));
                }
            }
            Action::Game(i) => {
                self.settings.game = game::SHOW[i as usize].0;
                self.watch_game();
            }
            Action::Taskbar => {
                self.settings.taskbar = !self.settings.taskbar;
                self.sync_bar();
            }
            Action::DockHide => {
                self.settings.dock.hide = !self.settings.dock.hide;
                self.place_bar();
            }
            Action::DockDots => {
                self.settings.dock.dots = !self.settings.dock.dots;
                self.place_bar();
            }
            Action::DockStyle(i) => {
                self.settings.dock.style = settings::STYLES[i as usize].0;
                self.place_bar();
                self.watch_stats();
                self.refresh_weather();
                self.refresh_bar();
            }
            Action::DockSide(i) => {
                self.settings.dock.side = settings::SIDES[i as usize].0;
                self.place_bar();
            }
            Action::DockJoin => {
                self.settings.dock.join = !self.settings.dock.join;
                self.place_bar();
            }
            Action::DockSize | Action::DockZoom | Action::Bar(_) | Action::Files(_) | Action::Task(_) => {}
            Action::WebBack | Action::WebReload | Action::WebPin | Action::WebBrowser => {}
        }
        if self.settings.dock_look().light != old.dock_look().light {
            self.place_bar();
        }
        if self.settings != old {
            self.changed(self.settings.notch == old.notch && self.settings.edge == old.edge);
            self.save();
        }
        self.redraw_desk();
        self.redraw_bar();
        if let Some(w) = &mut self.win {
            w.dirty = true;
        }
    }

    fn note_command(&self, c: notes::Cmd) {
        if let Some(n) = &self.notes {
            n.send(c);
        }
    }

    /// Po zmene schránky alebo police: chyba zápisu, posun na platné miesto a nová výška.
    fn stored(&mut self, r: std::io::Result<()>) {
        if let Err(e) = r {
            eprintln!("zápis: {e}");
        }
        self.scroll_by(0.0);
        self.retarget();
    }

    fn scroll_max(&self) -> f32 {
        match self.page {
            Page::Tab(CONTROLS) if let Some(q) = &self.quick => q.scroll_max(self.services()),
            Page::Tab(CONTROLS) => self.sound.as_ref().map_or(0.0, |s| s.scroll_max()),
            Page::Tab(SHELF) => pages::shelf_scroll(self.shelf.items.len()),
            Page::Tab(CLIPS) => pages::clips_scroll(&self.clips.items, self.filter, &self.clip_query),
            Page::Tab(BELL) => day::scroll_max(self.section, &self.inbox, &self.reminders),
            Page::Tab(APPS) => panels::apps_scroll(self.apps.shown.len()),
            Page::Tab(WEB) => panels::apps_scroll(self.sites.len()),
            Page::Tab(AGENTS) => agents::scroll_max(self.agents.list.len()),
            _ => 0.0,
        }
    }

    fn scroll_by(&mut self, d: f32) {
        self.scroll.target = (self.scroll.target + d).clamp(0.0, self.scroll_max());
        self.wake();
    }

    // --- Ťahanie súborov ---

    /// Vráti, či sa dajú súbory pustiť. Vlastné súbory z police sa späť neprijímajú.
    pub fn drag_enter(&mut self) -> bool {
        if !self.drag_out.is_empty() {
            return false;
        }
        self.dropping = true;
        self.stop(T_CLOSE);
        self.set_page(Page::Tab(SHELF));
        self.set_open(true);
        self.wake();
        true
    }

    pub fn drag_leave(&mut self) {
        self.dropping = false;
        self.timer(T_CLOSE, 260);
        self.wake();
    }

    pub fn dropped(&mut self, files: Vec<PathBuf>) {
        self.dropping = false;
        if !files.is_empty() {
            let r = self.shelf.add(files);
            self.scroll.target = 0.0;
            self.stored(r);
        }
        // Chvíľu ostane otvorený, aby bolo vidno, čo pribudlo.
        self.timer(T_CLOSE, 1500);
    }

    fn drag_files(&mut self) -> Vec<PathBuf> {
        self.drag_out = match self.press.take() {
            Some((Action::ShelfItem(i), _)) => self.shelf.items.get(i).cloned().into_iter().collect(),
            Some((Action::ShelfAll, _)) => self.shelf.items.clone(),
            _ => Vec::new(),
        };
        // Hlavná slučka teraz stojí, snímky animácií poháňa časovač.
        self.timer(T_DRAG, 16);
        self.drag_out.clone()
    }

    fn drag_done(&mut self) {
        self.stop(T_DRAG);
        self.drag_out.clear();
        // Cieľ mohol súbory presunúť, náhľady to zistia nanovo.
        self.thumbs.clear();
        self.track_leave();
        self.wake();
    }

    fn command(&self, c: Cmd) {
        if let Some(m) = &self.media {
            m.send(c);
        }
    }

    /// Posuvník na karte podľa polohy myši.
    fn drag_to(&mut self, a: Action, x: f32) {
        let Some(hit) = self.ui.hits.iter().find(|h| h.a == a) else { return };
        let v = ((x - hit.r.left) / (hit.r.right - hit.r.left)).clamp(0.0, 1.0);
        self.drag = Some((a, v));
        if a == Action::Volume {
            if !self.demo {
                volume::set(v);
            }
            self.level = v;
            if let Some(t) = &mut self.track {
                t.volume = v;
            }
        }
        if let Some(s) = &mut self.sound {
            match a {
                Action::MicLevel => s.set_mic(v),
                Action::AppLevel(i) => s.set_app(i, v),
                _ => {}
            }
        }
        if a == Action::Bright
            && let Some(t) = &self.controls
        {
            t.send(controls::Cmd::Bright(v));
            self.state.bright = Some(v);
        }
        if a == Action::Warm
            && let Some(t) = &self.controls
        {
            t.send(controls::Cmd::Warm(v));
            self.state.warm = Some(v);
        }
        self.wake();
    }

    fn drop_drag(&mut self) {
        let Some((a, v)) = self.drag.take() else { return };
        if a == Action::Seek
            && let Some(n) = &mut self.now
        {
            // Nová poloha sa ukáže hneď, appka ju potvrdí až o chvíľu.
            (n.pos, n.at) = (v * n.len, Instant::now());
            let to = n.pos;
            self.command(Cmd::Seek(to));
        }
        self.wake();
    }

    fn changed(&mut self, only_theme: bool) {
        if only_theme {
            self.start_glass();
            // Vzhľad mení aj zaoblenie.
            self.retarget()
        } else {
            self.layout()
        }
        self.wake();
        if let Some(w) = &mut self.win {
            w.dirty = true;
        }
        // Sklo a ostatné témy kreslí iné zariadenie. Až z časovača, okno nastavení práve spracúva klik.
        if wants_gpu(&self.settings) != self.g.glass {
            self.timer(T_RECOVER, 1);
        }
    }

    fn save(&self) {
        manager::dress(&self.settings);
        self.sync_accent();
        if let Err(e) = self.settings.save() {
            let text = windows::core::HSTRING::from(lang::tf("Nastavenia sa nepodarilo uložiť: {}", &[&e]));
            unsafe { MessageBoxW(None, &text, w!("Ostro"), MB_ICONWARNING) };
        }
    }

    fn open_settings(&mut self) -> Result<()> {
        unsafe {
            if let Some(w) = &self.win {
                let _ = ShowWindow(w.hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(w.hwnd);
                return Ok(());
            }
            let style = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
            // Na nízkej obrazovke s veľkou mierkou sa okno zmenší, aby sa celé zmestilo.
            let screen = (self.mon.1.bottom - self.mon.1.top) as f32;
            let k = self.dpi.min((screen - 110.0) / settings_ui::H);
            let (cw, ch) = ((settings_ui::W * k) as i32, (settings_ui::H * k) as i32);
            let mut r = RECT { right: cw, bottom: ch, ..Default::default() };
            AdjustWindowRectExForDpi(&mut r, style, false, WS_EX_NOREDIRECTIONBITMAP, (k * 96.0) as u32)?;
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            let m = self.mon.1;
            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP,
                w!("OstroSettings"),
                &windows::core::HSTRING::from(tr("Ostro – nastavenia")),
                style,
                (m.left + m.right - w) / 2,
                (m.top + m.bottom - h) / 2,
                w,
                h,
                None,
                None,
                Some(GetModuleHandleW(None)?.into()),
                None,
            )?;
            let (dark, bar) = (BOOL(1), COLORREF(0x0c0b0b));
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, (&raw const dark).cast(), 4);
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, (&raw const bar).cast(), 4);
            let surf = Surface::new(&self.g, hwnd, cw as u32, ch as u32)?;
            let sample = card::sample(&surf.painter(&self.g)).ok();
            let previews = previews(&surf.painter(&self.g)).unwrap_or_default();
            self.win = Some(SettingsWindow {
                hwnd,
                surf,
                ui: Ui::default(),
                sample,
                previews,
                section: 1,
                part: 0,
                area: 0,
                k,
                drag: None,
                catch: None,
                dirty: true,
            });
            let r = self.render_settings();
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            r
        }
    }

    fn message(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<isize> {
        if self.win.as_ref().is_some_and(|w| w.hwnd == hwnd) {
            return self.settings_message(msg, wp, lp);
        }
        if hwnd == self.input {
            return self.input_message(msg, wp, lp);
        }
        if self.strip.as_ref().is_some_and(|s| s.owns(hwnd)) {
            return None;
        }
        if let Some(i) = self.desk.iter().position(|t| t.hwnd == hwnd) {
            return self.desk_message(i, msg, wp, lp);
        }
        if self.launcher.as_ref().is_some_and(|l| l.owns(hwnd)) {
            return self.launcher_message(msg, wp, lp);
        }
        if self.bar.as_ref().is_some_and(|b| b.owns(hwnd)) {
            return self.bar_message(hwnd, msg, lp);
        }
        if msg == self.shell_hook {
            if self.bar.as_mut().is_some_and(|b| b.shell(wp.0 as u32, lp.0)) {
                // Zmien býva naraz viac.
                self.timer(T_PANEL, 60);
            }
            return Some(0);
        }
        if msg == self.taskbar_created {
            self.tray(NIM_ADD);
            if let Some(b) = &mut self.bar {
                b.explorer_restarted();
            }
            // Prieskumník sa reštartoval a s ním zaniklo aj okno tapety.
            self.start_wallpaper();
            return Some(0);
        }
        match msg {
            WM_INPUT => {
                self.swipe.touch(unsafe { GetMessageTime() } as u32);
                // Správu musí upratať Windows.
                return None;
            }
            MSG_TRAY if lp.0 as u32 & 0xffff == WM_LBUTTONUP => self.act(Action::OpenSettings),
            MSG_SETTINGS => self.act(Action::OpenSettings),
            // Pýta si to inštalátor, než vymení súbor.
            WM_CLOSE => unsafe { PostQuitMessage(0) },
            MSG_BAR if wp.0 as u32 == ABN_FULLSCREENAPP => self.set_hidden(lp.0 != 0),
            MSG_GLASS => {
                if let Some(g) = &self.glass {
                    g.seen();
                    self.wake();
                }
            }
            MSG_MEDIA => self.media_changed(),
            MSG_LYRICS => {
                self.find_lyrics();
                self.retarget();
            }
            MSG_CLIPS => {
                for c in self.clipboard.as_ref().map(|b| b.take()).unwrap_or_default() {
                    self.clips.add(c);
                }
                self.redraw_bar();
                if self.open {
                    self.stored(Ok(()));
                }
            }
            MSG_THUMBS => {
                self.thumbs.collect(&self.surf.painter(&self.g));
                self.wake();
            }
            MSG_QUICK => {
                if let Some(q) = &mut self.quick {
                    q.collect();
                    self.scroll_by(0.0);
                    self.retarget();
                }
            }
            MSG_CONTROLS => {
                if let Some(s) = self.controls.as_ref().and_then(|c| c.take()) {
                    let (bright, warm) = (self.state.bright, self.state.warm);
                    self.state = s;
                    if self.drag.is_some() {
                        (self.state.bright, self.state.warm) = (bright, warm);
                    }
                    self.wake();
                }
            }
            MSG_MIC => {
                self.redraw_bar();
                if let Some(m) = &mut self.mic {
                    if wp.0 == 1 {
                        m.refresh()
                    } else {
                        m.changed()
                    }
                    self.muted = m.muted();
                    self.wake();
                }
            }
            MSG_LEVEL => {
                if wp.0 == 1 {
                    if let Some(l) = &mut self.levels {
                        l.follow();
                    }
                } else {
                    self.read_volume();
                    self.show_flash(Flash::Volume(self.level));
                }
            }
            MSG_BLUETOOTH => {
                if let Some(d) = self.bluetooth.as_ref().and_then(|b| b.take()) {
                    self.device = Some(d);
                    self.show_flash(Flash::Device);
                }
            }
            MSG_CALL => {
                self.call = self.call_line.lock().unwrap().clone();
                if self.call.is_some() {
                    self.timer(T_CALL, 1000)
                } else {
                    self.stop(T_CALL)
                }
                self.wake();
            }
            MSG_APPS => {
                self.apps.collect();
                self.refresh_bar();
                if let Some(l) = &mut self.launcher {
                    l.refresh(&self.apps.all);
                }
                self.draw_launcher();
                self.stored(Ok(()));
            }
            MSG_MENU => self.toggle_launcher(true),
            MSG_ICONS => {
                if let Some(l) = &mut self.launcher {
                    l.collect(&self.g);
                }
                self.draw_launcher();
            }
            MSG_NOTES => {
                if let Some(mut b) = self.notes.as_ref().and_then(|n| n.take()) {
                    let fresh = b.fresh.take();
                    self.inbox = b;
                    self.sync_banners();
                    if self.open {
                        self.stored(Ok(()));
                    }
                    if let Some(n) = fresh {
                        self.raise(Alert::Note(n), 5000);
                    }
                }
            }
            taskbar::MSG_GLASS => {
                if let Some(b) = &mut self.bar {
                    b.glass_moved();
                }
            }
            MSG_WEATHER => self.weather_arrived(),
            MSG_VIDEO => self.video_picked(),
            MSG_WEB => self.web_changed(),
            MSG_PANEL => {
                if let Some(b) = &mut self.bar {
                    b.collect(&self.g);
                }
                // Ikon mohlo pribudnúť, karta podľa nich mení výšku.
                if self.open && self.page == Page::Tab(CONTROLS) {
                    self.retarget();
                    self.wake();
                }
            }
            WM_COPYDATA => return self.agent_news(wp, lp).or_else(|| self.manager_news(lp)),
            WM_POWERBROADCAST if wp.0 as u32 == PBT_POWERSETTINGCHANGE => {
                let s = unsafe { &*(lp.0 as *const POWERBROADCAST_SETTING) };
                if s.PowerSetting == BRIGHTNESS {
                    let new = s.Data[0].min(100);
                    if self.bright.replace(new).is_some_and(|old| old != new) {
                        self.show_flash(Flash::Bright(new as f32 / 100.0));
                    }
                }
                return Some(1);
            }
            WM_POWERBROADCAST => {
                self.sys.read_battery();
                self.redraw_desk();
                self.redraw_bar();
                self.wake();
                return Some(1);
            }
            WM_HOTKEY => match wp.0.wrapping_sub(1) {
                keys::SHOT => shot::open(None),
                keys::WHOLE => shot::open(Some("cela")),
                keys::READ => shot::open(Some("text")),
                keys::TASKS => self.act(Action::Tasks),
                keys::FILES => self.act(Action::Manager),
                keys::APPS => self.toggle_launcher(false),
                keys::WEB => self.toggle_web(),
                _ => self.toggle_mic(),
            },
            MSG_FOLDER => {
                if let Some(dir) = self.folder.lock().unwrap().take() {
                    self.settings.shot.dir = dir;
                    self.save();
                }
                if let Some(w) = &mut self.win {
                    w.dirty = true;
                }
            }
            MSG_STRAIN => {
                let h = unsafe { Box::from_raw(lp.0 as *mut tasks::Heavy) };
                // Kto má kartu otvorenú alebo zapnuté Nerušiť, dozvie sa to o minútu.
                if self.settings.strain && !self.hidden && !self.open && !controls::do_not_disturb() {
                    if let Ok(mut s) = self.strain.lock() {
                        s.told(&h.file);
                    }
                    self.raise(Alert::Heavy(*h), 12_000);
                }
            }
            MSG_LAYOUT => self.layout(),
            WM_DISPLAYCHANGE | WM_DPICHANGED => unsafe {
                _ = PostMessageW(Some(self.view), MSG_LAYOUT, WPARAM(0), LPARAM(0));
            },
            WM_SETTINGCHANGE => {
                self.read_motion();
                if wp.0 as u32 == SPI_SETWORKAREA.0 && self.bar.is_some() {
                    // Staré Ostro mohlo pri skončení vrátiť panel Windows až po štarte nového.
                    taskbar::free_space();
                }
            }
            WM_TIMECHANGE => {
                self.clock_timer();
                self.ring();
                self.redraw_desk();
                self.redraw_bar();
                self.wake();
            }
            WM_TIMER => match wp.0 {
                T_FLASH => self.end_flash(),
                T_SOUND => {
                    self.read_sound();
                    self.wake();
                }
                T_CLOCK => {
                    self.clock_timer();
                    self.ring();
                    // Pod hrou alebo filmom ostrov nevidno, nemeria sa ani záťaž.
                    if self.settings.strain && !self.hidden {
                        tasks::watch(&self.strain, self.view, MSG_STRAIN);
                    }
                    self.refresh_weather();
                    self.sys.read_battery();
                    self.redraw_desk();
                    self.redraw_bar();
                    self.wake();
                }
                T_STATS => {
                    self.sys.read();
                    self.cpu_trail.extend(self.sys.cpu);
                    let extra = self.cpu_trail.len().saturating_sub(taskbar::TRAIL);
                    self.cpu_trail.drain(..extra);
                    if let Some(b) = &mut self.bar
                        && self.settings.dock.style == settings::Style::Islands
                    {
                        b.measure();
                        b.dirty = true;
                    }
                    if let Some(t) = self.desk.iter_mut().find(|t| t.kind == widgets::Kind::System) {
                        t.dirty = true;
                    }
                    if self.open && self.page == Page::Tab(WIDGETS) {
                        self.wake();
                    }
                }
                T_OPEN => {
                    self.stop(T_OPEN);
                    if self.ui.mouse.is_some() {
                        self.open_by_hand();
                    }
                }
                T_CLOSE => {
                    self.stop(T_CLOSE);
                    if self.ui.mouse.is_none() && !self.dropping && self.typing.is_none() {
                        self.set_open(false);
                    }
                }
                T_FOCUS => self.focus_tick(),
                T_OBS => self.watch_obs(),
                T_AGENTS => self.watch_agents(),
                // Správca sa odmlčal, asi už nebeží.
                T_WORK => self.file_work(None),
                T_GAME => self.watch_game(),
                taskbar::T_PEEK => {
                    if let Some(b) = &mut self.bar {
                        let r = b.peek(&self.g);
                        self.check(r);
                    }
                }
                launcher::T_FIND => {
                    if let Some(l) = &mut self.launcher {
                        l.find();
                    }
                }
                taskbar::T_BIN => {
                    if let Some(b) = &mut self.bar {
                        b.check_bin();
                    }
                }
                taskbar::T_BIG => {
                    if let Some(b) = &mut self.bar {
                        b.show_big();
                    }
                }
                T_PANEL => {
                    self.stop(T_PANEL);
                    self.refresh_bar();
                }
                T_ALERT => {
                    self.stop(T_ALERT);
                    // Pod myšou ostane, zavrie sa až po jej odchode.
                    if self.page == Page::Alert && self.ui.mouse.is_none() {
                        self.set_open(false);
                    }
                }
                T_EQ => {
                    self.stop(T_EQ);
                    self.wake();
                }
                T_COPIED => {
                    self.stop(T_COPIED);
                    self.copied = None;
                    self.wake();
                }
                T_TRIM => {
                    self.stop(T_TRIM);
                    if !self.open {
                        self.g.trim();
                    }
                }
                T_NOTICE => {
                    self.stop(T_NOTICE);
                    self.notice = false;
                    self.wake();
                }
                T_CALL => {
                    if !self.open || self.page == Page::Tab(CALL) {
                        self.wake();
                    }
                }
                T_DRAG => {
                    if self.busy() {
                        self.frame();
                    }
                }
                T_RECOVER => _ = self.recover().inspect_err(|e| eprintln!("obnova grafiky zlyhala: {e:?}")),
                _ => return None,
            },
            _ => return None,
        }
        Some(0)
    }

    fn set_hidden(&mut self, hidden: bool) {
        self.end_flash();
        self.hidden = hidden;
        if hidden {
            self.agents.release();
        }
        let show = if hidden { SW_HIDE } else { SW_SHOWNOACTIVATE };
        unsafe {
            let _ = ShowWindow(self.view, show);
            let _ = ShowWindow(self.input, show);
        }
        if let Some(b) = &mut self.bar {
            b.show(!hidden);
        }
        self.ui.mouse = None;
        self.set_open(false);
        self.start_glass();
        if !hidden {
            self.place_input();
            self.wake();
        }
        self.watch_game();
    }

    /// Kým niečo beží na celej obrazovke, zisťuje, či je to hra, a raz za sekundu prekreslí herný pás.
    fn watch_game(&mut self) {
        let show = self.settings.game;
        if !self.hidden || show == game::Show::Off {
            self.strip = None;
            return self.stop(T_GAME);
        }
        // Popredie môže na chvíľu patriť oknu na druhom monitore, pás vtedy ostane.
        if let Some(pid) = game::front(&self.mon.1)
            && self.strip.as_ref().is_none_or(|s| s.pid != pid)
        {
            self.strip = None;
            if show == game::Show::Always || game::is_game(pid) {
                match game::Strip::new(&self.g, pid, &self.mon.1, self.rest_k()) {
                    Ok(s) => self.strip = Some(s),
                    Err(e) => eprintln!("herný pás: {e:?}"),
                }
            }
        } else if let Some(s) = &mut self.strip {
            let r = s.tick(&self.g, &self.settings.theme_of(settings::GAME));
            self.check(r);
        }
        // Nad videom stačí pozerať sa zriedkavejšie, či ho nevystriedala hra.
        self.timer(T_GAME, if self.strip.is_some() { 1000 } else { 3000 });
    }

    fn track_leave(&self) {
        let mut t = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: self.input,
            dwHoverTime: 0,
        };
        unsafe { _ = TrackMouseEvent(&mut t) };
    }

    fn input_message(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<isize> {
        match msg {
            WM_MOUSEMOVE => {
                let (x, y) = mouse(lp);
                let m = (x + self.input_at.0 as f32, y + self.input_at.1 as f32);
                let over = |ui: &Ui, m: Option<(f32, f32)>| m.and_then(|m| ui.under(m).map(|h| h.a));
                let before = over(&self.ui, self.ui.mouse);
                if let Some((a, _)) = self.drag {
                    self.ui.mouse = Some(m);
                    self.drag_to(a, m.0);
                    return Some(0);
                }
                if let Some((_, from)) = self.press
                    && (m.0 - from.0).hypot(m.1 - from.1) > 5.0 * self.dpi
                {
                    unsafe { _ = PostMessageW(Some(self.input), MSG_DRAG, WPARAM(0), LPARAM(0)) };
                    return Some(0);
                }
                if self.ui.mouse.is_none() {
                    self.track_leave();
                    self.stop(T_CLOSE);
                    if !self.open {
                        // Krátke zdržanie, aby sa ostrov neotváral pri prelete myšou.
                        self.timer(T_OPEN, 110);
                    }
                }
                // Zmena okna pošle správu aj bez pohybu myši.
                let moved = self.ui.mouse != Some(m);
                self.ui.mouse = Some(m);
                if self.held && moved {
                    self.held = false;
                    self.place_input();
                }
                if before != over(&self.ui, self.ui.mouse) {
                    self.wake();
                }
            }
            WM_MOUSELEAVE if self.drag.is_some() => {}
            WM_MOUSELEAVE => {
                self.ui.mouse = None;
                self.stop(T_OPEN);
                if self.open {
                    self.timer(T_CLOSE, 260);
                    self.wake();
                }
            }
            // Ikony pri hodinách majú aj pravý klik a dvojklik.
            WM_RBUTTONUP | WM_LBUTTONDBLCLK
                if let Some(Action::Tray(i)) = self.ui.mouse.and_then(|m| self.ui.under(m)).map(|h| h.a) =>
            {
                if let Some(b) = &self.bar {
                    b.tray_click(
                        i,
                        if msg == WM_RBUTTONUP {
                            &[WM_RBUTTONDOWN, WM_RBUTTONUP, WM_CONTEXTMENU]
                        } else {
                            &[WM_LBUTTONDBLCLK]
                        },
                    );
                }
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                let (x, y) = mouse(lp);
                let m = (x + self.input_at.0 as f32, y + self.input_at.1 as f32);
                if let Some(
                    a @ (Action::Seek
                    | Action::Volume
                    | Action::Bright
                    | Action::Warm
                    | Action::MicLevel
                    | Action::AppLevel(_)),
                ) = self.ui.under(m).map(|h| h.a)
                {
                    unsafe { SetCapture(self.input) };
                    self.drag_to(a, m.0);
                }
                self.press = self
                    .ui
                    .under(m)
                    .map(|h| (h.a, m))
                    .filter(|p| self.open && matches!(p.0, Action::ShelfItem(_) | Action::ShelfAll));
            }
            WM_MOUSEHWHEEL if self.open && self.drag.is_none() => {
                let at = match self.page {
                    Page::Tab(i) => i,
                    Page::Alert => return Some(0),
                };
                let n = self.swipe.feed((wp.0 >> 16) as i16 as f32, unsafe { GetMessageTime() } as u32);
                let to = at.saturating_add_signed(n).min(card::TABS.len() - 1);
                if to != at {
                    self.held = true;
                    self.act(Action::Tab(to));
                }
            }
            WM_MOUSEWHEEL if self.open => {
                self.swipe.vertical(unsafe { GetMessageTime() } as u32);
                let turn = (wp.0 >> 16) as i16 as f32 / 120.0;
                let step = match self.page {
                    Page::Tab(APPS | WEB) => panels::APPS_STEP,
                    Page::Tab(BELL) => day::WHEEL,
                    Page::Tab(AGENTS) => agents::WHEEL,
                    Page::Tab(CONTROLS) => sound::WHEEL,
                    _ => 184.0,
                };
                self.scroll_by(-turn * step);
            }
            WM_LBUTTONUP if self.drag.is_some() => {
                unsafe { _ = ReleaseCapture() };
                self.drop_drag();
                // Ak myš medzitým odišla z karty, príde hneď správa o odchode a karta sa zavrie.
                self.track_leave();
            }
            WM_CAPTURECHANGED => self.drag = None,
            WM_LBUTTONUP => {
                self.press = None;
                let (x, y) = mouse(lp);
                let m = (x + self.input_at.0 as f32, y + self.input_at.1 as f32);
                match self.ui.under(m).map(|h| h.a) {
                    Some(a) if self.open => self.act(a),
                    _ => self.open_by_hand(),
                }
            }
            WM_CHAR if self.typing.is_some() => self.typed(wp.0 as u32),
            // Kliknutie do iného okna ukončí hľadanie.
            WM_KILLFOCUS if self.typing.take().is_some() => {
                self.timer(T_CLOSE, 260);
                self.wake();
            }
            WM_MOUSEACTIVATE => return Some(MA_NOACTIVATE as isize),
            _ => return None,
        }
        Some(0)
    }

    fn settings_message(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<isize> {
        let win = self.win.as_mut()?;
        match msg {
            WM_CLOSE => {
                let w = self.win.take()?;
                if w.catch.is_some() {
                    self.hold_keys();
                }
                unsafe { _ = DestroyWindow(w.hwnd) };
                self.timer(T_TRIM, 2000);
            }
            WM_DPICHANGED => {
                win.k = (wp.0 & 0xffff) as f32 / 96.0;
                let k = win.k;
                let r = unsafe { *(lp.0 as *const RECT) };
                let hwnd = win.hwnd;
                unsafe {
                    _ = SetWindowPos(
                        hwnd,
                        None,
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                let r = win.surf.resize((settings_ui::W * k) as u32, (settings_ui::H * k) as u32);
                win.dirty = true;
                self.check(r);
            }
            WM_MOUSEMOVE => {
                let m = mouse(lp);
                win.ui.mouse = Some(m);
                win.dirty = true;
                if let Some(a) = win.drag {
                    self.slide(a, Some(m.0), 0.0);
                }
            }
            WM_KEYDOWN | WM_SYSKEYDOWN if win.catch.is_some() => self.caught(wp.0 as u32, (lp.0 >> 16 & 0x1ff) as u32),
            // PrtSc hlási Windows iba pri pustení.
            WM_KEYUP | WM_SYSKEYUP if win.catch.is_some() && wp.0 == VK_SNAPSHOT.0 as usize => self.caught(wp.0 as u32, 0),
            // Alt s klávesom by inak zapípal alebo otvoril ponuku okna.
            WM_SYSCHAR => {}
            WM_KILLFOCUS if win.catch.is_some() => self.hold_keys(),
            WM_LBUTTONDOWN => {
                if win.catch.is_some() {
                    self.hold_keys();
                }
                let win = self.win.as_mut()?;
                let m = mouse(lp);
                win.ui.focus = None;
                win.dirty = true;
                match win.ui.under(m).map(|h| h.a) {
                    Some(a) if settings_ui::range(a).is_some() => {
                        win.drag = Some(a);
                        unsafe { SetCapture(win.hwnd) };
                        self.slide(a, Some(m.0), 0.0);
                    }
                    Some(a) => self.act(a),
                    None => {}
                }
            }
            WM_LBUTTONUP => {
                if win.drag.take().is_some() {
                    unsafe { _ = ReleaseCapture() };
                    self.save();
                }
            }
            WM_KEYDOWN => {
                let key = VIRTUAL_KEY(wp.0 as u16);
                win.dirty = true;
                match (key, win.ui.focus) {
                    (VK_ESCAPE, _) => unsafe { _ = PostMessageW(Some(win.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) },
                    (VK_TAB, f) => {
                        let n = win.ui.hits.len();
                        let back = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
                        let at = f.and_then(|f| win.ui.hits.iter().position(|h| h.a == f));
                        let next = match at {
                            Some(i) => (i + if back { n - 1 } else { 1 }) % n.max(1),
                            None => 0,
                        };
                        win.ui.focus = win.ui.hits.get(next).map(|h| h.a);
                    }
                    (VK_LEFT | VK_RIGHT, Some(a)) if settings_ui::range(a).is_some() => {
                        self.slide(a, None, if key == VK_LEFT { -1.0 } else { 1.0 });
                        self.save();
                    }
                    (VK_RETURN | VK_SPACE, Some(a)) => self.act(a),
                    _ => return None,
                }
            }
            _ => return None,
        }
        Some(0)
    }

    /// Posuvník: buď na polohu myši, alebo o `step` krokov z klávesnice.
    fn slide(&mut self, a: Action, x: Option<f32>, step: f32) {
        let Some(win) = &self.win else { return };
        let Some(hit) = win.ui.hits.iter().find(|h| h.a == a) else { return };
        let Some(range) = settings_ui::range(a) else { return };
        let s = &mut self.settings;
        let now = match a {
            Action::DockSize => &mut s.dock.size,
            Action::DockZoom => &mut s.dock.zoom,
            Action::LookTone(i) => &mut s.skin_mut(win.area).look_mut().colors[win.part][i],
            Action::LookEdge => &mut s.skin_mut(win.area).look_mut().edge,
            Action::LookRound => &mut s.skin_mut(win.area).look_mut().round,
            Action::LookAlpha => &mut s.skin_mut(win.area).look_mut().alpha,
            Action::Size => &mut s.size,
            _ => &mut s.open_size,
        };
        let v = match x {
            Some(x) => settings_ui::slider_value(&hit.r, x, range),
            None => (*now + step * range.2).clamp(range.0, range.1),
        };
        if v != *now {
            *now = v;
            manager::dress(&self.settings);
            match a {
                Action::DockSize | Action::DockZoom => self.place_bar(),
                Action::Size | Action::OpenSize => self.changed(false),
                _ => {
                    self.retarget();
                    self.redraw_desk();
                    self.redraw_bar();
                }
            }
        }
    }
}
