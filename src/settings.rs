use crate::game;
use crate::theme::{THEMES, index_of};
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

#[derive(Clone, PartialEq, Debug)]
pub struct Settings {
    pub edge: Edge,
    /// Sťahovať texty piesní z internetu.
    pub lyrics: bool,
    /// Zaznamenávať históriu schránky.
    pub clipboard: bool,
    /// Ukazovať notifikácie Windows.
    pub notes: bool,
    pub notch: bool,
    pub theme: usize,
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
}

pub const SIZE: (f32, f32) = (0.8, 1.4);

impl Default for Settings {
    fn default() -> Self {
        Self {
            edge: Edge::Top,
            lyrics: false,
            clipboard: true,
            notes: false,
            notch: true,
            theme: 0,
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
        }
    }
}

impl Settings {
    /// Neznáme alebo poškodené riadky sa preskočia, ostane predvolená hodnota.
    pub fn parse(text: &str) -> Self {
        let mut s = Self::default();
        for (k, v) in text.lines().filter_map(|l| l.split_once('=')) {
            let v = v.trim();
            let size = || v.parse::<f32>().ok().filter(|x| x.is_finite()).map(|x| x.clamp(SIZE.0, SIZE.1));
            match k.trim() {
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
                "size" => s.size = size().unwrap_or(s.size),
                "open_size" => s.open_size = size().unwrap_or(s.open_size),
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
        format!(
            "edge={}\nlyrics={}\nclipboard={}\nnotifications={}\nshape={}\ntheme={}\nsize={:.2}\nopen_size={:.2}\nmotion={}\n\
             widgets={}\nweather={}\nwallpaper={}\nvideo={}\nwallpaper_on_battery={}\ndeck={}\n\
             agents_approve={}\ngame_strip={}\ntaskbar={}\n",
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
            edge: Edge::Right,
            lyrics: true,
            clipboard: false,
            notes: true,
            notch: false,
            theme: 3,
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
        };
        assert_eq!(Settings::parse(&s.to_text()), s);
    }

    #[test]
    fn garbage_falls_back() {
        let s = Settings::parse("size=NaN\nopen_size=99\ntheme=???\ndeck=../x\n\0\nmotion");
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
