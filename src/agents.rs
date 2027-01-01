//! AI agenti: kto pracuje, kto skončil a kto čaká na povolenie. Všetko je iba v pamäti.
use crate::card::{Action, Ui, W, empty, time};
use crate::day::{GREEN, LIGHT, ORANGE, VIOLET, bubble, button, cross, list};
use crate::gfx::*;
use crate::hook::{ANSWER, Answer, Kind, News};
use crate::icons;
use crate::lang::{tf, tr};
use crate::links::AGENTS;
use crate::pages::ago;
use crate::panels::{Pill, RED};
use crate::theme::*;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::UI::WindowsAndMessaging::{IsWindow, PostMessageW};

const MAX: usize = 20;
/// Agent, ktorý sa tak dlho neozval, asi skončil bez rozlúčky.
const SILENT: Duration = Duration::from_secs(30 * 60);
/// Kratšiu prácu človek sleduje sám, koniec sa mu nehlási.
const LONG: Duration = Duration::from_secs(20);
/// Hlásenie o nástroji ide na pozadí a môže dobehnúť až po konci práce.
const LATE: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Waits,
    Works,
    Failed,
    Stopped,
    Done,
}

/// Otázka na povolenie. Zahodením sa vráti agentovi, aby sa opýtal sám.
pub struct Ask {
    pub id: u64,
    /// Okno čakajúceho pomocného procesu.
    hwnd: isize,
    pub tool: String,
    pub text: String,
    pub whole: bool,
    at: Instant,
}

impl Ask {
    fn answer(&self, a: Answer) {
        if self.hwnd != 0 {
            unsafe { _ = PostMessageW(Some(HWND(self.hwnd as _)), ANSWER, WPARAM(a as usize), LPARAM(0)) };
        }
    }
}

impl Drop for Ask {
    fn drop(&mut self) {
        // Po skutočnej odpovedi už proces ďalšiu nečíta.
        self.answer(Answer::Later);
    }
}

pub struct Job {
    pub id: u64,
    agent: String,
    session: String,
    place: String,
    task: String,
    /// Čo práve robí alebo na čo čaká, po konci posledná správa.
    tool: String,
    text: String,
    pub state: State,
    /// Začiatok práce, po konci ako dlho trvala.
    since: Instant,
    took: Duration,
    at: Instant,
    pub asks: Vec<Ask>,
}

impl Job {
    fn name(&self) -> &str {
        AGENTS.iter().find(|a| a.id == self.agent).map_or(&self.agent, |a| a.name)
    }

    fn title(&self) -> &str {
        [&self.task, &self.place].into_iter().find(|s| !s.is_empty()).map_or(self.name(), |s| s)
    }

    /// Codex svoju vlastnú otázku ukáže, až keď sa Ostro vzdá, preto nesmie čakať dlho.
    fn patience(&self) -> Duration {
        Duration::from_secs(if self.agent == "codex" { 60 } else { 590 })
    }

    /// Otázky ostávajú na agenta, v zozname je ďalej vidno, na čo čaká.
    fn hand_back(&mut self) {
        if let Some(a) = self.asks.first() {
            (self.tool, self.text) = (a.tool.clone(), a.text.clone());
        }
        self.asks.clear();
    }

    fn set(&mut self, s: State, now: Instant) {
        let busy = |s| matches!(s, State::Works | State::Waits);
        if busy(s) && !busy(self.state) {
            self.since = now;
        } else if !busy(s) && busy(self.state) {
            self.took = now - self.since;
        }
        self.state = s;
    }
}

/// Čo si novinka žiada od ostrova.
#[derive(PartialEq, Debug)]
pub enum Tell {
    Nothing,
    /// Otázka na povolenie, na odpoveď sa čaká.
    Ask(u64),
    Wait(u64),
    Finish(u64),
}

#[derive(Default)]
pub struct Jobs {
    pub list: Vec<Job>,
    next: u64,
}

impl Jobs {
    fn id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// `hwnd` je okno procesu, ktorý čaká na odpoveď. Bez `may_ask` sa agent opýta sám.
    pub fn news(&mut self, n: News, hwnd: isize, may_ask: bool, now: Instant) -> Tell {
        let known = self.list.iter().position(|j| j.agent == n.agent && j.session == n.session);
        if n.kind == Kind::End {
            // Hotová práca v zozname ostane, aby bolo vidno, ako dopadla.
            if let Some(i) = known.filter(|&i| matches!(self.list[i].state, State::Works | State::Waits)) {
                self.list.remove(i);
            }
            return Tell::Nothing;
        }
        let i = match known {
            Some(i) => i,
            None if matches!(n.kind, Kind::Stopped) => return Tell::Nothing,
            None => {
                let id = self.id();
                let [tool, text, task] = [const { String::new() }; 3];
                let (agent, session, place) = (n.agent.clone(), n.session.clone(), n.place.clone());
                let took = Duration::ZERO;
                let asks = Vec::new();
                let state = State::Works;
                self.list.push(Job {
                    id,
                    agent,
                    session,
                    place,
                    task,
                    tool,
                    text,
                    state,
                    since: now,
                    took,
                    at: now,
                    asks,
                });
                self.list.len() - 1
            }
        };
        let ask_id = self.id();
        let j = &mut self.list[i];
        let ended = !matches!(j.state, State::Works | State::Waits);
        if n.kind == Kind::Busy && ended && (n.sub || now - j.at < LATE) {
            return Tell::Nothing;
        }
        j.at = now;
        if !n.place.is_empty() {
            j.place = n.place;
        }
        if !n.task.is_empty() {
            j.task = n.task;
        }
        let id = j.id;
        let kind = if n.kind == Kind::Ask && !may_ask { Kind::Wait } else { n.kind };
        let tell = match kind {
            Kind::Busy if !j.asks.is_empty() => Tell::Nothing,
            Kind::Work | Kind::Busy => {
                j.asks.clear();
                j.set(State::Works, now);
                (j.tool, j.text) = (n.tool, n.text);
                Tell::Nothing
            }
            Kind::Ask => {
                j.set(State::Waits, now);
                j.asks.push(Ask { id: ask_id, hwnd, tool: n.tool, text: n.text, whole: n.whole, at: now });
                Tell::Ask(id)
            }
            Kind::Wait => {
                let again = j.state == State::Waits && (&j.tool, &j.text) == (&n.tool, &n.text);
                j.set(State::Waits, now);
                (j.tool, j.text) = (n.tool, n.text);
                if again { Tell::Nothing } else { Tell::Wait(id) }
            }
            Kind::Done | Kind::Fail | Kind::Stopped | Kind::End => {
                j.asks.clear();
                j.set(
                    match kind {
                        Kind::Done => State::Done,
                        Kind::Fail => State::Failed,
                        _ => State::Stopped,
                    },
                    now,
                );
                (j.tool, j.text) = (String::new(), n.text);
                if !ended && kind != Kind::Stopped && j.took >= LONG { Tell::Finish(id) } else { Tell::Nothing }
            }
        };
        self.sort();
        tell
    }

    /// Čakajúci sú prví, potom pracujúci, v každej skupine naposledy aktívny.
    fn sort(&mut self) {
        let rank = |s| match s {
            State::Waits => 0,
            State::Works => 1,
            _ => 2,
        };
        self.list.sort_by_key(|j| (rank(j.state), std::cmp::Reverse(j.at)));
        self.list.truncate(MAX);
    }

    /// Raz za sekundu: otázky, na ktoré už niekto odpovedal v okne agenta, a agenti, ktorí sa odmlčali.
    pub fn tick(&mut self, now: Instant, alive: impl Fn(isize) -> bool) {
        for j in &mut self.list {
            let patience = j.patience();
            let before = j.asks.len();
            j.asks.retain(|a| alive(a.hwnd));
            if before > 0 && j.asks.is_empty() {
                j.set(State::Works, now);
            }
            // Po vypršaní sa agent pýta sám, teda stále čaká.
            if j.asks.first().is_some_and(|a| now - a.at >= patience) {
                j.hand_back();
            }
        }
        let busy = |j: &Job| matches!(j.state, State::Works | State::Waits);
        self.list.retain(|j| !busy(j) || !j.asks.is_empty() || now - j.at < SILENT);
        self.sort();
    }

    /// Otázka patrí agentovi Claude, teda sa dá riešiť v jeho appke.
    pub fn in_claude(&self, ask: u64) -> bool {
        self.list.iter().any(|j| j.agent == "claude" && j.asks.iter().any(|a| a.id == ask))
    }

    pub fn answer(&mut self, ask: u64, a: Answer, now: Instant) {
        for j in &mut self.list {
            if let Some(i) = j.asks.iter().position(|x| x.id == ask) {
                let q = j.asks.remove(i);
                q.answer(a);
                j.at = now;
                if a == Answer::Later {
                    (j.tool, j.text) = (q.tool.clone(), q.text.clone());
                } else if j.asks.is_empty() {
                    j.set(State::Works, now);
                }
            }
        }
    }

    pub fn get(&self, id: u64) -> Option<&Job> {
        self.list.iter().find(|j| j.id == id)
    }

    pub fn remove(&mut self, id: u64) {
        self.list.retain(|j| j.id != id);
    }

    /// Úloha, ktorá čaká na odpoveď priamo v ostrove.
    pub fn asking(&self) -> Option<u64> {
        self.list.iter().find(|j| !j.asks.is_empty()).map(|j| j.id)
    }

    pub fn waits(&self) -> bool {
        self.list.iter().any(|j| j.state == State::Waits)
    }

    pub fn active(&self) -> bool {
        self.list.iter().any(|j| matches!(j.state, State::Works | State::Waits))
    }

    /// Pre všetkých sa odpovie „nech sa agent opýta sám“.
    pub fn release(&mut self) {
        self.list.iter_mut().for_each(Job::hand_back);
    }

    /// Čo ukazuje zavretý ostrov.
    pub fn live(&self, state: State) -> Option<Pill<'_>> {
        let j = self.list.iter().find(|j| j.state == state)?;
        Some(match state {
            State::Waits => Pill { icon: icons::BOT, color: ORANGE, text: tr("Čaká na teba"), clock: None },
            _ => {
                let clock = Some(time(j.since.elapsed().as_secs_f32()));
                Pill { icon: icons::BOT, color: VIOLET, text: j.name(), clock }
            }
        })
    }
}

/// Ukáže okno appky Claude. CLI `claude.exe` v termináli vlastné okno nemá.
pub fn open_claude() {
    let claude = |p: &std::path::Path| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("claude.exe"));
    if let Some(w) = crate::sources::windows().into_iter().find(|w| claude(&w.2)) {
        crate::taskbar::raise(w.0);
    }
}

pub fn alive(hwnd: isize) -> bool {
    unsafe { IsWindow(Some(HWND(hwnd as _))).as_bool() }
}

// --- Stránka na karte ---

pub struct Page<'a> {
    pub jobs: &'a Jobs,
    /// Aspoň jeden agent je pripojený.
    pub linked: bool,
    /// Úloha, ktorú ukazuje upozornenie.
    pub alert: Option<&'a Job>,
}

pub const WHEEL: f32 = 116.0;
const ROW: f32 = 58.0;
const LIST: (f32, f32, f32) = (50.0, 282.0, ROW);

pub fn height(n: usize) -> f32 {
    if n == 0 { 212.0 } else { LIST.0 + ROW * n.clamp(2, 4) as f32 + 12.0 }
}

pub fn scroll_max(n: usize) -> f32 {
    n.saturating_sub(4) as f32 * ROW
}

fn look(s: State) -> (&'static str, Color) {
    match s {
        State::Waits => (icons::BOT, ORANGE),
        State::Works => (icons::BOT, VIOLET),
        State::Done => (icons::CHECK, GREEN),
        State::Failed => (icons::CLOSE, RED),
        State::Stopped => (icons::PAUSE, fade(WHITE, 0.2)),
    }
}

pub fn page(p: &Painter, ui: &mut Ui, d: &Page, scroll: f32) {
    let all = &d.jobs.list;
    if all.is_empty() {
        let (title, text) = if d.linked {
            (tr("Nikto nepracuje"), tr("Keď dáš agentovi prácu, objaví sa tu"))
        } else {
            (tr("AI agenti"), tr("Uvidíš, kto pracuje, skončil alebo čaká na teba"))
        };
        empty(p, icons::BOT, title, text, if d.linked { 66.0 } else { 47.0 }, rgb(0xb9acf0));
        if !d.linked {
            button(p, ui, rect((W - 104.0) / 2.0, 163.0, 104.0, 32.0), tr("Pripojiť"), true, Action::AgentSetup);
        }
        return;
    }
    let bottom = LIST.1.min(LIST.0 + ROW * all.len().max(2) as f32);
    list(p, ui, all.len(), (LIST.0, bottom, ROW), scroll, |ui, i, r| {
        let j = &all[i];
        let ask = j.asks.first();
        let (icon, color) = look(j.state);
        p.fill(r, ROUND_M, if j.state == State::Waits { fade(ORANGE, 0.2) } else { fade(WHITE, 0.07) });
        bubble(p, icon, rect(r.left + 11.0, r.top + 11.0, 32.0, 32.0), color);
        let line = |y: f32, w: f32| rect(r.left + 55.0, r.top + y, w, 20.0);
        p.text(j.title(), line(7.0, 330.0), Font::Semibold, 14.5, Align::Left, WHITE);
        let mut about = j.name().to_string();
        for s in [j.place.as_str(), ask.map_or(&j.tool, |a| &a.tool), ask.map_or(&j.text, |a| &a.text)] {
            // Keď úlohu nepoznáme, priečinok je už v nadpise.
            if !s.is_empty() && s != j.title() {
                about += &format!(" · {s}");
            }
        }
        p.text(&about, line(27.0, 345.0), Font::Regular, 13.0, Align::Left, fade(WHITE, 0.62));
        if ask.is_some() {
            let b = rect(r.right - 97.0, r.top + 12.0, 86.0, 30.0);
            return button(p, ui, b, tr("Zobraziť"), true, Action::AgentShow(j.id));
        }
        let state = match j.state {
            State::Waits => tr("Čaká na teba").into(),
            State::Works => tf("Pracuje {}", &[&time(j.since.elapsed().as_secs_f32())]),
            s => {
                let word = match s {
                    State::Done => tr("Hotovo"),
                    State::Failed => tr("Chyba"),
                    _ => tr("Prerušené"),
                };
                format!("{word} · {}", ago(0, j.at.elapsed().as_millis() as u64))
            }
        };
        let t = rect(r.right - 178.0, r.top + 17.0, 142.0, 20.0);
        p.text(&state, t, Font::Semibold, 12.5, Align::Right, fade(WHITE, 0.8));
        cross(p, ui, r.right - 19.0, r.top + 27.0, Action::AgentRemove(j.id));
    });
}

// --- Upozornenie ---

const ALERT_W: f32 = 520.0;
const COLUMNS: usize = 56;
const LINE: f32 = 18.0;

/// Príkaz natvrdo zalomený po rovnakých kusoch, aby z neho nič nevypadlo.
fn lines(text: &str) -> Vec<String> {
    let c: Vec<char> = text.chars().collect();
    c.chunks(COLUMNS).map(|l| l.iter().collect()).collect()
}

pub fn alert_size(j: &Job) -> (f32, f32) {
    let h = match j.asks.first() {
        Some(a) => 148.0 + LINE * lines(&a.text).len().max(1) as f32,
        None => 92.0,
    };
    (ALERT_W, h)
}

pub fn alert(p: &Painter, ui: &mut Ui, j: &Job) {
    let (w, h) = alert_size(j);
    ui.hot(rect(0.0, 0.0, w, h), Action::Tab(crate::card::AGENTS));
    let (icon, color) = look(j.state);
    bubble(p, icon, rect(30.0, 23.0, 46.0, 46.0), color);
    // Kde sa dá odpovedať iba v appke, má upozornenie vpravo tlačidlo, ktoré ju otvorí.
    let open = j.asks.is_empty() && j.state == State::Waits && j.agent == "claude";
    let tw = if open { w - 244.0 } else { w - 122.0 };
    let title = |t: &str| p.text(t, rect(92.0, 20.0, tw, 28.0), Font::Semibold, 18.0, Align::Left, WHITE);
    let sub = |t: &str| {
        p.text(t, rect(92.0, 47.0, tw, 22.0), Font::Regular, 13.5, Align::Left, fade(WHITE, 0.66));
    };
    if open {
        button(p, ui, rect(w - 144.0, 30.0, 116.0, 32.0), tr("Otvoriť appku"), true, Action::AgentOpen);
    }
    let Some(a) = j.asks.first() else {
        match j.state {
            State::Done => title(&tf("{} skončil", &[&j.name()])),
            State::Failed => title(&tf("{} skončil s chybou", &[&j.name()])),
            _ => title(&tf("{} čaká na teba", &[&j.name()])),
        }
        let more = match j.state {
            State::Done | State::Failed if !j.text.is_empty() => j.text.clone(),
            // Čo treba spraviť, je dôležitejšie než názov úlohy, ktorý by to mohol odtlačiť.
            State::Waits if !j.tool.is_empty() => format!("{} · {}", j.tool, j.title()),
            _ => j.title().to_string(),
        };
        return sub(&more);
    };
    title(&tf("{} žiada povolenie", &[&j.name()]));
    let mut about = a.tool.clone();
    if !j.place.is_empty() {
        about += &format!(" · {}", j.place);
    }
    if j.asks.len() > 1 {
        about += &(" · ".to_string() + &tf("ďalšie: {}", &[&(j.asks.len() - 1)]));
    }
    sub(&about);

    let all = lines(&a.text);
    let box_ = rect(28.0, 80.0, w - 56.0, LINE * all.len().max(1) as f32 + 12.0);
    p.fill(box_, ROUND_M, fade(WHITE, 0.08));
    let room = w - 56.0 - 24.0;
    let mut fits = a.whole && p.width(&a.tool, Font::Regular, 13.5) <= w - 122.0;
    for (i, l) in all.iter().enumerate() {
        // Široké znaky by mohli pretiecť cez okraj.
        fits &= p.width(l, Font::Mono, 13.0) <= room;
        let at = rect(40.0, 86.0 + LINE * i as f32, room, LINE);
        p.text(l, at, Font::Mono, 13.0, Align::Left, LIGHT);
    }
    let y = box_.bottom + 12.0;
    if fits {
        button(p, ui, rect(28.0, y, 104.0, 32.0), tr("Povoliť"), true, Action::AgentAnswer(a.id, Answer::Allow));
    } else {
        let t = tr("Celé to uvidíš iba v appke");
        p.text(t, rect(30.0, y, 190.0, 32.0), Font::Regular, 13.0, Align::Left, rgb(0xf0b878));
    }
    button(p, ui, rect(w - 256.0, y, 104.0, 32.0), tr("Zamietnuť"), false, Action::AgentAnswer(a.id, Answer::Deny));
    button(
        p,
        ui,
        rect(w - 144.0, y, 116.0, 32.0),
        tr("Riešiť v appke"),
        false,
        Action::AgentAnswer(a.id, Answer::Later),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(kind: Kind) -> News {
        let [agent, session, place, task, tool, text] = ["claude", "s", "notch", "", "", ""].map(String::from);
        News { agent, session, kind, place, task, tool, text, whole: true, sub: false }
    }

    #[test]
    fn one_run() {
        let (mut j, t) = (Jobs::default(), Instant::now());
        let s = Duration::from_secs;
        assert_eq!(j.news(News { task: "Úloha".into(), ..n(Kind::Work) }, 0, true, t), Tell::Nothing);
        assert_eq!(j.news(n(Kind::Work), 0, true, t + s(5)), Tell::Nothing);
        assert_eq!((j.list[0].title(), j.list[0].since), ("Úloha", t));
        let Tell::Finish(_) = j.news(n(Kind::Done), 0, true, t + s(30)) else { panic!() };
        assert_eq!((j.list[0].state, j.list[0].took), (State::Done, s(30)));
        // Oneskorený nástroj ani pomocník hotovú prácu neobnovia, ďalší nástroj áno.
        j.news(n(Kind::Busy), 0, true, t + s(31));
        j.news(News { sub: true, ..n(Kind::Busy) }, 0, true, t + s(90));
        assert_eq!(j.list[0].state, State::Done);
        j.news(n(Kind::End), 0, true, t + s(91));
        assert_eq!(j.list.len(), 1);
        j.news(n(Kind::Busy), 0, true, t + s(95));
        assert_eq!((j.list[0].state, j.list[0].since), (State::Works, t + s(95)));
        assert_eq!(j.news(n(Kind::Done), 0, true, t + s(97)), Tell::Nothing);
        j.news(n(Kind::Work), 0, true, t + s(99));
        j.tick(t + s(99) + SILENT, |_| true);
        assert!(j.list.is_empty());
    }

    #[test]
    fn asking() {
        let (mut j, t) = (Jobs::default(), Instant::now());
        let ask = |j: &mut Jobs, text: &str, may| {
            j.news(News { tool: "Spustiť príkaz".into(), text: text.into(), ..n(Kind::Ask) }, 0, may, t)
        };
        let Tell::Ask(id) = ask(&mut j, "a", true) else { panic!() };
        ask(&mut j, "b", true);
        assert_eq!((j.asking(), j.list[0].asks.len()), (Some(id), 2));
        // Súbežný nástroj otázku nezruší.
        j.news(n(Kind::Busy), 0, true, t);
        assert_eq!(j.list[0].state, State::Waits);
        let first = j.list[0].asks[0].id;
        j.answer(first, Answer::Allow, t);
        assert_eq!((j.list[0].asks[0].text.as_str(), j.list[0].state), ("b", State::Waits));
        // Staré číslo otázky už nič neschváli.
        j.answer(first, Answer::Allow, t);
        assert_eq!(j.list[0].asks.len(), 1);
        // Odpovedal v okne agenta.
        j.tick(t, |_| false);
        assert_eq!((j.asking(), j.list[0].state), (None, State::Works));
        // Vypršalo: agent sa pýta sám, takže stále čaká.
        ask(&mut j, "c", true);
        j.tick(t + Duration::from_secs(600), |_| true);
        assert_eq!((j.asking(), j.waits()), (None, true));
        // Vypnuté schvaľovanie a tá istá otázka dvakrát.
        j.news(n(Kind::Done), 0, true, t);
        assert_eq!(ask(&mut j, "d", false), Tell::Wait(id));
        assert_eq!(ask(&mut j, "d", false), Tell::Nothing);
        assert_eq!(j.asking(), None);
    }

    #[test]
    fn command_is_never_cut() {
        let long: String = ('a'..='z').cycle().take(crate::hook::SHOWN).collect();
        assert_eq!(lines(&long).concat(), long);
        assert!(148.0 + LINE * lines(&long).len() as f32 <= 240.0);
    }
}
