use crate::game;
use crate::keys::{self, KEYS, Key};
use crate::gfx::Color;
use crate::lang::LANGS;
use crate::theme::{Hsv, Progress, THEMES, Theme, from_hsv, index_of, to_hsv};
use crate::weather::Place;
use crate::{wallpaper, widgets};
use std::path::PathBuf;
use windows::Win32::UI::WindowsAndMessaging::{SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Motion {
    Fluid,
    Balanced,
    Saver,
}

/// Okraj obrazovky, z ktorého ostrov vychádza.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Edge {
    Top,
    Left,
    Right,
}

/// Typ docku. Kľúč v nastaveniach je v `STYLES`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Style {
    Apple,
    Current,
    Islands,
}

pub const STYLES: [(Style, &str); 3] = [(Style::Apple, "apple"), (Style::Current, "current"), (Style::Islands, "islands")];

/// Okraj, pri ktorom stojí Apple dock. Ostatné typy sú vždy dole.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Side {
    Bottom,
    Left,
    Right,
}

pub const SIDES: [(Side, &str); 3] = [(Side::Bottom, "bottom"), (Side::Left, "left"), (Side::Right, "right")];

/// Vzhľad a správanie docku.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Dock {
    pub size: f32,
    /// O koľko sa zväčší ikona pod myšou, 0 = vôbec.
    pub zoom: f32,
    /// Schovať sa za okraj, kým pri ňom nie je myš.
    pub hide: bool,
    /// Bodky pod otvorenými appkami.
    pub dots: bool,
    pub style: Style,
    pub side: Side,
    /// Ostrovčeky spojené do jedného pásu.
    pub join: bool,
    /// Svetlý dock, ponuky a náhľady. Neukladá sa, doplní ho `Settings::dock_look`.
    pub light: bool,
}

impl Default for Dock {
    fn default() -> Self {
        let (style, side) = (Style::Current, Side::Bottom);
        Self { size: 1.0, zoom: 0.5, hide: false, dots: true, style, side, join: false, light: false }
    }
}

/// Snímky obrazovky.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Shot {
    /// Prázdny = Snímky obrazovky vo Windowse.
    pub dir: String,
    pub jpg: bool,
    /// Odfotiť aj kurzor myši.
    pub cursor: bool,
    /// Po výbere hneď skopírovať, bez nástrojov.
    pub copy: bool,
}

/// Vlastný vzhľad, ktorý prekryje farby témy.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Look {
    pub on: bool,
    /// V poradí `PARTS`.
    pub colors: [Hsv; 4],
    /// Hrúbka okraja, 0 = žiadny.
    pub edge: f32,
    pub round: f32,
    pub alpha: f32,
    /// Farby a pozadie hudby podľa obalu skladby.
    pub cover: bool,
    /// Poradie v `PROGRESS`.
    pub progress: usize,
}

/// Čo sa dá prefarbiť: kľúč v nastaveniach a názov.
pub const PARTS: [(&str, &str); 4] =
    [("look_bg", "Pozadie"), ("look_accent", "Akcent"), ("look_text", "Text"), ("look_edge", "Okraj")];
pub const PROGRESS: [(&str, &str, Progress); 4] = [
    ("wave", "Vlna", Progress::Wave),
    ("line", "Čiara", Progress::Line),
    ("beads", "Korálky", Progress::Beads),
    ("hearts", "Srdiečka", Progress::Hearts),
];

impl Look {
    /// Začiatok úprav: farby témy a tenký okraj, aby bolo hneď vidno, čo sa mení.
    pub fn of(th: &Theme) -> Self {
        Self {
            on: false,
            colors: [th.bg, th.accent, th.text, th.accent].map(to_hsv),
            edge: 1.5,
            round: 1.0,
            alpha: 1.0,
            cover: false,
            progress: PROGRESS.iter().position(|p| p.2 == th.progress).unwrap_or(0),
        }
    }
}

/// Časti s vlastným vzhľadom: kľúč v nastaveniach a názov.
pub const AREAS: [(&str, &str); 9] = [
    ("island", "Ostrov"),
    ("dock", "Panel úloh"),
    ("files", "Správca súborov"),
    ("widgets", "Widgety na ploche"),
    ("launcher", "Spúšťač appiek"),
    ("shots", "Snímky"),
    ("tasks", "Správca úloh"),
    ("web", "Webový panel"),
    ("game", "Herný pás"),
];
pub const DOCK: usize = 1;
pub const FILES: usize = 2;
pub const WIDGETS: usize = 3;
pub const LAUNCHER: usize = 4;
pub const SHOTS: usize = 5;
pub const TASKS: usize = 6;
pub const WEB: usize = 7;
pub const GAME: usize = 8;

/// Téma, režim a vlastné úpravy.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Skin {
    /// Poradie v `THEMES`.
    pub theme: usize,
    pub light: bool,
    /// Vlastné farby tmavého a svetlého režimu, každý má svoje.
    pub looks: [Look; 2],
}

impl Default for Skin {
    fn default() -> Self {
        let th = THEMES[0];
        Self { theme: 0, light: false, looks: [Look::of(&th), Look::of(&th.light())] }
    }
}

impl Skin {
    /// Téma v zvolenom režime bez vlastných úprav.
    pub fn base(&self) -> Theme {
        let th = THEMES[self.theme];
        if self.light { th.light() } else { th }
    }

    /// Vlastné farby zvoleného režimu.
    pub fn look(&self) -> &Look {
        &self.looks[usize::from(self.light)]
    }

    pub fn look_mut(&mut self) -> &mut Look {
        &mut self.looks[usize::from(self.light)]
    }

    fn paint(&self) -> Theme {
        let (base, l) = (self.base(), self.look());
        if !l.on {
            return base;
        }
        let [bg, accent, text, edge]: [Color; 4] = l.colors.map(from_hsv);
        Theme {
            id: "",
            bg,
            accent,
            text,
            edge: Some((edge, l.edge)),
            round: l.round,
            alpha: l.alpha,
            progress: PROGRESS[l.progress].2,
            cover: l.cover && !base.glass,
            art: l.cover,
            ..base
        }
    }

    /// Prečíta jeden riadok nastavení. Vráti, či patril vzhľadu.
    fn line(&mut self, k: &str, v: &str) -> bool {
        match k {
            "theme" => {
                self.theme = index_of(v).unwrap_or(self.theme);
                return true;
            }
            "light" => {
                self.light = v == "on";
                return true;
            }
            _ => {}
        }
        let (l, k) = match k.strip_prefix("light_") {
            Some(k) => (&mut self.looks[1], k),
            None => (&mut self.looks[0], k),
        };
        let number = |(min, max), old: f32| {
            v.parse::<f32>().ok().filter(|x| x.is_finite()).map_or(old, |x| x.clamp(min, max))
        };
        match k {
            "look" => l.on = v == "on",
            "look_edge_width" => l.edge = number(EDGE, l.edge),
            "look_round" => l.round = number(ROUND, l.round),
            "look_alpha" => l.alpha = number(ALPHA, l.alpha),
            "look_cover" => l.cover = v == "on",
            "look_progress" => l.progress = PROGRESS.iter().position(|p| p.0 == v).unwrap_or(0),
            _ => {
                let Some(i) = PARTS.iter().position(|p| p.0 == k) else { return false };
                let c: Vec<f32> = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                if let Ok(c) = <Hsv>::try_from(c)
                    && c.iter().all(|x| x.is_finite())
                {
                    l.colors[i] = c.map(|x| x.clamp(0.0, 1.0));
                }
            }
        }
        true
    }

    /// Riadky nastavení, pred každým kľúčom je `pre`.
    fn text(&self, pre: &str) -> String {
        let flag = |on| if on { "on" } else { "off" };
        let mut out = format!("{pre}theme={}\n{pre}light={}\n", THEMES[self.theme].id, flag(self.light));
        for (mode, l) in ["", "light_"].into_iter().zip(&self.looks) {
            let pre = format!("{pre}{mode}");
            out += &format!(
                "{pre}look={}\n{pre}look_edge_width={:.2}\n{pre}look_round={:.2}\n{pre}look_alpha={:.2}\n\
                 {pre}look_cover={}\n{pre}look_progress={}\n",
                flag(l.on),
                l.edge,
                l.round,
                l.alpha,
                flag(l.cover),
                PROGRESS[l.progress].0,
            );
            for ((key, _), [h, s, v]) in PARTS.iter().zip(l.colors) {
                out += &format!("{pre}{key}={h},{s},{v}\n");
            }
        }
        out
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Settings {
    /// Poradie v `lang::LANGS`.
    pub language: usize,
    pub edge: Edge,
    /// Sťahovať texty piesní z internetu.
    pub lyrics: bool,
    /// Zaznamenávať históriu schránky.
    pub clipboard: bool,
    /// Ukazovať notifikácie Windows.
    pub notes: bool,
    pub notch: bool,
    /// Vzhľad ostrova.
    pub skin: Skin,
    /// Ostatné časti v poradí `AREAS[1..]`. Bez `true` sa farbia ako ostrov, úpravy ostanú uložené.
    pub skins: [(bool, Skin); AREAS.len() - 1],
    pub size: f32,
    pub open_size: f32,
    pub motion: Motion,
    pub widgets: Vec<widgets::Pin>,
    /// Mesto pre počasie. Kým chýba, nič sa nesťahuje.
    pub place: Option<Place>,
    /// Poradie v `wallpaper::KINDS`.
    pub wallpaper: usize,
    pub video: String,
    /// Živá tapeta beží aj bez zásuvky.
    pub on_battery: bool,
    /// Na povolenia agentov sa dá odpovedať v ostrove.
    pub approve: bool,
    /// Kedy ukázať herný pás.
    pub game: game::Show,
    /// Vlastný panel úloh dole.
    pub taskbar: bool,
    /// Okná „Uložiť ako“ a „Otvoriť“ vyberať v Ostre.
    pub pick: bool,
    /// Zavretý ostrov ukazuje, čo robí správca súborov.
    pub progress: bool,
    pub dock: Dock,
    /// Hlasitosť, jas a nová skladba sa na chvíľu ukážu v zavretom ostrove.
    pub levels: bool,
    /// Pripojené Bluetooth zariadenie sa na chvíľu ukáže v zavretom ostrove.
    pub bluetooth: bool,
    /// Notifikácie ukazuje iba ostrov, bannery Windows sú vypnuté.
    pub banners: bool,
    /// Farba a tmavý režim Windows podľa témy.
    pub accent: bool,
    /// Upozorniť, keď appka dlho zaťažuje procesor alebo pamäť.
    pub strain: bool,
    pub shot: Shot,
    pub keys: [Key; keys::N],
}

pub const SIZE: (f32, f32) = (0.8, 1.4);
pub const DOCK_SIZE: (f32, f32) = (0.6, 1.8);
pub const DOCK_ZOOM: (f32, f32) = (0.0, 1.5);
pub const EDGE: (f32, f32) = (0.0, 6.0);
pub const ROUND: (f32, f32) = (0.0, 1.0);
/// Úplne priehľadný ostrov by sa nedal nájsť.
pub const ALPHA: (f32, f32) = (0.2, 1.0);

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: 0,
            edge: Edge::Top,
            lyrics: false,
            clipboard: true,
            notes: false,
            notch: true,
            skin: Skin::default(),
            skins: [(false, Skin::default()); AREAS.len() - 1],
            size: 1.0,
            open_size: 1.0,
            motion: Motion::Fluid,
            widgets: Vec::new(),
            place: None,
            wallpaper: 0,
            video: String::new(),
            on_battery: false,
            approve: true,
            game: game::Show::Games,
            taskbar: false,
            pick: false,
            progress: true,
            dock: Dock::default(),
            levels: false,
            bluetooth: true,
            banners: false,
            accent: false,
            strain: true,
            shot: Shot::default(),
            keys: KEYS.map(|k| k.1),
        }
    }
}

impl Settings {
    /// Téma ostrova, aj s vlastnými úpravami.
    pub fn theme(&self) -> Theme {
        self.skin.paint()
    }

    /// Téma jednej časti v poradí `AREAS`. Čo nemá vlastnú, farbí sa ako ostrov.
    pub fn theme_of(&self, area: usize) -> Theme {
        self.skin_of(area).paint()
    }

    pub fn own(&self, area: usize) -> bool {
        area == 0 || self.skins[area - 1].0
    }

    /// Tému preberá časť od ostrova, kým nemá vlastnú. Režim má každá vždy svoj.
    pub fn skin_of(&self, area: usize) -> Skin {
        match area.checked_sub(1).map(|i| self.skins[i]) {
            None => self.skin,
            Some((true, own)) => own,
            Some((false, own)) => Skin { light: own.light, ..self.skin },
        }
    }

    pub fn set_light(&mut self, area: usize, on: bool) {
        match area.checked_sub(1) {
            None => self.skin.light = on,
            Some(i) => self.skins[i].1.light = on,
        }
    }

    /// Vzhľad časti na úpravu. Časť, ktorá sa doteraz farbila ako ostrov, dostane vlastný a začne s jeho farbami.
    pub fn skin_mut(&mut self, area: usize) -> &mut Skin {
        if area == 0 {
            return &mut self.skin;
        }
        let (own, skin) = &mut self.skins[area - 1];
        let light = skin.light;
        if !std::mem::replace(own, true) && *skin == (Skin { light, ..Skin::default() }) {
            *skin = Skin { light, ..self.skin };
        }
        skin
    }

    /// Má časť zapnuté vlastné farby?
    pub fn custom(&self, area: usize) -> bool {
        self.own(area) && self.skin_of(area).look().on
    }

    /// Dock aj s režimom, v ktorom sa má kresliť.
    pub fn dock_look(&self) -> Dock {
        Dock { light: self.skin_of(DOCK).light, ..self.dock }
    }

    /// Neznáme alebo poškodené riadky sa preskočia, ostane predvolená hodnota.
    pub fn parse(text: &str) -> Self {
        let mut s = Self::default();
        for (k, v) in text.lines().filter_map(|l| l.split_once('=')) {
            let (k, v) = (k.trim(), v.trim());
            if let Some((area, k)) = k.split_once('.') {
                if let Some(i) = AREAS[1..].iter().position(|a| a.0 == area) {
                    let (own, skin) = &mut s.skins[i];
                    if k == "own" { *own = v == "on" } else { _ = skin.line(k, v) }
                }
                continue;
            }
            if s.skin.line(k, v) {
                continue;
            }
            let number = |(min, max)| v.parse::<f32>().ok().filter(|x| x.is_finite()).map(|x| x.clamp(min, max));
            match k {
                "language" => s.language = LANGS.iter().position(|l| l.0 == v).unwrap_or(0),
                "shape" => s.notch = v != "island",
                "edge" => {
                    s.edge = match v {
                        "left" => Edge::Left,
                        "right" => Edge::Right,
                        _ => Edge::Top,
                    }
                }
                "lyrics" => s.lyrics = v == "on",
                "notifications" => s.notes = v == "on",
                "clipboard" => s.clipboard = v != "off",
                "widgets" => s.widgets = widgets::pins_from(v),
                "weather" => s.place = Place::parse(v),
                "wallpaper" => s.wallpaper = wallpaper::KINDS.iter().position(|k| k.0 == v).unwrap_or(0),
                "video" => s.video = v.into(),
                "wallpaper_on_battery" => s.on_battery = v == "on",
                "agents_approve" => s.approve = v != "off",
                "game_strip" => s.game = game::SHOW.iter().find(|g| g.1 == v).map_or(s.game, |g| g.0),
                "taskbar" => s.taskbar = v == "on",
                "pick_dialogs" => s.pick = v == "on",
                "file_progress" => s.progress = v != "off",
                "levels" => s.levels = v == "on",
                "bluetooth" => s.bluetooth = v != "off",
                "banners_off" => s.banners = v == "on",
                "windows_accent" => s.accent = v == "on",
                "shot_dir" => s.shot.dir = v.into(),
                "shot_jpg" => s.shot.jpg = v == "on",
                "shot_cursor" => s.shot.cursor = v == "on",
                "shot_copy" => s.shot.copy = v == "on",
                k if KEYS.iter().any(|d| d.0 == k) => {
                    let i = KEYS.iter().position(|d| d.0 == k).unwrap_or(0);
                    s.keys[i] = keys::parse(v).unwrap_or(s.keys[i]);
                }
                "strain_alert" => s.strain = v != "off",
                "dock_size" => s.dock.size = number(DOCK_SIZE).unwrap_or(s.dock.size),
                "dock_zoom" => s.dock.zoom = number(DOCK_ZOOM).unwrap_or(s.dock.zoom),
                "dock_hide" => s.dock.hide = v == "on",
                "dock_dots" => s.dock.dots = v != "off",
                "dock_style" => s.dock.style = STYLES.iter().find(|x| x.1 == v).map_or(s.dock.style, |x| x.0),
                "dock_side" => s.dock.side = SIDES.iter().find(|x| x.1 == v).map_or(s.dock.side, |x| x.0),
                "dock_join" => s.dock.join = v == "on",
                // Do verzie s témami častí mal svetlý režim iba dock.
                "dock_light" => s.set_light(DOCK, v == "on"),
                "size" => s.size = number(SIZE).unwrap_or(s.size),
                "open_size" => s.open_size = number(SIZE).unwrap_or(s.open_size),
                "motion" => {
                    s.motion = match v {
                        "balanced" => Motion::Balanced,
                        "saver" => Motion::Saver,
                        _ => Motion::Fluid,
                    }
                }
                _ => {}
            }
        }
        s
    }

    pub fn to_text(&self) -> String {
        let mut look = self.skin.text("");
        for (a, (own, skin)) in AREAS[1..].iter().zip(&self.skins) {
            if *own || *skin != Skin::default() {
                look += &format!("{}.own={}\n", a.0, if *own { "on" } else { "off" });
                look += &skin.text(&format!("{}.", a.0));
            }
        }
        for ((key, _), k) in KEYS.iter().zip(self.keys) {
            look += &format!("{key}={}\n", keys::text(k));
        }
        look + &format!(
            "language={}\nedge={}\nlyrics={}\nclipboard={}\nnotifications={}\nshape={}\nsize={:.2}\nopen_size={:.2}\nmotion={}\n\
             widgets={}\nweather={}\nwallpaper={}\nvideo={}\nwallpaper_on_battery={}\n\
             agents_approve={}\ngame_strip={}\ntaskbar={}\npick_dialogs={}\nfile_progress={}\n\
             dock_size={:.2}\ndock_zoom={:.2}\ndock_hide={}\ndock_dots={}\ndock_style={}\ndock_side={}\ndock_join={}\n\
             levels={}\nbluetooth={}\nbanners_off={}\nwindows_accent={}\nstrain_alert={}\n\
             shot_dir={}\nshot_jpg={}\nshot_cursor={}\nshot_copy={}\n",
            LANGS[self.language].0,
            match self.edge {
                Edge::Top => "top",
                Edge::Left => "left",
                Edge::Right => "right",
            },
            if self.lyrics { "on" } else { "off" },
            if self.clipboard { "on" } else { "off" },
            if self.notes { "on" } else { "off" },
            if self.notch { "notch" } else { "island" },
            self.size,
            self.open_size,
            match self.motion {
                Motion::Fluid => "fluid",
                Motion::Balanced => "balanced",
                Motion::Saver => "saver",
            },
            widgets::pins_text(&self.widgets),
            self.place.as_ref().map(Place::to_text).unwrap_or_default(),
            wallpaper::KINDS[self.wallpaper].0,
            self.video,
            if self.on_battery { "on" } else { "off" },
            if self.approve { "on" } else { "off" },
            game::SHOW[self.game as usize].1,
            if self.taskbar { "on" } else { "off" },
            if self.pick { "on" } else { "off" },
            if self.progress { "on" } else { "off" },
            self.dock.size,
            self.dock.zoom,
            if self.dock.hide { "on" } else { "off" },
            if self.dock.dots { "on" } else { "off" },
            STYLES[self.dock.style as usize].1,
            SIDES[self.dock.side as usize].1,
            if self.dock.join { "on" } else { "off" },
            if self.levels { "on" } else { "off" },
            if self.bluetooth { "on" } else { "off" },
            if self.banners { "on" } else { "off" },
            if self.accent { "on" } else { "off" },
            if self.strain { "on" } else { "off" },
            self.shot.dir,
            if self.shot.jpg { "on" } else { "off" },
            if self.shot.cursor { "on" } else { "off" },
            if self.shot.copy { "on" } else { "off" },
        )
    }

    pub fn load() -> Self {
        Self::parse(&read("settings.ini"))
    }

    pub fn save(&self) -> std::io::Result<()> {
        write("settings.ini", &self.to_text())
    }
}

/// Cez dočasný súbor, aby výpadok uprostred zápisu nezničil dáta.
pub fn write(name: &str, text: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(dir())?;
    let to = dir().join(name);
    let tmp = to.with_extension("tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(tmp, to)
}

pub fn read(name: &str) -> String {
    std::fs::read_to_string(dir().join(name)).unwrap_or_default()
}

/// Či má používateľ vo Windows zapnuté animácie.
pub fn animations() -> bool {
    let mut on = windows::core::BOOL(1);
    unsafe { _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some((&raw mut on).cast()), Default::default()) };
    on.as_bool()
}

pub fn dir() -> PathBuf {
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("Ostro")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let look = Look {
            on: true,
            colors: [[0.1, 0.2, 0.3], [1.0, 0.0, 1.0], [0.123, 0.5, 0.0], [0.0, 1.0, 0.7]],
            edge: 3.5,
            round: 0.25,
            alpha: 0.8,
            cover: true,
            progress: 3,
        };
        let skin = Skin { theme: 3, light: true, looks: [look, Look { edge: 1.0, on: false, ..look }] };
        let s = Settings {
            language: 3,
            edge: Edge::Right,
            lyrics: true,
            clipboard: false,
            notes: true,
            notch: false,
            skin,
            skins: std::array::from_fn(|i| match i {
                0 => (true, Skin { theme: 5, ..skin }),
                1 => (false, skin),
                _ => (i == 2, Skin::default()),
            }),
            size: 1.25,
            open_size: 0.9,
            motion: Motion::Saver,
            widgets: vec![(widgets::Kind::Music, 10, -20)],
            place: Place::parse("48.15,17.11,Bratislava"),
            wallpaper: wallpaper::VIDEO,
            video: "C:\\Videá\\a=b.mp4".into(),
            on_battery: true,
            approve: false,
            game: game::Show::Always,
            taskbar: true,
            pick: true,
            progress: false,
            dock: Dock {
                size: 1.35,
                zoom: 0.0,
                hide: true,
                dots: false,
                style: Style::Islands,
                side: Side::Left,
                join: true,
                light: false,
            },
            levels: true,
            bluetooth: false,
            banners: true,
            accent: true,
            strain: false,
            shot: Shot { dir: "D:\\Snímky=1".into(), jpg: true, cursor: true, copy: true },
            keys: std::array::from_fn(|i| if i == 1 { (0, 0) } else { (6, 65 + i as u32) }),
        };
        assert_eq!(Settings::parse(&s.to_text()), s);
    }

    #[test]
    fn look_covers_the_theme_only_when_on() {
        let mut s = Settings { skin: Skin { theme: 2, ..Default::default() }, ..Default::default() };
        s.skin.look_mut().cover = true;
        assert!(s.theme().edge.is_none() && s.theme().bg == THEMES[2].bg);
        s.skin.look_mut().on = true;
        let th = s.theme();
        assert!(th.edge.is_some() && th.glass && th.art && !th.cover);
        let bad = Settings::parse("look_bg=1,2\nlook_text=NaN,0,0\nlook_edge=5,-1,x\nlook_accent=9,-9,0.5");
        assert_eq!(
            *bad.skin.look(),
            Look {
                colors: [bad.skin.looks[0].colors[0], [1.0, 0.0, 0.5], bad.skin.looks[0].colors[2], bad.skin.looks[0].colors[3]],
                ..*Settings::default().skin.look()
            }
        );
    }

    #[test]
    fn parts_follow_the_island_until_they_get_their_own() {
        let mut s = Settings::default();
        s.skin.theme = 3;
        assert!((0..AREAS.len()).all(|a| s.theme_of(a).id == THEMES[3].id));
        s.skin_mut(FILES).theme = 7;
        s.skin.theme = 4;
        assert_eq!([0, DOCK, FILES].map(|a| s.theme_of(a).id), [4, 4, 7].map(|i| THEMES[i].id));
        // Vlastné farby začnú farbami ostrova a prežijú, keď sa časť vráti k nemu.
        s.skin_mut(GAME).look_mut().on = true;
        assert!(s.skin_of(GAME).theme == 4 && s.custom(GAME) && !s.custom(0));
        s.skins[GAME - 1].0 = false;
        assert!(!s.custom(GAME) && s.theme_of(GAME).id == THEMES[4].id);
        s.skin.theme = 1;
        assert!(s.skin_mut(GAME).theme == 4 && s.custom(GAME));
        let bad = Settings::parse("files.theme=???\nnic.theme=rose\nfiles.own=x\ndock.=\n.=");
        assert_eq!(bad, Settings::default());
    }

    #[test]
    fn light_mode_has_its_own_colors() {
        let mut s = Settings::default();
        s.skin_mut(FILES).look_mut().on = true;
        s.skin_mut(FILES).light = true;
        let (th, dark) = (s.theme_of(FILES), s.theme_of(0));
        assert!(!s.custom(FILES) && crate::accent::is_light(th.bg) && !crate::accent::is_light(th.text));
        assert!(!crate::accent::is_light(dark.bg) && !s.dock_look().light);
        s.skin_mut(FILES).light = false;
        assert!(s.custom(FILES));
        // Režim je osobitný aj pri téme podľa ostrova a prežije aj výber vlastnej.
        s.set_light(WEB, true);
        s.skin.theme = 4;
        assert!(!s.own(WEB) && s.skin_of(WEB).light && s.skin_of(WEB).theme == 4 && !s.skin.light);
        s.set_light(0, true);
        assert!(s.skin.light && !s.skin_of(SHOTS).light, "ostrov nemení režim ostatným");
        assert!(s.skin_mut(WEB).light && s.skin_of(WEB).theme == 4);
        // Svetlý dock z predošlej verzie ostane svetlý a zvyšok tmavý.
        let old = Settings::parse("theme=mint\ndock_light=on\n");
        assert!(old.dock_look().light && old.skin_of(DOCK).theme == 4 && !old.skin.light);
        assert_eq!(Settings::parse(&old.to_text()), old);
    }

    #[test]
    fn garbage_falls_back() {
        let s = Settings::parse("size=NaN\nopen_size=99\ndock_zoom=x\ntheme=???\n\0\nmotion");
        assert_eq!(s, Settings { open_size: SIZE.1, ..Default::default() });
    }
}

mod autostart {
    use windows::Win32::System::Registry::*;
    use windows::core::{HSTRING, w};

    const KEY: windows::core::PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");

    fn command() -> HSTRING {
        let exe = std::env::current_exe().unwrap_or_default();
        HSTRING::from(format!("\"{}\"", exe.display()))
    }

    pub fn get() -> bool {
        unsafe { RegGetValueW(HKEY_CURRENT_USER, KEY, w!("Ostro"), RRF_RT_REG_SZ, None, None, None).is_ok() }
    }

    pub fn set(on: bool) {
        unsafe {
            if on {
                let c = command();
                let bytes = (c.len() as u32 + 1) * 2;
                let _ = RegSetKeyValueW(HKEY_CURRENT_USER, KEY, w!("Ostro"), REG_SZ.0, Some(c.as_ptr().cast()), bytes);
            } else {
                let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, KEY, w!("Ostro"));
            }
        }
    }
}
pub use autostart::{get as autostart, set as set_autostart};
