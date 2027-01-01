//! Okno Správcu úloh. Beží v pomocnom procese (`--ulohy`): zavreté neberie pamäť a meria sa, iba kým ho vidno.
use crate::browse::size;
use crate::card::{Action, Ui};
use crate::day::button;
use crate::gfx::*;
use crate::icons;
use crate::lang::{self, decimal, tf, tr};
use crate::manager::{self, Act as Frame, alpha, dress_window, no_title};
use crate::manager_ui::{Icons, TOP, window_buttons};
use crate::panels::{RED, field};
use crate::settings::Settings;
use crate::tasks::{self, App, Fail, Id, Kind, One, Reader, Sample};
use crate::theme::*;
use crate::{icon_of, mouse};
use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, Result, w};

const CLASS: PCWSTR = w!("OstroUlohy");
const MSG_NEWS: u32 = WM_APP + 1;
const T_TOAST: usize = 1;
const EVERY: Duration = Duration::from_secs(2);

const ROW: f32 = 32.0;
const HEAD: f32 = 28.0;
/// Celkové čísla pod horným pruhom a spodný pruh s tlačidlami.
const SUM: f32 = 44.0;
const BAR: f32 = 52.0;
const PAD: f32 = 14.0;
const TEXT: f32 = 13.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Act {
    Search,
    Sort(By),
    /// Riadok zoznamu a šípka na ňom, poradie v `rows`.
    Row(usize),
    Fold(usize),
    Scroll,
    Close,
    End,
    /// Otázka pred ukončením: odpoveď a zatemnené pozadie.
    Answer(bool),
    Shade,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum By {
    Name,
    Cpu,
    Mem,
    Io,
}

/// Appka alebo jej proces: poradie v `Sample::apps` a v `App::all`.
type Row = (usize, Option<usize>);

/// Vybraný riadok. Drží sa appky, nie miesta, zoznam sa totiž stále triedi.
#[derive(Clone, PartialEq, Debug)]
enum Sel {
    App(String),
    One(Id),
}

struct Ask {
    title: String,
    text: String,
    name: String,
    ids: Vec<Id>,
    yes: bool,
}

/// Prečo sa vybraný riadok ukončiť nedá.
fn refusal(a: &App, one: Option<&One>) -> Option<&'static str> {
    match (a.kind, one) {
        (Kind::Own, _) => Some("Ostro ukončíš z ponuky pri hodinách."),
        (Kind::Windows, None) => Some("Rozbaľ riadok šípkou a vyber jeden proces."),
        (_, Some(o)) if o.critical => Some("Bez tohto procesu Windows nefunguje, ukončiť sa nedá."),
        _ => None,
    }
}

/// Čo sa stane po ukončení, od najhoršieho.
fn warning(picked: &[&One]) -> &'static str {
    if picked.iter().any(|o| o.system) {
        "Patrí Windowsu. Po ukončení môže prestať fungovať časť systému, kým počítač nereštartuješ."
    } else if picked.iter().any(|o| o.window) {
        "Má otvorené okno. Čo v ňom nie je uložené, sa stratí."
    } else {
        "Skončí hneď a nestihne nič uložiť."
    }
}

fn named(a: &App) -> &str {
    if a.kind == Kind::Windows { tr("Procesy Windowsu") } else { &a.name }
}

/// Riadky po vyhľadaní, zoradené, s procesmi rozbalených appiek.
fn arrange(apps: &[App], q: &str, by: By, down: bool, open: &HashSet<String>) -> Vec<Row> {
    let q = q.trim().to_lowercase();
    let whole = |a: &App| named(a).to_lowercase().contains(&q);
    let hit = |o: &One| o.file.to_lowercase().contains(&q) || o.id.0.to_string() == q;
    let order = |a: (&str, f32, u64, u64), b: (&str, f32, u64, u64)| {
        let o = match by {
            By::Name => a.0.to_lowercase().cmp(&b.0.to_lowercase()),
            By::Cpu => a.1.total_cmp(&b.1),
            By::Mem => a.2.cmp(&b.2),
            By::Io => a.3.cmp(&b.3),
        };
        // Rovnaké hodnoty (procesor 0 %) podľa pamäte, inak by riadky stále preskakovali.
        (if down { o.reverse() } else { o }).then(b.2.cmp(&a.2))
    };
    let mut all: Vec<usize> = (0..apps.len()).filter(|&i| whole(&apps[i]) || apps[i].all.iter().any(hit)).collect();
    let of = |i: usize| (named(&apps[i]), apps[i].cpu, apps[i].mem, apps[i].io);
    all.sort_by(|a, b| order(of(*a), of(*b)).then_with(|| apps[*a].key.cmp(&apps[*b].key)));
    let mut out = Vec::new();
    for i in all {
        out.push((i, None));
        let a = &apps[i];
        // Appka nájdená iba podľa procesov ukáže rovno tie.
        let part = !whole(a);
        if part || open.contains(&a.key) {
            let mut one: Vec<usize> = (0..a.all.len()).filter(|&j| !part || hit(&a.all[j])).collect();
            let of = |j: usize| (a.all[j].file.as_str(), a.all[j].cpu, a.all[j].mem, a.all[j].io);
            one.sort_by(|x, y| order(of(*x), of(*y)).then(a.all[*x].id.cmp(&a.all[*y].id)));
            out.extend(one.into_iter().map(|j| (i, Some(j))));
        }
    }
    out
}

fn percent(v: f32) -> String {
    let v = v * 100.0;
    if v < 0.05 { "0 %".into() } else { decimal(format!("{v:.1}")) + " %" }
}

fn speed(v: u64) -> String {
    if v < 1024 { "0".into() } else { size(v) + "/s" }
}

/// Stav a kreslenie, bez okna.
struct Board {
    th: Theme,
    data: Sample,
    rows: Vec<Row>,
    open: HashSet<String>,
    sel: Option<Sel>,
    q: String,
    by: By,
    down: bool,
    scroll: f32,
    /// Rozmery v jednotkách návrhu.
    size: (f32, f32),
    max: bool,
    ask: Option<Ask>,
    toast: Option<String>,
}

impl Board {
    fn new(th: Theme, by: By) -> Self {
        let data = Sample { apps: Vec::new(), ready: false, cpu: 0.0, io: 0, mem: (0, 1) };
        Self {
            th,
            data,
            rows: Vec::new(),
            open: HashSet::new(),
            sel: None,
            q: String::new(),
            by,
            down: true,
            scroll: 0.0,
            size: (0.0, 0.0),
            max: false,
            ask: None,
            toast: None,
        }
    }

    fn list(&self) -> Rect {
        let top = TOP + SUM + HEAD;
        Rect { left: 8.0, top, right: self.size.0 - 8.0, bottom: (self.size.1 - BAR).max(top) }
    }

    fn most(&self) -> f32 {
        let l = self.list();
        (self.rows.len() as f32 * ROW - (l.bottom - l.top)).max(0.0)
    }

    fn arrange(&mut self) {
        self.rows = arrange(&self.data.apps, &self.q, self.by, self.down, &self.open);
        self.scroll = self.scroll.clamp(0.0, self.most());
        // Vybraný proces medzitým skončil.
        if self.at().is_none() {
            self.sel = None;
        }
    }

    fn of(&self, (i, j): Row) -> (&App, Option<&One>) {
        let a = &self.data.apps[i];
        (a, j.map(|j| &a.all[j]))
    }

    fn id(&self, r: Row) -> Sel {
        match self.of(r) {
            (_, Some(o)) => Sel::One(o.id),
            (a, None) => Sel::App(a.key.clone()),
        }
    }

    /// Kde je vybraný riadok.
    fn at(&self) -> Option<usize> {
        let sel = self.sel.as_ref()?;
        self.rows.iter().position(|r| self.id(*r) == *sel)
    }

    fn picked(&self) -> Option<(&App, Option<&One>)> {
        self.at().map(|i| self.of(self.rows[i]))
    }

    /// Procesy vybraného riadka.
    fn ones(&self) -> Vec<&One> {
        match self.picked() {
            Some((_, Some(o))) => vec![o],
            Some((a, None)) => a.all.iter().collect(),
            None => Vec::new(),
        }
    }

    fn can_close(&self) -> bool {
        self.picked().is_some_and(|(a, o)| refusal(a, o).is_none()) && self.ones().iter().any(|o| o.window)
    }

    fn select(&mut self, i: usize) {
        let i = i.min(self.rows.len().saturating_sub(1));
        let Some(r) = self.rows.get(i) else { return };
        self.sel = Some(self.id(*r));
        let l = self.list();
        let (top, view) = (i as f32 * ROW, l.bottom - l.top);
        self.scroll = self.scroll.clamp((top + ROW - view).max(0.0), top.max(0.0)).min(self.most());
    }

    /// Rozbalí alebo zbalí appku na riadku `i`, na procese zbalí tú jeho.
    fn fold(&mut self, i: usize, open: Option<bool>) {
        let Some(&(a, one)) = self.rows.get(i) else { return };
        let key = self.data.apps[a].key.clone();
        let open = open.unwrap_or(!self.open.contains(&key)) && one.is_none();
        if open {
            self.open.insert(key);
        } else {
            self.open.remove(&key);
            if one.is_some() {
                self.sel = Some(Sel::App(key));
            }
        }
        self.arrange();
    }

    fn sort(&mut self, by: By) {
        (self.by, self.down) = (by, if self.by == by { !self.down } else { by != By::Name });
        self.arrange();
    }

    fn question(&mut self) {
        let Some((a, one)) = self.picked() else { return };
        if refusal(a, one).is_some() {
            return;
        }
        let ones = self.ones();
        let name = one.map_or(named(a).to_string(), |o| format!("{} ({})", o.file, o.id.0));
        self.ask = Some(Ask {
            title: tf("Ukončiť {}?", &[&name]),
            text: tr(warning(&ones)).into(),
            name,
            ids: ones.iter().map(|o| o.id).collect(),
            yes: false,
        });
    }

    fn columns(&self) -> [(By, &'static str, Rect); 4] {
        let l = self.list();
        let y = TOP + SUM;
        let right = l.right - 16.0;
        let col = |n: f32| rect(right - 104.0 * n, y, 100.0, HEAD);
        [
            (By::Name, tr("Názov"), Rect { left: l.left + 44.0, top: y, right: right - 316.0, bottom: y + HEAD }),
            (By::Cpu, "CPU", col(3.0)),
            (By::Mem, tr("Pamäť"), col(2.0)),
            (By::Io, tr("Disk"), col(1.0)),
        ]
    }

    /// Posuvník: celá dráha, výška palca a jeho vrch.
    fn thumb(&self) -> Option<(Rect, f32, f32)> {
        let (l, most) = (self.list(), self.most());
        let view = l.bottom - l.top;
        let h = (view * view / (most + view)).max(28.0).min(view);
        let track = Rect { left: l.right - 12.0, ..l };
        (most > 0.0).then(|| (track, h, l.top + (view - h) * self.scroll / most))
    }

    fn draw(&self, p: &Painter, ui: &mut Ui, icons_: Option<&Icons>) {
        let (w, h) = self.size;
        let round = ROUND_S * self.th.round;
        p.fill(rect(0.0, 0.0, w, h), 0.0, fade(self.th.bg, alpha(&self.th)));
        p.wear(Some(&self.th));
        let mouse = ui.mouse;
        if self.ask.is_some() {
            // Pod otázkou sa nič nezvýrazňuje, klik by tam nič nespravil.
            ui.mouse = None;
        }
        let text = |s: &str, r: Rect, font, px, align, a| p.text(s, r, font, px, align, fade(WHITE, a));
        text(tr("Správca úloh"), rect(PAD + 2.0, 6.0, 160.0, 32.0), Font::Semibold, 14.5, Align::Left, 0.95);
        let left = 176.0;
        let right = w - 3.0 * 46.0 - 24.0;
        let r = rect(left, 6.0, (right - left).clamp(60.0, 320.0), 32.0);
        field(p, ui, r, icons::SEARCH, tr("Hľadať"), &self.q, !self.q.is_empty(), 0.0, Action::Task(Act::Search));
        window_buttons(p, ui, w, self.max);

        let d = &self.data;
        let (used, total) = d.mem;
        let wait = |s: String| if d.ready { s } else { "–".into() };
        let sums = [
            ("CPU", wait(percent(d.cpu)), Some(d.cpu)),
            (tr("Pamäť"), tf("{} z {}", &[&size(used), &size(total)]), Some(used as f32 / total.max(1) as f32)),
            (tr("Disk"), wait(speed(d.io)), None),
        ];
        let cell = (w - 2.0 * PAD) / 3.0;
        for (i, (name, value, part)) in sums.into_iter().enumerate() {
            let x = PAD + 2.0 + cell * i as f32;
            let nw = p.width(name, Font::Regular, TEXT) + 8.0;
            text(name, rect(x, TOP, nw, 24.0), Font::Regular, TEXT, Align::Left, 0.6);
            text(&value, rect(x + nw, TOP, cell - nw - 12.0, 24.0), Font::Semibold, TEXT, Align::Left, 0.95);
            if let Some(v) = part {
                let bar = rect(x, TOP + 28.0, cell - 24.0, 5.0);
                p.fill(bar, 2.5, fade(WHITE, 0.14));
                let c = if v > 0.9 { RED } else { self.th.accent };
                p.fill(Rect { right: bar.left + (bar.right - bar.left) * v.clamp(0.0, 1.0), ..bar }, 2.5, c);
            }
        }

        let cols = self.columns();
        for (by, name, r) in cols {
            let over = ui.hot(r, Action::Task(Act::Sort(by)));
            let on = by == self.by;
            let a = if on || over { 0.95 } else { 0.55 };
            let align = if by == By::Name { Align::Left } else { Align::Right };
            let r = if by == By::Name { r } else { Rect { right: r.right - 14.0, ..r } };
            text(name, r, Font::Semibold, 12.0, align, a);
            if on {
                let x = if by == By::Name { r.left + p.width(name, Font::Semibold, 12.0) + 10.0 } else { r.right + 8.0 };
                let icon = if self.down { icons::DOWN } else { icons::UP };
                p.icon(icon, x, r.top + HEAD / 2.0, 9.0, 2.6, self.th.accent);
            }
        }

        let l = self.list();
        p.fill(rect(l.left, l.top - 1.0, l.right - l.left, 1.0), 0.0, fade(WHITE, 0.1));
        let first = (self.scroll / ROW) as usize;
        let sel = self.at();
        p.crop(l, || {
            for (i, row) in self.rows.iter().enumerate().skip(first) {
                let y = l.top + i as f32 * ROW - self.scroll;
                if y > l.bottom {
                    break;
                }
                let (a, one) = self.of(*row);
                let r = rect(l.left, y + 1.0, l.right - l.left - 14.0, ROW - 2.0);
                // Čo je mimo zoznamu, sa nedá ani stlačiť.
                let seen = Rect { top: r.top.max(l.top), bottom: r.bottom.min(l.bottom), ..r };
                let over = seen.bottom > seen.top && ui.hot(seen, Action::Task(Act::Row(i)));
                let c = match () {
                    _ if sel == Some(i) => fade(self.th.accent, 0.24),
                    _ if over => fade(WHITE, 0.08),
                    _ => fade(WHITE, 0.0),
                };
                p.fill(r, round, c);
                let mid = y + ROW / 2.0;
                let name = Rect { left: l.left + 44.0, right: cols[0].2.right, ..r };
                let (cpu, mem, io) = match one {
                    Some(o) => {
                        let t = format!("{}  {}", o.file, o.id.0);
                        text(&t, Rect { left: name.left + 26.0, ..name }, Font::Regular, 12.5, Align::Left, 0.65);
                        (o.cpu, o.mem, o.io)
                    }
                    None => {
                        let f = rect(l.left + 2.0, r.top, 20.0, r.bottom - r.top);
                        let f = Rect { top: f.top.max(l.top), bottom: f.bottom.min(l.bottom), ..f };
                        let over = f.bottom > f.top && ui.hot(f, Action::Task(Act::Fold(i)));
                        let icon = if self.open.contains(&a.key) { icons::DOWN } else { icons::RIGHT };
                        p.icon(icon, l.left + 13.0, mid, 11.0, 2.4, fade(WHITE, if over { 1.0 } else { 0.5 }));
                        let at = rect(l.left + 26.0, mid - 9.0, 18.0, 18.0);
                        let pic = icons_.zip(a.path.as_deref()).and_then(|(i, e)| i.program(e));
                        match pic {
                            Some(b) => p.small_image(&b, at),
                            None => {
                                let c = fade(WHITE, 0.6);
                                let i = if a.kind == Kind::Windows { icons::GRID } else { icons::SQUARE };
                                p.icon(i, at.left + 9.0, mid, 16.0, 1.8, c);
                            }
                        }
                        let n = a.all.len();
                        let t = if n > 1 { format!("{} ({n})", named(a)) } else { named(a).into() };
                        text(&t, Rect { left: name.left + 8.0, ..name }, Font::Regular, TEXT, Align::Left, 0.95);
                        (a.cpu, a.mem, a.io)
                    }
                };
                let dim = if one.is_some() { 0.65 } else { 0.92 };
                for ((_, _, c), t) in cols[1..].iter().zip([wait(percent(cpu)), size(mem), wait(speed(io))]) {
                    let c = Rect { right: c.right - 14.0, top: r.top, bottom: r.bottom, ..*c };
                    let quiet = if t == "0" || t == "0 %" { 0.4 } else { dim };
                    text(&t, c, Font::Regular, TEXT, Align::Right, quiet);
                }
            }
        });
        if self.rows.is_empty() {
            let t = if self.data.apps.is_empty() { tr("Meriam…") } else { tr("Nič sa nenašlo") };
            text(t, rect(l.left, l.top + 24.0, l.right - l.left, 24.0), Font::Regular, 14.0, Align::Center, 0.55);
        }
        if let Some((track, h, y)) = self.thumb() {
            let over = ui.hot(track, Action::Task(Act::Scroll));
            p.fill(rect(track.right - 7.0, y, 5.0, h), 2.5, fade(WHITE, if over { 0.45 } else { 0.25 }));
        }

        p.fill(rect(l.left, l.bottom, l.right - l.left, 1.0), 0.0, fade(WHITE, 0.1));
        let y = h - BAR + 10.0;
        let picked = self.picked();
        let no = picked.and_then(|(a, o)| refusal(a, o));
        let mut x = w - PAD;
        for (name, on, a) in [
            (tr("Ukončiť hneď"), picked.is_some() && no.is_none(), Act::End),
            (tr("Zavrieť"), self.can_close(), Act::Close),
        ] {
            let bw = p.width(name, Font::Semibold, 13.5) + 32.0;
            x -= bw;
            let r = rect(x, y, bw, 32.0);
            if on {
                button(p, ui, r, name, false, Action::Task(a));
            } else {
                p.fill(r, 16.0, fade(WHITE, 0.05));
                p.text(name, r, Font::Semibold, 13.5, Align::Center, fade(WHITE, 0.3));
            }
            x -= 8.0;
        }
        let note = match (&self.toast, no, picked) {
            (Some(t), ..) => t.clone(),
            (_, Some(n), _) => tr(n).into(),
            (.., Some((a, None))) => named(a).into(),
            (.., Some((_, Some(o)))) => o.path.as_ref().map_or(o.file.clone(), |p| p.to_string_lossy().into()),
            _ => tr("Vyber appku alebo proces").into(),
        };
        text(&note, rect(PAD + 2.0, y, x - PAD - 8.0, 32.0), Font::Regular, TEXT, Align::Left, 0.65);
        ui.mouse = mouse;
        if let Some(a) = &self.ask {
            self.draw_ask(p, ui, a);
        }
    }

    fn draw_ask(&self, p: &Painter, ui: &mut Ui, a: &Ask) {
        let (w, h) = self.size;
        let shade = Rect { left: 0.0, top: TOP, right: w, bottom: h };
        ui.hot(rect(0.0, 0.0, w - 3.0 * 46.0, TOP), Action::Task(Act::Shade));
        ui.hot(shade, Action::Task(Act::Shade));
        p.fill(rect(0.0, 0.0, w - 3.0 * 46.0, TOP), 0.0, Color { a: 0.55, ..self.th.bg });
        p.fill(shade, 0.0, Color { a: 0.55, ..self.th.bg });
        let (dw, dh) = ((w - 32.0).min(440.0), 158.0);
        let r = rect(((w - dw) / 2.0).round(), ((h - dh) / 2.0).round(), dw, dh);
        let round = ROUND_L * self.th.round;
        p.fill(r, round, Color { a: 1.0, ..self.th.bg });
        p.fill(r, round, fade(WHITE, 0.08));
        p.stroke(r, round, 1.0, fade(WHITE, 0.2));
        let inner = dw - 40.0;
        p.text(&a.title, rect(r.left + 20.0, r.top + 14.0, inner, 28.0), Font::Semibold, 16.0, Align::Left, WHITE);
        let t = rect(r.left + 20.0, r.top + 46.0, inner, 48.0);
        p.text(&a.text, t, Font::Regular, TEXT, Align::Left, fade(WHITE, 0.75));
        let mut x = r.right - 20.0;
        for (name, yes) in [(tr("Zrušiť"), false), (tr("Ukončiť hneď"), true)] {
            let bw = p.width(name, Font::Semibold, 13.5) + 32.0;
            x -= bw;
            let b = rect(x, r.bottom - 48.0, bw, 32.0);
            let act = Action::Task(Act::Answer(yes));
            if yes {
                let over = ui.hot(b, act);
                p.fill(b, 16.0, fade(RED, if over { 1.0 } else { 0.85 }));
                // Biela, ktorú vlastný vzhľad neprefarbí.
                p.text(name, b, Font::Semibold, 13.5, Align::Center, rgb(0xfefefe));
            } else {
                button(p, ui, b, name, false, act);
            }
            if a.yes == yes {
                p.stroke(rect(b.left - 2.0, b.top - 2.0, bw + 4.0, 36.0), 18.0, 1.5, fade(WHITE, 0.85));
            }
            x -= 8.0;
        }
    }
}

// --- Okno ---

/// Pokyn pre vlákno, ktoré meria.
enum Tell {
    Pause(bool),
    Now,
}

struct Window {
    hwnd: HWND,
    g: Gfx,
    surf: Surface,
    ui: Ui,
    icons: Icons,
    b: Board,
    k: f32,
    dirty: bool,
    /// Kde v palci posuvníka drží myš.
    drag: Option<f32>,
    /// Minimalizované, nemeria sa.
    asleep: bool,
    press: Option<Frame>,
    news: Arc<Mutex<Option<Sample>>>,
    tx: Sender<Tell>,
}

thread_local!(static WINDOW: RefCell<Option<Window>> = const { RefCell::new(None) });

fn with<T>(f: impl FnOnce(&mut Window) -> T) -> Option<T> {
    WINDOW.with(|a| a.try_borrow_mut().ok()?.as_mut().map(f))
}

/// Ukáže okno. Volá ostrov, `memory` = zoradiť podľa pamäte.
pub fn open(memory: bool) {
    let old = unsafe { FindWindowW(CLASS, None) };
    if let Ok(h) = old {
        return crate::taskbar::raise(h.0 as isize);
    }
    let Ok(exe) = std::env::current_exe() else { return };
    match std::process::Command::new(exe).arg("--ulohy").args(memory.then_some("--pamat")).spawn() {
        Ok(c) => unsafe { _ = AllowSetForegroundWindow(c.id()) },
        Err(e) => eprintln!("správca úloh: {e}"),
    }
}

/// Telo pomocného procesu.
pub fn serve(memory: bool) {
    if let Ok(h) = unsafe { FindWindowW(CLASS, None) } {
        return crate::taskbar::raise(h.0 as isize);
    }
    unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    if let Err(e) = run(if memory { By::Mem } else { By::Cpu }) {
        eprintln!("správca úloh: {e:?}");
    }
}

fn canvas(hwnd: HWND, size: (u32, u32)) -> Result<(Gfx, Surface)> {
    // Kreslí sa raz za dve sekundy, bez grafickej karty okno berie menej pamäte.
    let g = Gfx::new(false)?;
    let s = Surface::new(&g, hwnd, size.0, size.1)?;
    Ok((g, s))
}

fn run(by: By) -> Result<()> {
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let icon = icon_of(include_bytes!("../assets/app.ico"), 32);
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: icon,
            hIconSm: icon,
            lpszClassName: CLASS,
            ..Default::default()
        });
        let r = manager::first_place(None, (820.0, 640.0));
        let title = HSTRING::from(tr("Správca úloh"));
        // Bez systémovej ponuky, inak by pri priehľadnej téme presvitali pôvodné tlačidlá.
        let style = WS_OVERLAPPEDWINDOW & !WS_SYSMENU;
        let (x, y, cx, cy) = (r.left, r.top, r.right - r.left, r.bottom - r.top);
        let ex = WS_EX_NOREDIRECTIONBITMAP;
        let hwnd = CreateWindowExW(ex, CLASS, &title, style, x, y, cx, cy, None, None, Some(inst), None)?;
        let same = SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED;
        SetWindowPos(hwnd, None, 0, 0, 0, 0, same)?;
        let mut c = RECT::default();
        GetClientRect(hwnd, &mut c)?;
        let size = (c.right.max(1) as u32, c.bottom.max(1) as u32);
        let (g, surf) = canvas(hwnd, size)?;
        let k = GetDpiForWindow(hwnd) as f32 / 96.0;
        let mut b = Board::new(Settings::load().theme_of(crate::settings::TASKS), by);
        b.size = (size.0 as f32 / k, size.1 as f32 / k);
        dress_window(hwnd, &b.th);
        let news = Arc::new(Mutex::new(None));
        let tx = measure(hwnd, news.clone());
        let icons = Icons::new(hwnd, MSG_NEWS);
        let ui = Ui::default();
        let (dirty, drag, asleep, press) = (true, None, false, None);
        WINDOW.set(Some(Window { hwnd, g, surf, ui, icons, b, k, dirty, drag, asleep, press, news, tx }));
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(hwnd);
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
            // Kreslí sa, až keď sú vybavené všetky správy, ktoré už čakajú.
            if !PeekMessageW(&mut m, None, 0, 0, PM_NOREMOVE).as_bool() {
                with(|w| w.frame());
            }
        }
        WINDOW.take();
    }
    Ok(())
}

/// Vlákno, ktoré každé dve sekundy prečíta procesy. Kým je okno minimalizované, spí.
fn measure(to: HWND, news: Arc<Mutex<Option<Sample>>>) -> Sender<Tell> {
    let ((tx, rx), to) = (channel(), to.0 as isize);
    std::thread::spawn(move || {
        let mut r = Reader::new();
        loop {
            let s = r.read();
            // Prvé meranie nemá s čím porovnať, druhé preto príde skôr.
            let mut wait = if s.ready { EVERY } else { Duration::from_millis(600) };
            *news.lock().unwrap() = Some(s);
            unsafe { _ = PostMessageW(Some(HWND(to as _)), MSG_NEWS, WPARAM(0), LPARAM(0)) };
            loop {
                match rx.recv_timeout(wait) {
                    Err(RecvTimeoutError::Timeout) | Ok(Tell::Pause(false)) => break,
                    Ok(Tell::Pause(true)) => wait = Duration::MAX,
                    // Ukončenému procesu treba chvíľu, kým zmizne.
                    Ok(Tell::Now) => wait = wait.min(Duration::from_millis(400)),
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        }
    });
    tx
}

impl Window {
    fn frame(&mut self) {
        if !std::mem::take(&mut self.dirty) || unsafe { IsIconic(self.hwnd) }.as_bool() {
            return;
        }
        self.ui.hits.clear();
        self.ui.at = (0.0, 0.0, self.k);
        self.icons.begin();
        {
            let p = self.surf.begin(&self.g);
            p.place(0.0, 0.0, self.k);
            self.b.draw(&p, &mut self.ui, Some(&self.icons));
        }
        self.icons.end();
        if let Err(e) = self.surf.end(0) {
            eprintln!("správca úloh, kreslenie: {e:?}");
            // Grafika sa reštartovala. Nabudúce, aby sa to nezacyklilo.
            std::thread::sleep(Duration::from_millis(200));
            self.surf.detach();
            let (w, h) = self.b.size;
            if let Ok((g, s)) = canvas(self.hwnd, ((w * self.k).round() as u32, (h * self.k).round() as u32)) {
                self.icons.clear();
                (self.surf, self.g) = (s, g);
            }
            self.dirty = true;
        }
    }

    fn command(&self, c: u32) {
        unsafe { _ = PostMessageW(Some(self.hwnd), WM_SYSCOMMAND, WPARAM(c as usize), LPARAM(0)) };
    }

    fn toast(&mut self, t: String) {
        self.b.toast = Some(t);
        unsafe { SetTimer(Some(self.hwnd), T_TOAST, 5000, None) };
    }

    fn client(&self, lp: LPARAM) -> (f32, f32) {
        let (x, y) = mouse(lp);
        let mut p = POINT { x: x as i32, y: y as i32 };
        unsafe { _ = ScreenToClient(self.hwnd, &mut p) };
        (p.x as f32, p.y as f32)
    }

    fn under(&self, at: (f32, f32)) -> Option<Action> {
        self.ui.under(at).map(|h| h.a)
    }

    fn frame_act(&mut self, a: Frame) {
        match a {
            Frame::Min => self.command(SC_MINIMIZE),
            Frame::Max => self.command(if self.b.max { SC_RESTORE } else { SC_MAXIMIZE }),
            _ => self.command(SC_CLOSE),
        }
    }

    fn act(&mut self, a: Act) {
        let b = &mut self.b;
        match a {
            Act::Search | Act::Shade | Act::Scroll => {}
            Act::Sort(by) => b.sort(by),
            Act::Row(i) => b.select(i),
            Act::Fold(i) => b.fold(i, None),
            Act::Close if b.can_close() => {
                let ids: Vec<Id> = b.ones().iter().map(|o| o.id).collect();
                let name = b.picked().map_or(String::new(), |(a, _)| named(a).into());
                let t = match tasks::close(&ids) {
                    true => tf("Zatváram: {}. Appka sa ešte môže opýtať na uloženie.", &[&name]),
                    false => tr("Okno už nie je otvorené").into(),
                };
                self.toast(t);
                let _ = self.tx.send(Tell::Now);
            }
            Act::End => b.question(),
            Act::Close => {}
            Act::Answer(yes) => {
                let Some(q) = b.ask.take().filter(|_| yes) else { return };
                let t = match tasks::end(&q.ids) {
                    Ok(()) => tf("Ukončené: {}", &[&q.name]),
                    Err(Fail::Critical) => tr("Bez tohto procesu Windows nefunguje, ukončiť sa nedá.").into(),
                    Err(Fail::Denied) => {
                        tr("Windows to nedovolil. Proces beží s právami správcu alebo je chránený.").into()
                    }
                };
                self.toast(t);
                let _ = self.tx.send(Tell::Now);
            }
        }
    }

    fn key(&mut self, key: VIRTUAL_KEY) -> bool {
        let b = &mut self.b;
        if let Some(q) = &mut b.ask {
            match key {
                VK_TAB | VK_LEFT | VK_RIGHT => q.yes = !q.yes,
                VK_ESCAPE => b.ask = None,
                VK_RETURN => {
                    let yes = q.yes;
                    self.act(Act::Answer(yes));
                }
                VK_F4 => return false,
                _ => {}
            }
            return true;
        }
        let (at, last) = (b.at(), b.rows.len().saturating_sub(1));
        let page = ((b.list().bottom - b.list().top) / ROW) as usize;
        match key {
            VK_DOWN => b.select(at.map_or(0, |i| i + 1)),
            VK_UP => b.select(at.map_or(0, |i| i.saturating_sub(1))),
            VK_NEXT => b.select(at.unwrap_or(0) + page),
            VK_PRIOR => b.select(at.unwrap_or(0).saturating_sub(page)),
            VK_HOME => b.select(0),
            VK_END => b.select(last),
            VK_RIGHT | VK_LEFT => {
                if let Some(i) = at {
                    // Šípka doprava na procese by inak zbalila appku.
                    if key == VK_LEFT || b.rows[i].1.is_none() {
                        b.fold(i, Some(key == VK_RIGHT));
                    }
                }
            }
            VK_RETURN => {
                if let Some(i) = at {
                    b.fold(i, None);
                }
            }
            VK_DELETE => b.question(),
            VK_ESCAPE if !b.q.is_empty() => {
                b.q.clear();
                b.arrange();
            }
            _ => return false,
        }
        true
    }

    fn letter(&mut self, c: char) {
        if self.b.ask.is_some() {
            return;
        }
        match c {
            '\u{8}' => _ = self.b.q.pop(),
            // Ctrl+V
            '\u{16}' => {
                let t = crate::clips::to_paste(self.hwnd);
                self.b.q.extend(t.chars().filter(|c| !c.is_control()).take(100));
            }
            c if !c.is_control() && self.b.q.chars().count() < 100 => self.b.q.push(c),
            _ => return,
        }
        self.b.scroll = 0.0;
        self.b.arrange();
    }

    fn scroll_to(&mut self, y: f32) {
        let Some((track, h, _)) = self.b.thumb() else { return };
        let room = (track.bottom - track.top - h).max(1.0);
        let top = y / self.k - track.top - self.drag.unwrap_or(h / 2.0);
        self.b.scroll = (top / room * self.b.most()).clamp(0.0, self.b.most());
    }

    fn resized(&mut self, w: u32, h: u32) {
        if let Err(e) = self.surf.resize(w, h) {
            eprintln!("správca úloh, veľkosť: {e:?}");
        }
        self.b.size = (w as f32 / self.k, h as f32 / self.k);
        self.b.scroll = self.b.scroll.min(self.b.most());
        self.dirty = true;
        // Pri ťahaní okraja má slovo Windows, na slučku sa nedá čakať.
        self.frame();
    }

    fn message(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<isize> {
        let at = mouse(lp);
        let button = |wp: WPARAM| match wp.0 as u32 {
            HTMINBUTTON => Some(Frame::Min),
            HTMAXBUTTON => Some(Frame::Max),
            HTCLOSE => Some(Frame::Close),
            _ => None,
        };
        match msg {
            MSG_NEWS => {
                if let Some(s) = self.news.lock().unwrap().take() {
                    self.b.data = s;
                    self.b.arrange();
                    self.dirty = true;
                }
                self.dirty |= self.icons.collect(&self.surf.painter(&self.g));
                // Hneď, aby ďalší klik patril riadkom, ktoré vidno.
                self.frame();
            }
            WM_TIMER if wp.0 == T_TOAST => {
                unsafe { _ = KillTimer(Some(self.hwnd), T_TOAST) };
                (self.b.toast, self.dirty) = (None, true);
            }
            WM_SIZE if wp.0 as u32 == SIZE_MINIMIZED => {
                self.asleep = true;
                let _ = self.tx.send(Tell::Pause(true));
                self.g.trim();
            }
            WM_SIZE => {
                if std::mem::take(&mut self.asleep) {
                    let _ = self.tx.send(Tell::Pause(false));
                }
                self.b.max = wp.0 as u32 == SIZE_MAXIMIZED;
                self.resized((lp.0 & 0xffff) as u32, (lp.0 >> 16 & 0xffff) as u32);
            }
            WM_ACTIVATE => {
                if wp.0 & 0xffff != 0 {
                    // Ostrov mohol medzitým zmeniť tému alebo jazyk.
                    let s = Settings::load();
                    lang::set(s.language);
                    self.b.th = s.theme_of(crate::settings::TASKS);
                    dress_window(self.hwnd, &self.b.th);
                    self.dirty = true;
                }
                return None;
            }
            WM_DPICHANGED => {
                self.k = (wp.0 & 0xffff) as f32 / 96.0;
                let r = unsafe { *(lp.0 as *const RECT) };
                // Mimo tejto správy, zmena veľkosti si pošle ďalšie.
                let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
                unsafe { _ = SetWindowPos(self.hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, flags) };
            }
            WM_MOUSEMOVE => {
                if self.ui.mouse.is_none() {
                    self.leave(TME_LEAVE);
                }
                (self.ui.mouse, self.dirty) = (Some(at), true);
                if self.drag.is_some() {
                    self.scroll_to(at.1);
                }
            }
            WM_MOUSELEAVE | WM_NCMOUSELEAVE => (self.ui.mouse, self.dirty) = (None, true),
            WM_NCMOUSEMOVE => {
                if self.ui.mouse.is_none() {
                    self.leave(TME_LEAVE | TME_NONCLIENT);
                }
                (self.ui.mouse, self.dirty) = (Some(self.client(lp)), true);
                return None;
            }
            WM_LBUTTONDOWN => {
                self.dirty = true;
                match self.under(at) {
                    Some(Action::Task(Act::Scroll)) => {
                        if let Some((_, h, y)) = self.b.thumb() {
                            let held = at.1 / self.k - y;
                            // Klik vedľa palca ho pod myš presunie.
                            self.drag = Some(if (0.0..h).contains(&held) { held } else { h / 2.0 });
                            unsafe { SetCapture(self.hwnd) };
                            self.scroll_to(at.1);
                        }
                    }
                    Some(Action::Task(a)) => self.act(a),
                    _ => {}
                }
            }
            WM_LBUTTONUP | WM_CAPTURECHANGED => {
                if self.drag.take().is_some() && msg == WM_LBUTTONUP {
                    unsafe { _ = ReleaseCapture() };
                }
            }
            WM_MOUSEWHEEL if self.b.ask.is_none() => {
                let by = (wp.0 >> 16 & 0xffff) as i16 as f32 / 120.0 * ROW * 3.0;
                self.b.scroll = (self.b.scroll - by).clamp(0.0, self.b.most());
                self.dirty = true;
            }
            WM_KEYDOWN => {
                let done = self.key(VIRTUAL_KEY(wp.0 as u16));
                self.dirty |= done;
                return done.then_some(0);
            }
            WM_CHAR => {
                self.letter(char::from_u32(wp.0 as u32)?);
                self.dirty = true;
            }
            WM_GETMINMAXINFO => {
                let i = unsafe { &mut *(lp.0 as *mut MINMAXINFO) };
                i.ptMinTrackSize = POINT { x: (560.0 * self.k) as i32, y: (360.0 * self.k) as i32 };
            }
            WM_NCHITTEST => {
                let border = unsafe { DefWindowProcW(self.hwnd, WM_NCHITTEST, WPARAM(0), lp) }.0;
                if border != HTCLIENT as isize {
                    return Some(border);
                }
                let m = self.client(lp);
                let hit = match self.under(m) {
                    _ if !self.b.max && m.1 < 5.0 * self.k => HTTOP,
                    Some(Action::Files(Frame::Min)) => HTMINBUTTON,
                    Some(Action::Files(Frame::Max)) => HTMAXBUTTON,
                    Some(Action::Files(Frame::Close)) => HTCLOSE,
                    None | Some(Action::Task(Act::Shade)) if m.1 < TOP * self.k => HTCAPTION,
                    _ => HTCLIENT,
                };
                return Some(hit as isize);
            }
            // Tlačidlá okna sú vlastné, Windows by pod ne nakreslil staré.
            WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if button(wp).is_some() => self.press = button(wp),
            WM_NCLBUTTONUP if button(wp).is_some() => {
                if let Some(a) = self.press.take().filter(|a| Some(*a) == button(wp)) {
                    self.frame_act(a);
                }
            }
            _ => return None,
        }
        Some(0)
    }

    fn leave(&self, how: TRACKMOUSEEVENT_FLAGS) {
        let size = size_of::<TRACKMOUSEEVENT>() as u32;
        let mut t = TRACKMOUSEEVENT { cbSize: size, dwFlags: how, hwndTrack: self.hwnd, dwHoverTime: 0 };
        unsafe { _ = TrackMouseEvent(&mut t) };
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCCALCSIZE if wp.0 != 0 => return no_title(hwnd, wp, lp),
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            return LRESULT(0);
        }
        _ => {}
    }
    match with(|w| w.message(msg, wp, lp)).flatten() {
        Some(r) => LRESULT(r),
        None => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(pid: u32, file: &str, cpu: f32, mem: u64) -> One {
        One {
            id: (pid, 1),
            file: file.into(),
            path: None,
            cpu,
            mem,
            io: 0,
            system: false,
            critical: false,
            window: false,
        }
    }

    fn app(name: &str, kind: Kind, all: Vec<One>) -> App {
        let (cpu, mem) = (all.iter().map(|o| o.cpu).sum(), all.iter().map(|o| o.mem).sum());
        App { key: name.to_lowercase(), name: name.into(), path: None, kind, all, cpu, mem, io: 0 }
    }

    fn board() -> Board {
        let mut b = Board::new(THEMES[0], By::Cpu);
        b.data.apps = vec![
            app("Zebra", Kind::App, vec![one(1, "zebra.exe", 0.0, 50)]),
            app("Brave", Kind::App, vec![one(2, "brave.exe", 0.1, 5), one(3, "brave.exe", 0.2, 9)]),
            app("", Kind::Windows, vec![One { critical: true, system: true, ..one(4, "csrss.exe", 0.0, 1) }]),
            app("Ostro", Kind::Own, vec![one(5, "ostro.exe", 0.0, 2)]),
        ];
        b.size = (820.0, 640.0);
        b.arrange();
        b
    }

    #[test]
    fn rows_are_sorted_searched_and_unfolded() {
        let mut b = board();
        let names = |b: &Board| b.rows.iter().map(|r| r.0).collect::<Vec<_>>();
        // Rovnaký procesor: rozhodne pamäť.
        assert_eq!(names(&b), [1, 0, 3, 2]);
        b.select(0);
        b.fold(0, Some(true));
        assert_eq!(b.rows[..3], [(1, None), (1, Some(1)), (1, Some(0))]);
        b.sort(By::Name);
        assert!(!b.down && names(&b)[0] == 1 && b.at() == Some(0));
        b.q = "3".into();
        b.arrange();
        assert_eq!(b.rows, [(1, None), (1, Some(1))], "číslo procesu nájde iba ten proces");
        b.q = "nič".into();
        b.arrange();
        assert!(b.rows.is_empty() && b.sel.is_none());
    }

    #[test]
    fn protected_rows_cannot_be_ended() {
        let mut b = board();
        for (key, ok) in [("zebra", true), ("", false), ("ostro", false)] {
            (b.sel, b.ask) = (Some(Sel::App(key.into())), None);
            b.question();
            assert_eq!(b.ask.is_some(), ok, "{key}");
        }
        b.sel = Some(Sel::App("".into()));
        b.fold(b.at().unwrap(), Some(true));
        b.sel = Some(Sel::One((4, 1)));
        b.ask = None;
        b.question();
        assert!(b.at().is_some() && b.ask.is_none());
        // Predvolená odpoveď je bezpečná.
        b.sel = Some(Sel::App("brave".into()));
        b.question();
        assert!(b.ask.as_ref().is_some_and(|a| !a.yes && a.ids.len() == 2));
    }

    /// Na chvíľu ukáže okno so skutočnými procesmi, odfotí ho do dočasného priečinka a zavrie. Nič neukončí.
    #[test]
    #[ignore]
    fn pc_tasks_preview() {
        use crate::card::Track;
        const K: f32 = 1.5;
        unsafe {
            _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
                windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            );
            let mut r = Reader::new();
            r.read();
            std::thread::sleep(Duration::from_secs(1));
            let mut b = Board::new(THEMES[0], By::Mem);
            b.data = r.read();
            let wic = crate::picture::factory().unwrap();
            let shot = |name: &str, (w, h): (f32, f32), draw: &dyn Fn(&Painter, &mut Ui, &Icons)| {
                let (pw, ph) = ((w * K) as i32, (h * K) as i32);
                let ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
                let hwnd =
                    CreateWindowExW(ex, w!("STATIC"), None, WS_POPUP, 40, 40, pw, ph, None, None, None, None).unwrap();
                let (g, s) = canvas(hwnd, (pw as u32, ph as u32)).unwrap();
                let icons = Icons::new(hwnd, MSG_NEWS);
                _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                // Druhýkrát sú už prečítané ikony.
                for _ in 0..2 {
                    icons.begin();
                    {
                        let p = s.begin(&g);
                        p.place(0.0, 0.0, K);
                        draw(&p, &mut Ui { at: (0.0, 0.0, K), ..Default::default() }, &icons);
                    }
                    icons.end();
                    s.end(1).unwrap();
                    std::thread::sleep(Duration::from_millis(900));
                    icons.collect(&s.painter(&g));
                }
                crate::taskbar::shoot(&wic, name, RECT { left: 40, top: 40, right: 40 + pw, bottom: 40 + ph });
                _ = DestroyWindow(hwnd);
            };
            let (reminders, stats) = (crate::plan::Reminders::load(), crate::plan::Stats::load());
            for (name, cpu, mem) in [("cpu", Some(0.42), (0, 0.6)), ("pamat", None, (5 << 30, 0.93))] {
                let h = tasks::Heavy { file: String::new(), name: "Brave Browser".into(), cpu, mem };
                let a = crate::day::Alert::Heavy(h);
                let d = crate::day::Day {
                    section: 0,
                    now: 0,
                    inbox: None,
                    reminders: &reminders,
                    draft: "",
                    month: (2026, 12),
                    picked: 0,
                    run: None,
                    len: 25,
                    stats: &stats,
                    alert: Some(&a),
                };
                shot(&format!("ulohy-{name}"), crate::day::ALERT, &|p, ui, _| {
                    p.fill(rect(0.0, 0.0, 520.0, 92.0), 0.0, THEMES[0].bg);
                    crate::day::alert(p, ui, &d, &crate::files::Thumbs::start(HWND::default(), 0));
                });
            }
            b.size = (820.0, 600.0);
            b.arrange();
            b.select(1);
            b.fold(1, Some(true));
            shot("ulohy", b.size, &|p, ui, i| b.draw(p, ui, Some(i)));
            let mut ask = b;
            ask.question();
            ask.size = (600.0, 420.0);
            shot("ulohy-otazka", ask.size, &|p, ui, i| ask.draw(p, ui, Some(i)));
            let set = Settings::default();
            let none: Option<&Track> = None;
            shot("ulohy-nastavenia", (crate::settings_ui::W, crate::settings_ui::H), &|p, ui, _| {
                let st = crate::settings_ui::State {
                    settings: &set,
                    section: 0,
                    part: 0,
                    area: 0,
                    autostart: true,
                    takes: [true; 2],
                    sample: none,
                    k: K,
                    previews: &[],
                    links: &[],
                    taken: Default::default(),
                    catch: None,
                };
                crate::settings_ui::draw(p, ui, &st);
            });
        }
    }

    #[test]
    fn worst_warning_wins() {
        let (plain, system) = (one(1, "a", 0.0, 0), One { system: true, window: true, ..one(2, "b", 0.0, 0) });
        let open = One { window: true, ..plain.clone() };
        assert!(warning(&[&plain, &open]).starts_with("Má otvorené"));
        assert!(warning(&[&open, &system]).starts_with("Patrí Windowsu"));
        for t in [warning(&[&plain]), warning(&[&open]), warning(&[&system])] {
            assert_ne!(lang::tr_in(0, t), t, "chýba preklad");
        }
        for a in &board().data.apps[2..] {
            for o in [None, Some(&a.all[0])] {
                let t = refusal(a, o).unwrap();
                assert_ne!(lang::tr_in(0, t), t, "chýba preklad");
            }
        }
    }
}
