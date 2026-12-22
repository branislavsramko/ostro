//! Okno nastavení. Existuje iba kým je otvorené, potom uvoľní všetku pamäť.
// shortcut: čítačky obrazovky ho nevidia (vlastné kreslenie bez UI Automation), doplniť pred vydaním.
use crate::card::{self, Action, Page, Track, Ui, View};
use crate::gfx::*;
use crate::icons;
use crate::links::{self, AGENTS, Status};
use crate::phone;
use crate::settings::{Edge, Motion, SIZE, Settings};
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
    pub autostart: bool,
    pub sample: Option<&'a Track>,
    pub k: f32,
    /// Ukážky vstavaných tapiet.
    pub previews: &'a [ID2D1Bitmap1],
    /// Pripojenie PC Decku, kým je zapnutý.
    pub deck: Option<phone::View>,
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
        (icons::SLIDERS, "Všeobecné"),
        (icons::PALETTE, "Vzhľad"),
        (icons::DESKTOP, "Plocha"),
        (icons::PHONE, "Mobil"),
        (icons::BOT, "Agenti"),
        (icons::INFO, "O appke"),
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
        2 => desktop(p, ui, s),
        3 => mobile(p, ui, s),
        AGENTS_AT => agents(p, ui, s),
        _ => about(p),
    }
}

/// Poradie sekcie s agentmi.
pub const AGENTS_AT: usize = 4;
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
    heading(p, "Všeobecné", 20.0);
    row(p, 76.0, "Spúšťať s Windows", "Ostrov sa zobrazí hneď po prihlásení.");
    switch(p, ui, 82.0, s.autostart, Action::Autostart);
    p.fill(rect(X, 130.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    row(p, 146.0, "Texty piesní", "Názov skladby a interpret sa pošlú službe lrclib.net.");
    switch(p, ui, 152.0, s.settings.lyrics, Action::Lyrics);
    p.fill(rect(X, 200.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    row(p, 216.0, "História schránky", "Ostáva v tomto PC. Po ukončení ostane iba pripnuté.");
    switch(p, ui, 222.0, s.settings.clipboard, Action::KeepClips);
    p.fill(rect(X, 270.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    row(p, 286.0, "Notifikácie", "Číta ich z Windows, ostávajú v tomto PC.");
    switch(p, ui, 292.0, s.settings.notes, Action::Notes);
    p.fill(rect(X, 340.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    row(p, 356.0, "Appky na celú obrazovku", "Pri hre alebo videu sa ostrov sám skryje.");
    p.fill(rect(X, 410.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    row(p, 426.0, "Herný pás", "FPS, CPU, GPU a RAM hore nad hrou.");
    segments(
        p,
        ui,
        429.0,
        &[("Vypnutý", Action::Game(0)), ("Pri hrách", Action::Game(1)), ("Vždy", Action::Game(2))],
        s.settings.game as usize,
    );
    let more = "Vždy znamená aj nad videom a nad hrou, ktorú Windows nepozná. Hra musí bežať v okne bez okrajov, \
                vo výhradnom režime celej obrazovky pás nevidno. FPS nemusia ísť pri hrách s ochranou proti podvádzaniu.";
    p.text(more, rect(X, 474.0, CW, 54.0), Font::Regular, 12.5, Align::Left, fade(WHITE, 0.55));
}

fn switch(p: &Painter, ui: &mut Ui, y: f32, on: bool, a: Action) {
    let r = rect(X + CW - 46.0, y, 46.0, 26.0);
    let hot = ui.hot(r, a);
    p.fill(r, 13.0, if on { rgb(0x3f8f6b) } else { fade(WHITE, if hot { 0.24 } else { 0.16 }) });
    p.circle(if on { r.right - 13.0 } else { r.left + 13.0 }, r.top + 13.0, 9.5, WHITE);
    card::focus_ring(p, ui, rect(r.left - 4.0, r.top - 4.0, 54.0, 34.0), 17.0, a);
}

fn look(p: &Painter, ui: &mut Ui, s: &State) {
    // Živý náhľad: tá istá karta, aká sa kreslí na ostrove.
    let box_ = rect(X, 20.0, CW, 172.0);
    p.fill(box_, 18.0, rgb(0x35506b));
    p.circle(X + 70.0, 128.0, 48.0, rgb(0x5c7f8f));
    p.circle(X + CW - 90.0, 92.0, 62.0, rgb(0x8a6f86));
    let th = &THEMES[s.settings.theme];
    let k = 0.66;
    let (w, h) = (card::W * k, 225.0 * k);
    let (l, t) = (X + (CW - w) / 2.0, if s.settings.notch { 20.0 } else { 30.0 });
    let geo = p.g.path(&crate::shape(rect(l, t, w, h), 33.0, 9.0, s.settings.notch.then_some(Edge::Top)), true);
    if let (Ok(geo), Some(track)) = (geo, s.sample) {
        p.clip(&geo, || {
            p.fill(rect(l - 20.0, t, w + 40.0, h), 0.0, if th.glass { fade(th.bg, 0.55) } else { th.bg });
            if th.cover
                && let Some((_, cover)) = &track.art
            {
                p.image(cover, rect(l - 12.0, t, w + 24.0, h), 1.0);
            }
            p.place(l * s.k, t * s.k, k * s.k);
            let v = View {
                page: Page::Tab(0),
                theme: s.settings.theme,
                track: Some(track),
                dot: card::tab_x(0),
                phase: 0.0,
                lyric: None,
                scrub: None,
                desk: None,
                height: 225.0,
            };
            card::draw(p, &mut Ui::default(), &v, 1.0);
            p.place(0.0, 0.0, s.k);
        });
    }

    let mut y = 212.0;
    p.text("Téma", rect(X, y, 200.0, 20.0), Font::Semibold, 14.5, Align::Left, WHITE);
    let step = (CW + 10.0) / THEMES.len() as f32;
    for i in 0..THEMES.len() {
        card::swatch(p, ui, rect(X + step * i as f32, y + 28.0, step - 10.0, 40.0), i, s.settings.theme);
    }

    y = 326.0;
    row(p, y, "Poloha", "Na boku stojí ostrov na výšku.");
    let at = [Edge::Top, Edge::Left, Edge::Right];
    let names = [("Hore", Action::Edge(at[0])), ("Vľavo", Action::Edge(at[1])), ("Vpravo", Action::Edge(at[2]))];
    segments(p, ui, y + 3.0, &names, at.iter().position(|e| *e == s.settings.edge).unwrap_or(0));
    y += 62.0;
    row(p, y, "Tvar", "Notch vychádza z okraja, ostrov pláva pri ňom.");
    segments(
        p,
        ui,
        y + 3.0,
        &[("Ostrov", Action::Shape(false)), ("Notch", Action::Shape(true))],
        s.settings.notch as usize,
    );
    y += 62.0;
    row(p, y, "Veľkosť v pokoji", "Malý ostrov s hodinami.");
    slider(p, ui, y + 6.0, s.settings.size, Action::Size);
    y += 62.0;
    row(p, y, "Veľkosť po otvorení", "Karta, text aj tlačidlá naraz.");
    slider(p, ui, y + 6.0, s.settings.open_size, Action::OpenSize);
    y += 62.0;
    row(p, y, "Pohyb", "Šetrný režim kreslí najviac 30 snímok.");
    segments(
        p,
        ui,
        y + 3.0,
        &[("Plynulý", Action::Motion(0)), ("Vyvážený", Action::Motion(1)), ("Šetrný", Action::Motion(2))],
        match s.settings.motion {
            Motion::Fluid => 0,
            Motion::Balanced => 1,
            Motion::Saver => 2,
        },
    );
}

fn desktop(p: &Painter, ui: &mut Ui, s: &State) {
    heading(p, "Plocha", 20.0);
    row(p, 76.0, "Živá tapeta", "Stojí, keď ju zakryje okno alebo je obrazovka zamknutá.");
    let step = (CW + 12.0) / 3.0;
    for (i, (_, name)) in KINDS.iter().enumerate() {
        let r = rect(X + step * (i % 3) as f32, 128.0 + 128.0 * (i / 3) as f32, step - 12.0, 92.0);
        let a = Action::Wallpaper(i);
        let hot = ui.hot(Rect { bottom: r.bottom + 26.0, ..r }, a);
        let on = i == s.settings.wallpaper;
        match s.previews.get(i.wrapping_sub(1)) {
            Some(b) => card::rounded_image(p, b, r, 14.0),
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
        p.text(name, t, Font::Regular, 13.0, Align::Center, fade(WHITE, if on { 1.0 } else { 0.65 }));
    }

    let video = std::path::Path::new(&s.settings.video);
    let name =
        video.file_name().map_or("Zatiaľ žiadne nie je vybraté.".into(), |n| n.to_string_lossy().into_owned());
    row(p, 396.0, "Vlastné video", &name);
    phone::button(p, ui, rect(X + CW - 100.0, 399.0, 100.0, 32.0), "Vybrať…", Action::PickVideo);
    p.fill(rect(X, 450.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    row(p, 466.0, "Tapeta aj na batérii", "Vypnuté šetrí batériu, tapeta bez zásuvky stojí.");
    switch(p, ui, 472.0, s.settings.on_battery, Action::OnBattery);
    p.fill(rect(X, 520.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    row(p, 536.0, "Widgety na ploche", "Pripni ich špendlíkom na karte Widgety.");
    p.fill(rect(X, 590.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    row(p, 606.0, "Panel úloh od Ostra", "Dole namiesto panela Windows, ten sa iba skryje.");
    switch(p, ui, 612.0, s.settings.taskbar, Action::Taskbar);
}

fn mobile(p: &Painter, ui: &mut Ui, s: &State) {
    heading(p, "Mobil", 20.0);
    row(p, 76.0, "PC Deck", "Mobil ako ovládač: hudba, hlasitosť, mikrofón, appky.");
    switch(p, ui, 82.0, s.deck.is_some(), Action::Deck);
    p.fill(rect(X, 130.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    if let Some(v) = &s.deck {
        let hint = "Mobil musí byť na rovnakej Wi\u{2011}Fi. Stránku si v ňom ulož na plochu, kód potom netreba. Neukazuj ho nikomu, komu nechceš dať ovládanie počítača.";
        phone::draw(p, ui, (X, 150.0), CW, v, ("Naskenuj mobilom", hint));
        p.fill(rect(X, 340.0, CW, 1.0), 0.0, fade(WHITE, 0.08));
    }
    let y = if s.deck.is_some() { 356.0 } else { 146.0 };
    row(p, y, "Appky v PC Decku", "Sú to tie, ktoré máš pripnuté v Spúšťači.");
    row(p, y + 60.0, "Súbory do mobilu", "Daj ich na policu a klikni na Do mobilu.");
}

fn agents(p: &Painter, ui: &mut Ui, s: &State) {
    heading(p, "Agenti", 20.0);
    let mut y = 76.0;
    for (i, (a, status)) in AGENTS.iter().zip(s.links).enumerate() {
        let file = links::file(i).file_name().unwrap_or_default().to_string_lossy().into_owned();
        let off = format!("Pridá záznam do jeho {file}, pôvodný odloží.");
        let (hint, button) = match status {
            Status::Missing => ("Na tomto počítači nie je.", None),
            Status::Off => (off.as_str(), Some("Pripojiť")),
            Status::On => (a.after, Some("Odpojiť")),
            Status::Old => ("Záznam je starý alebo vedie na iné Ostro.", Some("Opraviť")),
            Status::Broken(why) => (*why, Some("Skúsiť znova")),
        };
        row(p, y, a.name, hint);
        if let Some(b) = button {
            phone::button(p, ui, rect(X + CW - 116.0, y + 4.0, 116.0, 32.0), b, Action::AgentLink(i));
        }
        y += 54.0;
        p.fill(rect(X, y, CW, 1.0), 0.0, fade(WHITE, 0.08));
        y += 14.0;
    }
    row(p, y, "Povoľovať z ostrova", "Vypnuté: Ostro iba ukáže, že agent čaká.");
    switch(p, ui, y + 6.0, s.settings.approve, Action::AgentApprove);
    y += 54.0;
    p.fill(rect(X, y, CW, 1.0), 0.0, fade(WHITE, 0.08));
    y += 14.0;
    row(p, y, "Vlastný agent", "Nech spustí: ostro.exe --agent Meno pracuje \"úloha\"");
    phone::button(p, ui, rect(X + CW - 116.0, y + 4.0, 116.0, 32.0), "Kopírovať", Action::AgentCopy);
    let more = "Namiesto pracuje môže byť caka, hotovo alebo chyba.";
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

fn slider(p: &Painter, ui: &mut Ui, y: f32, value: f32, a: Action) {
    let (w, x) = (170.0, X + CW - 226.0);
    let r = rect(x, y, w, 28.0);
    ui.hot(r, a);
    let at = x + w * (value - SIZE.0) / (SIZE.1 - SIZE.0);
    p.fill(rect(x, y + 11.5, w, 5.0), 2.5, fade(WHITE, 0.16));
    p.fill(rect(x, y + 11.5, at - x, 5.0), 2.5, WHITE);
    p.circle(at, y + 14.0, 8.5, WHITE);
    let pct = format!("{:.0} %", value * 100.0);
    p.text(&pct, rect(X + CW - 56.0, y, 56.0, 28.0), Font::Mono, 13.0, Align::Right, fade(WHITE, 0.75));
    card::focus_ring(p, ui, rect(x - 12.0, y, w + 24.0, 28.0), 10.0, a);
}

fn about(p: &Painter) {
    heading(p, "Ostro", 20.0);
    let v = concat!("Verzia ", env!("CARGO_PKG_VERSION"), ", fáza 11");
    p.text(v, rect(X, 58.0, CW, 22.0), Font::Regular, 14.0, Align::Left, fade(WHITE, 0.6));
    let lines = "Nastavenia sú v priečinku %APPDATA%\\Ostro. Na internet ide iba názov skladby a interpret, ak si zapneš texty piesní, mesto, ak si zapneš počasie, a stránky, ktoré si sám otvoríš v paneli. Súbory do mobilu a PC Deck idú iba po domácej sieti. Čo robia AI agenti, Ostro neukladá ani nikam neposiela. Počasie: Open-Meteo.com (CC BY 4.0).";
    p.text(lines, rect(X, 98.0, CW, 160.0), Font::Regular, 14.0, Align::Left, fade(WHITE, 0.8));
}

/// Hodnota posuvníka z polohy myši, zaokrúhlená na 5 %.
pub fn slider_value(r: &Rect, x: f32) -> f32 {
    let t = ((x - r.left) / (r.right - r.left)).clamp(0.0, 1.0);
    ((SIZE.0 + t * (SIZE.1 - SIZE.0)) * 20.0).round() / 20.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slider_ends_and_steps() {
        let r = rect(100.0, 0.0, 200.0, 10.0);
        assert_eq!(slider_value(&r, 0.0), SIZE.0);
        assert_eq!(slider_value(&r, 900.0), SIZE.1);
        assert_eq!(slider_value(&r, 200.0), 1.1);
    }
}
