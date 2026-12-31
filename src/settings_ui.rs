//! Okno nastavení. Existuje iba kým je otvorené, potom uvoľní všetku pamäť.
// shortcut: čítačky obrazovky ho nevidia (vlastné kreslenie bez UI Automation), doplniť pred vydaním.
use crate::card::{self, Action, Page, Track, Ui, View};
use crate::gfx::*;
use crate::icons;
use crate::lang::{self, LANGS, tf, tr};
use crate::links::{self, AGENTS, Status};
use crate::settings::{ALPHA, DOCK_SIZE, DOCK_ZOOM, EDGE, Edge, Motion, PARTS, PROGRESS, ROUND, SIZE, Settings, Style};
use crate::takeover::Take;
use crate::theme::*;
use crate::wallpaper::{KINDS, VIDEO};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;

pub const W: f32 = 780.0;
pub const H: f32 = 662.0;
pub const BG: Color = rgb(0x0b0b0c);
const SIDE: f32 = 200.0;

pub struct State<'a> {
    pub settings: &'a Settings,
    pub section: usize,
    /// Farba, ktorá sa práve upravuje, poradie v `PARTS`.
    pub part: usize,
    pub autostart: bool,
    /// Priečinky a Win+E v správcovi súborov.
    pub takes: [bool; 2],
    pub sample: Option<&'a Track>,
    pub k: f32,
    /// Ukážky vstavaných tapiet.
    pub previews: &'a [ID2D1Bitmap1],
    /// Pripojenie agentov v poradí `AGENTS`.
    pub links: &'a [Status],
}

pub fn draw(p: &Painter, ui: &mut Ui, s: &State) {
    ui.hits.clear();
    ui.at = (0.0, 0.0, s.k);
    p.place(0.0, 0.0, s.k);
    p.fill(rect(0.0, 0.0, W, H), 0.0, BG);
    p.fill(rect(0.0, 0.0, SIDE, H), 0.0, rgb(0x111113));
    for (i, (icon, name)) in [
        (icons::SLIDERS, tr("Všeobecné")),
        (icons::PALETTE, tr("Vzhľad")),
        (icons::RECORD, tr("Farby a okraj")),
        (icons::DESKTOP, tr("Plocha")),
        (icons::DOCK, tr("Dock")),
        (icons::BOT, tr("Agenti")),
        (icons::FOLDER, tr("Súbory")),
        (icons::INFO, tr("O appke")),
    ]
    .into_iter()
    .enumerate()
    {
        let r = rect(12.0, 16.0 + 42.0 * i as f32, SIDE - 24.0, 36.0);
        let hot = ui.hot(r, Action::Section(i));
        let on = i == s.section;
        p.fill(
            r,
            10.0,
            fade(
                WHITE,
                if on {
                    0.12
                } else if hot {
                    0.06
                } else {
                    0.0
                },
            ),
        );
        p.icon(icon, r.left + 20.0, r.top + 18.0, 18.0, 1.8, fade(WHITE, if on { 1.0 } else { 0.6 }));
        p.text(
            name,
            rect(r.left + 40.0, r.top, 130.0, 36.0),
            Font::Regular,
            14.0,
            Align::Left,
            fade(WHITE, if on { 1.0 } else { 0.7 }),
        );
        card::focus_ring(p, ui, r, 10.0, Action::Section(i));
    }
    match s.section {
        0 => general(p, ui, s),
        1 => look(p, ui, s),
        2 => colors(p, ui, s),
        3 => desktop(p, ui, s),
        4 => dock(p, ui, s),
        AGENTS_AT => agents(p, ui, s),
        6 => files(p, ui, s),
        _ => about(p),
    }
}

/// Poradie sekcie s agentmi.
pub const AGENTS_AT: usize = 5;
const X: f32 = SIDE + 32.0;
const CW: f32 = W - SIDE - 64.0;

fn heading(p: &Painter, t: &str, y: f32) {
    p.text(t, rect(X, y, CW, 34.0), Font::Semibold, 25.0, Align::Left, WHITE);
}

fn row(p: &Painter, y: f32, name: &str, hint: &str) {
    p.text(name, rect(X, y, 260.0, 20.0), Font::Semibold, 14.5, Align::Left, WHITE);
    p.text(hint, rect(X, y + 21.0, 340.0, 18.0), Font::Regular, 12.5, Align::Left, fade(WHITE, 0.55));
}

fn general(p: &Painter, ui: &mut Ui, s: &State) {
    heading(p, tr("Všeobecné"), 20.0);
    row(p, 76.0, tr("Spúšťať s Windows"), tr("Ostrov sa zobrazí hneď po prihlásení."));
    switch(p, ui, 82.0, s.autostart, Action::Autostart);
    p.fill(rect(X, 130.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    row(p, 146.0, tr("Texty piesní"), tr("Názov skladby a interpret sa pošlú službe lrclib.net."));
    switch(p, ui, 152.0, s.settings.lyrics, Action::Lyrics);
    p.fill(rect(X, 200.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    row(p, 216.0, tr("História schránky"), tr("Ostáva v tomto PC. Po ukončení ostane iba pripnuté."));
    switch(p, ui, 222.0, s.settings.clipboard, Action::KeepClips);
    p.fill(rect(X, 270.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    row(p, 286.0, tr("Notifikácie"), tr("Číta ich z Windows, ostávajú v tomto PC."));
    switch(p, ui, 292.0, s.settings.notes, Action::Notes);
    p.fill(rect(X, 340.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    row(p, 356.0, tr("Appky na celú obrazovku"), tr("Pri hre alebo videu sa ostrov sám skryje."));
    p.fill(rect(X, 410.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    row(p, 426.0, tr("Herný pás"), tr("FPS, CPU, GPU a RAM hore nad hrou."));
    segments(
        p,
        ui,
        429.0,
        &[(tr("Vypnutý"), Action::Game(0)), (tr("Pri hrách"), Action::Game(1)), (tr("Vždy"), Action::Game(2))],
        s.settings.game as usize,
    );
    let more = tr("Vždy znamená aj nad videom a nad hrou, ktorú Windows nepozná. Hra musí bežať v okne bez okrajov, \
                vo výhradnom režime celej obrazovky pás nevidno. FPS nemusia ísť pri hrách s ochranou proti podvádzaniu.");
    p.text(more, rect(X, 474.0, CW, 54.0), Font::Regular, 12.5, Align::Left, fade(WHITE, 0.55));
    p.fill(rect(X, 540.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    p.text(tr("Jazyk"), rect(X, 554.0, 260.0, 20.0), Font::Semibold, 14.5, Align::Left, WHITE);
    let all: Vec<_> = LANGS.iter().enumerate().map(|(i, l)| (l.1, Action::Language(i))).collect();
    segments(p, ui, 586.0, &all, s.settings.language);
}

fn switch(p: &Painter, ui: &mut Ui, y: f32, on: bool, a: Action) {
    let r = rect(X + CW - 46.0, y, 46.0, 26.0);
    let hot = ui.hot(r, a);
    p.fill(r, 13.0, if on { rgb(0x3f8f6b) } else { fade(WHITE, if hot { 0.24 } else { 0.16 }) });
    p.circle(if on { r.right - 13.0 } else { r.left + 13.0 }, r.top + 13.0, 9.5, WHITE);
    card::focus_ring(p, ui, rect(r.left - 4.0, r.top - 4.0, 54.0, 34.0), 17.0, a);
}

/// Živý náhľad: tá istá karta, aká sa kreslí na ostrove.
fn preview(p: &Painter, s: &State) {
    let box_ = rect(X, 20.0, CW, 172.0);
    p.fill(box_, 18.0, rgb(0x35506b));
    p.circle(X + 70.0, 128.0, 48.0, rgb(0x5c7f8f));
    p.circle(X + CW - 90.0, 92.0, 62.0, rgb(0x8a6f86));
    let th = &s.settings.theme();
    let k = 0.66;
    let (w, h) = (card::W * k, 225.0 * k);
    let (l, t) = (X + (CW - w) / 2.0, if s.settings.notch { 20.0 } else { 30.0 });
    let mut outline = crate::shape(rect(l, t, w, h), 33.0 * th.round, 9.0, s.settings.notch.then_some(Edge::Top));
    if let (Ok(geo), Some(track)) = (p.g.path(&outline, true), s.sample) {
        p.clip(&geo, || {
            p.fill(rect(l - 20.0, t, w + 40.0, h), 0.0, fade(th.bg, th.alpha * if th.glass { 0.55 } else { 1.0 }));
            if th.cover
                && let Some((_, cover)) = &track.art
            {
                p.backdrop(cover, rect(l - 12.0, t, w + 24.0, h), th.alpha);
            }
            p.place(l * s.k, t * s.k, k * s.k);
            p.wear(Some(th));
            let mut v = View {
                page: Page::Tab(0),
                theme: th,
                track: Some(track),
                dot: card::tab_x(0),
                phase: 0.0,
                lyric: None,
                scrub: None,
                desk: None,
                height: 225.0,
                leaving: None,
            };
            card::draw(p, &mut Ui::default(), &mut v, 1.0);
            p.wear(None);
            p.place(0.0, 0.0, s.k);
        });
        if let Some((c, width)) = th.edge.filter(|e| e.1 > 0.0) {
            if s.settings.notch {
                outline.pop();
            }
            if let Ok(line) = p.g.path(&outline, false) {
                unsafe { p.dc.DrawGeometry(&line, p.ink(c), width, None) };
            }
        }
    }
}

/// Farba, hrúbka a ostatné úpravy, ktoré prekryjú tému.
fn colors(p: &Painter, ui: &mut Ui, s: &State) {
    let l = &s.settings.look;
    preview(p, s);
    row(p, 208.0, tr("Vlastný vzhľad"), tr("Prekryje farby témy. Výber inej témy ho vypne."));
    switch(p, ui, 214.0, l.on, Action::Look);
    p.fill(rect(X, 260.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    if !l.on {
        let more = tr("Zapni ho a zmeň farbu pozadia, akcentu, textu aj okraja, hrúbku okraja, zaoblenie rohov, \
                    priehľadnosť a priebeh skladby. Platí pre ostrov, dock, widgety, herný pás aj panel s webom. \
                    Úpravy ostanú uložené, aj keď ho vypneš.");
        p.text(more, rect(X, 276.0, CW, 80.0), Font::Regular, 13.5, Align::Left, fade(WHITE, 0.6));
        return;
    }
    let name = |t: &str, y: f32| p.text(t, rect(X, y, 200.0, 28.0), Font::Semibold, 14.5, Align::Left, WHITE);
    name(tr("Farba"), 275.0);
    let parts = [0, 1, 2, 3].map(|i| (tr(PARTS[i].1), Action::LookPart(i)));
    segments(p, ui, 272.0, &parts, s.part);
    for (i, t) in [tr("Odtieň"), tr("Sýtosť"), tr("Jas")].into_iter().enumerate() {
        let y = 314.0 + 32.0 * i as f32;
        name(t, y);
        color_slider(p, ui, y, l.colors[s.part], i);
    }
    p.fill(rect(X, 416.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    for (i, (t, v, a)) in [
        (tr("Hrúbka okraja"), l.edge, Action::LookEdge),
        (tr("Zaoblenie rohov"), l.round, Action::LookRound),
        (tr("Krytie pozadia"), l.alpha, Action::LookAlpha),
    ]
    .into_iter()
    .enumerate()
    {
        let y = 426.0 + 34.0 * i as f32;
        name(t, y);
        slider(p, ui, y, v, a);
    }
    name(tr("Priebeh skladby"), 533.0);
    let lines = [0, 1, 2, 3].map(|i| (tr(PROGRESS[i].1), Action::LookProgress(i)));
    segments(p, ui, 530.0, &lines, l.progress);
    name(tr("Farby podľa obalu skladby"), 573.0);
    switch(p, ui, 574.0, l.cover, Action::LookCover);
    card::text_button(p, ui, rect(X, 614.0, 196.0, 32.0), tr("Prevziať farby z témy"), Action::LookReset);
}

/// Posuvník jednej zložky farby. Pozadie ukazuje, čo z posunutia vznikne.
fn color_slider(p: &Painter, ui: &mut Ui, y: f32, c: Hsv, i: usize) {
    const N: usize = 48;
    let a = Action::LookTone(i);
    let (w, x) = (384.0, X + CW - 384.0);
    ui.hot(rect(x, y, w, 28.0), a);
    let step = w / N as f32;
    for n in 0..N {
        let mut shade = if i == 0 { [0.0, 0.85, 0.95] } else { c };
        shade[i] = n as f32 / (N - 1) as f32;
        // Presah zakryje svetlé škáry medzi dielikmi.
        let over = if n + 1 < N { 0.6 } else { 0.0 };
        p.fill(rect(x + step * n as f32, y + 8.0, step + over, 12.0), 0.0, from_hsv(shade));
    }
    p.stroke(rect(x - 0.5, y + 7.5, w + 1.0, 13.0), 2.0, 1.0, fade(WHITE, 0.25));
    let at = x + w * c[i];
    p.circle(at, y + 14.0, 10.0, WHITE);
    p.circle(at, y + 14.0, 7.5, from_hsv(c));
    card::focus_ring(p, ui, rect(x - 12.0, y, w + 24.0, 28.0), 10.0, a);
}

fn look(p: &Painter, ui: &mut Ui, s: &State) {
    preview(p, s);
    let mut y = 212.0;
    p.text(tr("Téma"), rect(X, y, 200.0, 20.0), Font::Semibold, 14.5, Align::Left, WHITE);
    let th = s.settings.theme();
    let step = (CW + 10.0) / THEMES.len() as f32;
    for i in 0..THEMES.len() {
        card::swatch(p, ui, rect(X + step * i as f32, y + 28.0, step - 10.0, 40.0), i, &th);
    }

    y = 326.0;
    row(p, y, tr("Poloha"), tr("Na boku stojí ostrov na výšku."));
    let at = [Edge::Top, Edge::Left, Edge::Right];
    let names =
        [(tr("Hore"), Action::Edge(at[0])), (tr("Vľavo"), Action::Edge(at[1])), (tr("Vpravo"), Action::Edge(at[2]))];
    segments(p, ui, y + 3.0, &names, at.iter().position(|e| *e == s.settings.edge).unwrap_or(0));
    y += 62.0;
    row(p, y, tr("Tvar"), tr("Notch vychádza z okraja, ostrov pláva pri ňom."));
    segments(
        p,
        ui,
        y + 3.0,
        &[(tr("Ostrov"), Action::Shape(false)), (tr("Notch"), Action::Shape(true))],
        s.settings.notch as usize,
    );
    y += 62.0;
    row(p, y, tr("Veľkosť v pokoji"), tr("Malý ostrov s hodinami."));
    slider(p, ui, y + 6.0, s.settings.size, Action::Size);
    y += 62.0;
    row(p, y, tr("Veľkosť po otvorení"), tr("Karta, text aj tlačidlá naraz."));
    slider(p, ui, y + 6.0, s.settings.open_size, Action::OpenSize);
    y += 62.0;
    row(p, y, tr("Pohyb"), tr("Šetrný režim kreslí najviac 30 snímok."));
    segments(
        p,
        ui,
        y + 3.0,
        &[(tr("Plynulý"), Action::Motion(0)), (tr("Vyvážený"), Action::Motion(1)), (tr("Šetrný"), Action::Motion(2))],
        match s.settings.motion {
            Motion::Fluid => 0,
            Motion::Balanced => 1,
            Motion::Saver => 2,
        },
    );
}

fn desktop(p: &Painter, ui: &mut Ui, s: &State) {
    heading(p, tr("Plocha"), 20.0);
    row(p, 76.0, tr("Živá tapeta"), tr("Stojí, keď ju zakryje okno alebo je obrazovka zamknutá."));
    let step = (CW + 12.0) / 3.0;
    for (i, (_, name)) in KINDS.iter().enumerate() {
        let r = rect(X + step * (i % 3) as f32, 128.0 + 128.0 * (i / 3) as f32, step - 12.0, 92.0);
        let a = Action::Wallpaper(i);
        let hot = ui.hot(Rect { bottom: r.bottom + 26.0, ..r }, a);
        let on = i == s.settings.wallpaper;
        match s.previews.get(i.wrapping_sub(1)) {
            Some(b) => p.rounded_image(b, r, 14.0),
            None => {
                p.fill(r, 14.0, fade(WHITE, 0.07));
                let icon = if i == VIDEO { icons::PLAY } else { icons::CLOSE };
                let c = fade(WHITE, 0.6);
                p.icon(icon, (r.left + r.right) / 2.0, r.top + 46.0, 26.0, if i == VIDEO { 0.0 } else { 1.8 }, c);
            }
        }
        let edge = if on {
            1.0
        } else if hot {
            0.55
        } else {
            0.16
        };
        p.stroke(r, 14.0, if on { 2.0 } else { 1.0 }, fade(WHITE, edge));
        card::focus_ring(p, ui, rect(r.left - 4.0, r.top - 4.0, r.right - r.left + 8.0, 100.0), 17.0, a);
        let t = rect(r.left, r.bottom + 5.0, r.right - r.left, 20.0);
        p.text(tr(name), t, Font::Regular, 13.0, Align::Center, fade(WHITE, if on { 1.0 } else { 0.65 }));
    }

    let video = std::path::Path::new(&s.settings.video);
    let name =
        video.file_name().map_or(tr("Zatiaľ žiadne nie je vybraté.").into(), |n| n.to_string_lossy().into_owned());
    row(p, 396.0, tr("Vlastné video"), &name);
    card::text_button(p, ui, rect(X + CW - 100.0, 399.0, 100.0, 32.0), tr("Vybrať…"), Action::PickVideo);
    p.fill(rect(X, 450.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    row(p, 466.0, tr("Tapeta aj na batérii"), tr("Vypnuté šetrí batériu, tapeta bez zásuvky stojí."));
    switch(p, ui, 472.0, s.settings.on_battery, Action::OnBattery);
    p.fill(rect(X, 520.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    row(p, 536.0, tr("Widgety na ploche"), tr("Pripni ich špendlíkom na karte Widgety."));
}

fn dock(p: &Painter, ui: &mut Ui, s: &State) {
    let d = &s.settings.dock;
    let islands = d.style == Style::Islands;
    heading(p, tr("Dock"), 20.0);
    let mut y = 62.0;
    // Riadok s popisom a čiara nad ním, ovládač si každý dá na `y + 6`.
    let mut next = |p: &Painter, title: &str, hint: &str| {
        let at = y;
        if at > 70.0 {
            p.fill(rect(X, at - 8.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
        }
        row(p, at, title, hint);
        y += 58.0;
        at + 6.0
    };
    let at = next(p, tr("Dock namiesto panela Windows"), tr("Leží nad appkami. Panel Windows sa iba skryje."));
    switch(p, ui, at, s.settings.taskbar, Action::Taskbar);
    let at = next(p, tr("Typ docku"), tr("Farby a zaoblenie sa menia vo Farbách a okraji."));
    let styles = [("Apple", 0), (tr("Terajší"), 1), (tr("Ostrovčeky"), 2)].map(|(n, i)| (n, Action::DockStyle(i)));
    segments(p, ui, at - 4.0, &styles, d.style as usize);
    let at = next(p, tr("Režim"), tr("Dock, ponuky a náhľady okien."));
    let modes = [(tr("Tmavý"), Action::DockLight(false)), (tr("Svetlý"), Action::DockLight(true))];
    segments(p, ui, at - 4.0, &modes, d.light as usize);
    if d.style == Style::Apple {
        let at = next(p, tr("Poloha"), tr("Pri ktorom okraji obrazovky dock stojí."));
        let sides = [(tr("Dole"), 0), (tr("Vľavo"), 1), (tr("Vpravo"), 2)].map(|(n, i)| (n, Action::DockSide(i)));
        segments(p, ui, at - 4.0, &sides, d.side as usize);
    }
    if islands {
        let at = next(p, tr("Spojiť do jedného"), tr("Ostrovčeky v jednom páse uprostred."));
        switch(p, ui, at, d.join, Action::DockJoin);
    }
    let at = next(p, tr("Veľkosť"), tr("Celý dock v pokoji."));
    slider(p, ui, at, d.size, Action::DockSize);
    if !islands {
        let at = next(p, tr("Zväčšenie pod myšou"), tr("O koľko ikona narastie. Nula ho vypne."));
        slider(p, ui, at, d.zoom, Action::DockZoom);
    }
    let at = next(p, tr("Automaticky skrývať"), tr("Ukáže sa, keď myšou prídeš na okraj obrazovky."));
    switch(p, ui, at, d.hide, Action::DockHide);
    let at = next(p, tr("Bodky pod otvorenými appkami"), tr("Appku, ktorá ťa volá, označí oranžová aj bez nich."));
    switch(p, ui, at, d.dots, Action::DockDots);
}

fn files(p: &Painter, ui: &mut Ui, s: &State) {
    heading(p, tr("Súbory"), 20.0);
    row(p, 76.0, tr("Priečinky otvárať v Ostre"), tr("Dvojklik na priečinok alebo disk otvorí správcu súborov."));
    switch(p, ui, 82.0, s.takes[0], Action::Take(Take::Folders));
    p.fill(rect(X, 130.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    row(p, 146.0, tr("Win+E otvorí Ostro"), tr("Správca súborov namiesto Prieskumníka."));
    switch(p, ui, 152.0, s.takes[1], Action::Take(Take::WinE));
    p.fill(rect(X, 200.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    row(p, 216.0, tr("Vyberať súbory v Ostre"), tr("Namiesto okien „Uložiť ako“ a „Otvoriť“ v appkách."));
    switch(p, ui, 222.0, s.settings.pick, Action::PickFiles);
    p.fill(rect(X, 270.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    let more =
        tr("Prieskumník ostáva v PC a po vypnutí je všetko ako predtým. „Zobraziť v priečinku“ z iných appiek \
                   a Ovládací panel ostávajú v ňom.");
    p.text(more, rect(X, 286.0, CW, 60.0), Font::Regular, 12.5, Align::Left, fade(WHITE, 0.55));
}

fn agents(p: &Painter, ui: &mut Ui, s: &State) {
    heading(p, tr("Agenti"), 20.0);
    let mut y = 76.0;
    for (i, (a, status)) in AGENTS.iter().zip(s.links).enumerate() {
        let file = links::file(i).file_name().unwrap_or_default().to_string_lossy().into_owned();
        let off = tf("Pridá záznam do jeho {}, pôvodný odloží.", &[&file]);
        let (hint, button) = match status {
            Status::Missing => (tr("Na tomto počítači nie je."), None),
            Status::Off => (off.as_str(), Some(tr("Pripojiť"))),
            Status::On => (tr(a.after), Some(tr("Odpojiť"))),
            Status::Old => (tr("Záznam je starý alebo vedie na iné Ostro."), Some(tr("Opraviť"))),
            Status::Broken(why) => (tr(why), Some(tr("Skúsiť znova"))),
        };
        row(p, y, a.name, hint);
        if let Some(b) = button {
            card::text_button(p, ui, rect(X + CW - 116.0, y + 4.0, 116.0, 32.0), b, Action::AgentLink(i));
        }
        y += 54.0;
        p.fill(rect(X, y, CW, 1.0), 0.0, fade(WHITE, 0.08));
        y += 14.0;
    }
    row(p, y, tr("Povoľovať z ostrova"), tr("Vypnuté: Ostro iba ukáže, že agent čaká."));
    switch(p, ui, y + 6.0, s.settings.approve, Action::AgentApprove);
    y += 54.0;
    p.fill(rect(X, y, CW, 1.0), 0.0, fade(WHITE, 0.08));
    y += 14.0;
    row(p, y, tr("Vlastný agent"), tr("Nech spustí: ostro.exe --agent Meno pracuje \"úloha\""));
    card::text_button(p, ui, rect(X + CW - 116.0, y + 4.0, 116.0, 32.0), tr("Kopírovať"), Action::AgentCopy);
    let more = tr("Namiesto pracuje môže byť caka, hotovo alebo chyba.");
    p.text(more, rect(X, y + 39.0, CW, 18.0), Font::Regular, 12.5, Align::Left, fade(WHITE, 0.55));
}

fn segments(p: &Painter, ui: &mut Ui, y: f32, items: &[(&str, Action)], current: usize) {
    let w = 78.0;
    let x = X + CW - w * items.len() as f32;
    p.fill(rect(x - 3.0, y, w * items.len() as f32 + 6.0, 34.0), 17.0, fade(WHITE, 0.08));
    for (i, (name, a)) in items.iter().enumerate() {
        let r = rect(x + w * i as f32, y + 3.0, w, 28.0);
        let hot = ui.hot(r, *a);
        let on = i == current;
        p.fill(r, 14.0, if on { rgb(0xf2f1ed) } else { fade(WHITE, if hot { 0.08 } else { 0.0 }) });
        p.text(name, r, Font::Semibold, 13.0, Align::Center, if on { rgb(0x111111) } else { fade(WHITE, 0.75) });
        card::focus_ring(p, ui, r, 14.0, *a);
    }
}

/// Rozsah posuvníka a jeho krok. Iné akcie ho nemajú.
pub fn range(a: Action) -> Option<(f32, f32, f32)> {
    let ((min, max), step) = match a {
        Action::Size | Action::OpenSize => (SIZE, 0.05),
        Action::DockSize => (DOCK_SIZE, 0.05),
        Action::DockZoom => (DOCK_ZOOM, 0.05),
        Action::LookTone(_) => ((0.0, 1.0), 0.005),
        Action::LookEdge => (EDGE, 0.5),
        Action::LookRound => (ROUND, 0.05),
        Action::LookAlpha => (ALPHA, 0.05),
        _ => return None,
    };
    Some((min, max, step))
}

fn slider(p: &Painter, ui: &mut Ui, y: f32, value: f32, a: Action) {
    let Some((min, max, _)) = range(a) else { return };
    let (w, x) = (170.0, X + CW - 226.0);
    let r = rect(x, y, w, 28.0);
    ui.hot(r, a);
    let at = x + w * (value - min) / (max - min);
    p.fill(rect(x, y + 11.5, w, 5.0), 2.5, fade(WHITE, 0.16));
    p.fill(rect(x, y + 11.5, at - x, 5.0), 2.5, WHITE);
    p.circle(at, y + 14.0, 8.5, WHITE);
    let pct =
        if a == Action::LookEdge { lang::decimal(format!("{value:.1} px")) } else { format!("{:.0} %", value * 100.0) };
    p.text(&pct, rect(X + CW - 56.0, y, 56.0, 28.0), Font::Mono, 13.0, Align::Right, fade(WHITE, 0.75));
    card::focus_ring(p, ui, rect(x - 12.0, y, w + 24.0, 28.0), 10.0, a);
}

fn about(p: &Painter) {
    heading(p, "Ostro", 20.0);
    let v = &tf("Verzia {}, fáza 11", &[&env!("CARGO_PKG_VERSION")]);
    p.text(v, rect(X, 58.0, CW, 22.0), Font::Regular, 14.0, Align::Left, fade(WHITE, 0.6));
    let lines = tr(
        "Nastavenia sú v priečinku %APPDATA%\\Ostro. Na internet ide iba názov skladby a interpret, ak si zapneš texty piesní, mesto, ak si zapneš počasie, a stránky, ktoré si sám otvoríš v paneli. Čo robia AI agenti, Ostro neukladá ani nikam neposiela. Počasie: Open-Meteo.com (CC BY 4.0).",
    );
    p.text(lines, rect(X, 98.0, CW, 160.0), Font::Regular, 14.0, Align::Left, fade(WHITE, 0.8));
}

/// Hodnota posuvníka z polohy myši, zaokrúhlená na krok.
pub fn slider_value(r: &Rect, x: f32, (min, max, step): (f32, f32, f32)) -> f32 {
    let t = ((x - r.left) / (r.right - r.left)).clamp(0.0, 1.0);
    // Cez prevrátenú hodnotu, aby z 1,1 nebolo 1,1000001.
    let n = 1.0 / step;
    ((min + t * (max - min)) * n).round() / n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slider_ends_and_steps() {
        let r = rect(100.0, 0.0, 200.0, 10.0);
        let size = range(Action::Size).unwrap();
        assert_eq!(slider_value(&r, 0.0, size), SIZE.0);
        assert_eq!(slider_value(&r, 900.0, size), SIZE.1);
        assert_eq!(slider_value(&r, 200.0, size), 1.1);
        assert_eq!(slider_value(&r, 151.0, range(Action::LookEdge).unwrap()), 1.5);
    }
}
