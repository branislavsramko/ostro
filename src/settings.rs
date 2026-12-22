use crate::game;
use crate::gfx::Color;
use crate::lang::LANGS;
use crate::theme::{Hsv, Progress, THEMES, Theme, WHITE, from_hsv, index_of, to_hsv};
use crate::weather::Place;
use crate::{phone, wallpaper, widgets};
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
}

impl Default for Dock {
    fn default() -> Self {
        Self { size: 1.0, zoom: 0.5, hide: false, dots: true }
    }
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
            colors: [th.bg, th.accent, WHITE, th.accent].map(to_hsv),
            edge: 1.5,
            round: 1.0,
            alpha: 1.0,
            cover: false,
            progress: PROGRESS.iter().position(|p| p.2 == th.progress).unwrap_or(0),
        }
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
    pub theme: usize,
    pub look: Look,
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
    /// Kľúč v adrese PC Decku. Prázdny = vypnutý, nové zapnutie odpojí staré mobily.
    pub deck: String,
    /// Na povolenia agentov sa dá odpovedať v ostrove.
    pub approve: bool,
    /// Kedy ukázať herný pás.
    pub game: game::Show,
    /// Vlastný panel úloh dole.
    pub taskbar: bool,
    pub dock: Dock,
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
            theme: 0,
            look: Look::of(&THEMES[0]),
            size: 1.0,
            open_size: 1.0,
            motion: Motion::Fluid,
            widgets: Vec::new(),
            place: None,
            wallpaper: 0,
            video: String::new(),
            on_battery: false,
            deck: String::new(),
            approve: true,
            game: game::Show::Games,
            taskbar: false,
            dock: Dock::default(),
        }
    }
}

impl Settings {
    /// Téma, ktorou sa kreslí, aj s vlastnými úpravami.
    pub fn theme(&self) -> Theme {
        let (base, l) = (THEMES[self.theme], &self.look);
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

    /// Neznáme alebo poškodené riadky sa preskočia, ostane predvolená hodnota.
    pub fn parse(text: &str) -> Self {
        let mut s = Self::default();
        for (k, v) in text.lines().filter_map(|l| l.split_once('=')) {
            let v = v.trim();
            let number = |(min, max)| v.parse::<f32>().ok().filter(|x| x.is_finite()).map(|x| x.clamp(min, max));
            match k.trim() {
                k if PARTS.iter().any(|p| p.0 == k) => {
                    let i = PARTS.iter().position(|p| p.0 == k).unwrap_or(0);
                    let c: Vec<f32> = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                    if let Ok(c) = <Hsv>::try_from(c)
                        && c.iter().all(|x| x.is_finite())
                    {
                        s.look.colors[i] = c.map(|x| x.clamp(0.0, 1.0));
                    }
                }
                "language" => s.language = LANGS.iter().position(|l| l.0 == v).unwrap_or(0),
                "look" => s.look.on = v == "on",
                "look_edge_width" => s.look.edge = number(EDGE).unwrap_or(s.look.edge),
                "look_round" => s.look.round = number(ROUND).unwrap_or(s.look.round),
                "look_alpha" => s.look.alpha = number(ALPHA).unwrap_or(s.look.alpha),
                "look_cover" => s.look.cover = v == "on",
                "look_progress" => s.look.progress = PROGRESS.iter().position(|p| p.0 == v).unwrap_or(0),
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
                "theme" => s.theme = index_of(v).unwrap_or(s.theme),
                "widgets" => s.widgets = widgets::pins_from(v),
                "weather" => s.place = Place::parse(v),
                "wallpaper" => s.wallpaper = wallpaper::KINDS.iter().position(|k| k.0 == v).unwrap_or(0),
                "video" => s.video = v.into(),
                "wallpaper_on_battery" => s.on_battery = v == "on",
                "deck" => s.deck = if phone::is_key(v) { v.into() } else { String::new() },
                "agents_approve" => s.approve = v != "off",
                "game_strip" => s.game = game::SHOW.iter().find(|g| g.1 == v).map_or(s.game, |g| g.0),
                "taskbar" => s.taskbar = v == "on",
                "dock_size" => s.dock.size = number(DOCK_SIZE).unwrap_or(s.dock.size),
                "dock_zoom" => s.dock.zoom = number(DOCK_ZOOM).unwrap_or(s.dock.zoom),
                "dock_hide" => s.dock.hide = v == "on",
                "dock_dots" => s.dock.dots = v != "off",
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
        let l = &self.look;
        let mut look = format!(
            "look={}\nlook_edge_width={:.2}\nlook_round={:.2}\nlook_alpha={:.2}\nlook_cover={}\nlook_progress={}\n",
            if l.on { "on" } else { "off" },
            l.edge,
            l.round,
            l.alpha,
            if l.cover { "on" } else { "off" },
            PROGRESS[l.progress].0,
        );
        for ((key, _), [h, s, v]) in PARTS.iter().zip(l.colors) {
            look += &format!("{key}={h},{s},{v}\n");
        }
        look + &format!(
            "language={}\nedge={}\nlyrics={}\nclipboard={}\nnotifications={}\nshape={}\ntheme={}\nsize={:.2}\nopen_size={:.2}\nmotion={}\n\
             widgets={}\nweather={}\nwallpaper={}\nvideo={}\nwallpaper_on_battery={}\ndeck={}\n\
             agents_approve={}\ngame_strip={}\ntaskbar={}\n\
             dock_size={:.2}\ndock_zoom={:.2}\ndock_hide={}\ndock_dots={}\n",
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
            THEMES[self.theme].id,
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
            self.deck,
            if self.approve { "on" } else { "off" },
            game::SHOW[self.game as usize].1,
            if self.taskbar { "on" } else { "off" },
            self.dock.size,
            self.dock.zoom,
            if self.dock.hide { "on" } else { "off" },
            if self.dock.dots { "on" } else { "off" },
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
        let s = Settings {
            language: 3,
            edge: Edge::Right,
            lyrics: true,
            clipboard: false,
            notes: true,
            notch: false,
            theme: 3,
            look: Look {
                on: true,
                colors: [[0.1, 0.2, 0.3], [1.0, 0.0, 1.0], [0.123, 0.5, 0.0], [0.0, 1.0, 0.7]],
                edge: 3.5,
                round: 0.25,
                alpha: 0.8,
                cover: true,
                progress: 3,
            },
            size: 1.25,
            open_size: 0.9,
            motion: Motion::Saver,
            widgets: vec![(widgets::Kind::Music, 10, -20)],
            place: Place::parse("48.15,17.11,Bratislava"),
            wallpaper: wallpaper::VIDEO,
            video: "C:\\Videá\\a=b.mp4".into(),
            on_battery: true,
            deck: "0123456789abcdef0123456789abcdef".into(),
            approve: false,
            game: game::Show::Always,
            taskbar: true,
            dock: Dock { size: 1.35, zoom: 0.0, hide: true, dots: false },
        };
        assert_eq!(Settings::parse(&s.to_text()), s);
    }

    #[test]
    fn look_covers_the_theme_only_when_on() {
        let mut s = Settings { theme: 2, ..Default::default() };
        s.look.cover = true;
        assert!(s.theme().edge.is_none() && s.theme().bg == THEMES[2].bg);
        s.look.on = true;
        let th = s.theme();
        assert!(th.edge.is_some() && th.glass && th.art && !th.cover);
        let bad = Settings::parse("look_bg=1,2\nlook_text=NaN,0,0\nlook_edge=5,-1,x\nlook_accent=9,-9,0.5");
        assert_eq!(
            bad.look,
            Look {
                colors: [bad.look.colors[0], [1.0, 0.0, 0.5], bad.look.colors[2], bad.look.colors[3]],
                ..Settings::default().look
            }
        );
    }

    #[test]
    fn garbage_falls_back() {
        let s = Settings::parse("size=NaN\nopen_size=99\ndock_zoom=x\ntheme=???\ndeck=../x\n\0\nmotion");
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
