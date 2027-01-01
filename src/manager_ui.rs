//! Kreslenie správcu súborov a ikony súborov.
use crate::bin;
use crate::browse::*;
use crate::card::{Action, Ui};
use crate::find::{self, Seek};
use crate::gfx::*;
use crate::lang::{tf, tr};
use crate::manager::view::Preview;
use crate::manager::work::{self, Do, USES};
use crate::manager::{Act, COMMANDS, Edit, Goal, Manager, commands, same};
use crate::theme::*;
use crate::{archive, icons, picture, remote};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows::Win32::System::WindowsProgramming::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetSystemMetrics, HICON, PostMessageW, SM_CXICON};
use windows::core::{HSTRING, Interface, Result, w};

/// Výška riadka a horného pruhu s tlačidlami okna.
pub const ROW: f32 = 28.0;
/// Dlaždica mriežky: najmenšia šírka a výška.
pub const TILE: (f32, f32) = (118.0, 122.0);
/// Miesto na náhľad v dlaždici.
const PICTURE: (f32, f32) = (96.0, 72.0);
pub const TOP: f32 = 44.0;
/// Riadok s tlačidlami akcií pod horným pruhom.
const CMD: f32 = 42.0;
const SIDE: f32 = 200.0;
/// V užšom okne by bočný panel zobral miesto zoznamom.
const SIDE_FROM: f32 = 760.0;
pub const GAP: f32 = 8.0;
/// Spodný pruh výberu súboru a miesto pre priebeh.
pub const BAR: f32 = 40.0;
const TEXT: f32 = 13.0;

/// Kde sú časti jedného panela.
pub struct Place {
    pub all: Rect,
    pub tabs: Rect,
    pub path: Rect,
    pub head: Rect,
    pub list: Rect,
    pub foot: Rect,
}

fn place(r: Rect) -> Place {
    let row = |top: f32, h: f32, side: f32| Rect {
        left: r.left + side,
        top: r.top + top,
        right: r.right - side,
        bottom: r.top + top + h,
    };
    Place {
        all: r,
        tabs: row(6.0, 30.0, 6.0),
        path: row(42.0, 32.0, 8.0),
        head: row(78.0, 26.0, 8.0),
        list: Rect { left: r.left + 1.0, top: r.top + 106.0, right: r.right - 1.0, bottom: r.bottom - 28.0 },
        foot: Rect { left: r.left + 14.0, top: r.bottom - 27.0, right: r.right - 14.0, bottom: r.bottom - 1.0 },
    }
}

/// Pole hľadania v hornom pruhu. Za ním ostáva kúsok, za ktorý sa dá okno ťahať.
fn search(w: f32) -> Rect {
    let wide = if w >= 900.0 { 190.0 } else { 36.0 };
    let right = w - 3.0 * 46.0 - 24.0;
    Rect { left: right - wide, top: 6.0, right, bottom: 38.0 }
}

/// Stĺpce podľa šírky zoznamu: druh, ľavý okraj, šírka. Úzky zoznam má iba názov a veľkosť.
fn columns(w: f32) -> Vec<(By, f32, f32)> {
    let mut right = w - 18.0;
    let mut take = |width: f32| {
        right -= width;
        right
    };
    let time = (w >= 430.0).then(|| (By::Time, take(124.0), 118.0));
    let size = (By::Size, take(84.0), 70.0);
    let ext = (w >= 540.0).then(|| (By::Ext, take(64.0), 56.0));
    let mut all = vec![(By::Name, 38.0, right - 46.0)];
    all.extend(ext.into_iter().chain([size]).chain(time));
    all
}

fn name(by: By) -> &'static str {
    match by {
        By::Name => tr("Názov"),
        By::Ext => tr("Typ"),
        By::Size => tr("Veľkosť"),
        By::Time => tr("Zmenené"),
    }
}

/// Čím sa riadok porovnania líši a na ktorú stranu by šiel.
fn difference(tag: u32) -> (&'static str, &'static str) {
    match tag {
        find::LEFT => (icons::RIGHT, tr("iba vľavo")),
        find::LEFT_NEWER => (icons::RIGHT, tr("novší vľavo")),
        find::RIGHT => (icons::LEFT, tr("iba vpravo")),
        find::RIGHT_NEWER => (icons::LEFT, tr("novší vpravo")),
        _ => ("", tr("rozdielny")),
    }
}

/// Výška riadka v ukážke premenovania.
const NAME: f32 = 21.0;

/// Položky vedľa seba, čo sa nezmestí, ide do ďalšieho riadka. Vráti posun doprava a číslo riadka.
fn flow(sizes: &[f32], room: f32) -> Vec<(f32, f32)> {
    let (mut x, mut row) = (0.0, 0.0);
    let one = |s: &f32| {
        if x > 0.0 && x + s > room {
            (x, row) = (0.0, row + 1.0);
        }
        let at = (x, row);
        x += s + 8.0;
        at
    };
    sizes.iter().map(one).collect()
}

pub fn hot(ui: &mut Ui, r: Rect, a: Act) -> bool {
    ui.hot(r, Action::Files(a))
}

/// Tlačidlo s ikonou, stred v (`x`, `y`).
pub fn button(p: &Painter, ui: &mut Ui, icon: &'static str, (x, y): (f32, f32), on: bool, a: Act) {
    let r = rect(x - 15.0, y - 15.0, 30.0, 30.0);
    let over = on && hot(ui, r, a);
    p.fill(r, ROUND_S, fade(WHITE, if over { 0.13 } else { 0.0 }));
    p.icon(icon, x, y, 17.0, 1.9, fade(WHITE, if on { 0.85 } else { 0.25 }));
}

/// Minimalizovať, maximalizovať a zavrieť v hornom pruhu.
pub fn window_buttons(p: &Painter, ui: &mut Ui, w: f32, max: bool) {
    let (x, y) = (w - 3.0 * 46.0, TOP / 2.0);
    let square = if max { icons::SQUARES } else { icons::SQUARE };
    for (i, (icon, a)) in
        [(icons::MINUS, Act::Min), (square, Act::Max), (icons::CLOSE, Act::Close)].into_iter().enumerate()
    {
        let r = rect(x + 46.0 * i as f32, 0.0, 46.0, TOP);
        let over = hot(ui, r, a);
        let red = a == Act::Close;
        p.fill(r, 0.0, if over && red { rgb(0xc42b1c) } else { fade(WHITE, if over { 0.13 } else { 0.0 }) });
        // Biela, ktorú vlastný vzhľad neprefarbí, na červenej musí byť čitateľná.
        let c = if over && red { rgb(0xfefefe) } else { fade(WHITE, 0.85) };
        p.icon(icon, r.left + 23.0, y, 14.0, 1.9, c);
    }
}

/// Tlačidlo v riadku akcií. Prázdny názov = iba ikona.
struct Command {
    icon: &'static str,
    name: &'static str,
    key: &'static str,
    act: Act,
    /// Prepínač zoznam/mriežka: zapnutá polovica sa nedá stlačiť, inak by prepla späť.
    on_click_when_on: bool,
}

impl Command {
    fn new(icon: &'static str, name: &'static str, key: &'static str, act: Act, named: bool) -> Self {
        let (name, key) = if named && !name.is_empty() { (tr(name), key) } else { ("", "") };
        Self { icon, name, key, act, on_click_when_on: false }
    }

    fn width(&self, p: &Painter) -> f32 {
        let name = if self.name.is_empty() { 0.0 } else { p.width(self.name, Font::Regular, 12.5) + 7.0 };
        let key = if self.key.is_empty() { 0.0 } else { p.width(self.key, Font::Regular, 10.5) + 4.0 };
        34.0 + name + key
    }
}

/// Ikona príkazu v ponuke, podľa jeho skratky.
fn icon_of(key: &str) -> Option<&'static str> {
    Some(match key {
        "Enter" => icons::OPEN,
        "F2" | "F4" | "Ctrl+M" => icons::TEXT,
        "Ctrl+C" | "Ctrl+Shift+C" => icons::CLIPBOARD,
        "Ctrl+V" | "Ctrl+X" | "F5" | "F6" => icons::PAGE,
        "F7" => icons::FOLDER,
        "F8" | "Shift+F8" | "Ctrl+Shift+E" => icons::TRASH,
        "F3" => icons::EYE,
        "Alt+F7" | "Ctrl+F" => icons::SEARCH,
        "Ctrl+P" | "Ctrl+D" => icons::PIN,
        "Alt+Enter" => icons::INFO,
        "Ctrl+R" | "Ctrl+Z" | "Ctrl+Shift+R" => icons::RELOAD,
        "" => icons::DOTS,
        _ => return None,
    })
}

impl Manager {
    /// Bočný panel a oba zoznamy v jednotkách návrhu.
    pub fn places(&self) -> (Option<Rect>, [Option<Place>; 2]) {
        let (w, h) = (self.size.0 as f32 / self.k, self.size.1 as f32 / self.k);
        let bottom = h - if self.pick.is_some() { BAR } else { GAP };
        let side = (self.side && w >= SIDE_FROM).then_some(Rect { left: GAP, top: TOP, right: SIDE, bottom });
        let left = side.map_or(GAP, |s| s.right + GAP);
        let all = Rect { left, top: TOP + CMD, right: w - GAP, bottom };
        if !self.dual {
            // Jeden panel má cestu v hornom pruhu, zoznam tak začína o riadok vyššie.
            let mut at = place(all);
            let right = search(w).left - 8.0;
            at.path = Rect { left: left.max(154.0), top: 6.0, right, bottom: 38.0 };
            at.head.top -= 36.0;
            at.head.bottom -= 36.0;
            at.list.top -= 36.0;
            return (side, [Some(at), None]);
        }
        let half = (all.right - left - GAP) / 2.0;
        let one = |x: f32| Some(place(Rect { left: x, right: x + half, ..all }));
        (side, [one(left), one(left + half + GAP)])
    }

    /// Plocha v celých pixeloch: vľavo, hore, šírka, výška.
    pub fn pixels(&self, r: Rect) -> (u32, u32, u32, u32) {
        let px = |v: f32| (v * self.k).round().max(0.0) as u32;
        let (l, t) = (px(r.left), px(r.top));
        (l, t, px(r.right).saturating_sub(l).max(1), px(r.bottom).saturating_sub(t).max(1))
    }

    /// Držadlo posuvníka v pixeloch: horný okraj a výška. `None`, keď sa zmestí všetko.
    pub fn thumb(&self, pane: usize) -> Option<(f32, f32)> {
        let at = self.places().1[pane].as_ref().map(|p| self.pixels(p.list))?;
        let (t, view) = (self.panes[pane].tab(), at.3 as f64);
        let max = t.scroll_max(self.row(), view);
        let h = (view * view / (max + view)).max(34.0 * self.k as f64).min(view);
        (max > 0.0).then(|| ((at.1 as f64 + (view - h) * t.shown_top() as f64 / max) as f32, h as f32))
    }

    pub fn render(&mut self) -> Result<()> {
        self.fit();
        // Kreslenie číta celý stav, mení iba klikateľné plochy a pripravené pásy.
        let mut ui = std::mem::take(&mut self.ui);
        let mut strips = [0, 1].map(|i| std::mem::take(&mut self.panes[i].strip));
        let mut look = self.look.take();
        ui.hits.clear();
        ui.at = (0.0, 0.0, self.k);
        let r = self.draw(&mut ui, &mut strips, look.as_mut());
        (self.ui, self.look) = (ui, look);
        for (p, s) in self.panes.iter_mut().zip(strips) {
            p.strip = s;
        }
        r
    }

    fn draw(&self, ui: &mut Ui, strips: &mut [Strip; 2], mut look: Option<&mut Preview>) -> Result<()> {
        let (side, places) = self.places();
        let ready = self.surf.painter(&self.g);
        ready.wear(Some(&self.th));
        if let Some(l) = &mut look {
            l.prepare(&ready, self.view_size(l), self.k, &self.th)?;
        }
        self.icons.begin();
        for (i, s) in strips.iter_mut().enumerate() {
            // Pod náhľadom zoznamy nevidno.
            if let Some(at) = places[i].as_ref().filter(|_| look.is_none() && self.pc.is_none()) {
                let (_, _, w, h) = self.pixels(at.list);
                s.update(&ready, (w, h), self.panes[i].tab().shown_top(), |from, to, zero| {
                    self.rows(&ready, i, from, to, zero)
                })?;
            }
        }
        self.icons.end();

        let p = self.surf.begin(&self.g);
        p.place(0.0, 0.0, self.k);
        let (w, h) = (self.size.0 as f32 / self.k, self.size.1 as f32 / self.k);
        p.fill(rect(0.0, 0.0, w, h), 0.0, fade(self.th.bg, self.alpha()));
        p.wear(Some(&self.th));
        let mouse = ui.mouse;
        if self.covered() {
            // Pod otázkou sa nič nezvýrazňuje, klik by tam nič nespravil.
            ui.mouse = None;
        }
        if let Some(l) = look {
            self.draw_view(&p, ui, l, w);
        } else {
            self.top(&p, ui, w);
            self.commands_row(&p, ui, side.map_or(GAP, |s| s.right + GAP), w);
            if let Some(r) = side {
                self.sidebar(&p, ui, r);
            }
            if self.pc.is_some() {
                // Stránka zaberie miesto oboch panelov.
                let all: Vec<Rect> = places.iter().flatten().map(|at| at.all).collect();
                if let (Some(a), Some(b)) = (all.first(), all.last()) {
                    self.draw_pc(&p, ui, Rect { right: b.right, ..*a });
                }
            } else {
                for (i, at) in places.iter().enumerate() {
                    if let Some(at) = at {
                        self.pane(&p, ui, i, at, &strips[i]);
                    }
                }
                if let Some(at) = self.popup.as_ref().and_then(|x| places[x.pane].as_ref()) {
                    self.popup(&p, ui, at);
                }
                self.hints(&p, ui, &places);
            }
            match &self.pick {
                Some(pick) => self.pick_bar(&p, ui, pick, w, h),
                None => self.bar(&p, ui, w, h),
            }
        }
        ui.mouse = mouse;
        self.context_menu(&p, ui, w, h);
        self.question(&p, ui, w, h);
        self.palette(&p, ui, w, h);
        self.surf.end(1)
    }

    /// Horný pruh: navigácia, pri jednom paneli aj cesta, hľadanie a tlačidlá okna.
    fn top(&self, p: &Painter, ui: &mut Ui, w: f32) {
        let t = self.panes[self.active].tab();
        let y = TOP / 2.0;
        button(p, ui, icons::SIDEBAR, (26.0, y), true, Act::Side);
        button(p, ui, icons::LEFT, (66.0, y), t.can(true), Act::Back);
        button(p, ui, icons::RIGHT, (98.0, y), t.can(false), Act::Forward);
        button(p, ui, icons::UP, (130.0, y), t.path.parent().is_some(), Act::Up);
        let r = search(w);
        let over = hot(ui, r, Act::Find);
        p.fill(r, ROUND_S * self.th.round, fade(WHITE, if over { 0.12 } else { 0.07 }));
        p.icon(icons::SEARCH, r.left + 18.0, y, 15.0, 1.9, fade(WHITE, 0.7));
        if r.right - r.left > 100.0 {
            let t = Rect { left: r.left + 34.0, ..r };
            p.text(tr("Hľadať"), t, Font::Regular, TEXT, Align::Left, fade(WHITE, 0.55));
        }
        window_buttons(p, ui, w, self.max);
    }

    /// Tlačidlo s ikonou, názvom a klávesom. Vráti pravý okraj.
    fn tool(&self, p: &Painter, ui: &mut Ui, c: &Command, x: f32, on: bool) -> f32 {
        let r = rect(x, TOP + 3.0, c.width(p), 32.0);
        let over = !(on && c.on_click_when_on) && hot(ui, r, c.act);
        let back = if on { fade(self.th.accent, 0.24) } else { fade(WHITE, if over { 0.11 } else { 0.0 }) };
        p.fill(r, ROUND_S * self.th.round, back);
        self.aimed(p, r, c.act);
        p.icon(c.icon, x + 17.0, TOP + 19.0, 16.0, 1.8, fade(WHITE, 0.85));
        let mut left = x + 31.0;
        if !c.name.is_empty() {
            let n = p.width(c.name, Font::Regular, 12.5) + 4.0;
            p.text(c.name, rect(left, r.top, n, 32.0), Font::Regular, 12.5, Align::Left, fade(WHITE, 0.92));
            left += n + 3.0;
        }
        if !c.key.is_empty() {
            p.text(c.key, rect(left, r.top + 1.0, 24.0, 30.0), Font::Regular, 10.5, Align::Left, fade(WHITE, 0.45));
        }
        r.right
    }

    /// Riadok pod horným pruhom: vľavo práca so súbormi, vpravo zobrazenie.
    fn commands_row(&self, p: &Painter, ui: &mut Ui, left: f32, w: f32) {
        let work = [
            (icons::PLUS, "Nový priečinok", "F7", Do::Folder),
            (icons::CLIPBOARD, "Kopírovať", "F5", Do::Copy),
            (icons::OPEN, "Presunúť", "F6", Do::Move),
            (icons::TEXT, "Premenovať", "F2", Do::Rename),
            (icons::TRASH, "Zmazať", "F8", Do::Bin),
            (icons::EYE, "Náhľad", "F3", Do::View),
            (icons::PAGE, "Upraviť", "F4", Do::Edit),
        ];
        // Na úzkom okne ostanú iba ikony: najprv stratia názov zobrazenia, potom aj akcie.
        let build = |names: bool, views: bool| {
            let work: Vec<Command> = work
                .iter()
                .filter(|_| self.pc.is_none())
                .map(|&(icon, name, key, a)| Command::new(icon, name, key, Act::Work(a), names))
                .collect();
            let view: Vec<(Command, bool)> = [
                (icons::EYE, "Skryté", Act::Hidden, self.hidden, true),
                (icons::TEXT, "Zoznam", Act::Grid, !self.grid, false),
                (icons::GRID, "Mriežka", Act::Grid, self.grid, false),
                (icons::PANES, "Dva panely", Act::Dual, self.dual, true),
                (icons::DOTS, "", Act::Palette, false, true),
            ]
            .into_iter()
            .map(|(icon, name, a, on, again)| {
                let mut c = Command::new(icon, name, "", a, views);
                c.on_click_when_on = !again;
                (c, on)
            })
            .collect();
            (work, view)
        };
        let room = w - GAP - left;
        let mut set = build(true, true);
        for (names, views) in [(true, false), (false, false)] {
            let used: f32 = set.0.iter().map(|c| c.width(p) + 2.0).sum::<f32>()
                + set.1.iter().map(|c| c.0.width(p) + 2.0).sum::<f32>();
            if used <= room {
                break;
            }
            set = build(names, views);
        }
        let mut x = left;
        for c in &set.0 {
            x = self.tool(p, ui, c, x, false) + 2.0;
        }
        let used: f32 = set.1.iter().map(|c| c.0.width(p) + 2.0).sum();
        let mut x = (w - GAP - used).max(x);
        for (c, on) in &set.1 {
            x = self.tool(p, ui, c, x, *on) + 2.0;
        }
    }

    /// Názov a ikona priečinka v obľúbených.
    fn star_name(&self, p: &Path) -> (String, &'static str) {
        match self.known.iter().find(|k| same(&k.0, p)) {
            Some(k) => (tr(k.1).into(), k.2),
            None if remote::is(p) => (label(p), icons::GLOBE),
            None => (label(p), icons::FOLDER),
        }
    }

    fn sidebar(&self, p: &Painter, ui: &mut Ui, r: Rect) {
        let here = &self.panes[self.active].tab().path;
        let w = r.right - r.left;
        let mut y = r.top;
        let title = |t: &str, y: f32| {
            let r = rect(r.left + 12.0, y, w - 20.0, 26.0);
            p.text(t, r, Font::Semibold, 11.5, Align::Left, fade(WHITE, 0.45));
        };
        let mut line = |icon, text: &str, y: f32, h: f32, on: bool, a: Act| {
            let r = rect(r.left, y, w - 4.0, h);
            let over = hot(ui, r, a);
            let c = if on { fade(self.th.accent, 0.22) } else { fade(WHITE, if over { 0.08 } else { 0.0 }) };
            p.fill(r, ROUND_S * self.th.round, c);
            self.aimed(p, r, a);
            p.icon(icon, r.left + 20.0, y + 15.0, 17.0, 1.7, if on { self.th.accent } else { fade(WHITE, 0.7) });
            let t = rect(r.left + 38.0, y, w - 42.0 - if over { 26.0 } else { 6.0 }, 30.0);
            p.text(text, t, Font::Regular, TEXT, Align::Left, fade(WHITE, 0.92));
            over
        };
        let mut remove = None;
        line(icons::DESKTOP, tr("Tento počítač"), y, 30.0, self.pc.is_some(), Act::Pc);
        y += 31.0;
        line(icons::TRASH, bin::label(), y, 30.0, self.pc.is_none() && bin::is(here), Act::Trash);
        y += 39.0;
        title(tr("Obľúbené"), y);
        y += 26.0;
        // Disky majú prednosť, na nízkom okne sa neukážu posledné obľúbené.
        // Priečinok, v ktorom som a v paneli ešte nie je.
        let add = self.pc.is_none() && !bin::is(here) && !self.stars().iter().any(|s| same(s, here));
        let room = r.bottom - 34.0 - 46.0 * self.drives.len() as f32 - if add { 31.0 } else { 0.0 };
        for (i, path) in self.stars().iter().enumerate() {
            if y + 30.0 > room {
                break;
            }
            let (name, icon) = self.star_name(path);
            if line(icon, &name, y, 30.0, same(path, here), Act::Fav(i)) {
                remove = Some((i, y + 15.0));
            }
            y += 31.0;
        }
        if add {
            line(icons::PLUS, tr("Pridať tento priečinok"), y, 30.0, false, Act::Star(self.active));
            y += 31.0;
        }
        y += 8.0;
        title(tr("Disky"), y);
        y += 26.0;
        for (i, d) in self.drives.iter().enumerate() {
            if y + 44.0 > r.bottom {
                break;
            }
            line(icons::DRIVE, &d.name, y, 44.0, same(&d.path, here), Act::Drive(i));
            let bar = rect(r.left + 38.0, y + 32.0, w - 58.0, 4.0);
            p.fill(bar, 2.0, fade(WHITE, 0.14));
            let used = 1.0 - d.free as f32 / d.total.max(1) as f32;
            let c = if used > 0.9 { rgb(0xe5484d) } else { self.th.accent };
            p.fill(Rect { right: bar.left + (bar.right - bar.left) * used, ..bar }, 2.0, c);
            y += 46.0;
        }
        if let Some((i, y)) = remove {
            let r = rect(r.right - 30.0, y - 11.0, 22.0, 22.0);
            let over = hot(ui, r, Act::FavRemove(i));
            p.icon(icons::CLOSE, r.left + 11.0, y, 12.0, 2.2, fade(WHITE, if over { 1.0 } else { 0.5 }));
        }
    }

    fn pane(&self, p: &Painter, ui: &mut Ui, i: usize, at: &Place, strip: &Strip) {
        let on = i == self.active;
        let radius = ROUND_M * self.th.round;
        p.fill(at.all, radius, fade(WHITE, if on { 0.05 } else { 0.03 }));
        let edge = if on && self.dual { fade(self.th.accent, 0.6) } else { fade(WHITE, 0.08) };
        p.stroke(at.all, radius, 1.0, edge);
        self.tabs(p, ui, i, at.tabs, on);
        self.path(p, ui, i, at.path);
        self.head(p, ui, i, at);
        self.list(p, ui, i, at, strip);
        self.foot(p, ui, i, at.foot);
    }

    fn tabs(&self, p: &Painter, ui: &mut Ui, i: usize, r: Rect, active: bool) {
        let pane = &self.panes[i];
        let n = pane.tabs.len();
        let w = ((r.right - r.left - 34.0) / n as f32).min(190.0);
        for (t, tab) in pane.tabs.iter().enumerate() {
            let c = rect(r.left + w * t as f32, r.top, w - 3.0, 30.0);
            let (front, over) = (t == pane.cur, hot(ui, c, Act::Tab(i, t)));
            let a = if front { 0.13 } else { 0.06 * f32::from(u8::from(over)) };
            p.fill(c, ROUND_S * self.th.round, fade(WHITE, a));
            self.aimed(p, c, Act::Tab(i, t));
            let cross = n > 1 && (front || over) && w > 60.0;
            let text = rect(c.left + 12.0, c.top, w - if cross { 40.0 } else { 24.0 }, 30.0);
            let font = if front { Font::Semibold } else { Font::Regular };
            let light = if front && active { 1.0 } else { 0.65 };
            p.text(&tab.label(), text, font, 12.5, Align::Left, fade(WHITE, light));
            if cross {
                let x = rect(c.right - 25.0, c.top + 5.0, 20.0, 20.0);
                let over = hot(ui, x, Act::TabClose(i, t));
                p.fill(x, 6.0, fade(WHITE, if over { 0.16 } else { 0.0 }));
                p.icon(icons::CLOSE, x.left + 10.0, x.top + 10.0, 11.0, 2.3, fade(WHITE, 0.7));
            }
        }
        button(p, ui, icons::PLUS, (r.left + w * n as f32 + 15.0, r.top + 15.0), true, Act::TabNew(i));
    }

    fn path(&self, p: &Painter, ui: &mut Ui, i: usize, r: Rect) {
        let here = &self.panes[i].tab().path;
        let over = hot(ui, r, Act::Path(i));
        let edit = self.edit.as_ref().filter(|e| e.pane == i && e.goal == Goal::Path);
        let round = ROUND_S * self.th.round;
        p.fill(r, round, fade(WHITE, if over || edit.is_some() { 0.1 } else { 0.07 }));
        let y = r.top + 16.0;
        if let Some(e) = edit {
            p.stroke(r, round, 1.5, self.th.accent);
            return self.line(p, &e.line, Rect { left: r.left + 12.0, right: r.right - 12.0, ..r });
        }
        let starred = self.stars().iter().any(|s| same(s, here));
        for (icon, x, full, a) in [
            (icons::HISTORY, r.right - 46.0, false, Act::Recent(i)),
            (icons::STAR, r.right - 18.0, starred, Act::Star(i)),
        ] {
            let c = rect(x - 13.0, y - 13.0, 26.0, 26.0);
            let over = hot(ui, c, a);
            p.fill(c, ROUND_S, fade(WHITE, if over { 0.14 } else { 0.0 }));
            let color = if full { self.th.accent } else { fade(WHITE, if over { 0.95 } else { 0.6 }) };
            p.icon(icon, x, y, 16.0, if full { 0.0 } else { 1.8 }, color);
        }
        // Keď sa cesta nezmestí, skracuje sa zľava. Kde práve som, vidno vždy.
        let all = crumbs(here);
        let sizes: Vec<f32> = all.iter().map(|c| (p.width(&c.0, Font::Regular, TEXT) + 14.0).min(220.0)).collect();
        let room = r.right - 66.0 - r.left;
        let mut from = all.len().saturating_sub(1);
        let mut used = sizes.last().copied().unwrap_or(0.0);
        while from > 0 && used + sizes[from - 1] + 14.0 + if from > 1 { 22.0 } else { 0.0 } <= room {
            from -= 1;
            used += sizes[from] + 14.0;
        }
        let mut x = r.left + 4.0;
        if from > 0 {
            let c = rect(x, r.top + 3.0, 22.0, 26.0);
            let over = hot(ui, c, Act::Crumb(i, from - 1));
            p.text("…", c, Font::Semibold, TEXT, Align::Center, fade(WHITE, if over { 1.0 } else { 0.6 }));
            x += 22.0;
        }
        for (n, (text, _)) in all.iter().enumerate().skip(from) {
            let last = n + 1 == all.len();
            let c = rect(x, r.top + 3.0, sizes[n].min(r.right - 66.0 - x).max(20.0), 26.0);
            let over = hot(ui, c, Act::Crumb(i, n));
            p.fill(c, ROUND_S, fade(WHITE, if over { 0.12 } else { 0.0 }));
            self.aimed(p, c, Act::Crumb(i, n));
            let t = Rect { left: c.left + 6.0, right: c.right - 4.0, ..c };
            p.text(text, t, Font::Regular, TEXT, Align::Left, fade(WHITE, if last || over { 1.0 } else { 0.65 }));
            x = c.right + 14.0;
            if !last {
                p.icon(icons::RIGHT, x - 7.0, y, 10.0, 2.2, fade(WHITE, 0.35));
            }
        }
    }

    /// Písaný text s výberom a kurzorom. Dlhý sa posunie tak, aby bolo kurzor vidno.
    fn line(&self, p: &Painter, l: &Line, r: Rect) {
        let upto = |n: usize| p.width(&l.text[..n].iter().collect::<String>(), Font::Regular, TEXT);
        let (caret, room) = (upto(l.caret), r.right - r.left);
        let x = r.left - (caret - room + 2.0).max(0.0);
        p.crop(Rect { left: r.left - 1.0, right: r.right + 2.0, ..r }, || {
            let s = l.picked();
            if !s.is_empty() {
                let (a, b) = (upto(s.start), upto(s.end));
                p.fill(rect(x + a, r.top + 6.0, b - a, r.bottom - r.top - 12.0), 3.0, fade(self.th.accent, 0.45));
            }
            let all = rect(x, r.top, upto(l.text.len()) + 20.0, r.bottom - r.top);
            p.text(&l.string(), all, Font::Regular, TEXT, Align::Left, WHITE);
            p.fill(rect(x + caret, r.top + 7.0, 1.5, r.bottom - r.top - 14.0), 0.7, WHITE);
        });
    }

    fn head(&self, p: &Painter, ui: &mut Ui, i: usize, at: &Place) {
        let sort = self.panes[i].tab().sort;
        for (by, x, w) in columns(at.list.right - at.list.left) {
            let r = rect(at.list.left + x - 6.0, at.head.top, w + 6.0, 26.0);
            let over = hot(ui, r, Act::Sort(i, by));
            let on = sort.by == by;
            let c = fade(WHITE, if over || on { 0.9 } else { 0.5 });
            let text = p.width(name(by), Font::Regular, 12.0);
            // Veľkosť je zarovnaná vpravo ako čísla pod ňou.
            let left = if by == By::Size { r.right - text } else { r.left + 6.0 };
            p.text(name(by), rect(left, r.top, text + 2.0, 26.0), Font::Regular, 12.0, Align::Left, c);
            if on {
                let x = if by == By::Size { left - 9.0 } else { left + text + 10.0 };
                p.icon(if sort.down { icons::DOWN } else { icons::UP }, x, r.top + 13.5, 10.0, 2.4, self.th.accent);
            }
        }
        let y = at.head.bottom + 0.5;
        p.fill(rect(at.head.left, y, at.head.right - at.head.left, 1.0), 0.0, fade(WHITE, 0.07));
    }

    /// Riadky zoznamu do pripraveného pásu tak, aby bol pixel `zero` hore. Výber a kurzor sa kreslia pod ním až v okne.
    fn rows(&self, p: &Painter, i: usize, from: i64, to: i64, zero: i64) {
        if self.grid {
            return self.tiles(p, i, from, to, zero);
        }
        let (t, h) = (self.panes[i].tab(), self.row() as i64);
        let (_, places) = self.places();
        let Some(at) = &places[i] else { return };
        let mut cols = columns(at.list.right - at.list.left);
        let versus = t.find.as_ref().and_then(|f| match &*f.seek {
            Seek::Versus { other, .. } => Some(other),
            _ => None,
        });
        // Vľavo je miesto na šípku.
        let pad = if versus.is_some() { 12.0 } else { 0.0 };
        (cols[0].1, cols[0].2) = (cols[0].1 + pad, cols[0].2 - pad);
        let most = if t.space() { t.rows.iter().map(|e| e.size).max().unwrap_or(0) } else { 0 };
        for row in from / h..=(to - 1).max(0) / h {
            let Some(e) = t.entry(row as usize) else { break };
            p.place(0.0, (row * h - zero) as f32, self.k);
            let a = if e.is_hidden() { 0.5 } else { 1.0 };
            let ext = e.ext();
            if e.is_dir() {
                p.icon(icons::FOLDER, 22.0 + pad, ROW / 2.0, 18.0, 0.0, fade(self.th.accent, a));
            } else {
                match self.icons.get(&ext, &t.path, e) {
                    Some(b) => p.small_image(&b, rect(13.5 + pad, ROW / 2.0 - 8.5, 17.0, 17.0)),
                    None => p.icon(icons::PAGE, 22.0 + pad, ROW / 2.0, 17.0, 1.5, fade(WHITE, 0.55 * a)),
                }
            }
            // Pri výsledku hľadania je za názvom aj priečinok, v ktorom leží, pri porovnaní pred ním rozdiel.
            let name = e.file().to_string_lossy();
            let path = Path::new(&e.name);
            let path = versus.and_then(|other| path.strip_prefix(other).ok()).unwrap_or(path);
            let mut more = path.parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
            if bin::is(&t.path) {
                let from = bin::origin(&bin::file(path));
                more = from.and_then(|f| f.parent().map(|d| d.display().to_string())).unwrap_or_default();
            }
            if versus.is_some() {
                let (icon, text) = difference(e.tag);
                match icon {
                    "" => p.text("≠", rect(9.0, 0.0, 14.0, ROW), Font::Semibold, 13.0, Align::Center, self.th.accent),
                    _ => p.icon(icon, 16.0, ROW / 2.0, 10.0, 2.6, self.th.accent),
                }
                more = if more.is_empty() { text.into() } else { format!("{text} · {more}") };
            }
            if !more.is_empty() {
                let (_, x, w) = cols[0];
                let used = p.width(&name, Font::Regular, TEXT) + 12.0;
                if used + 30.0 < w {
                    let r = rect(x + used, 0.0, w - used, ROW);
                    p.text(&more, r, Font::Regular, 12.0, Align::Left, fade(WHITE, 0.4 * a));
                }
            }
            for &(by, x, w) in &cols {
                let r = rect(x, 0.0, w, ROW);
                if by == By::Size && most > 0 {
                    let part = w * (e.size as f64 / most as f64) as f32;
                    p.fill(rect(x + w - part, ROW - 5.0, part, 2.5), 1.2, fade(self.th.accent, 0.8 * a));
                }
                let (text, align, light) = match by {
                    By::Name => (name.to_string(), Align::Left, 0.95),
                    By::Ext => (ext.clone(), Align::Left, 0.5),
                    By::Size if e.is_dir() && !t.space() => continue,
                    By::Size => (size(e.size), Align::Right, 0.65),
                    By::Time => (date(e.time), Align::Left, 0.5),
                };
                p.text(&text, r, Font::Regular, TEXT, align, fade(WHITE, light * a));
            }
        }
    }

    /// Rady dlaždíc do pásu, rovnako ako `rows`.
    fn tiles(&self, p: &Painter, i: usize, from: i64, to: i64, zero: i64) {
        let (t, h) = (self.panes[i].tab(), self.row() as i64);
        let (n, width) = self.cells(i);
        let w = width as f32 / self.k;
        for line in from / h..=(to - 1).max(0) / h {
            for column in 0..n {
                let Some(e) = t.entry(line as usize * n + column) else { return };
                p.place((column as f64 * width) as f32, (line * h - zero) as f32, self.k);
                let a = if e.is_hidden() { 0.5 } else { 1.0 };
                let (ext, mid) = (e.ext(), w / 2.0);
                let room = rect(mid - PICTURE.0 / 2.0, 8.0, PICTURE.0, PICTURE.1);
                if e.is_dir() {
                    p.icon(icons::FOLDER, mid, 44.0, 60.0, 0.0, fade(self.th.accent, a));
                } else if let Some(b) = self.icons.thumbnail(&ext, &t.path, e) {
                    let size = unsafe { b.GetSize() };
                    let k = (PICTURE.0 / size.width).min(PICTURE.1 / size.height);
                    let (bw, bh) = (size.width * k, size.height * k);
                    p.image(&b, rect(mid - bw / 2.0, 44.0 - bh / 2.0, bw, bh), a);
                } else {
                    match self.icons.get(&ext, &t.path, e) {
                        Some(b) => p.image(&b, rect(mid - 24.0, 20.0, 48.0, 48.0), a),
                        None => p.icon(icons::PAGE, mid, room.top + 36.0, 48.0, 1.5, fade(WHITE, 0.55 * a)),
                    }
                }
                let name = e.file().to_string_lossy();
                // Vyšší rámec sa láme na dva riadky; dlhší názov sa nezmestí ani tak.
                let label = rect(5.0, 84.0, w - 10.0, 34.0);
                let fits = p.width(&name, Font::Regular, 12.0) <= (w - 10.0) * 2.0;
                let align = if fits { Align::Center } else { Align::Left };
                p.crop(label, || p.text(&name, label, Font::Regular, 12.0, align, fade(WHITE, 0.92 * a)));
            }
        }
    }

    fn list(&self, p: &Painter, ui: &mut Ui, i: usize, at: &Place, strip: &Strip) {
        let t = self.panes[i].tab();
        hot(ui, at.list, Act::Body(i));
        let (x, y, w, h) = self.pixels(at.list);
        let (h, row, top) = (h as i64, self.row() as i64, t.shown_top());
        let message = match &t.state {
            State::Failed(e) => e.as_str(),
            State::Ready if !t.order.is_empty() => "",
            _ if t.hunting() => tr("Hľadám…"),
            State::Unread | State::Reading => tr("Načítavam…"),
            State::Ready if self.pick.as_ref().is_some_and(|p| !p.mask().is_empty()) && !t.rows.is_empty() => {
                tr("Súbor tohto typu tu nie je")
            }
            State::Ready if !t.rows.is_empty() && !t.filter.is_empty() => tr("Filtru nič nevyhovuje"),
            State::Ready if t.find.is_some() => {
                t.find.as_ref().and_then(|f| f.verdict()).unwrap_or(tr("Nič sa nenašlo"))
            }
            State::Ready if bin::is(&t.path) => tr("Kôš je prázdny"),
            State::Ready => tr("Priečinok je prázdny"),
        };
        if !message.is_empty() {
            let mid = (at.list.top + at.list.bottom) / 2.0;
            let r =
                Rect { top: mid - 30.0, bottom: mid + 30.0, left: at.list.left + 20.0, right: at.list.right - 20.0 };
            return p.text(message, r, Font::Regular, 14.0, Align::Center, fade(WHITE, 0.55));
        }
        // Zvýraznenie riadkov je pod textom, preto sa pri výbere a pohybe myši text nekreslí znova.
        let over = ui.mouse.filter(|m| self.under(*m) == Some(Act::Body(i))).map(|m| self.row_at(i, m));
        let (k, active) = (self.k, i == self.active);
        p.place(0.0, 0.0, 1.0);
        let (n_wide, cell) = self.cells(i);
        p.crop(rect(x as f32, y as f32, w as f32, h as f32), || {
            let first = (top / row) as usize * n_wide;
            for n in first..(((top + h - 1) / row) as usize + 1) * n_wide {
                if n >= t.order.len() {
                    break;
                }
                let py = (y as i64 + (n / n_wide) as i64 * row - top) as f32;
                let r = if self.grid {
                    let left = x as f32 + ((n % n_wide) as f64 * cell) as f32;
                    rect(left + 3.0 * k, py + 2.0 * k, cell as f32 - 6.0 * k, row as f32 - 4.0 * k)
                } else {
                    rect(x as f32 + 6.0 * k, py + k, w as f32 - 20.0 * k, row as f32 - 2.0 * k)
                };
                // Čiara oddeľuje skupiny duplicít a druhy rozdielov.
                if !self.grid && n > 0 && t.entry(n).map(|e| e.tag) != t.entry(n - 1).map(|e| e.tag) {
                    p.fill(rect(r.left, py - 0.5 * k, r.right - r.left, k), 0.0, fade(WHITE, 0.1));
                }
                let round = ROUND_S * k * self.th.round;
                if t.is_marked(n) {
                    p.fill(r, round, fade(self.th.accent, 0.3));
                }
                if over == Some(n) {
                    p.fill(r, round, fade(WHITE, 0.06));
                }
                if n == t.cursor {
                    if active {
                        p.fill(r, round, fade(WHITE, 0.09));
                    }
                    let c = if active { fade(self.th.accent, 0.9) } else { fade(WHITE, 0.2) };
                    p.stroke(r, round, 1.2 * k, c);
                }
            }
        });
        strip.draw(p, x as f32, y as f32);
        let row_rect = |n: usize| {
            let py = ((n / n_wide) as i64 * row - top) as f32 / k + at.list.top;
            if self.grid {
                let w = cell as f32 / k;
                let left = at.list.left + (n % n_wide) as f32 * w;
                return Rect { left: left + 3.0, top: py + 2.0, right: left + w - 3.0, bottom: py + TILE.1 - 2.0 };
            }
            Rect { left: at.list.left + 6.0, top: py + 1.0, right: at.list.right - 14.0, bottom: py + ROW - 1.0 }
        };
        p.place(0.0, 0.0, k);
        p.crop(at.list, || {
            if let Some((Act::Body(pane), to)) = self.work.aim
                && pane == i
            {
                let r = to.map_or(Rect { top: at.list.top + 1.0, ..at.list }, row_rect);
                p.stroke(r, ROUND_S * self.th.round, 2.0, self.th.accent);
            }
            if let Some(Edit { pane, goal: Goal::Name(name), line, .. }) = &self.edit
                && *pane == i
                && let Some(n) = (0..t.order.len()).find(|&n| t.entry(n).is_some_and(|e| e.name == *name))
            {
                let (r, round) = (row_rect(n), ROUND_S * self.th.round);
                // V mriežke sa píše na mieste názvu pod obrázkom.
                let r = if self.grid { Rect { top: r.bottom - 30.0, ..r } } else { Rect { left: r.left + 26.0, ..r } };
                p.fill(r, round, Color { a: 1.0, ..self.th.bg });
                p.fill(r, round, fade(WHITE, 0.1));
                p.stroke(r, round, 1.5, self.th.accent);
                self.line(p, line, Rect { left: r.left + 6.0, right: r.right - 6.0, ..r });
            }
        });
        p.place(0.0, 0.0, 1.0);
        if let Some((top, len)) = self.thumb(i) {
            let right = (x + w) as f32;
            let over =
                ui.mouse.is_some_and(|m| m.0 > right - 14.0 * k && m.0 < right && self.under(m) == Some(Act::Bar(i)));
            let wide = if over { 8.0 } else { 5.0 } * k;
            let r = rect(right - 3.0 * k - wide, top + 2.0 * k, wide, len - 4.0 * k);
            p.fill(r, wide / 2.0, fade(WHITE, if over { 0.45 } else { 0.25 }));
            p.place(0.0, 0.0, k);
            hot(ui, Rect { left: at.list.right - 14.0, ..at.list }, Act::Bar(i));
        }
        p.place(0.0, 0.0, k);
    }

    fn foot(&self, p: &Painter, ui: &mut Ui, i: usize, r: Rect) {
        let t = self.panes[i].tab();
        let c = &t.count;
        let edit = self.edit.as_ref().filter(|e| e.pane == i && e.goal == Goal::Filter);
        let mut r = r;
        if edit.is_some() || !t.filter.is_empty() {
            let f = Rect { left: r.left - 6.0, right: r.left + ((r.right - r.left) * 0.45).min(230.0), ..r };
            let f = Rect { top: f.top + 1.0, bottom: f.bottom - 3.0, ..f };
            hot(ui, f, Act::Filter(i));
            let (round, y) = (ROUND_S * self.th.round, (f.top + f.bottom) / 2.0);
            p.fill(f, round, fade(self.th.accent, 0.2));
            p.icon(icons::SEARCH, f.left + 13.0, y, 13.0, 2.0, fade(WHITE, 0.8));
            // Písaný text počíta s výškou poľa 32.
            let text = Rect { left: f.left + 25.0, top: y - 16.0, right: f.right - 24.0, bottom: y + 16.0 };
            match edit {
                Some(e) => {
                    p.stroke(f, round, 1.5, self.th.accent);
                    self.line(p, &e.line, text);
                }
                None => p.text(&t.filter, text, Font::Regular, TEXT, Align::Left, WHITE),
            }
            let x = rect(f.right - 22.0, y - 10.0, 20.0, 20.0);
            let over = hot(ui, x, Act::FilterOff(i));
            p.icon(icons::CLOSE, x.left + 10.0, y, 10.0, 2.4, fade(WHITE, if over { 1.0 } else { 0.6 }));
            r.left = f.right + 10.0;
        }
        let tool = t.find.as_ref().filter(|f| !f.on && !t.order.is_empty()).and_then(|f| match *f.seek {
            Seek::Versus { .. } => Some((tr("Synchronizovať"), Do::Sync)),
            Seek::Twins(_) => Some((tr("Označiť kópie"), Do::Copies)),
            _ => None,
        });
        // Sprava doľava.
        let tools = match tool {
            _ if bin::is(&t.path) && !t.order.is_empty() => {
                vec![(tr("Vysypať Kôš"), Do::Empty), (tr("Vrátiť z Koša"), Do::Restore)]
            }
            tool => {
                let uses = USES.iter().enumerate().rev().map(|(n, name)| (tr(name), Do::Use(n)));
                tool.into_iter().chain(uses.filter(|_| t.uses().is_some())).collect()
            }
        };
        for (name, a) in tools {
            let n = p.width(name, Font::Semibold, 12.0) + 20.0;
            let b = Rect { left: r.right - n, top: r.top + 2.0, bottom: r.bottom - 4.0, ..r };
            let view = matches!(a, Do::Use(_));
            // V úzkom paneli má prednosť, koľko to zaberá.
            if view && b.left < r.left + 120.0 {
                break;
            }
            // Tlačidlo sa týka karty, na ktorej je, nie druhého panela.
            let over =
                if i == self.active { hot(ui, b, Act::Work(a)) } else { hot(ui, b, Act::Tab(i, self.panes[i].cur)) };
            p.fill(b, ROUND_S * self.th.round, if view && t.uses().map(Do::Use) != Some(a) {
                fade(WHITE, if over { 0.16 } else { 0.07 })
            } else {
                fade(self.th.accent, if over { 0.4 } else { 0.24 })
            });
            p.text(name, b, Font::Semibold, 12.0, Align::Center, WHITE);
            r.right = b.left - if view { 4.0 } else { 10.0 };
        }
        let text = match c.marked {
            _ if t.state != State::Ready => String::new(),
            0 if let Some(f) = &t.find => {
                let n = c.dirs + c.files;
                let bytes = |x: &mut dyn Iterator<Item = &Entry>| size(x.map(|e| e.size).sum());
                let mut s = match (&*f.seek, f.on) {
                    (Seek::Space, true) => tf("Počítam, zatiaľ: {}", &[&bytes(&mut t.rows.iter())]),
                    (Seek::Space, false) => tf("Spolu: {}", &[&bytes(&mut t.rows.iter())]),
                    (Seek::Big(_), false) => {
                        tf("Súbory: {} · Zaberajú: {}", &[&n, &bytes(&mut t.rows.iter())])
                    }
                    (Seek::Twins(_), true) => {
                        let part = f
                            .hunt
                            .as_ref()
                            .map_or(0, |h| h.done.load(Relaxed).saturating_mul(100) / h.all.load(Relaxed).max(1));
                        tf("Porovnávam obsah: {} %", &[&part])
                    }
                    (Seek::Twins(_), false) => {
                        let more = || t.rows.windows(2).filter(|w| w[0].tag == w[1].tag).map(|w| &w[1]);
                        tf("Kópie navyše: {} · Zaberajú: {}", &[&more().count(), &bytes(&mut more())])
                    }
                    (Seek::Versus { .. }, false) => tf("Rozdiely: {}", &[&n]),
                    (_, true) => tf("Hľadám, zatiaľ: {}", &[&n]),
                    (_, false) => tf("Nájdené: {}", &[&n]),
                };
                let (missed, full, stopped) = f.hunt.as_ref().map_or((0, false, false), |h| {
                    (h.missed.load(Relaxed), h.full.load(Relaxed), h.stopped() && !f.on)
                });
                match () {
                    _ if full => s += &format!(" · {}", tf("Viac ako {} sa neukáže", &[&find::MAX])),
                    _ if stopped => s += &format!(" · {}", tr("Zastavené")),
                    _ => {}
                }
                if missed > 0 {
                    s += &format!(" · {}", tf("Neprečítané: {}", &[&missed]));
                }
                s
            }
            0 => tf("Priečinky: {} · Súbory: {}", &[&c.dirs, &c.files]),
            // Veľkosť priečinkov nie je známa, „0 B“ by klamalo.
            n if c.bytes == 0 => tf("Vybrané: {}", &[&n]),
            n => format!("{} · {}", tf("Vybrané: {}", &[&n]), size(c.bytes)),
        };
        let light = if c.marked > 0 { 0.95 } else { 0.5 };
        // Popri filtri je v úzkom paneli dôležitejší počet než voľné miesto.
        let free = t.free.filter(|_| r.right - r.left > 260.0);
        let room = if free.is_some() { 110.0 } else { 0.0 };
        p.text(&text, Rect { right: r.right - room, ..r }, Font::Regular, 12.0, Align::Left, fade(WHITE, light));
        if let Some(f) = free {
            let r = Rect { left: r.right - 110.0, ..r };
            p.text(&tf("Voľné: {}", &[&size(f)]), r, Font::Regular, 12.0, Align::Right, fade(WHITE, 0.5));
        }
    }

    /// Orámuje miesto, kam by sa pustili ťahané súbory.
    fn aimed(&self, p: &Painter, r: Rect, a: Act) {
        if self.work.aim.is_some_and(|x| x.0 == a) {
            p.stroke(r, ROUND_S * self.th.round, 2.0, self.th.accent);
        }
    }

    /// Priebeh práce alebo správa o poslednej, plávajú vpravo dole nad zoznamom.
    fn bar(&self, p: &Painter, ui: &mut Ui, w: f32, h: f32) {
        let v = &self.work.view;
        if v.now.is_none() && self.work.toast.is_none() {
            return;
        }
        let wide = w >= 1000.0;
        let from = if wide { w - 440.0 } else { GAP };
        let card = Rect { left: from - 8.0, top: h - BAR - 10.0, right: w - GAP, bottom: h - 6.0 };
        // Klik na kartu nesmie prejsť na súbor pod ňou.
        hot(ui, card, Act::Work(Do::Shade));
        p.fill(card, ROUND_M * self.th.round, Color { a: 1.0, ..self.th.bg });
        p.fill(card, ROUND_M * self.th.round, fade(WHITE, 0.08));
        p.stroke(card, ROUND_M * self.th.round, 1.0, fade(WHITE, 0.16));
        let y = (card.top + card.bottom) / 2.0;
        let r = Rect { left: from, top: y - 16.0, right: w - GAP - 8.0, bottom: y + 16.0 };
        if let Some(now) = &v.now {
            button(p, ui, icons::CLOSE, (r.right - 14.0, y), true, Act::Work(Do::Stop));
            let icon = if v.paused { icons::PLAY } else { icons::PAUSE };
            let c = rect(r.right - 60.0, y - 15.0, 30.0, 30.0);
            let over = hot(ui, c, Act::Work(Do::Pause));
            p.fill(c, ROUND_S, fade(WHITE, if over { 0.13 } else { 0.0 }));
            p.icon(icon, r.right - 45.0, y, 15.0, 0.0, fade(WHITE, 0.85));
            let t = Rect { right: r.right - 70.0, bottom: y + 7.0, ..r };
            let text = work::numbers(v);
            let n = p.width(&text, Font::Regular, 12.0) + 10.0;
            p.text(&text, t, Font::Regular, 12.0, Align::Right, fade(WHITE, 0.7));
            let t = Rect { right: (t.right - n).max(t.left), ..t };
            p.text(&work::doing(now), t, Font::Semibold, 12.0, Align::Left, fade(WHITE, 0.95));
            let line = rect(r.left, y + 10.0, r.right - 70.0 - r.left, 4.0);
            p.fill(line, 2.0, fade(WHITE, 0.14));
            let part = now.part().unwrap_or(0.0);
            let c = if v.paused { fade(WHITE, 0.45) } else { self.th.accent };
            p.fill(Rect { right: line.left + (line.right - line.left) * part, ..line }, 2.0, c);
        } else if let Some((text, back)) = &self.work.toast {
            let mut t = r;
            if *back && self.work.can_undo() {
                let name = tr("Vrátiť");
                let n = p.width(name, Font::Semibold, 12.5) + 24.0;
                let c = Rect { left: r.right - n, top: r.top + 1.0, bottom: r.bottom - 1.0, ..r };
                let over = hot(ui, c, Act::Work(Do::Undo));
                p.fill(c, ROUND_S * self.th.round, fade(self.th.accent, if over { 0.4 } else { 0.24 }));
                p.text(name, c, Font::Semibold, 12.5, Align::Center, WHITE);
                t.right = c.left - 12.0;
            }
            let align = if wide { Align::Right } else { Align::Left };
            p.text(text, t, Font::Regular, 12.5, align, fade(WHITE, 0.9));
        }
    }

    /// Otázka uprostred okna.
    fn question(&self, p: &Painter, ui: &mut Ui, w: f32, h: f32) {
        let Some(d) = self.dialog() else { return };
        // Tlačidlá okna fungujú aj pod otázkou.
        for r in [rect(0.0, 0.0, w - 3.0 * 46.0, TOP), Rect { left: 0.0, top: TOP, right: w, bottom: h }] {
            hot(ui, r, Act::Work(Do::Shade));
            p.fill(r, 0.0, Color { a: 0.55, ..self.th.bg });
        }
        const PAD: f32 = 20.0;
        let wide = (w - 32.0).min(if d.fields.len() > 1 { 700.0 } else { 520.0 });
        let inner = wide - 2.0 * PAD;
        // Dlhá cesta alebo dôvod od Windows má viac riadkov.
        let lines: Vec<f32> = d
            .text
            .iter()
            .map(|t| match (p.width(t, Font::Regular, TEXT) / (inner * 0.92)).ceil() {
                n if n > 1.0 => (n.min(4.0) * 18.0).max(40.0),
                _ => 21.0,
            })
            .collect();
        let sizes: Vec<f32> = d.buttons.iter().map(|b| p.width(tr(b.0), Font::Semibold, TEXT) + 26.0).collect();
        let at = flow(&sizes, inner);
        let checks: Vec<f32> = d.checks.iter().map(|c| p.width(c.0, Font::Regular, TEXT) + 37.0).collect();
        let boxes = flow(&checks, inner);
        let text: f32 = lines.iter().sum();
        let field = |label: &str| if label.is_empty() { 46.0 } else { 62.0 };
        let fields: f32 = d.fields.iter().map(|f| field(f.0)).sum();
        let all = boxes.last().map_or(0.0, |b| 30.0 * b.1 + 34.0);
        let form = d.fields.len() > 1;
        let note = if form { 26.0 } else { 0.0 };
        let base = 56.0 + text + fields + all + note + 14.0 + 40.0 * (at.last().map_or(0.0, |b| b.1) + 1.0) + 10.0;
        // Na nízkom okne ustúpi ukážka názvov, tlačidlá musí byť vidno vždy.
        let fit = ((h - 8.0 - base) / NAME).clamp(0.0, 10.0) as usize;
        let shown = if matches!(d.rows.len(), 0) { 0 } else { fit };
        let tall = base + shown as f32 * NAME;
        let r = rect(((w - wide) / 2.0).round(), ((h - tall) / 2.0).round().max(4.0), wide, tall);
        let round = ROUND_L * self.th.round;
        p.fill(r, round, Color { a: 1.0, ..self.th.bg });
        p.fill(r, round, fade(WHITE, 0.08));
        p.stroke(r, round, 1.0, fade(WHITE, 0.2));
        let left = r.left + PAD;
        p.text(&d.title, rect(left, r.top + 14.0, inner, 28.0), Font::Semibold, 16.0, Align::Left, WHITE);
        let mut y = r.top + 50.0;
        for (t, h) in d.text.iter().zip(&lines) {
            p.text(t, rect(left, y, inner, *h), Font::Regular, TEXT, Align::Left, fade(WHITE, 0.75));
            y += h;
        }
        for (i, (label, l)) in d.fields.iter().enumerate() {
            let all = field(label);
            if !label.is_empty() {
                p.text(label, rect(left, y + 6.0, inner, 18.0), Font::Regular, 12.0, Align::Left, fade(WHITE, 0.6));
            }
            let f = rect(left, y + all - 38.0, inner, 32.0);
            // S jediným poľom sa píše doň, aj keď je vybraté tlačidlo.
            let (on, over) = (i == d.at, hot(ui, f, Act::Work(Do::Field(i))));
            p.fill(f, ROUND_S * self.th.round, fade(WHITE, if over && !on { 0.12 } else { 0.08 }));
            let r = Rect { left: f.left + 10.0, right: f.right - 10.0, ..f };
            let dots = d.secret.then(|| Line { text: vec!['•'; l.text.len()], ..*l });
            let l = dots.as_ref().unwrap_or(l);
            if on {
                p.stroke(f, ROUND_S * self.th.round, 1.5, self.th.accent);
                self.line(p, l, r);
            } else {
                p.text(&l.string(), r, Font::Regular, TEXT, Align::Left, fade(WHITE, 0.9));
            }
            y += all;
        }
        // Ponuky patria pod prvé pole a kreslia sa až nakoniec, nad zvyškom otázky.
        let below = d
            .fields
            .first()
            .filter(|_| d.at == 0 && !d.hints.is_empty())
            .map(|f| rect(left, r.top + 50.0 + text, inner, field(f.0) - 6.0));
        for (i, ((label, on), (x, row))) in d.checks.iter().zip(boxes).enumerate() {
            let c = rect(left + x, y + 8.0 + 30.0 * row, checks[i] - 8.0, 24.0);
            let over = hot(ui, c, Act::Work(Do::Check(i)));
            let b = rect(c.left, c.top + 3.0, 18.0, 18.0);
            p.fill(b, 5.0, if *on { self.th.accent } else { fade(WHITE, if over { 0.2 } else { 0.1 }) });
            if d.at == d.fields.len() + i {
                p.stroke(rect(b.left - 2.0, b.top - 2.0, 22.0, 22.0), 7.0, 1.5, self.th.accent);
            }
            if *on {
                p.icon(icons::CHECK, b.left + 9.0, b.top + 9.0, 13.0, 2.6, rgb(0xfefefe));
            }
            let t = Rect { left: c.left + 27.0, right: c.right + 8.0, ..c };
            p.text(label, t, Font::Regular, TEXT, Align::Left, fade(WHITE, 0.9));
        }
        y += all;
        let red = rgb(0xe5484d);
        if form {
            let c = if d.bad { red } else { fade(WHITE, 0.6) };
            p.text(&d.note, rect(left, y + 4.0, inner, 20.0), Font::Regular, 12.5, Align::Left, c);
            y += note;
        }
        let top = d.top.min(d.rows.len().saturating_sub(shown));
        for row in d.rows.iter().skip(top).take(shown) {
            let half = inner / 2.0 - 14.0;
            p.text(&row.old, rect(left, y, half, NAME), Font::Regular, 12.5, Align::Left, fade(WHITE, 0.6));
            p.icon(icons::RIGHT, left + inner / 2.0, y + NAME / 2.0, 9.0, 2.4, fade(WHITE, 0.4));
            let c = if row.bad { red } else { fade(WHITE, 0.95) };
            p.text(&row.new, rect(left + half + 28.0, y, half, NAME), Font::Regular, 12.5, Align::Left, c);
            y += NAME;
        }
        y += 14.0;
        for (i, ((name, red), (x, row))) in d.buttons.iter().zip(at).enumerate() {
            let c = rect(left + x, y + 40.0 * row, sizes[i], 32.0);
            let over = hot(ui, c, Act::Work(Do::Button(i)));
            let (on, round) = (i == d.sel() && !(i == 0 && d.bad), ROUND_S * self.th.round);
            let color = if *red { rgb(0xe5484d) } else { self.th.accent };
            p.fill(c, round, if on { fade(color, 0.45) } else { fade(WHITE, if over { 0.16 } else { 0.08 }) });
            if on {
                p.stroke(c, round, 1.5, color);
            }
            let light = if i == 0 && d.bad { 0.4 } else { 1.0 };
            p.text(name, c, Font::Semibold, TEXT, Align::Center, fade(WHITE, light));
        }
        if let Some(at) = below {
            let fit = ((h - at.bottom - 20.0) / 30.0).max(1.0) as usize;
            let rows = d
                .hints
                .iter()
                .take(fit)
                .map(|h| (icons::FOLDER, h.trim_end_matches('\\').rsplit('\\').next().unwrap_or(h)));
            self.menu(p, ui, &at, rows.collect(), d.hint, Act::Hint);
        }
    }

    /// Paleta príkazov hore uprostred okna.
    fn palette(&self, p: &Painter, ui: &mut Ui, w: f32, h: f32) {
        let Some(m) = &self.palette else { return };
        for r in [rect(0.0, 0.0, w - 3.0 * 46.0, TOP), Rect { left: 0.0, top: TOP, right: w, bottom: h }] {
            hot(ui, r, Act::Work(Do::Shade));
            p.fill(r, 0.0, Color { a: 0.4, ..self.th.bg });
        }
        let all = commands(&m.line.string());
        let shown = all.len().clamp(1, ((h - TOP - 80.0) / 30.0).clamp(1.0, 12.0) as usize);
        let wide = (w - 32.0).min(560.0);
        let r = rect(((w - wide) / 2.0).round(), TOP + 8.0, wide, 60.0 + 30.0 * shown as f32);
        let round = ROUND_L * self.th.round;
        hot(ui, r, Act::Palette);
        p.fill(r, round, Color { a: 1.0, ..self.th.bg });
        p.fill(r, round, fade(WHITE, 0.08));
        p.stroke(r, round, 1.0, fade(WHITE, 0.2));
        let f = rect(r.left + 10.0, r.top + 10.0, wide - 20.0, 34.0);
        p.fill(f, ROUND_S * self.th.round, fade(WHITE, 0.08));
        p.stroke(f, ROUND_S * self.th.round, 1.5, self.th.accent);
        p.icon(icons::SEARCH, f.left + 17.0, f.top + 17.0, 15.0, 2.0, fade(WHITE, 0.7));
        let t = Rect { left: f.left + 34.0, right: f.right - 10.0, ..f };
        if m.line.text.is_empty() {
            p.text(tr("Čo chceš spraviť?"), t, Font::Regular, TEXT, Align::Left, fade(WHITE, 0.4));
        }
        self.line(p, &m.line, t);
        if all.is_empty() {
            let r = rect(f.left, f.bottom + 6.0, wide - 20.0, 30.0);
            p.text(tr("Taký príkaz tu nie je"), r, Font::Regular, TEXT, Align::Center, fade(WHITE, 0.55));
        }
        // Vybratý riadok musí byť vždy vidno.
        let from = (m.sel + 1).saturating_sub(shown);
        for (n, &i) in all.iter().enumerate().skip(from).take(shown) {
            let c = rect(f.left, f.bottom + 6.0 + 30.0 * (n - from) as f32, wide - 20.0, 30.0);
            let over = hot(ui, c, Act::Command(n));
            if over || n == m.sel {
                p.fill(c, ROUND_S, if n == m.sel { fade(self.th.accent, 0.3) } else { fade(WHITE, 0.09) });
            }
            let (name, key) = COMMANDS[i];
            let t = Rect { left: c.left + 12.0, right: c.right - 12.0, ..c };
            let used = p.width(key, Font::Semibold, 11.5) + 12.0;
            p.text(tr(name), Rect { right: t.right - used, ..t }, Font::Regular, TEXT, Align::Left, fade(WHITE, 0.95));
            p.text(key, t, Font::Semibold, 11.5, Align::Right, self.th.accent);
        }
    }

    fn popup(&self, p: &Painter, ui: &mut Ui, at: &Place) {
        let Some(m) = &self.popup else { return };
        let rows = m.items.iter().map(|x| (x.0, x.1.as_str()));
        self.menu(p, ui, &at.path, rows.collect(), Some(m.sel), Act::Item);
    }

    fn context_menu(&self, p: &Painter, ui: &mut Ui, w: f32, h: f32) {
        let Some(m) = &self.context else { return };
        let lines = m.rows.iter().filter(|k| **k == "-").count() as f32;
        let n = m.rows.len() as f32 - lines;
        // V nízkom okne sa riadky stlačia, aby bolo vidno všetky.
        let row = ((h - 20.0 - 9.0 * lines) / n).clamp(18.0, 28.0);
        let (wide, high) = (340.0f32.min(w - 8.0), row * n + 9.0 * lines + 12.0);
        let r = rect(m.at.0.min(w - wide - 4.0).max(4.0), m.at.1.min(h - high - 4.0).max(4.0), wide, high);
        hot(ui, r, Act::MenuBack);
        crate::menu::frame(p, r, &self.th);
        let mut y = r.top + 6.0;
        for (i, key) in m.rows.iter().enumerate() {
            if *key == "-" {
                crate::menu::line(p, rect(r.left, y, wide, 9.0));
                y += 9.0;
                continue;
            }
            let c = rect(r.left, y, wide, row);
            // Myš iba presunie výber, v `mouse_moved`.
            hot(ui, rect(r.left + 5.0, y, wide - 10.0, row), Act::Menu(i));
            let name = COMMANDS.iter().find(|c| c.1 == *key).map_or("Ďalšie možnosti Windows…", |c| c.0);
            let danger = matches!(*key, "F8" | "Shift+F8" | "Ctrl+Shift+E");
            crate::menu::item(p, c, icon_of(key), tr(name), key, i == m.sel, danger, &self.th);
            y += row;
        }
    }

    /// Ponuky pod písanou cestou.
    fn hints(&self, p: &Painter, ui: &mut Ui, places: &[Option<Place>; 2]) {
        let Some(e) = self.edit.as_ref().filter(|e| e.goal == Goal::Path && !e.hints.is_empty()) else { return };
        let Some(at) = &places[e.pane] else { return };
        let icon = |h: &str| if h.ends_with('\\') { icons::FOLDER } else { icons::PAGE };
        let rows = e.hints.iter().map(|h| {
            let name = h.trim_end_matches('\\');
            (icon(h), name.rsplit(['\\', '/']).next().unwrap_or(name))
        });
        self.menu(p, ui, &at.path, rows.collect(), e.sel, Act::Hint);
    }

    fn menu(
        &self,
        p: &Painter,
        ui: &mut Ui,
        at: &Rect,
        rows: Vec<(&'static str, &str)>,
        sel: Option<usize>,
        act: fn(usize) -> Act,
    ) {
        let h = 30.0 * rows.len() as f32 + 12.0;
        let r = rect(at.left, at.bottom + 4.0, at.right - at.left, h);
        let round = ROUND_M * self.th.round;
        // Pod ponukou nesmie presvitať zoznam ani pri priehľadnej téme.
        p.fill(r, round, self.th.bg);
        p.fill(r, round, fade(WHITE, 0.1));
        p.stroke(r, round, 1.0, fade(WHITE, 0.18));
        for (n, (icon, text)) in rows.into_iter().enumerate() {
            let c = rect(r.left + 6.0, r.top + 6.0 + 30.0 * n as f32, r.right - r.left - 12.0, 30.0);
            let over = hot(ui, c, act(n));
            let chosen = sel == Some(n);
            if over || chosen {
                p.fill(c, ROUND_S, if chosen { fade(self.th.accent, 0.3) } else { fade(WHITE, 0.09) });
            }
            p.icon(icon, c.left + 18.0, c.top + 15.0, 16.0, 1.7, fade(WHITE, 0.7));
            let t = Rect { left: c.left + 36.0, right: c.right - 8.0, ..c };
            p.text(text, t, Font::Regular, TEXT, Align::Left, fade(WHITE, 0.95));
        }
    }
}

// --- Ikony súborov ---

/// Tieto súbory majú každý vlastnú ikonu, ostatným ju určuje prípona. `MSC` ju môže mať na cudzom serveri.
const OWN: [&str; 6] = ["EXE", "LNK", "ICO", "URL", "CUR", "SCR"];
const MAX_ICONS: usize = 600;
/// Iba obrázky, video a PDF: odkazom a programom sa obsah nečíta.
const PICTURED: [&str; 16] = [
    "JPG", "JPEG", "PNG", "GIF", "BMP", "WEBP", "HEIC", "TIF", "TIFF", "MP4", "MKV", "MOV", "AVI", "WEBM", "WMV", "PDF",
];
/// Offline, stiahne sa pri otvorení, stiahne sa pri čítaní.
const CLOUD: u32 = 0x1000 | 0x4_0000 | 0x40_0000;

type Pixels = (u32, u32, Vec<u8>);
/// Kľúč ikony a jej obrázok, `None` = Windows ju nemá.
type Found = (String, Option<Pixels>);

/// Ikony číta z Windows vlákno na pozadí, cudzie rozšírenie alebo pomalý disk by inak zastavili okno.
pub struct Icons {
    notify: (isize, u32),
    /// Čo práve chýba na obrazovke. Každé kreslenie zoznam nahradí, preskočené súbory sa už nečítajú.
    wanted: Arc<Mutex<Vec<(String, PathBuf)>>>,
    tx: RefCell<Option<Sender<()>>>,
    found: Arc<Mutex<Vec<Found>>>,
    seen: RefCell<HashMap<String, Option<ID2D1Bitmap1>>>,
    missing: RefCell<Vec<(String, PathBuf)>>,
}

impl Icons {
    pub fn new(to: HWND, message: u32) -> Self {
        Self {
            notify: (to.0 as isize, message),
            wanted: Default::default(),
            tx: Default::default(),
            found: Default::default(),
            seen: Default::default(),
            missing: Default::default(),
        }
    }

    pub fn clear(&self) {
        self.seen.borrow_mut().clear();
    }

    pub fn begin(&self) {
        self.missing.borrow_mut().clear();
    }

    /// Vlastná ikona programu.
    pub fn program(&self, exe: &Path) -> Option<ID2D1Bitmap1> {
        self.known(exe.to_string_lossy().into_owned(), || exe.into())
    }

    fn get(&self, ext: &str, dir: &Path, e: &Entry) -> Option<ID2D1Bitmap1> {
        // Zo súboru v archíve a na serveri sa ikona prečítať nedá, dostane ju podľa prípony.
        let own = OWN.contains(&ext) && archive::split(dir).is_none() && !remote::is(dir);
        let path = || dir.join(&e.name);
        let key = if own { path().to_string_lossy().into_owned() } else { format!(".{ext}") };
        self.known(key, || if own { path() } else { format!("x.{ext}").into() })
    }

    /// Prečítaná ikona, inak sa zapíše medzi chýbajúce.
    fn known(&self, key: String, path: impl Fn() -> PathBuf) -> Option<ID2D1Bitmap1> {
        if let Some(b) = self.seen.borrow().get(&key) {
            return b.clone();
        }
        let mut m = self.missing.borrow_mut();
        if !m.iter().any(|x| x.0 == key) {
            m.push((key, path()));
        }
        None
    }

    /// Náhľad obsahu pre mriežku. Kým nie je, alebo súbor žiadny nemá, kreslí sa ikona.
    fn thumbnail(&self, ext: &str, dir: &Path, e: &Entry) -> Option<ID2D1Bitmap1> {
        // Zo servera a archívu sa nečíta a súbor, ktorý je iba v cloude, by sa kvôli náhľadu stiahol.
        if !PICTURED.contains(&ext) || e.attr & CLOUD != 0 || archive::split(dir).is_some() || remote::is(dir) {
            return None;
        }
        let path = dir.join(&e.name);
        // Po prepísaní súboru má nový kľúč, a teda aj nový náhľad.
        let key = format!("*{}*{}", e.time, path.to_string_lossy());
        if let Some(b) = self.seen.borrow().get(&key) {
            return b.clone();
        }
        let mut m = self.missing.borrow_mut();
        if !m.iter().any(|x| x.0 == key) {
            m.push((key, path));
        }
        None
    }

    pub fn end(&self) {
        let m = std::mem::take(&mut *self.missing.borrow_mut());
        if m.is_empty() {
            return;
        }
        *self.wanted.lock().unwrap() = m;
        let _ = self.tx.borrow_mut().get_or_insert_with(|| self.worker()).send(());
    }

    fn worker(&self) -> Sender<()> {
        let (tx, rx) = channel::<()>();
        let (wanted, found, (to, message)) = (self.wanted.clone(), self.found.clone(), self.notify);
        std::thread::spawn(move || {
            unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            let wic = picture::factory();
            for _ in rx {
                let mut any = false;
                loop {
                    let next = wanted.lock().unwrap().pop();
                    let Some((key, path)) = next else { break };
                    let px = wic.as_ref().ok().and_then(|w| match key.chars().next() {
                        Some('.') => by_kind(w, &path),
                        // Odkaz môže viesť na cudzí server, čítanie obsahu by sa tam prihlásilo.
                        Some('*') if linked(&path) => None,
                        Some('*') => crate::apps::thumbnail(&path, 192).ok(),
                        _ if linked(&path) => by_kind(w, &path),
                        _ => own_icon(w, &path),
                    });
                    found.lock().unwrap().push((key, px));
                    any = true;
                }
                if any {
                    unsafe { _ = PostMessageW(Some(HWND(to as _)), message, WPARAM(0), LPARAM(0)) };
                }
            }
            unsafe { CoUninitialize() };
        });
        tx
    }

    /// Prevezme prečítané ikony. Vráti, či pribudli.
    pub fn collect(&self, p: &Painter) -> bool {
        let new = std::mem::take(&mut *self.found.lock().unwrap());
        let mut seen = self.seen.borrow_mut();
        if seen.len() > MAX_ICONS {
            seen.clear();
        }
        let any = !new.is_empty();
        for (key, px) in new {
            seen.insert(key, px.and_then(|(w, h, px)| p.bitmap(w, h, &px).ok()));
        }
        any
    }
}

type Wic = windows::Win32::Graphics::Imaging::IWICImagingFactory;

fn pixels(wic: &Wic, i: HICON) -> Option<Pixels> {
    if i.is_invalid() {
        return None;
    }
    let px = picture::from_icon(wic, i).ok();
    unsafe { _ = DestroyIcon(i) };
    px
}

fn shell_icon(wic: &Wic, path: &Path, attr: FILE_FLAGS_AND_ATTRIBUTES, how: SHGFI_FLAGS) -> Option<Pixels> {
    let mut i = SHFILEINFOW::default();
    let (path, n) = (HSTRING::from(path), size_of::<SHFILEINFOW>() as u32);
    unsafe { SHGetFileInfoW(&path, attr, Some(&mut i), n, SHGFI_ICON | SHGFI_LARGEICON | how) };
    pixels(wic, i.hIcon)
}

/// Ikona podľa prípony, na disk sa nejde.
fn by_kind(wic: &Wic, path: &Path) -> Option<Pixels> {
    shell_icon(wic, path, FILE_ATTRIBUTE_NORMAL, SHGFI_USEFILEATTRIBUTES)
}

/// Symbolický odkaz alebo spojenie priečinkov, na cieľ sa pri tom nesiaha. Súbory z OneDrive to nie sú.
fn linked(p: &Path) -> bool {
    // Čo sa nedá zistiť, berie sa ako odkaz.
    std::fs::symlink_metadata(p).map_or(true, |m| m.file_type().is_symlink())
}

/// Vlastná ikona súboru. Odkaz sa Windows nikdy nedá celý: ikonu by hľadal aj na cudzom serveri
/// a pri tom by sa tam prihlásil. Stačilo by otvoriť priečinok so stiahnutým súborom.
fn own_icon(wic: &Wic, path: &Path) -> Option<Pixels> {
    let ext = path.extension().unwrap_or_default().to_ascii_uppercase();
    let (icon, n, target) = match ext.to_str() {
        Some("LNK") => read_lnk(path).unwrap_or_default(),
        Some("URL") => read_url(path),
        _ => return shell_icon(wic, path, FILE_ATTRIBUTE_NORMAL, SHGFI_FLAGS(0)),
    };
    let icon = here(&icon).and_then(|f| unsafe {
        let mut i = HICON::default();
        let size = GetSystemMetrics(SM_CXICON) as u32;
        let _ = SHDefExtractIconW(&HSTRING::from(f.as_path()), n, 0, Some(&mut i), None, size);
        pixels(wic, i)
    });
    let of_target = || {
        let t = here(&target)?;
        if t.is_dir() {
            // Obyčajný priečinok, vlastnú ikonu z `desktop.ini` treba obísť z rovnakého dôvodu.
            return shell_icon(wic, Path::new("x"), FILE_ATTRIBUTE_DIRECTORY, SHGFI_USEFILEATTRIBUTES);
        }
        let ext = t.extension()?.to_ascii_uppercase();
        match ext.to_str()? {
            "LNK" | "URL" => None,
            e if OWN.contains(&e) => shell_icon(wic, &t, FILE_ATTRIBUTE_NORMAL, SHGFI_FLAGS(0)),
            _ => by_kind(wic, &Path::new("x").with_extension(ext)),
        }
    };
    icon.or_else(of_target).or_else(|| by_kind(wic, &Path::new("x").with_extension(ext)))
}

fn text(buf: &[u16]) -> String {
    String::from_utf16_lossy(&buf[..buf.iter().position(|c| *c == 0).unwrap_or(0)])
}

/// Súbor s ikonou, jej číslo a cieľ odkazu. Cieľ sa nehľadá, iba prečíta.
fn read_lnk(p: &Path) -> Option<(String, i32, String)> {
    unsafe {
        let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        l.cast::<IPersistFile>().ok()?.Load(&HSTRING::from(p), STGM_READ).ok()?;
        let (mut icon, mut target, mut n) = ([0u16; 1024], [0u16; 1024], 0);
        let _ = l.GetIconLocation(&mut icon, &mut n);
        let _ = l.GetPath(&mut target, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32);
        Some((text(&icon), n, text(&target)))
    }
}

fn read_url(p: &Path) -> (String, i32, String) {
    let (s, p, mut icon) = (w!("InternetShortcut"), HSTRING::from(p), [0u16; 1024]);
    unsafe {
        GetPrivateProfileStringW(s, w!("IconFile"), None, Some(&mut icon), &p);
        (text(&icon), GetPrivateProfileIntW(s, w!("IconIndex"), 0, &p), String::new())
    }
}

/// Cesta s doplnenými premennými, iba ak vedie na disk v tomto PC a nikde po ceste nie je odkaz.
fn here(p: &str) -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    unsafe { ExpandEnvironmentStringsW(&HSTRING::from(p), Some(&mut buf)) };
    let p = text(&buf);
    let [a, b':', b'\\', ..] = p.as_bytes() else { return None };
    let kind = unsafe { GetDriveTypeW(&HSTRING::from(format!("{}:\\", *a as char))) };
    let ours = a.is_ascii_alphabetic() && [DRIVE_REMOVABLE, DRIVE_FIXED, DRIVE_CDROM, DRIVE_RAMDISK].contains(&kind);
    let p = PathBuf::from(p);
    // Od koreňa dolu: pohľad na hlbšiu časť by už prešiel cez odkaz vyššie.
    let parts: Vec<&Path> = p.ancestors().collect();
    (ours && !parts.iter().rev().any(|a| linked(a))).then_some(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_never_overlap() {
        for w in [250.0, 429.0, 430.0, 540.0, 1600.0] {
            let c = columns(w);
            assert!(c.windows(2).all(|p| p[0].1 + p[0].2 <= p[1].1), "{w}: {c:?}");
            assert!(c[0].2 > 60.0 && c.last().is_some_and(|l| l.1 + l.2 <= w), "{w}: {c:?}");
        }
        assert_eq!((columns(300.0).len(), columns(500.0).len(), columns(600.0).len()), (2, 3, 4));
    }

    #[test]
    fn links_are_recognised_without_following() {
        let dir = std::env::temp_dir().join(format!("ostro-odkaz-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("ciel")).unwrap();
        std::fs::write(dir.join("a.jpg"), "").unwrap();
        // Spojenie priečinkov sa dá vytvoriť aj bez práv na symbolické odkazy.
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([dir.join("odkaz.jpg"), dir.join("ciel")])
            .output()
            .unwrap();
        assert!(made.status.success());
        assert!(linked(&dir.join("odkaz.jpg")) && !linked(&dir.join("a.jpg")) && !linked(&dir.join("ciel")));
        // Cieľ a ikona zástupcu nesmú viesť ani cez odkaz vyššie v ceste.
        std::fs::write(dir.join("ciel").join("i.ico"), "").unwrap();
        let at = |p: PathBuf| here(p.to_str().unwrap());
        assert!(at(dir.join("ciel").join("i.ico")).is_some());
        assert!(at(dir.join("odkaz.jpg").join("i.ico")).is_none() && at(dir.join("odkaz.jpg")).is_none());
        std::fs::remove_dir(dir.join("odkaz.jpg")).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn windows_knows_file_icons() {
        unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let wic = picture::factory().unwrap();
        let (w, h, px) = by_kind(&wic, Path::new("x.TXT")).unwrap();
        assert!(w == h && w >= 32 && px.iter().any(|b| *b != 0));
        let exe = crate::apps::system_dir().join("notepad.exe");
        assert!(own_icon(&wic, &exe).is_some());
    }

    /// Odkaz s ikonou na sieti: `localhost` by ju naozaj dal, 192.0.2.1 neexistuje a pokus o spojenie by trval sekundy.
    #[test]
    fn links_never_reach_for_the_network() {
        unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let wic = picture::factory().unwrap();
        let d = std::env::temp_dir().join(format!("ostro-ikony-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        // Celá purpurová, takú Windows nemá.
        let mut ico = vec![0, 0, 1, 0, 1, 0, 32, 32, 0, 0, 1, 0, 32, 0];
        let head = [40u32, 32, 64, 1 | 32 << 16, 0, 4096 + 128, 0, 0, 0, 0];
        for n in [40 + 4096 + 128, 22].iter().chain(&head) {
            ico.extend(u32::to_le_bytes(*n));
        }
        ico.extend([255, 0, 255, 255].repeat(1024));
        ico.extend([0; 128]);
        let ours = d.join("p.ico");
        std::fs::write(&ours, ico).unwrap();
        let ours = ours.to_str().unwrap().to_owned();
        let far = format!("\\\\localhost\\{}$\\{}", &ours[..1], &ours[3..]);
        let dead = "\\\\192.0.2.1\\a\\x.ico";
        let lnk = |target: &str, icon: &str| unsafe {
            let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
            // Cieľ na sieti by si už zápis odkazu overoval.
            if !target.is_empty() {
                l.SetPath(&HSTRING::from(target)).unwrap();
            }
            l.SetIconLocation(&HSTRING::from(icon), 0).unwrap();
            let p = d.join("x.lnk");
            l.cast::<IPersistFile>().unwrap().Save(&HSTRING::from(p.as_path()), true).unwrap();
            p
        };
        let url = |icon: &str| {
            let p = d.join("x.url");
            std::fs::write(
                &p,
                format!("[InternetShortcut]\r\nURL=https://a.invalid/\r\nIconFile={icon}\r\nIconIndex=0\r\n"),
            )
            .unwrap();
            p
        };
        let pink = |p: PathBuf| {
            let (w, h, px) = own_icon(&wic, &p).unwrap();
            px[((h / 2 * w + w / 2) * 4) as usize..][..3] == [255, 0, 255]
        };
        let exe = crate::apps::system_dir().join("notepad.exe");
        let exe = exe.to_str().unwrap();
        assert!(pink(lnk(exe, &ours)) && pink(url(&ours)) && pink(lnk(&ours, "")));
        let from = std::time::Instant::now();
        for icon in [&far, dead, "//192.0.2.1/a/x.ico", "\\\\?\\UNC\\192.0.2.1\\a\\x.ico"] {
            assert!(!pink(lnk(exe, icon)) && !pink(url(icon)), "{icon}");
        }
        assert!(!pink(lnk(&far, "")));
        assert!(from.elapsed().as_secs() < 3, "{:?}", from.elapsed());
        std::fs::remove_dir_all(d).unwrap();
    }
}
