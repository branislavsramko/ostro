//! Náhľad súboru (F3) v okne správcu: klávesy, posun, priblíženie, video a kreslenie. Čítanie súborov je v `preview.rs`.
use super::*;
use crate::anim::Spring;
use crate::card::time;
use crate::editor::Editor;
use crate::manager_ui::{TOP, button, hot, window_buttons};
use crate::preview::{self, Ink, Loaded, Sheet, Text};
use crate::wallpaper::Video;
use std::collections::HashMap;
use std::sync::atomic::AtomicU64;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;

/// Časti náhľadu, na ktoré sa dá kliknúť.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum See {
    Body,
    Close,
    Back,
    Next,
    Out,
    In,
    Fit,
    Play,
    Mute,
    Seek,
    Bar,
}

/// Výška riadka textu a pruhu s ovládaním videa.
const LINE: f32 = 19.0;
const CODE: f32 = 13.0;
const FILM: f32 = 46.0;

/// Náhľad, ktorý sa má práve čítať. Vlákna, ktoré medzitým predbehol ďalší súbor, nič nerobia.
static NOW: AtomicU64 = AtomicU64::new(0);

struct Film {
    video: Video,
    screen: Option<((u32, u32), ID3D11Texture2D, ID2D1Bitmap1)>,
    /// Prvá snímka už prišla a tá posledná ešte nie je prevzatá.
    ready: bool,
    fresh: bool,
    /// Dokedy čakať na snímku po posune v zastavenom videu.
    until: Instant,
}

enum Body {
    Loading,
    No(String),
    /// Obrázok alebo PDF. Pri strane je šírka, v akej je nakreslená, a či má byť cez ňu niečo vidno.
    Sheet(Sheet, HashMap<usize, (u32, Option<ID2D1Bitmap1>)>, bool),
    Text(Text, Strip),
    Film(Film),
}

enum Hold {
    Pan((f32, f32)),
    /// Kde v držadle posuvníka je myš.
    Bar(f32),
    Seek,
}

pub struct Preview {
    // Obsah prvý: video musí skončiť skôr než vlákno, ktoré ho otvorilo.
    body: Body,
    ask: Sender<(usize, u32)>,
    /// Strana PDF sa práve kreslí, ďalšia sa vypýta až po nej.
    waits: bool,
    born: Instant,
    job: u64,
    path: PathBuf,
    bytes: u64,
    /// Posun obsahu a veľkosť miesta naň, v pixeloch.
    at: (f64, f64),
    view: (f64, f64),
    pub lag: Spring,
    hold: Option<Hold>,
    mute: bool,
    /// Otvorená úprava textu, leží nad jeho miestom.
    edit: Option<Editor>,
    /// F4 zo zoznamu: po prečítaní sa hneď upravuje.
    want_edit: bool,
}

impl Preview {
    fn row(k: f32) -> f64 {
        (LINE * k).round() as f64
    }

    /// Ako veľmi sa dá posúvať do strany a dole.
    fn room(&self, k: f32) -> (f64, f64) {
        let all = match &self.body {
            Body::Sheet(s, ..) => s.size(),
            Body::Text(t, _) => (0.0, t.rows.len() as f64 * Self::row(k)),
            _ => (0.0, 0.0),
        };
        (all.0 - self.view.0, all.1 - self.view.1)
    }

    /// Obsah neujde z okna, menší obrázok a strana sú v strede.
    fn settle(&mut self, k: f32) {
        let mid = matches!(self.body, Body::Sheet(..));
        let one = |at: f64, room: f64| match () {
            _ if room > 0.0 => at.clamp(0.0, room),
            _ if mid => room / 2.0,
            _ => 0.0,
        };
        let room = self.room(k);
        self.at = (one(self.at.0, room.0), one(self.at.1, room.1));
    }

    pub(super) fn stale(&mut self) {
        if let Body::Text(_, strip) = &mut self.body {
            strip.stale();
        }
    }

    fn top(&self) -> f64 {
        (self.at.1 - self.lag.x as f64).round()
    }

    fn scroll(&mut self, to: f64, smooth: bool, k: f32) {
        let was = self.at.1;
        self.at.1 = to;
        self.settle(k);
        if smooth { self.lag.x += (self.at.1 - was) as f32 } else { self.lag.snap(0.0) }
    }

    /// Držadlo posuvníka: posun od vrchu a výška, v pixeloch.
    fn thumb(&self, k: f32) -> Option<(f64, f64)> {
        let (room, view) = (self.room(k).1, self.view.1);
        let h = (view * view / (room + view)).max(34.0 * k as f64).min(view);
        (room > 0.0).then(|| ((view - h) * (self.top() / room).clamp(0.0, 1.0), h))
    }

    fn film(&self) -> Option<&Film> {
        if let Body::Film(f) = &self.body { Some(f) } else { None }
    }

    /// Čo treba spraviť pred kreslením okna: prispôsobiť sa jeho veľkosti, zalomiť text, prevziať snímku videa.
    pub fn prepare(&mut self, p: &Painter, view: (u32, u32), k: f32, th: &Theme) -> Result<()> {
        self.view = (view.0 as f64, view.1 as f64);
        let mut cell = 0.0;
        match &mut self.body {
            Body::Sheet(s, ..) if s.fit => {
                let to = s.fitting(self.view, k as f64);
                self.at.1 *= to / s.scale;
                s.scale = to;
            }
            Body::Text(t, _) => {
                cell = p.width(&"0".repeat(100), Font::Code, CODE) / 100.0;
                let room = view.0 as f32 / k - gutter(t, cell) - 20.0;
                let top = (self.at.1 / Self::row(k)) as usize;
                let now = t.wrap((room / cell) as usize, top);
                if now != top {
                    self.at.1 = now as f64 * Self::row(k);
                }
            }
            _ => {}
        }
        self.settle(k);
        let top = self.top();
        match &mut self.body {
            Body::Text(t, strip) => {
                let (t, h) = (&*t, Self::row(k) as i64);
                strip.update(p, view, top.max(0.0) as i64, |from, to, zero| {
                    for n in from / h..=(to - 1).max(0) / h {
                        p.place(0.0, (n * h - zero) as f32, k);
                        text_row(p, t, n as usize, cell, th);
                    }
                })?;
            }
            Body::Sheet(s, all, _) if s.pdf => {
                // Strana nad oknom a pod ním sa pripraví vopred, vzdialené sa zabudnú.
                let seen = s.seen(top, self.view.1);
                let near = s.seen(top - self.view.1, self.view.1 * 3.0);
                all.retain(|n, _| near.iter().any(|x| x.0 == *n));
                let mut need = seen.iter().chain(&near).map(|x| (x.0, s.sharp(x.0)));
                if !self.waits
                    && let Some(x) = need.find(|x| all.get(&x.0).is_none_or(|b| b.0 != x.1))
                {
                    self.waits = self.ask.send(x).is_ok();
                }
            }
            Body::Film(f) => {
                if let Err(e) = f.take(p, view) {
                    self.body = Body::No(e.message());
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Rozmery, strana alebo počet riadkov a veľkosť súboru.
    fn facts(&self) -> String {
        let more = match &self.body {
            Body::Sheet(s, ..) if s.pdf => {
                let half = self.view.1 / 2.0;
                let n = s
                    .seen(self.top() + half, 1.0)
                    .first()
                    .or(s.seen(self.top(), self.view.1).last())
                    .map_or(0, |x| x.0);
                tf("Strana {} z {}", &[&(n + 1), &s.pages.len()])
            }
            Body::Sheet(s, ..) => format!("{} × {}", s.pages[0].0, s.pages[0].1),
            Body::Text(t, _) if t.cut => tr("Iba začiatok súboru").into(),
            Body::Text(t, _) => match &self.edit {
                Some(e) => return e.say.into(),
                None => tf("Riadky: {}", &[&t.count()]),
            },
            Body::Film(f) => format!("{} × {}", f.video.size.0, f.video.size.1),
            _ => return size(self.bytes),
        };
        format!("{more} · {}", size(self.bytes))
    }
}

impl Film {
    fn paused(&self) -> bool {
        unsafe { self.video.engine.IsPaused().as_bool() || self.video.engine.IsEnded().as_bool() }
    }

    fn length(&self) -> f64 {
        let d = unsafe { self.video.engine.GetDuration() };
        if d.is_finite() { d.max(0.0) } else { 0.0 }
    }

    fn part(&self) -> f32 {
        (unsafe { self.video.engine.GetCurrentTime() } / self.length().max(0.001)).clamp(0.0, 1.0) as f32
    }

    fn seek(&mut self, to: f64) {
        self.until = Instant::now() + Duration::from_secs(1);
        unsafe { _ = self.video.engine.SetCurrentTime(to.clamp(0.0, self.length())) };
    }

    /// Snímka v takej veľkosti, v akej ju vidno, zmenší ju grafická karta.
    fn take(&mut self, p: &Painter, view: (u32, u32)) -> Result<()> {
        if !self.ready {
            return Ok(());
        }
        let (mut ax, mut ay) = (0, 0);
        unsafe { self.video.engine.GetVideoAspectRatio(Some(&mut ax), Some(&mut ay))? };
        let h = self.video.size.1.max(1) as f32;
        let w = if ax > 0 && ay > 0 { h * ax as f32 / ay as f32 } else { self.video.size.0.max(1) as f32 };
        let k = (view.0 as f32 / w).min(view.1 as f32 / h);
        let size = ((w * k).round().max(1.0) as u32, (h * k).round().max(1.0) as u32);
        if self.screen.as_ref().is_none_or(|s| s.0 != size) {
            self.screen = None;
            let (t, b) = p.screen(size.0, size.1)?;
            (self.screen, self.fresh) = (Some((size, t, b)), true);
        }
        if let Some((_, t, _)) = self.screen.as_ref().filter(|_| std::mem::take(&mut self.fresh)) {
            let to = RECT { right: size.0 as i32, bottom: size.1 as i32, ..Default::default() };
            unsafe { self.video.engine.TransferVideoFrame(t, None, &to, None)? };
        }
        Ok(())
    }
}

/// Miesto na čísla riadkov.
fn gutter(t: &Text, cell: f32) -> f32 {
    t.count().to_string().len().max(3) as f32 * cell + 30.0
}

fn text_row(p: &Painter, t: &Text, n: usize, cell: f32, th: &Theme) {
    let Some(r) = t.rows.get(n) else { return };
    let left = gutter(t, cell);
    if t.starts(r) {
        let all = rect(0.0, 0.0, left - 16.0, LINE);
        p.text(&(r.line + 1).to_string(), all, Font::Code, 12.0, Align::Right, fade(WHITE, 0.3));
    }
    for (col, s, ink) in t.parts(r) {
        let c = match ink {
            Ink::Plain => fade(WHITE, 0.92),
            Ink::Word => th.accent,
            Ink::Value => ORANGE,
            Ink::Note => fade(WHITE, 0.45),
        };
        p.text(s, rect(left + col as f32 * cell, 0.0, 1e4, LINE), Font::Code, CODE, Align::Left, c);
    }
}

impl Manager {
    /// F3 na riadku pod kurzorom.
    pub(super) fn view_file(&mut self) {
        if self.in_bin(self.active) {
            return;
        }
        let t = self.panes[self.active].tab();
        match t.current().map(|e| (t.path.join(&e.name), e.size, e.is_dir())) {
            Some((path, bytes, false)) => self.show_file(path, bytes),
            Some(_) => self.toast(tr("Náhľad je iba pre súbory").into(), false),
            None => {}
        }
    }

    fn show_file(&mut self, path: PathBuf, bytes: u64) {
        if !self.may_leave() {
            return;
        }
        (self.popup, self.edit, self.palette) = (None, None, None);
        self.next += 1;
        let (job, tx, hwnd) = (self.next, self.tx.clone(), self.hwnd.0 as isize);
        NOW.store(job, SeqCst);
        let old = self.look.take();
        unsafe { _ = ReleaseCapture() };
        let mute = old.as_ref().is_some_and(|l| l.mute);
        // Pri držanej šípke by sa inak naraz čítali desiatky veľkých obrázkov.
        let hurry = old.is_some_and(|l| matches!(l.body, Body::Loading) || l.born.elapsed().as_millis() < 80);
        let (ask, pages) = channel();
        let (file, gpu) = (path.clone(), preview::Sent(self.g.d3d.clone()));
        std::thread::spawn(move || {
            if hurry {
                std::thread::sleep(Duration::from_millis(80));
            }
            if NOW.load(SeqCst) == job {
                match archive::to_temp(&file, || NOW.load(SeqCst) == job) {
                    Ok(p) => preview::serve(&p, gpu, (hwnd, MSG_NEWS), pages, |l| tell(&tx, News::Look(job, l))),
                    Err(e) => tell(&tx, News::Look(job, Loaded::No(e))),
                }
            }
        });
        self.look = Some(Preview {
            body: Body::Loading,
            ask,
            waits: false,
            born: Instant::now(),
            job,
            path,
            bytes,
            at: (0.0, 0.0),
            view: (1.0, 1.0),
            lag: Spring::new(0.0, 0.16, 1.0),
            hold: None,
            mute,
            edit: None,
            want_edit: false,
        });
        self.dirty = true;
        // Malý súbor je prečítaný skôr, než by sa stihla ukázať prázdna plocha.
        let end = Instant::now() + Duration::from_millis(if hurry { 0 } else { 50 });
        while self.look.as_ref().is_some_and(|l| matches!(l.body, Body::Loading))
            && let Ok(n) = self.rx.recv_timeout(end.saturating_duration_since(Instant::now()))
        {
            self.news(n);
        }
    }

    /// F4: text sa upraví hneď tu, ostatné a to, čo sa tu nedá, v cudzom editore.
    pub(super) fn edit_here(&mut self, path: PathBuf) {
        let here = archive::split(&path).is_none() && !remote::is(&path) && preview::is_text(&path);
        let Some(bytes) = std::fs::metadata(&path).ok().filter(|_| here).map(|m| m.len()) else {
            return work::edit_file(path, self.tx.clone());
        };
        self.show_file(path, bytes);
        // Malý súbor je už prečítaný, väčší ešte príde.
        if let Some(l) = &mut self.look {
            l.want_edit = true;
        }
        self.edit_loaded();
    }

    fn edit_loaded(&mut self) {
        let Some(l) = &mut self.look else { return };
        if !l.want_edit || matches!(l.body, Body::Loading) {
            return;
        }
        l.want_edit = false;
        let path = l.path.clone();
        self.start_edit(None);
        if self.look.as_ref().is_some_and(|l| l.edit.is_none()) {
            self.close_view();
            work::edit_file(path, self.tx.clone());
        }
    }

    pub(super) fn loaded(&mut self, job: u64, l: Loaded) {
        let p = self.surf.painter(&self.g);
        let Some(v) = self.look.as_mut().filter(|v| v.job == job) else { return };
        let bitmap = |(w, h, px): crate::picture::Pixels| p.bitmap(w, h, &px);
        v.body = match l {
            Loaded::No(why) => Body::No(why),
            Loaded::Text(t) => Body::Text(t, Strip::default()),
            Loaded::Pdf(pages) if pages.is_empty() => Body::No(tr("PDF je poškodené alebo sa nedá prečítať").into()),
            Loaded::Pdf(pages) => Body::Sheet(Sheet::new(pages, true), HashMap::new(), false),
            Loaded::Image((w, h), px, clear) => match bitmap(px) {
                Ok(b) => Body::Sheet(Sheet::new(vec![(w as f32, h as f32)], false), [(0, (w, Some(b)))].into(), clear),
                Err(e) => Body::No(e.message()),
            },
            Loaded::Page(n, width, px) => {
                v.waits = false;
                if let Body::Sheet(_, all, _) = &mut v.body {
                    all.insert(n, (width, px.and_then(|x| bitmap(x).ok())));
                }
                return;
            }
            Loaded::Video(preview::Sent(video)) => {
                unsafe {
                    _ = video.engine.SetMuted(v.mute);
                    _ = video.engine.Play();
                }
                Body::Film(Film { video, screen: None, ready: false, fresh: false, until: Instant::now() })
            }
        };
        self.edit_loaded();
    }

    /// `false` = v úprave sú neuložené zmeny a človek sa to práve dozvedel. Druhý pokus ich zahodí.
    fn may_leave(&mut self) -> bool {
        let Some(e) = self.look.as_mut().and_then(|l| l.edit.as_mut()) else { return true };
        if !e.modified() || std::mem::replace(&mut e.warned, true) {
            return true;
        }
        e.say = tr("Neuložené! Ctrl+S uloží, Esc zahodí");
        self.dirty = true;
        false
    }

    /// Prepne náhľad textu na úpravu. `at` je bod obrazovky, na ktorý sa kliklo.
    fn start_edit(&mut self, at: Option<(f32, f32)>) {
        let (hwnd, x, y) = {
            let (x, y, ..) = self.pixels(self.stage(false));
            (self.hwnd, x as i32, y as i32)
        };
        let Some(l) = &mut self.look else { return };
        let Body::Text(t, _) = &l.body else { return };
        if l.edit.is_some() || archive::split(&l.path).is_some() || remote::is(&l.path) {
            return;
        }
        let top = t.rows.get((l.top().max(0.0) / Preview::row(self.k)) as usize).map_or(0, |r| r.line as usize);
        match Editor::open(hwnd, &l.path, preview::TEXT) {
            Ok(mut e) => {
                e.say = tr("Ctrl+S uloží · Esc späť");
                let bg = Color { a: 1.0, ..self.th.bg };
                e.wear(bg, self.th.text, CODE * 0.75);
                l.edit = Some(e);
                l.lag.snap(0.0);
                self.place_editor();
                let click = at.map(|m| (m.0 as i32 - x, m.1 as i32 - y));
                if let Some(e) = self.look.as_ref().and_then(|l| l.edit.as_ref()) {
                    e.enter(top, click);
                }
                self.dirty = true;
            }
            Err(why) => self.toast(why, false),
        }
    }

    /// Okno úpravy drží miesto obsahu. Pod otázkou a ponukou správcu sa skryje, inak by ich prekrylo.
    pub(super) fn place_editor(&self) {
        let Some(e) = self.look.as_ref().and_then(|l| l.edit.as_ref()) else { return };
        let (x, y, w, h) = self.pixels(self.stage(false));
        let shown = !self.covered() && self.context.is_none();
        e.place(self.hwnd, shown.then_some((x as i32, y as i32, w as i32, h as i32)));
    }

    /// Klávesy a pravé tlačidlo v okne úpravy, ktoré patria správcovi. `true` = správa je vybavená.
    pub(super) fn editor_message(&mut self, m: &MSG) -> bool {
        let Some(e) = self.look.as_mut().and_then(|l| l.edit.as_mut()).filter(|e| e.hwnd == m.hwnd) else {
            return false;
        };
        if !matches!(m.message, WM_KEYDOWN | WM_SYSKEYDOWN) {
            return false;
        }
        let down = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
        let key = VIRTUAL_KEY(m.wParam.0 as u16);
        match key {
            VK_ESCAPE | VK_F3 => _ = self.close_view(),
            VK_S if down(VK_CONTROL) && !down(VK_MENU) => {
                e.save();
                self.dirty = true;
            }
            // Zavrie správcu ako inde, nie iba okno úpravy.
            VK_F4 if down(VK_MENU) => unsafe {
                _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            },
            _ => {
                if e.warned {
                    (e.warned, e.say) = (false, tr("Ctrl+S uloží · Esc späť"));
                    self.dirty = true;
                }
                return false;
            }
        }
        true
    }

    /// `false` = ostal otvorený, lebo sú v ňom neuložené zmeny.
    pub(super) fn close_view(&mut self) -> bool {
        if !self.may_leave() {
            return false;
        }
        if self.look.take().is_some() {
            unsafe { _ = SetActiveWindow(self.hwnd) };
            NOW.store(0, SeqCst);
            self.dirty = true;
            unsafe {
                _ = ReleaseCapture();
                // Obrázky a video si nechajú v pamäti veľa miesta.
                SetTimer(Some(self.hwnd), T_TRIM, 2000, None);
            }
        }
        true
    }

    /// Grafika sa vytvorila nanovo, obrázky zo starej už neplatia.
    pub(super) fn view_again(&mut self) {
        // Rozpísaný text sa nesmie stratiť, plocha pod ním sa prekreslí sama.
        if let Some(l) = self.look.take_if(|l| l.edit.is_none()) {
            self.show_file(l.path, l.bytes);
        }
    }

    /// Ďalší alebo predošlý súbor v zozname, priečinky preskočí.
    fn view_next(&mut self, back: bool) {
        if !self.may_leave() {
            return;
        }
        let t = self.panes[self.active].tab();
        let file = |r: &usize| t.entry(*r).is_some_and(|e| !e.is_dir());
        let to = if back { (0..t.cursor).rev().find(file) } else { (t.cursor + 1..t.order.len()).find(file) };
        if let Some(row) = to {
            self.panes[self.active].tab_mut().mark_all(false);
            self.cursor(row, false);
            self.view_file();
        }
    }

    pub(super) fn view_pause(&mut self) {
        if let Some(f) = self.look.as_ref().and_then(|l| l.film()) {
            unsafe { _ = f.video.engine.Pause() };
        }
    }

    /// Prevezme snímku videa, ak je nová.
    pub(super) fn view_tick(&mut self) {
        let Some(l) = &mut self.look else { return };
        let Body::Film(f) = &mut l.body else { return };
        match f.video.next_frame() {
            Ok(false) => return,
            Ok(true) => (f.ready, f.fresh) = (true, true),
            Err(e) => l.body = Body::No(e.message()),
        }
        self.dirty = true;
    }

    /// Ako dlho smie okno spať. Pri videu sa pozerá, či neprišla ďalšia snímka.
    pub(super) fn pulse(&self) -> u32 {
        let shown = unsafe { IsWindowVisible(self.hwnd).as_bool() && !IsIconic(self.hwnd).as_bool() };
        let film = self.look.as_ref().and_then(|l| l.film()).filter(|_| shown);
        film.filter(|f| !f.paused() || f.until > Instant::now()).map_or(INFINITE, |_| 8)
    }

    // --- Vstup ---

    pub(super) fn is_editor(&self, h: HWND) -> bool {
        self.look.as_ref().and_then(|l| l.edit.as_ref()).is_some_and(|e| e.hwnd == h)
    }

    /// Miesto na obsah v jednotkách návrhu.
    fn stage(&self, film: bool) -> Rect {
        let (w, h) = (self.size.0 as f32 / self.k, self.size.1 as f32 / self.k);
        Rect { left: 8.0, top: TOP, right: w - 8.0, bottom: h - 8.0 - if film { FILM } else { 0.0 } }
    }

    /// Čiara s časom videa.
    fn film_bar(&self) -> Rect {
        let r = self.stage(true);
        rect(r.left + 112.0, r.bottom + FILM / 2.0 + 2.0, r.right - r.left - 230.0, 4.0)
    }

    pub(super) fn see(&mut self, a: See) {
        let middle = self.look.as_ref().map_or((0.0, 0.0), |l| (l.view.0 / 2.0, l.view.1 / 2.0));
        match a {
            See::Close => {
                self.close_view();
                return;
            }
            See::Back => return self.view_next(true),
            See::Next => return self.view_next(false),
            See::In => return self.view_zoom(1.25, middle),
            See::Out => return self.view_zoom(0.8, middle),
            _ => {}
        }
        let Some(l) = &mut self.look else { return };
        match (a, &mut l.body) {
            (See::Fit, Body::Sheet(s, ..)) => s.fit = true,
            (See::Play, Body::Film(f)) => unsafe {
                _ = if f.paused() { f.video.engine.Play() } else { f.video.engine.Pause() };
            },
            (See::Mute, Body::Film(f)) => {
                l.mute = !l.mute;
                unsafe { _ = f.video.engine.SetMuted(l.mute) };
            }
            _ => {}
        }
        self.dirty = true;
    }

    /// `at` je bod plochy v pixeloch, ktorý ostane na mieste.
    fn view_zoom(&mut self, by: f64, at: (f64, f64)) {
        let k = self.k;
        let Some(l) = &mut self.look else { return };
        if let Body::Sheet(s, ..) = &mut l.body {
            l.at = s.zoom(s.scale * by, at, l.at, l.view, k as f64);
            l.lag.snap(0.0);
            l.settle(k);
            self.dirty = true;
        }
    }

    fn view_scroll(&mut self, by: f64, smooth: bool) {
        let (k, smooth) = (self.k, smooth && !self.still);
        if let Some(l) = &mut self.look {
            l.scroll(l.at.1 + by, smooth, k);
            self.dirty = true;
        }
    }

    /// Kým je náhľad otvorený, zoznam pod ním žiadny kláves nedostane. F8 by zmazal súbor, ktorý nevidno.
    pub(super) fn view_key(&mut self, key: VIRTUAL_KEY, ctrl: bool) -> bool {
        let Some(l) = &mut self.look else { return false };
        let (page, line) = (l.view.1 * 0.9, 3.0 * Preview::row(self.k));
        match key {
            VK_ESCAPE | VK_F3 => _ = self.close_view(),
            VK_LEFT | VK_RIGHT if ctrl => {
                if let Body::Film(f) = &mut l.body {
                    let now = unsafe { f.video.engine.GetCurrentTime() };
                    f.seek(now + if key == VK_LEFT { -10.0 } else { 10.0 });
                }
            }
            VK_LEFT => self.view_next(true),
            VK_RIGHT => self.view_next(false),
            VK_SPACE if l.film().is_some() => self.see(See::Play),
            VK_UP => self.view_scroll(-line, false),
            VK_DOWN => self.view_scroll(line, false),
            VK_PRIOR => self.view_scroll(-page, true),
            VK_NEXT => self.view_scroll(page, true),
            VK_HOME => self.view_scroll(-1e12, false),
            VK_END => self.view_scroll(1e12, false),
            VK_RETURN => launch(l.path.clone(), 0, self.tx.clone()),
            VK_F4 if matches!(l.body, Body::Text(..)) && archive::split(&l.path).is_none() && !remote::is(&l.path) => {
                let was = l.path.clone();
                self.start_edit(None);
                // Čo sa tu upraviť nedá, otvorí sa po starom.
                if self.look.as_ref().is_some_and(|l| l.edit.is_none()) {
                    work::edit_file(was, self.tx.clone());
                }
            }
            VK_F4 if archive::split(&l.path).is_none() && !remote::is(&l.path) => {
                work::edit_file(l.path.clone(), self.tx.clone())
            }
            _ => {}
        }
        true
    }

    fn view_letter(&mut self, c: char) {
        match c {
            // Zatvára tu, nie pri klávese: ten istý stlačený medzerník by ho hneď otvoril znova.
            ' ' if self.look.as_ref().is_some_and(|l| l.film().is_none()) => _ = self.close_view(),
            '+' | '=' => self.see(See::In),
            '-' => self.see(See::Out),
            '0' => self.see(See::Fit),
            'm' | 'M' => self.see(See::Mute),
            '1' => {
                let l = self.look.as_ref();
                if let Some((Body::Sheet(s, ..), (w, h))) = l.map(|l| (&l.body, l.view)) {
                    let real = if s.pdf { self.k as f64 } else { 1.0 };
                    self.view_zoom(real / s.scale, (w / 2.0, h / 2.0));
                }
            }
            _ => {}
        }
    }

    fn view_drag(&mut self, m: (f32, f32)) {
        let (bar, k, top) = (self.film_bar(), self.k, self.pixels(self.stage(false)).1 as f64);
        let Some(l) = &mut self.look else { return };
        match l.hold {
            Some(Hold::Pan(from)) => {
                l.at.0 -= (m.0 - from.0) as f64;
                l.hold = Some(Hold::Pan(m));
                l.scroll(l.at.1 - (m.1 - from.1) as f64, false, k);
            }
            Some(Hold::Bar(hold)) => {
                if let Some((_, h)) = l.thumb(k) {
                    let part = (m.1 as f64 - top - hold as f64) / (l.view.1 - h).max(1.0);
                    l.scroll(part * l.room(k).1, false, k);
                }
            }
            Some(Hold::Seek) => {
                if let Body::Film(f) = &mut l.body {
                    let part = (m.0 / k - bar.left) / (bar.right - bar.left);
                    f.seek(part.clamp(0.0, 1.0) as f64 * f.length());
                }
            }
            None => return,
        }
        self.dirty = true;
    }

    fn view_down(&mut self, m: (f32, f32), double: bool) {
        let Some(Act::See(a)) = self.under(m) else { return };
        let (x, y, ..) = self.pixels(self.stage(false));
        let (k, y) = (self.k, y as f32);
        if a == See::Body && self.look.as_ref().is_some_and(|l| matches!(l.body, Body::Text(..))) {
            return self.start_edit(Some(m));
        }
        let Some(l) = &mut self.look else { return };
        l.hold = match (a, &mut l.body) {
            (See::Body, Body::Film(_)) => return self.see(See::Play),
            (See::Body, Body::Sheet(s, ..)) if double => {
                if !s.fit {
                    return self.see(See::Fit);
                }
                let real = if s.pdf { 2.0 } else { 1.0 / s.scale };
                return self.view_zoom(real, ((m.0 - x as f32) as f64, (m.1 - y) as f64));
            }
            (See::Body, Body::Sheet(..)) => Some(Hold::Pan(m)),
            (See::Body, _) => return,
            (See::Seek, _) => Some(Hold::Seek),
            (See::Bar, _) => {
                let (top, h) = l.thumb(k).unwrap_or_default();
                let at = m.1 - y - top as f32;
                Some(Hold::Bar(if (0.0..h as f32).contains(&at) { at } else { h as f32 / 2.0 }))
            }
            _ => return self.see(a),
        };
        unsafe { SetCapture(self.hwnd) };
        self.view_drag(m);
    }

    /// Správy, ktoré patria náhľadu a nie zoznamom pod ním. `None` = nech pokračujú ďalej.
    pub(super) fn view_message(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<isize> {
        let covered = self.covered();
        let l = self.look.as_mut()?;
        let at = crate::mouse(lp);
        match msg {
            WM_MOUSEMOVE if l.hold.is_some() => {
                if covered || wp.0 & 1 == 0 {
                    l.hold = None;
                    unsafe { _ = ReleaseCapture() };
                } else {
                    self.view_drag(at);
                }
                return None;
            }
            WM_LBUTTONUP if l.hold.take().is_some() => unsafe { _ = ReleaseCapture() },
            // Otázka z fronty je nad náhľadom.
            _ if covered => return None,
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => self.view_down(at, msg == WM_LBUTTONDBLCLK),
            WM_MOUSEWHEEL => {
                let (by, m) = ((wp.0 >> 16 & 0xffff) as i16 as f64 / 120.0, self.client(lp));
                let (x, y, ..) = self.pixels(self.stage(false));
                let image = matches!(&self.look.as_ref()?.body, Body::Sheet(s, ..) if !s.pdf);
                if image || wp.0 & 8 != 0 {
                    self.view_zoom(1.2f64.powf(by), (m.0 as f64 - x as f64, m.1 as f64 - y as f64));
                } else {
                    let step = self.wheel_step(self.look.as_ref()?.view.1, Preview::row(self.k));
                    self.view_scroll(-by * step, by.abs() >= 1.0);
                }
            }
            WM_CHAR => self.view_letter(char::from_u32(wp.0 as u32)?),
            WM_MBUTTONDOWN | WM_RBUTTONDOWN | WM_XBUTTONUP | WM_CONTEXTMENU => {}
            _ => return None,
        }
        Some(0)
    }

    // --- Kreslenie ---

    pub fn view_size(&self, l: &Preview) -> (u32, u32) {
        let (_, _, w, h) = self.pixels(self.stage(l.film().is_some()));
        (w, h)
    }

    pub fn draw_view(&self, p: &Painter, ui: &mut Ui, l: &Preview, w: f32) {
        self.view_head(p, ui, l, w);
        let r = self.stage(l.film().is_some());
        let (x, y, pw, ph) = self.pixels(r);
        let (x, y, k) = (x as f32, y as f32, self.k);
        p.fill(r, ROUND_M * self.th.round, fade(WHITE, 0.03));
        hot(ui, r, Act::See(See::Body));
        let say = |text: &str, dy: f32, light: f32| {
            let y = (r.top + r.bottom) / 2.0 + dy;
            let r = Rect { top: y - 30.0, bottom: y + 30.0, left: r.left + 20.0, right: r.right - 20.0 };
            p.text(text, r, Font::Regular, 14.0, Align::Center, fade(WHITE, light));
        };
        match &l.body {
            Body::Loading => say(tr("Načítavam…"), 0.0, 0.55),
            Body::No(why) => {
                p.icon(
                    icons::PAGE,
                    (r.left + r.right) / 2.0,
                    (r.top + r.bottom) / 2.0 - 70.0,
                    44.0,
                    1.2,
                    fade(WHITE, 0.4),
                );
                say(why, 0.0, 0.8);
                say(tr("Enter ho otvorí v appke, ktorá k nemu patrí"), 40.0, 0.45);
            }
            Body::Text(_, strip) => {
                strip.draw(p, x, y);
                p.place(0.0, 0.0, k);
            }
            Body::Sheet(s, all, clear) => {
                p.place(0.0, 0.0, 1.0);
                p.crop(rect(x, y, pw as f32, ph as f32), || {
                    let top = l.top();
                    for (n, px, py, w, h) in s.seen(top, l.view.1) {
                        let b = all.get(&n).and_then(|b| b.1.as_ref().map(|i| (b.0, i)));
                        let (left, top) = ((px - l.at.0).round() as f32 + x, (py - top).round() as f32 + y);
                        let mut r = rect(left, top, w.round() as f32, h.round() as f32);
                        if s.pdf || *clear {
                            // Papier je vždy biely. Priesvitný obrázok je na sivej, čierny aj biely na nej vidno.
                            p.fill(r, 0.0, rgb(if s.pdf { 0xfefefe } else { 0x808080 }));
                        }
                        let Some((width, b)) = b else { continue };
                        if s.pdf && width == s.sharp(n) && width == w.round() as u32 {
                            // Presne na pixely, inak by písmo stratilo ostrosť.
                            r.bottom = r.top + unsafe { b.GetSize() }.height;
                        }
                        p.image(b, r, 1.0);
                    }
                });
                p.place(0.0, 0.0, k);
            }
            Body::Film(f) => {
                if let Some((size, _, b)) = &f.screen {
                    let at = rect(
                        x + ((pw - size.0.min(pw)) / 2) as f32,
                        y + ((ph - size.1.min(ph)) / 2) as f32,
                        size.0 as f32,
                        size.1 as f32,
                    );
                    p.place(0.0, 0.0, 1.0);
                    p.backdrop(b, at, 1.0);
                    p.place(0.0, 0.0, k);
                }
                self.view_film(p, ui, l, f);
            }
        }
        if let Some((top, h)) = l.thumb(k).filter(|_| !matches!(&l.body, Body::Sheet(s, ..) if !s.pdf)) {
            let all = Rect { left: r.right - 14.0, ..r };
            let over = hot(ui, all, Act::See(See::Bar)) || matches!(l.hold, Some(Hold::Bar(_)));
            let wide = if over { 8.0 } else { 5.0 };
            let t = rect(r.right - 3.0 - wide, r.top + top as f32 / k + 2.0, wide, h as f32 / k - 4.0);
            // Biela strana by svetlé držadlo skryla.
            p.fill(t, wide / 2.0, Color { a: 0.35, ..self.th.bg });
            p.fill(t, wide / 2.0, fade(WHITE, if over { 0.5 } else { 0.3 }));
        }
    }

    fn view_head(&self, p: &Painter, ui: &mut Ui, l: &Preview, w: f32) {
        window_buttons(p, ui, w, self.max);
        let y = TOP / 2.0;
        let name = tr("Späť");
        let back = rect(8.0, y - 15.0, p.width(name, Font::Semibold, 12.5) + 24.0, 30.0);
        let over = hot(ui, back, Act::See(See::Close));
        p.fill(back, ROUND_S * self.th.round, fade(self.th.accent, if over { 0.4 } else { 0.24 }));
        p.text(name, back, Font::Semibold, 12.5, Align::Center, WHITE);
        button(p, ui, icons::LEFT, (back.right + 22.0, y), true, Act::See(See::Back));
        button(p, ui, icons::RIGHT, (back.right + 54.0, y), true, Act::See(See::Next));
        let mut right = w - 3.0 * 46.0 - 8.0;
        if let Body::Sheet(s, ..) = &l.body {
            button(p, ui, icons::PLUS, (right - 16.0, y), true, Act::See(See::In));
            let r = rect(right - 86.0, y - 15.0, 52.0, 30.0);
            let over = hot(ui, r, Act::See(See::Fit));
            p.fill(r, ROUND_S, fade(WHITE, if over { 0.13 } else { 0.0 }));
            let part = s.scale / if s.pdf { self.k as f64 } else { 1.0 };
            let text = format!("{} %", (part * 100.0).round().max(1.0));
            p.text(&text, r, Font::Regular, 12.5, Align::Center, fade(WHITE, 0.85));
            button(p, ui, icons::MINUS, (right - 104.0, y), true, Act::See(See::Out));
            right -= 128.0;
        }
        let left = back.right + 80.0;
        let (name, facts) = (label(&l.path), l.facts());
        let (n, f) = (p.width(&name, Font::Semibold, 13.5) + 2.0, p.width(&facts, Font::Regular, 12.0) + 14.0);
        // V úzkom okne je dôležitejší názov, pri úprave to, či je uložená.
        let f = match () {
            _ if right - left > f + 80.0 => f,
            _ if l.edit.is_some() => f.min(right - left - 60.0).max(0.0),
            _ => 0.0,
        };
        let r = rect(left, y - 15.0, n.min(right - left - f).max(0.0), 30.0);
        p.text(&name, r, Font::Semibold, 13.5, Align::Left, WHITE);
        if f > 0.0 {
            let r = rect(r.right + 12.0, y - 14.0, f, 30.0);
            p.text(&facts, r, Font::Regular, 12.0, Align::Left, fade(WHITE, 0.55));
        }
    }

    fn view_film(&self, p: &Painter, ui: &mut Ui, l: &Preview, f: &Film) {
        let (r, bar) = (self.stage(true), self.film_bar());
        let y = bar.top + 2.0;
        let c = rect(r.left + 4.0, y - 17.0, 34.0, 34.0);
        let over = hot(ui, c, Act::See(See::Play));
        p.fill(c, 17.0, fade(WHITE, if over { 0.2 } else { 0.1 }));
        p.icon(if f.paused() { icons::PLAY } else { icons::PAUSE }, c.left + 17.0, y, 15.0, 0.0, fade(WHITE, 0.95));
        let part = f.part();
        let when = |x: f32, s: f64, align| {
            let t = rect(x, y - 15.0, 62.0, 30.0);
            p.text(&time(s as f32), t, Font::Regular, 12.5, align, fade(WHITE, 0.75));
        };
        when(bar.left - 72.0, part as f64 * f.length(), Align::Right);
        when(bar.right + 10.0, f.length(), Align::Left);
        let over = hot(ui, Rect { top: y - 13.0, bottom: y + 13.0, ..bar }, Act::See(See::Seek));
        p.fill(bar, 2.0, fade(WHITE, 0.16));
        let x = bar.left + (bar.right - bar.left) * part;
        p.fill(Rect { right: x, ..bar }, 2.0, self.th.accent);
        p.circle(x, y, if over { 7.0 } else { 5.0 }, self.th.accent);
        let x = r.right - 24.0;
        button(p, ui, icons::SPEAKER, (x, y), true, Act::See(See::Mute));
        if l.mute {
            p.line(&[(x - 9.0, y + 9.0), (x + 9.0, y - 9.0)], 2.0, rgb(0xe5484d));
        }
    }
}
