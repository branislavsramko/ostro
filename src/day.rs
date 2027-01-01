//! Stránka pod zvončekom: notifikácie, pripomienky, kalendár a sústredenie. K nej upozornenie, ktoré ostrov ukáže sám.
use crate::card::{Action, Ui, W, empty, focus_ring};
use crate::files::{Seen, Thumbs};
use crate::gfx::*;
use crate::icons;
use crate::lang::{self, tf, tr};
use crate::notes::{Inbox, Note};
use crate::pages::{ago, pill};
use crate::panels::{Pill, field};
use crate::plan::{self, DAY, Reminder, Reminders, Repeat, Run, Stats, date, days, month_len, weekday, when};
use crate::theme::*;
use std::time::Duration;

const X: f32 = 33.0;
const CW: f32 = W - 2.0 * X;
pub const ORANGE: Color = rgb(0xe0913a);
pub const VIOLET: Color = rgb(0x8a78d6);
const LILAC: Color = rgb(0xb9acf0);
pub const GREEN: Color = rgb(0x3f8f6b);
pub const LIGHT: Color = rgb(0xf2f1ed);
const DARK: Color = rgb(0x111111);

pub const NOTES: usize = 0;
pub const REMIND: usize = 1;
pub const CALENDAR: usize = 2;
pub const FOCUS: usize = 3;
const SECTIONS: [&str; 4] = ["Notifikácie", "Pripomienky", "Kalendár", "Sústredenie"];
pub const LENGTHS: [u32; 4] = [15, 25, 45, 60];
pub const BREAK: u32 = 5;
/// Slová, ktoré kliknutie dopíše do pripomienky. Prvé štyri menia čas, zvyšok opakovanie.
pub const CHIPS: [&str; 6] = ["za 10 min", "za hodinu", "dnes 18:00", "zajtra 9:00", "každý deň", "každý týždeň"];

pub enum Alert {
    Remind(u64),
    /// Skončilo sa sústredenie, alebo prestávka (`true`).
    Focus(bool),
    Note(Note),
    /// Úloha AI agenta, kreslí ju `agents::alert`.
    Agent(u64),
    /// Appka dlho zaťažuje počítač.
    Heavy(crate::tasks::Heavy),
}

pub struct Day<'a> {
    pub section: usize,
    pub now: i64,
    /// `None` = notifikácie sú v nastaveniach vypnuté.
    pub inbox: Option<&'a Inbox>,
    pub reminders: &'a Reminders,
    pub draft: &'a str,
    pub month: (i64, i64),
    pub picked: i64,
    pub run: Option<&'a Run>,
    pub len: u32,
    pub stats: &'a Stats,
    pub alert: Option<&'a Alert>,
}

pub fn height(section: usize, inbox: Option<&Inbox>) -> f32 {
    match section {
        NOTES if inbox.is_none_or(|i| i.denied) => 246.0,
        NOTES if inbox.is_some_and(|i| i.list.is_empty()) => 205.0,
        FOCUS => 236.0,
        _ => 295.0,
    }
}

// Zoznamy: horný okraj, spodný okraj a výška riadka.
const NOTE_LIST: (f32, f32, f32) = (82.0, 283.0, 58.0);
const REMIND_LIST: (f32, f32, f32) = (162.0, 283.0, 46.0);
pub const WHEEL: f32 = 104.0;

pub fn scroll_max(section: usize, inbox: &Inbox, reminders: &Reminders) -> f32 {
    let over = |n: usize, (top, bottom, row): (f32, f32, f32)| (n as f32 * row - (bottom - top)).max(0.0);
    match section {
        NOTES => over(inbox.list.len(), NOTE_LIST),
        REMIND => over(reminders.items.len(), REMIND_LIST),
        _ => 0.0,
    }
}

pub fn draw(p: &Painter, ui: &mut Ui, d: &Day, thumbs: &Thumbs, scroll: f32, typing: bool) {
    let mut x = X - 9.0;
    for (i, name) in SECTIONS.map(tr).into_iter().enumerate() {
        x = pill(p, ui, x, name, i == d.section, Action::Day(i));
    }
    match d.section {
        NOTES => notes(p, ui, d, thumbs, scroll),
        REMIND => reminders(p, ui, d, scroll, typing),
        CALENDAR => calendar(p, ui, d),
        _ => focus(p, ui, d),
    }
}

/// Kreslí iba viditeľné riadky a klikať sa dá iba na ich viditeľnú časť.
pub fn list(
    p: &Painter,
    ui: &mut Ui,
    n: usize,
    (top, bottom, row): (f32, f32, f32),
    scroll: f32,
    mut one: impl FnMut(&mut Ui, usize, Rect),
) {
    let view = bottom - top;
    let path = icons::parse(&format!("R {} {top} {} {view} 12", X - 9.0, CW + 18.0));
    let Ok(geo) = p.g.path(&path, true) else { return };
    p.clip(&geo, || {
        let first = ui.hits.len();
        for i in 0..n {
            let y = top + row * i as f32 - scroll;
            if y > top - row && y < bottom {
                one(ui, i, rect(X - 9.0, y, CW + 18.0, row - 4.0));
            }
        }
        let (_, oy, k) = ui.at;
        for h in &mut ui.hits[first..] {
            h.r.top = h.r.top.max(oy + top * k);
            h.r.bottom = h.r.bottom.min(oy + bottom * k);
        }
    });
    let all = n as f32 * row;
    if all > view {
        let h = (view * view / all).max(24.0);
        let y = top + (view - h) * (scroll / (all - view)).clamp(0.0, 1.0);
        p.fill(rect(W - 17.0, y, 3.0, h), 1.5, fade(WHITE, 0.3));
    }
}

pub fn button(p: &Painter, ui: &mut Ui, r: Rect, text: &str, main: bool, a: Action) {
    let hot = ui.hot(r, a);
    let radius = (r.bottom - r.top) / 2.0;
    p.fill(
        r,
        radius,
        if main { fade(LIGHT, if hot { 1.0 } else { 0.92 }) } else { fade(WHITE, if hot { 0.22 } else { 0.13 }) },
    );
    p.text(text, r, Font::Semibold, 13.5, Align::Center, if main { DARK } else { WHITE });
    focus_ring(p, ui, r, radius, a);
}

pub fn cross(p: &Painter, ui: &mut Ui, x: f32, y: f32, a: Action) {
    let hot = ui.hot(rect(x - 14.0, y - 14.0, 28.0, 28.0), a);
    p.icon(icons::CLOSE, x, y, 16.0, 2.2, fade(WHITE, if hot { 1.0 } else { 0.6 }));
}

pub fn bubble(p: &Painter, icon: &'static str, r: Rect, c: Color) {
    let w = r.right - r.left;
    p.fill(r, w * 0.3, c);
    p.icon(icon, r.left + w / 2.0, r.top + w / 2.0, w * 0.6, 1.9, WHITE);
}

// --- Notifikácie ---

fn app_icon(p: &Painter, thumbs: &Thumbs, n: &Note, r: Rect) {
    match thumbs.get(&n.path) {
        Seen::Picture(b) => p.image(&b, r, 1.0),
        Seen::Loading => {}
        _ => {
            let w = r.right - r.left;
            p.fill(r, w * 0.28, fade(WHITE, 0.14));
            let letter = n.app.chars().take(1).collect::<String>().to_uppercase();
            p.text(&letter, r, Font::Semibold, w * 0.48, Align::Center, WHITE);
        }
    }
}

fn notes(p: &Painter, ui: &mut Ui, d: &Day, thumbs: &Thumbs, scroll: f32) {
    let off = match d.inbox {
        None => Some((
            tr("Notifikácie sú vypnuté"),
            tr("Ostro ich iba číta z Windows, ostávajú v tomto PC"),
            tr("Zapnúť"),
            Action::Notes,
        )),
        Some(i) if i.denied => Some((
            tr("Windows ich nedovolil čítať"),
            tr("Povoľ prístup k oznámeniam a zapni ich znova"),
            tr("Otvoriť"),
            Action::NotesPrivacy,
        )),
        Some(_) => None,
    };
    if let Some((title, text, name, a)) = off {
        empty(p, icons::BELL, title, text, 81.0, LILAC);
        return button(p, ui, rect((W - 104.0) / 2.0, 197.0, 104.0, 32.0), name, true, a);
    }
    let Some(inbox) = d.inbox.filter(|i| !i.list.is_empty()) else {
        let ready = d.inbox.is_some_and(|i| i.ready);
        let (title, text) =
            if ready { (tr("Žiadne notifikácie"), tr("Nové sa ukážu tu")) } else { (tr("Načítavam…"), "") };
        return empty(p, icons::BELL, title, text, 84.0, LILAC);
    };
    let r = rect(W - 104.0, 41.0, 80.0, 31.0);
    let hot = ui.hot(r, Action::NotesClear);
    p.text(tr("Vymazať"), r, Font::Semibold, 14.0, Align::Right, fade(WHITE, if hot { 1.0 } else { 0.62 }));
    let now = crate::clips::now();
    list(p, ui, inbox.list.len(), NOTE_LIST, scroll, |ui, i, r| {
        let n = &inbox.list[i];
        let hot = ui.hot(r, Action::Note(n.id));
        p.fill(r, ROUND_M, fade(WHITE, if hot { 0.13 } else { 0.07 }));
        app_icon(p, thumbs, n, rect(r.left + 11.0, r.top + 11.0, 32.0, 32.0));
        let line = |y: f32, w: f32, h: f32| rect(r.left + 55.0, r.top + y, w, h);
        p.text(&n.title, line(7.0, 340.0, 20.0), Font::Semibold, 14.5, Align::Left, WHITE);
        let body = if n.body.is_empty() { &n.app } else { &n.body };
        p.text(body, line(27.0, 450.0, 20.0), Font::Regular, 13.0, Align::Left, fade(WHITE, 0.66));
        if hot {
            cross(p, ui, r.right - 21.0, r.top + 18.0, Action::NoteRemove(n.id));
        } else {
            let t = if n.body.is_empty() || n.app == n.title {
                ago(n.at, now)
            } else {
                format!("{} · {}", n.app, ago(n.at, now))
            };
            let t_at = rect(r.right - 152.0, r.top + 7.0, 140.0, 20.0);
            p.text(&t, t_at, Font::Regular, 12.0, Align::Right, fade(WHITE, 0.55));
        }
    });
}

// --- Pripomienky ---

fn about(r: &Reminder, now: i64) -> String {
    let t = when(r.due, now);
    if r.repeat == Repeat::Never { t } else { format!("{t} · {}", r.repeat.name()) }
}

fn reminders(p: &Painter, ui: &mut Ui, d: &Day, scroll: f32, typing: bool) {
    let draft = plan::read(d.draft, d.now);
    let ok = draft.at.is_some_and(|t| t > d.now);
    let r = rect(X - 9.0, 82.0, CW - 78.0, 36.0);
    field(p, ui, r, icons::BELL, tr("Napríklad: zajtra 9:00 zubár"), d.draft, typing, 190.0, Action::Draft);
    if !d.draft.trim().is_empty() {
        let (text, c) = match draft.at {
            None => (tr("Kedy?").into(), ORANGE),
            Some(_) if !ok => (tr("Tento čas už bol").into(), ORANGE),
            Some(t) if draft.repeat == Repeat::Never => (when(t, d.now), rgb(0x9fd6b9)),
            Some(t) => (format!("{} · {}", when(t, d.now), draft.repeat.name()), rgb(0x9fd6b9)),
        };
        p.text(&text, rect(r.right - 196.0, 82.0, 182.0, 36.0), Font::Semibold, 12.5, Align::Right, c);
    }
    let add = rect(W - X - 71.0, 82.0, 80.0, 36.0);
    if ok {
        button(p, ui, add, tr("Pridať"), true, Action::RemindAdd);
    } else {
        p.fill(add, 18.0, fade(WHITE, 0.08));
        p.text(tr("Pridať"), add, Font::Semibold, 13.5, Align::Center, fade(WHITE, 0.4));
    }
    let mut x = X - 9.0;
    for (i, c) in CHIPS.map(tr).into_iter().enumerate() {
        let w = p.width(c, Font::Regular, 12.5) + 20.0;
        let r = rect(x, 126.0, w, 26.0);
        let hot = ui.hot(r, Action::Chip(i));
        p.fill(r, ROUND_M, fade(WHITE, if hot { 0.18 } else { 0.08 }));
        p.text(c, r, Font::Regular, 12.5, Align::Center, fade(WHITE, 0.8));
        x += w + 6.0;
    }
    if d.reminders.items.is_empty() {
        return empty(
            p,
            icons::BELL,
            tr("Žiadne pripomienky"),
            tr("Napíš hore, čo a kedy ti má Ostro pripomenúť"),
            169.0,
            LILAC,
        );
    }
    list(p, ui, d.reminders.items.len(), REMIND_LIST, scroll, |ui, i, r| {
        let m = &d.reminders.items[i];
        let rings = m.due <= d.now;
        let (x, y, k) = ui.at;
        let hot = ui.mouse.is_some_and(|(mx, my)| {
            let (mx, my) = ((mx - x) / k, (my - y) / k);
            mx >= r.left && mx < r.right && my >= r.top.max(REMIND_LIST.0) && my < r.bottom.min(REMIND_LIST.1)
        });
        p.fill(r, ROUND_M, if rings { fade(ORANGE, 0.24) } else { fade(WHITE, if hot { 0.11 } else { 0.07 }) });
        bubble(
            p,
            icons::BELL,
            rect(r.left + 9.0, r.top + 7.0, 28.0, 28.0),
            if rings { ORANGE } else { fade(WHITE, 0.14) },
        );
        let w = if rings { 250.0 } else { 440.0 };
        let line = |y: f32| rect(r.left + 48.0, r.top + y, w, 19.0);
        p.text(&m.text, line(3.0), Font::Semibold, 14.0, Align::Left, WHITE);
        p.text(&about(m, d.now), line(20.0), Font::Regular, 12.0, Align::Left, fade(WHITE, 0.62));
        if rings {
            answers(p, ui, m.id, r.right - 9.0, r.top + 6.0);
        } else {
            // Kríž je stále vidno, aby kliknuteľná plocha neskákala.
            cross(p, ui, r.right - 21.0, r.top + 21.0, Action::RemindRemove(m.id));
        }
    });
}

/// Odložiť a Hotovo, zarovnané k pravému okraju.
fn answers(p: &Painter, ui: &mut Ui, id: u64, right: f32, y: f32) {
    button(p, ui, rect(right - 76.0, y, 76.0, 30.0), tr("Hotovo"), true, Action::RemindDone(id));
    button(p, ui, rect(right - 200.0, y, 118.0, 30.0), tr("Odložiť 10 min"), false, Action::RemindSnooze(id));
}

// --- Kalendár ---

pub const MONTHS: [&str; 12] = [
    "Január",
    "Február",
    "Marec",
    "Apríl",
    "Máj",
    "Jún",
    "Júl",
    "August",
    "September",
    "Október",
    "November",
    "December",
];
const SHORT: [&str; 7] = ["po", "ut", "st", "št", "pi", "so", "ne"];
const CELL: (f32, f32) = (41.0, 27.0);

fn calendar(p: &Painter, ui: &mut Ui, d: &Day) {
    let (y, m) = d.month;
    let title = format!("{} {y}", tr(MONTHS[m as usize - 1]));
    p.text(&title, rect(X, 80.0, 200.0, 26.0), Font::Semibold, 16.5, Align::Left, WHITE);
    for (i, icon) in [icons::LEFT, icons::RIGHT].into_iter().enumerate() {
        let r = rect(X + 7.0 * CELL.0 - 62.0 + 32.0 * i as f32, 79.0, 28.0, 28.0);
        let hot = ui.hot(r, Action::Month(i == 1));
        p.fill(r, ROUND_S, fade(WHITE, if hot { 0.2 } else { 0.08 }));
        p.icon(icon, r.left + 14.0, r.top + 14.0, 14.0, 2.4, WHITE);
    }
    let start = days(y, m, 1);
    let shift = weekday(start) as i64;
    let today = d.now.div_euclid(DAY);
    for (i, name) in SHORT.map(tr).into_iter().enumerate() {
        let r = rect(X + CELL.0 * i as f32, 108.0, CELL.0, 16.0);
        p.text(name, r, Font::Regular, 11.5, Align::Center, fade(WHITE, 0.5));
    }
    for n in 0..month_len(y, m) {
        let (day, at) = (start + n, n + shift);
        let r = rect(X + CELL.0 * (at % 7) as f32 + 3.0, 125.0 + CELL.1 * (at / 7) as f32, CELL.0 - 6.0, CELL.1 - 2.0);
        let hot = ui.hot(r, Action::Pick(day));
        let (on, now) = (day == d.picked, day == today);
        if on {
            p.fill(r, ROUND_S, LIGHT);
        } else if hot || now {
            p.fill(r, ROUND_S, fade(WHITE, if hot { 0.18 } else { 0.1 }));
        }
        let c = match () {
            _ if on => DARK,
            _ if now => ORANGE,
            _ if at % 7 > 4 => fade(WHITE, 0.55),
            _ => fade(WHITE, 0.92),
        };
        let busy = d.reminders.items.iter().any(|r| r.on(day));
        let t = Rect { bottom: r.bottom - if busy { 4.0 } else { 0.0 }, ..r };
        p.text(&(n + 1).to_string(), t, Font::Semibold, 13.0, Align::Center, c);
        if busy {
            p.circle((r.left + r.right) / 2.0, r.bottom - 4.0, 1.8, ORANGE);
        }
    }

    let (x, w) = (345.0, W - X + 9.0 - 345.0);
    let (y, m, dd) = date(d.picked);
    let title = lang::date("{0} {1}. {2}.", (y, m, dd), weekday(d.picked));
    p.fill(rect(x - 12.0, 84.0, 1.0, 196.0), 0.5, fade(WHITE, 0.12));
    p.text(&title, rect(x, 80.0, w, 26.0), Font::Semibold, 16.5, Align::Left, WHITE);
    let mut here: Vec<_> = d.reminders.items.iter().filter(|r| r.on(d.picked)).collect();
    // Odložená pripomienka sa v deň, na ktorý pripadne, ráta podľa nového času.
    let time = |r: &Reminder| if r.due.div_euclid(DAY) == d.picked { r.due } else { r.first }.rem_euclid(DAY);
    here.sort_by_key(|r| time(r));
    const ROWS: usize = 5;
    let shown = if here.len() > ROWS { ROWS - 1 } else { here.len() };
    for (i, r) in here[..shown].iter().enumerate() {
        let y = 112.0 + 26.0 * i as f32;
        let t = format!("{}:{:02}", time(r) / 60, time(r) % 60);
        p.text(&t, rect(x, y, 44.0, 22.0), Font::Semibold, 13.0, Align::Left, ORANGE);
        p.text(&r.text, rect(x + 46.0, y, w - 46.0, 22.0), Font::Regular, 13.5, Align::Left, fade(WHITE, 0.9));
    }
    if here.len() > shown {
        let t = tf("a ďalšie: {}", &[&(here.len() - shown)]);
        p.text(&t, rect(x, 112.0 + 26.0 * shown as f32, w, 22.0), Font::Regular, 13.0, Align::Left, fade(WHITE, 0.55));
    }
    if here.is_empty() {
        p.text(tr("Nič naplánované"), rect(x, 112.0, w, 22.0), Font::Regular, 13.5, Align::Left, fade(WHITE, 0.55));
    }
    if d.picked >= today {
        button(p, ui, rect(x, 250.0, w, 32.0), tr("Pridať pripomienku"), false, Action::PickAdd);
    }
}

// --- Sústredenie ---

/// Zvyšok sa zaokrúhľuje nahor, aby začínal na 25:00 a nula znamenala koniec.
fn clock(d: Duration) -> String {
    crate::card::time(d.as_secs_f32().ceil())
}

pub fn long(min: u32) -> String {
    match (min / 60, min % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

fn day_count(n: usize) -> String {
    match n {
        1 => tr("1 deň").into(),
        2..=4 => tf("{} dni", &[&n]),
        _ => tf("{} dní", &[&n]),
    }
}

fn focus(p: &Painter, ui: &mut Ui, d: &Day) {
    let (cx, cy, r) = (92.0, 152.0, 58.0);
    let color = if d.run.is_some_and(|r| r.rest) { GREEN } else { VIOLET };
    let ring = |part: f32, c| {
        let n = (part * 90.0).ceil() as usize;
        let at = |i: usize| (part * i as f32 / n.max(1) as f32 * std::f32::consts::TAU).sin_cos();
        let pts: Vec<_> = (0..=n).map(at).map(|(s, c)| (cx + r * s, cy - r * c)).collect();
        p.line(&pts, 8.0, c);
    };
    ring(1.0, fade(WHITE, 0.12));
    let (left, label) = match d.run {
        None => (Duration::from_secs(d.len as u64 * 60), tr("pripravené")),
        Some(r) => (
            r.left(),
            if r.paused() {
                tr("pozastavené")
            } else if r.rest {
                tr("prestávka")
            } else {
                tr("sústredenie")
            },
        ),
    };
    if let Some(run) = d.run {
        ring((run.left().as_secs_f32() / run.total.as_secs_f32()).max(0.002), color);
    }
    p.text(&clock(left), rect(cx - 50.0, cy - 21.0, 100.0, 32.0), Font::Semibold, 25.0, Align::Center, WHITE);
    p.text(label, rect(cx - 50.0, cy + 10.0, 100.0, 18.0), Font::Regular, 11.5, Align::Center, fade(WHITE, 0.6));

    let x = 176.0;
    match d.run {
        None => {
            for (i, len) in LENGTHS.into_iter().enumerate() {
                let r = rect(x + 72.0 * (i % 2) as f32, 92.0 + 38.0 * (i / 2) as f32, 66.0, 32.0);
                button(p, ui, r, &format!("{len} min"), len == d.len, Action::FocusLen(len));
            }
            let r = rect(x, 176.0, 138.0, 36.0);
            let hot = ui.hot(r, Action::FocusStart(d.len));
            p.fill(r, 18.0, VIOLET);
            p.fill(r, 18.0, fade(WHITE, if hot { 0.14 } else { 0.0 }));
            p.text(tr("Začať"), r, Font::Semibold, 14.5, Align::Center, WHITE);
        }
        Some(run) => {
            let name = if run.paused() { tr("Pokračovať") } else { tr("Pozastaviť") };
            button(p, ui, rect(x, 113.0, 138.0, 36.0), name, true, Action::FocusPause);
            button(p, ui, rect(x, 157.0, 138.0, 36.0), tr("Ukončiť"), false, Action::FocusStop);
        }
    }

    // Posledných sedem dní, dnešok je vpravo.
    let (x, step) = (346.0, 32.0);
    let today = d.now.div_euclid(DAY);
    p.text(tr("Dnes"), rect(x, 84.0, 60.0, 20.0), Font::Regular, 13.0, Align::Left, fade(WHITE, 0.6));
    p.text(&long(d.stats.on(today)), rect(x, 101.0, 130.0, 26.0), Font::Semibold, 18.0, Align::Left, WHITE);
    let right = |y: f32, h: f32| rect(x + 104.0, y, 120.0, h);
    p.text(tr("Dni po sebe"), right(84.0, 20.0), Font::Regular, 13.0, Align::Right, fade(WHITE, 0.6));
    p.text(&day_count(d.stats.streak(today)), right(101.0, 26.0), Font::Semibold, 18.0, Align::Right, WHITE);
    let most = (0..7).map(|i| d.stats.on(today - i)).max().unwrap_or(0).max(30) as f32;
    for i in 0..7 {
        let day = today - 6 + i;
        let min = d.stats.on(day);
        let cx = x + step * i as f32 + step / 2.0;
        let h = (46.0 * min as f32 / most).max(3.0);
        let now = day == today;
        p.fill(
            rect(cx - 9.0, 200.0 - h, 18.0, h),
            4.0f32.min(h / 2.0),
            match min {
                0 => fade(WHITE, 0.14),
                _ if now => VIOLET,
                _ => fade(VIOLET, 0.6),
            },
        );
        if min > 0 {
            let t = rect(cx - 16.0, 200.0 - h - 16.0, 32.0, 14.0);
            p.text(&min.to_string(), t, Font::Regular, 11.0, Align::Center, fade(WHITE, 0.75));
        }
        let name = tr(SHORT[weekday(day)]);
        let t = rect(cx - 16.0, 203.0, 32.0, 16.0);
        p.text(name, t, Font::Regular, 11.5, Align::Center, fade(WHITE, if now { 1.0 } else { 0.55 }));
    }
}

// --- Ostrov ---

/// Čo ukazuje zavretý ostrov: najprv nevybavenú pripomienku, potom bežiaci časovač.
pub fn live<'a>(reminders: &'a Reminders, run: Option<&Run>, now: i64) -> Option<Pill<'a>> {
    if let Some(r) = reminders.ringing(now).next() {
        return Some(Pill { icon: icons::BELL, color: ORANGE, text: &r.text, clock: None });
    }
    run.map(|r| Pill {
        icon: if r.rest { icons::CUP } else { icons::TARGET },
        color: if r.rest { GREEN } else { VIOLET },
        text: if r.paused() {
            tr("Pozastavené")
        } else if r.rest {
            tr("Prestávka")
        } else {
            tr("Sústredenie")
        },
        clock: Some(clock(r.left())),
    })
}

pub const ALERT: (f32, f32) = (520.0, 92.0);

pub fn alert(p: &Painter, ui: &mut Ui, d: &Day, thumbs: &Thumbs) {
    let (w, h) = ALERT;
    let all = rect(0.0, 0.0, w, h);
    let icon = rect(30.0, 23.0, 46.0, 46.0);
    let title = |t: &str, w: f32| p.text(t, rect(92.0, 20.0, w, 28.0), Font::Semibold, 18.0, Align::Left, WHITE);
    let sub =
        |t: &str, w: f32| p.text(t, rect(92.0, 47.0, w, 22.0), Font::Regular, 13.5, Align::Left, fade(WHITE, 0.66));
    match d.alert {
        Some(Alert::Remind(id)) => {
            // Po „Hotovo“ už pripomienka nie je, karta sa práve zatvára.
            let Some(r) = d.reminders.get(*id) else { return };
            ui.hot(all, Action::Day(REMIND));
            bubble(p, icons::BELL, icon, ORANGE);
            title(&r.text, 190.0);
            let more = d.reminders.ringing(d.now).filter(|x| x.id != *id).count();
            let t = about(r, d.now);
            sub(&if more > 0 { tf("{} · čaká ešte {}", &[&t, &more]) } else { t }, 196.0);
            answers(p, ui, *id, w - 28.0, 31.0);
        }
        Some(Alert::Focus(rest)) => {
            ui.hot(all, Action::Day(FOCUS));
            let (icon_path, c) = if *rest { (icons::CUP, GREEN) } else { (icons::TARGET, VIOLET) };
            bubble(p, icon_path, icon, c);
            let today = long(d.stats.on(d.now.div_euclid(DAY)));
            let right = w - 28.0;
            if *rest {
                title(tr("Prestávka skončila"), 230.0);
                sub(&tf("Dnes sústredene {}", &[&today]), 230.0);
                button(
                    p,
                    ui,
                    rect(right - 118.0, 31.0, 118.0, 30.0),
                    tr("Sústrediť sa"),
                    true,
                    Action::FocusStart(d.len),
                );
            } else {
                title(tr("Hotovo, oddýchni si"), 220.0);
                sub(&tf("Dnes sústredene {}", &[&today]), 220.0);
                let a = Action::FocusRest;
                button(p, ui, rect(right - 124.0, 31.0, 124.0, 30.0), tr("Prestávka 5 min"), true, a);
                button(p, ui, rect(right - 200.0, 31.0, 70.0, 30.0), tr("Znova"), false, Action::FocusStart(d.len));
            }
        }
        Some(Alert::Note(n)) => {
            let hot = ui.hot(all, Action::Note(n.id));
            app_icon(p, thumbs, n, icon);
            p.text(&n.title, rect(92.0, 12.0, 270.0, 26.0), Font::Semibold, 16.5, Align::Left, WHITE);
            let app = rect(w - 150.0, 12.0, 120.0, 26.0);
            p.text(&n.app, app, Font::Regular, 12.5, Align::Right, fade(WHITE, 0.55));
            let c = fade(WHITE, if hot { 0.95 } else { 0.75 });
            p.text(&n.body, rect(92.0, 38.0, w - 124.0, 41.0), Font::Regular, 13.5, Align::Left, c);
        }
        Some(Alert::Heavy(t)) => {
            ui.hot(all, Action::Tasks);
            bubble(p, icons::GAUGE, icon, ORANGE);
            title(&t.name, 270.0);
            let part = |v: f32| format!("{:.0}", v * 100.0);
            let text = match t.cpu {
                Some(v) => tf("Už {} minút berie {} % procesora", &[&crate::tasks::LONG, &part(v)]),
                None => tf("Pamäť je plná na {} %, berie {}", &[&part(t.mem.1), &crate::browse::size(t.mem.0)]),
            };
            sub(&text, 280.0);
            button(p, ui, rect(w - 128.0, 31.0, 100.0, 30.0), tr("Zobraziť"), true, Action::Tasks);
        }
        Some(Alert::Agent(_)) | None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_for_time() {
        assert_eq!([0, 45, 60, 135].map(long), ["0 min", "45 min", "1 h", "2 h 15 min"]);
        assert_eq!([0, 1, 3, 5].map(day_count), ["0 dní", "1 deň", "3 dni", "5 dní"]);
        assert_eq!(clock(Duration::from_millis(1_499_300)), "25:00");
    }

    #[test]
    fn chips_are_understood() {
        let now = days(2026, 12, 22) * DAY + 720;
        let all = (0..lang::LANGS.len()).flat_map(|l| CHIPS.iter().enumerate().map(move |(i, c)| (l, i, c)));
        for (l, i, c) in all {
            let d = plan::read_in(l, lang::tr_in(l, c), now);
            assert!(d.text.is_empty() && d.at.is_some_and(|t| t > now), "{c}");
            assert_eq!(d.repeat != Repeat::Never, i >= 4, "{c}");
        }
    }
}
