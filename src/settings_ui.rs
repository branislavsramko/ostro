//! Okno nastavení. Existuje iba kým je otvorené, potom uvoľní všetku pamäť.
// shortcut: čítačky obrazovky ho nevidia (vlastné kreslenie bez UI Automation), doplniť pred vydaním.
use crate::card::{self, Action, Page, Track, Ui, View};
use crate::gfx::*;
use crate::icons;
use crate::keys::{self, KEYS};
use crate::lang::{self, LANGS, tf, tr};
use crate::links::{self, AGENTS, Status};
use crate::settings::{ALPHA, AREAS, DOCK_SIZE, DOCK_ZOOM, DOCK, EDGE, Edge, Motion, PARTS, PROGRESS, ROUND, SIZE, Settings, Style, WIDGETS};
use crate::takeover::Take;
use crate::theme::*;
use crate::wallpaper::{KINDS, VIDEO};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;

pub const W: f32 = 780.0;
pub const H: f32 = 706.0;
pub const BG: Color = rgb(0x0b0b0c);
const SIDE: f32 = 200.0;

pub struct State<'a> {
    pub settings: &'a Settings,
    pub section: usize,
    /// Farba, ktorá sa práve upravuje, poradie v `PARTS`.
    pub part: usize,
    /// Časť Ostra, ktorej farby sa upravujú, poradie v `AREAS`.
    pub area: usize,
    pub autostart: bool,
    /// Priečinky a Win+E v správcovi súborov.
    pub takes: [bool; 2],
    pub sample: Option<&'a Track>,
    pub k: f32,
    /// Ukážky vstavaných tapiet.
    pub previews: &'a [ID2D1Bitmap1],
    /// Pripojenie agentov v poradí `AGENTS`.
    pub links: &'a [Status],
    /// Skratky, ktoré už má iná appka.
    pub taken: [bool; keys::N],
    /// Skratka, ktorá sa práve mení, a či bol posledný pokus nevhodný.
    pub catch: Option<(usize, bool)>,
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
        (icons::SQUARES, tr("Témy")),
        (icons::RECORD, tr("Farby a okraj")),
        (icons::DESKTOP, tr("Plocha")),
        (icons::DOCK, tr("Dock")),
        (icons::BOT, tr("Agenti")),
        (icons::FOLDER, tr("Súbory")),
        (icons::CAMERA, tr("Snímky")),
        (icons::KEYBOARD, tr("Skratky")),
        (icons::GRID, "Windows"),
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
        card::focus_ring(p, ui, r, ROUND_M, Action::Section(i));
    }
    match s.section {
        0 => general(p, ui, s),
        1 => look(p, ui, s),
        2 => themes(p, ui, s),
        COLORS_AT => colors(p, ui, s),
        4 => desktop(p, ui, s),
        5 => dock(p, ui, s),
        AGENTS_AT => agents(p, ui, s),
        7 => files(p, ui, s),
        8 => shots(p, ui, s),
        9 => shortcuts(p, ui, s),
        10 => windows(p, ui, s),
        _ => about(p),
    }
}

/// Poradie sekcie s agentmi.
pub const AGENTS_AT: usize = 6;
pub const COLORS_AT: usize = 3;
/// Náhľad vo Farbách, nad ním je výber časti.
const TOP: f32 = 66.0;
/// Ikony častí v poradí `AREAS`.
const AREA_ICONS: [&str; AREAS.len()] = [
    icons::MUSIC,
    icons::DOCK,
    icons::FOLDER,
    icons::GRID,
    icons::SEARCH,
    icons::CAMERA,
    icons::GAUGE,
    icons::GLOBE,
    icons::GAMEPAD,
];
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
    let t = s.settings;
    heading(p, tr("Všeobecné"), 20.0);
    let full = tr("Appky na celú obrazovku");
    let rows = [
        (tr("Spúšťať s Windows"), tr("Ostrov sa zobrazí hneď po prihlásení."), Some((s.autostart, Action::Autostart))),
        (
            tr("Texty piesní"),
            tr("Názov skladby a interpret sa pošlú službe lrclib.net."),
            Some((t.lyrics, Action::Lyrics)),
        ),
        (
            tr("História schránky"),
            tr("Ostáva v tomto PC. Po ukončení ostane iba pripnuté."),
            Some((t.clipboard, Action::KeepClips)),
        ),
        (tr("Notifikácie"), tr("Číta ich z Windows, ostávajú v tomto PC."), Some((t.notes, Action::Notes))),
        (
            tr("Upozorniť na dlhú záťaž"),
            tr("Keď appka dlho berie veľa procesora alebo pamäte."),
            Some((t.strain, Action::Strain)),
        ),
        (full, tr("Pri hre alebo videu sa ostrov sám skryje."), None),
        (tr("Herný pás"), tr("FPS, CPU, GPU a RAM hore nad hrou."), None),
    ];
    let mut y = 68.0;
    for (i, (name, hint, on)) in rows.into_iter().enumerate() {
        if i > 0 {
            p.fill(rect(X, y - 10.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
        }
        row(p, y, name, hint);
        if let Some((on, a)) = on {
            switch(p, ui, y + 6.0, on, a);
        }
        y += 60.0;
    }
    let game = [(tr("Vypnutý"), Action::Game(0)), (tr("Pri hrách"), Action::Game(1)), (tr("Vždy"), Action::Game(2))];
    segments(p, ui, y - 57.0, &game, t.game as usize);
    let more = tr("Vždy znamená aj nad videom a nad hrou, ktorú Windows nepozná. Hra musí bežať v okne bez okrajov, \
                vo výhradnom režime celej obrazovky pás nevidno. FPS nemusia ísť pri hrách s ochranou proti podvádzaniu.");
    p.text(more, rect(X, y - 12.0, CW, 54.0), Font::Regular, 12.5, Align::Left, fade(WHITE, 0.55));
    p.fill(rect(X, y + 52.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    p.text(tr("Jazyk"), rect(X, y + 64.0, 260.0, 20.0), Font::Semibold, 14.5, Align::Left, WHITE);
    let all: Vec<_> = LANGS.iter().enumerate().map(|(i, l)| (l.1, Action::Language(i))).collect();
    segments(p, ui, y + 96.0, &all, t.language);
}

fn switch(p: &Painter, ui: &mut Ui, y: f32, on: bool, a: Action) {
    crate::panels::switch(p, ui, X + CW - 46.0, y, on, a);
}

/// Živý náhľad: tá istá karta, aká sa kreslí na ostrove.
fn preview(p: &Painter, s: &State, y: f32) {
    let box_ = rect(X, y, CW, 172.0);
    p.fill(box_, 18.0, rgb(0x35506b));
    p.circle(X + 70.0, y + 108.0, 48.0, rgb(0x5c7f8f));
    p.circle(X + CW - 90.0, y + 72.0, 62.0, rgb(0x8a6f86));
    let th = &s.settings.theme();
    let k = 0.66;
    let (w, h) = (card::W * k, 225.0 * k);
    let (l, t) = (X + (CW - w) / 2.0, if s.settings.notch { y } else { y + 10.0 });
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
    let (area, skin) = (s.area, s.settings.skin_of(s.area));
    let l = skin.look();
    let y = TOP - 20.0;
    p.text(tr(AREAS[area].1), rect(X, 14.0, 190.0, 34.0), Font::Semibold, 18.0, Align::Left, WHITE);
    for (i, icon) in AREA_ICONS.into_iter().enumerate() {
        let r = rect(X + CW - 36.0 * (AREAS.len() - i) as f32 + 4.0, 15.0, 32.0, 32.0);
        let (a, on) = (Action::LookArea(i), i == area);
        let hot = ui.hot(r, a);
        p.fill(r, 16.0, if on { rgb(0xf2f1ed) } else { fade(WHITE, if hot { 0.16 } else { 0.07 }) });
        let c = if on { rgb(0x111111) } else { fade(WHITE, 0.8) };
        p.icon(icon, r.left + 16.0, r.top + 16.0, 17.0, 1.8, c);
        card::focus_ring(p, ui, r, 16.0, a);
    }
    if area == 0 { preview(p, s, TOP) } else { sample(p, s) }
    mode(p, ui, s, area, X + CW - 70.0, TOP + 14.0);
    row(p, y + 208.0, tr("Vlastný vzhľad"), tr("Prekryje farby témy. Výber inej témy ho vypne."));
    let on = s.settings.custom(area);
    switch(p, ui, y + 214.0, on, Action::Look);
    p.fill(rect(X, y + 260.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    if !on {
        let more = tr("Zapni ho a zmeň farbu pozadia, akcentu, textu aj okraja, hrúbku okraja, zaoblenie rohov, \
                    priehľadnosť a priebeh skladby. Platí pre časť vybranú hore. \
                    Úpravy ostanú uložené, aj keď ho vypneš.");
        p.text(more, rect(X, y + 276.0, CW, 80.0), Font::Regular, 13.5, Align::Left, fade(WHITE, 0.6));
        return;
    }
    let name = |t: &str, y: f32| p.text(t, rect(X, y, 200.0, 28.0), Font::Semibold, 14.5, Align::Left, WHITE);
    name(tr("Farba"), y + 275.0);
    let parts = [0, 1, 2, 3].map(|i| (tr(PARTS[i].1), Action::LookPart(i)));
    segments(p, ui, y + 272.0, &parts, s.part);
    for (i, t) in [tr("Odtieň"), tr("Sýtosť"), tr("Jas")].into_iter().enumerate() {
        let y = y + 314.0 + 32.0 * i as f32;
        name(t, y);
        color_slider(p, ui, y, l.colors[s.part], i);
    }
    p.fill(rect(X, y + 416.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    for (i, (t, v, a)) in [
        (tr("Hrúbka okraja"), l.edge, Action::LookEdge),
        (tr("Zaoblenie rohov"), l.round, Action::LookRound),
        (tr("Krytie pozadia"), l.alpha, Action::LookAlpha),
    ]
    .into_iter()
    .enumerate()
    {
        let y = y + 426.0 + 34.0 * i as f32;
        name(t, y);
        slider(p, ui, y, v, a);
    }
    // Hudbu ukazuje iba ostrov a widgety.
    let music = area == 0 || area == WIDGETS;
    if music {
        name(tr("Priebeh skladby"), y + 533.0);
        let lines = [0, 1, 2, 3].map(|i| (tr(PROGRESS[i].1), Action::LookProgress(i)));
        segments(p, ui, y + 530.0, &lines, l.progress);
        name(tr("Farby podľa obalu skladby"), y + 573.0);
        switch(p, ui, y + 574.0, l.cover, Action::LookCover);
    }
    card::text_button(p, ui, rect(X, y + if music { 614.0 } else { 540.0 }, 196.0, 32.0), tr("Prevziať farby z témy"), Action::LookReset);
}

/// Náhľad ostatných častí: malé okno v ich farbách.
fn sample(p: &Painter, s: &State) {
    let back = rect(X, TOP, CW, 172.0);
    p.fill(back, 18.0, rgb(0x35506b));
    p.circle(X + 70.0, TOP + 108.0, 48.0, rgb(0x5c7f8f));
    p.circle(X + CW - 90.0, TOP + 72.0, 62.0, rgb(0x8a6f86));
    let th = s.settings.theme_of(s.area);
    let r = rect(X + 98.0, TOP + 20.0, CW - 196.0, 132.0);
    let round = ROUND_L * th.round;
    p.fill(r, round, fade(th.bg, th.alpha * if th.glass { 0.55 } else { 1.0 }));
    p.border(r, round, &th, 0.18);
    p.wear(Some(&th));
    p.text(tr(AREAS[s.area].1), rect(r.left + 18.0, r.top + 10.0, 260.0, 24.0), Font::Semibold, 14.0, Align::Left, WHITE);
    for (i, w) in [150.0, 190.0, 120.0].into_iter().enumerate() {
        let y = r.top + 40.0 + 28.0 * i as f32;
        let on = i == 0;
        p.fill(rect(r.left + 10.0, y, r.right - r.left - 20.0, 25.0), ROUND_S * th.round, fade(th.accent, if on { 0.24 } else { 0.0 }));
        p.icon(AREA_ICONS[s.area], r.left + 27.0, y + 12.5, 15.0, 1.7, if on { th.accent } else { fade(WHITE, 0.7) });
        p.fill(rect(r.left + 46.0, y + 9.0, w, 7.0), 3.5, fade(WHITE, if on { 0.9 } else { 0.5 }));
    }
    p.fill(rect(r.right - 84.0, r.top + 18.0, 66.0, 6.0), 3.0, fade(WHITE, 0.15));
    p.fill(rect(r.right - 84.0, r.top + 18.0, 42.0, 6.0), 3.0, th.accent);
    p.wear(None);
}

/// Prepínač režimu časti: mesiac je tmavý, slnko svetlý. Pod myšou vráti názov režimu.
fn mode(p: &Painter, ui: &mut Ui, s: &State, area: usize, x: f32, y: f32) -> Option<&'static str> {
    let light = s.settings.skin_of(area).light;
    let mut name = None;
    p.fill(rect(x, y, 56.0, 28.0), 14.0, rgb(0x232326));
    for (i, icon) in [icons::MOON, icons::SUN].into_iter().enumerate() {
        let (r, a) = (rect(x + 28.0 * i as f32, y, 28.0, 28.0), Action::Light(area, i == 1));
        let (on, hot) = (light == (i == 1), ui.hot(r, a));
        if hot {
            name = Some(if i == 1 { tr("Svetlý") } else { tr("Tmavý") });
        }
        p.fill(r, 14.0, if on { rgb(0xf2f1ed) } else { fade(WHITE, if hot { 0.16 } else { 0.0 }) });
        let c = if on { rgb(0x111111) } else { fade(WHITE, 0.6) };
        p.icon(icon, r.left + 14.0, y + 14.0, 15.0, 1.8, c);
        card::focus_ring(p, ui, r, 14.0, a);
    }
    name
}

/// Téma každej časti zvlášť, všetky na jednej stránke.
fn themes(p: &Painter, ui: &mut Ui, s: &State) {
    heading(p, tr("Témy"), 20.0);
    let more = tr("Mesiac a slnko prepínajú režim iba tej časti. Tlačidlá hore zmenia všetky naraz.");
    p.text(more, rect(X, 56.0, CW, 20.0), Font::Regular, 12.5, Align::Left, fade(WHITE, 0.55));
    let all: Vec<bool> = (0..AREAS.len()).map(|a| s.settings.skin_of(a).light).collect();
    let now = if all.iter().all(|l| *l == all[0]) { usize::from(all[0]) } else { usize::MAX };
    segments(p, ui, 18.0, &[(tr("Tmavý"), Action::LightAll(false)), (tr("Svetlý"), Action::LightAll(true))], now);
    for (area, name) in AREAS.iter().map(|a| a.1).enumerate() {
        let y = 92.0 + 62.0 * area as f32;
        if area > 0 {
            p.fill(rect(X, y - 10.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
        }
        let (own, custom, now) = (s.settings.own(area), s.settings.custom(area), s.settings.skin_of(area).theme);
        let mut hint = match () {
            _ if !own => tr("Ako ostrov"),
            _ if custom => tr("Vlastný vzhľad"),
            _ => tr(THEMES[now].name),
        };
        // Kruh s ikonou alebo s farbou akcentu.
        let mut dot = |n: usize, fill: Color, icon: Result<&'static str, Color>, on: bool, a: Action, name: &'static str| {
            let r = rect(X + CW - 30.0 * (10 - n) as f32 + 2.0, y + 6.0, 28.0, 28.0);
            let hot = ui.hot(r, a);
            if hot {
                hint = name;
            }
            // Vybraný má okolo seba medzeru, biely obrys by na svetlej téme splynul.
            let gap = if on { 4.0 } else { 0.0 };
            let inner = rect(r.left + gap, r.top + gap, 28.0 - 2.0 * gap, 28.0 - 2.0 * gap);
            p.fill(inner, 14.0 - gap, fill);
            match icon {
                Ok(i) => p.icon(i, r.left + 14.0, r.top + 14.0, 15.0, 1.8, WHITE),
                Err(accent) => p.circle(r.left + 14.0, r.top + 14.0, 6.0, accent),
            }
            p.stroke(r, 14.0, if on { 2.0 } else { 1.0 }, fade(WHITE, if on { 1.0 } else if hot { 0.55 } else { 0.18 }));
            card::focus_ring(p, ui, rect(r.left - 2.0, r.top - 2.0, 32.0, 32.0), 16.0, a);
        };
        if area > 0 {
            dot(0, fade(WHITE, 0.06), Ok(icons::LINK), !own, Action::Follow(area), tr("Ako ostrov"));
        }
        let light = s.settings.skin_of(area).light;
        for (i, t) in THEMES.iter().map(|t| if light { t.light() } else { *t }).enumerate() {
            dot(i + 1, t.bg, Err(t.accent), own && !custom && now == i, Action::SetTheme(area, i), tr(t.name));
        }
        dot(9, fade(WHITE, 0.06), Ok(icons::SLIDERS), custom, Action::LookArea(area), tr("Vlastný vzhľad"));
        if let Some(name) = mode(p, ui, s, area, X + CW - 360.0, y + 6.0) {
            hint = name;
        }
        p.text(tr(name), rect(X, y, 154.0, 20.0), Font::Semibold, 14.5, Align::Left, WHITE);
        p.text(hint, rect(X, y + 21.0, 154.0, 18.0), Font::Regular, 12.5, Align::Left, fade(WHITE, 0.55));
    }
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
    preview(p, s, 20.0);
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
            Some(b) => p.rounded_image(b, r, ROUND_L),
            None => {
                p.fill(r, ROUND_L, fade(WHITE, 0.07));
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
        p.stroke(r, ROUND_L, if on { 2.0 } else { 1.0 }, fade(WHITE, edge));
        card::focus_ring(p, ui, rect(r.left - 4.0, r.top - 4.0, r.right - r.left + 8.0, 100.0), ROUND_L + 4.0, a);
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
    let modes = [(tr("Tmavý"), Action::Light(DOCK, false)), (tr("Svetlý"), Action::Light(DOCK, true))];
    segments(p, ui, at - 4.0, &modes, s.settings.skin_of(DOCK).light as usize);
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
    row(p, 286.0, tr("Priebeh v ostrove"), tr("Kopírovanie, presun a rozbaľovanie aj s percentami."));
    switch(p, ui, 292.0, s.settings.progress, Action::FileProgress);
    p.fill(rect(X, 340.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    let more =
        tr("Prieskumník ostáva v PC a po vypnutí je všetko ako predtým. „Zobraziť v priečinku“ z iných appiek \
                   a Ovládací panel ostávajú v ňom.");
    p.text(more, rect(X, 356.0, CW, 60.0), Font::Regular, 12.5, Align::Left, fade(WHITE, 0.55));
}

fn shots(p: &Painter, ui: &mut Ui, s: &State) {
    let t = &s.settings.shot;
    heading(p, tr("Snímky"), 20.0);
    row(p, 76.0, tr("Priečinok"), &crate::shot::folder(s.settings).display().to_string());
    card::text_button(p, ui, rect(X + CW - 116.0, 80.0, 116.0, 32.0), tr("Zmeniť"), Action::ShotDir);
    p.fill(rect(X, 130.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    row(p, 146.0, tr("Formát"), tr("PNG je bez straty kvality, JPG je menší."));
    segments(p, ui, 150.0, &[("PNG", Action::ShotJpg(false)), ("JPG", Action::ShotJpg(true))], t.jpg.into());
    p.fill(rect(X, 200.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    row(p, 216.0, tr("Po výbere oblasti"), tr("Ukázať nástroje alebo hneď skopírovať."));
    let after = [(tr("Nástroje"), Action::ShotCopy(false)), (tr("Kopírovať"), Action::ShotCopy(true))];
    segments(p, ui, 220.0, &after, t.copy.into());
    p.fill(rect(X, 270.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    row(p, 286.0, tr("Ukázať kurzor"), tr("Na snímke bude aj šípka myši."));
    switch(p, ui, 292.0, t.cursor, Action::ShotCursor);
    p.fill(rect(X, 340.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    let more = tr("Skopírovaná aj uložená snímka ide na policu v ostrove. Nič sa samo nenahráva na internet a text \
                   z obrázka číta Windows priamo v tomto počítači.");
    p.text(more, rect(X, 356.0, CW, 60.0), Font::Regular, 12.5, Align::Left, fade(WHITE, 0.55));
}

fn shortcuts(p: &Painter, ui: &mut Ui, s: &State) {
    heading(p, tr("Skratky"), 20.0);
    let all = &s.settings.keys;
    for (i, key) in all.iter().enumerate() {
        let y = 70.0 + 62.0 * i as f32;
        let catch = s.catch.filter(|c| c.0 == i);
        let same = (0..keys::N).find(|&o| o != i && key.1 != 0 && all[o] == *key);
        let (hint, bad) = match (catch, same) {
            (Some((_, true)), _) => (tr("Pridaj Ctrl, Alt alebo Win, inak by klávesa prestala písať.").into(), true),
            (Some(_), _) => (tr("Stlač novú skratku, Esc nechá pôvodnú.").into(), false),
            (_, Some(o)) => (tf("Tú istú má: {}", &[&keys::title(o)]), true),
            _ if keys::snipping(*key) => (tr("Teraz ju berú Výstrižky vo Windowse.").into(), true),
            _ if s.taken[i] => (tr("Už ju používa iná appka.").into(), true),
            _ if keys::common(*key) => (tr("V iných appkách už táto skratka nepôjde.").into(), false),
            _ if key.1 == 0 => (tr("Vypnutá").into(), false),
            _ => (String::new(), false),
        };
        p.text(keys::title(i), rect(X, y + if hint.is_empty() { 9.0 } else { 0.0 }, 260.0, 20.0), Font::Semibold, 14.5, Align::Left, WHITE);
        let c = if bad { crate::panels::RED } else { fade(WHITE, 0.55) };
        p.text(&hint, rect(X, y + 21.0, 300.0, 18.0), Font::Regular, 12.5, Align::Left, c);
        let r = rect(X + CW - 214.0, y + 3.0, 146.0, 32.0);
        let hot = ui.hot(r, Action::KeyCatch(i));
        p.fill(r, ROUND_S, fade(WHITE, if hot || catch.is_some() { 0.18 } else { 0.1 }));
        let label = match key.1 {
            _ if catch.is_some() => "…".into(),
            0 => "–".into(),
            _ => keys::label(*key),
        };
        p.text(&label, r, Font::Semibold, 13.5, Align::Center, WHITE);
        card::focus_ring(p, ui, r, ROUND_S, Action::KeyCatch(i));
        let buttons = [
            (icons::RELOAD, Action::KeyReset(i), *key != KEYS[i].1),
            (icons::CLOSE, Action::KeyOff(i), key.1 != 0),
        ];
        for (n, (icon, a, on)) in buttons.into_iter().enumerate() {
            let r = rect(X + CW - 64.0 + 33.0 * n as f32, y + 4.0, 30.0, 30.0);
            if on {
                let hot = ui.hot(r, a);
                p.fill(r, 15.0, fade(WHITE, if hot { 0.14 } else { 0.0 }));
                p.icon(icon, r.left + 15.0, r.top + 15.0, 15.0, 2.0, fade(WHITE, if hot { 1.0 } else { 0.6 }));
                card::focus_ring(p, ui, r, 15.0, a);
            }
        }
        p.fill(rect(X, y + 49.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    }
    let more = tr("Klikni na skratku a stlač novú. Šípka vráti predvolenú, krížik ju vypne. Ak PrtSc berú Výstrižky, vypni \
                   ich v Nastavenia Windows → Zjednodušenie ovládania → Klávesnica.");
    p.text(more, rect(X, 574.0, CW, 60.0), Font::Regular, 12.5, Align::Left, fade(WHITE, 0.55));
}

fn windows(p: &Painter, ui: &mut Ui, s: &State) {
    let t = s.settings;
    heading(p, "Windows", 20.0);
    row(p, 76.0, tr("Hlasitosť, jas a hudba v ostrove"), tr("Ostrov ich pri zmene na chvíľu ukáže."));
    switch(p, ui, 82.0, t.levels, Action::Levels);
    p.fill(rect(X, 130.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    row(p, 146.0, tr("Notifikácie iba v ostrove"), tr("Vypne bannery Windows, v centre oznámení ostanú."));
    switch(p, ui, 152.0, t.banners && t.notes, Action::Banners);
    p.fill(rect(X, 200.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    row(p, 216.0, tr("Farba Windows podľa témy"), tr("Farba zvýraznenia ako ostrov. Režim Windows nemení."));
    switch(p, ui, 222.0, t.accent, Action::Accent);
    p.fill(rect(X, 270.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    row(p, 286.0, tr("Bluetooth zariadenia v ostrove"), tr("Po pripojení ukáže názov a batériu, ak ju hlásia."));
    switch(p, ui, 292.0, t.bluetooth, Action::Bluetooth);
    p.fill(rect(X, 340.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    let more = tr("Po vypnutí Ostro vráti, čo bolo vo Windows predtým. Systém, budíky a hovory z telefónu bannery majú stále. \
                Appke, ktorej banner znova zapneš v nastaveniach Windows, ho Ostro nechá. Vlastný ukazovateľ hlasitosti \
                Windows skryť nedovolí, treba naň doplnok Windhawk.");
    p.text(more, rect(X, 356.0, CW, 80.0), Font::Regular, 12.5, Align::Left, fade(WHITE, 0.55));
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
