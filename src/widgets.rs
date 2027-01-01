//! Widgety. Tá istá dlaždica sa kreslí v karte aj vo vlastnom okne na ploche.
use crate::card::{Action, Track, Ui, focus_ring, mix, tint};
use crate::gfx::*;
use crate::icons;
use crate::lang::{self, tf, tr};
use crate::panels::field;
use crate::plan::{DAY, Reminders, date, weekday, when};
use crate::theme::*;
use crate::weather::{Place, Weather};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Clock,
    Weather,
    System,
    Battery,
    Agenda,
    Music,
}

/// Poradie v karte a kľúč v nastaveniach.
pub const ALL: [(Kind, &str); 6] = [
    (Kind::Clock, "clock"),
    (Kind::Weather, "weather"),
    (Kind::Music, "music"),
    (Kind::Agenda, "agenda"),
    (Kind::System, "system"),
    (Kind::Battery, "battery"),
];

/// Widget na ploche a jeho ľavý horný roh v pixeloch.
pub type Pin = (Kind, i32, i32);

pub const TILE: (f32, f32) = (171.0, 96.0);
/// O koľko je dlaždica na ploche väčšia než v karte.
pub const DESK_SCALE: f32 = 1.35;
pub const PAGE_H: f32 = 268.0;
const GAP: f32 = 10.5;
const X: f32 = 33.0;

pub fn pins_from(s: &str) -> Vec<Pin> {
    let mut out: Vec<Pin> = Vec::new();
    for w in s.split_whitespace() {
        let mut it = w.split(':');
        let kind = it.next().and_then(|id| ALL.iter().find(|a| a.1 == id)).map(|a| a.0);
        let mut num = || it.next()?.parse::<i32>().ok().filter(|v| v.abs() < 100_000);
        if let (Some(k), Some(x), Some(y)) = (kind, num(), num())
            && !out.iter().any(|p| p.0 == k)
        {
            out.push((k, x, y));
        }
    }
    out
}

pub fn pins_text(pins: &[Pin]) -> String {
    let id = |k| ALL.iter().find(|a| a.0 == k).map_or("", |a| a.1);
    pins.iter().map(|p| format!("{}:{}:{}", id(p.0), p.1, p.2)).collect::<Vec<_>>().join(" ")
}

// --- Stav počítača ---

#[derive(Default)]
pub struct Sys {
    /// Podiely 0..1. Procesor potrebuje dve merania, dovtedy je prázdny.
    pub cpu: Option<f32>,
    pub ram: f32,
    disk: Option<f32>,
    /// Percentá a či je v zásuvke. Stolný počítač batériu nemá.
    pub battery: Option<crate::card::Charge>,
    last: Option<(u64, u64)>,
}

impl Sys {
    pub fn running(&self) -> bool {
        self.last.is_some()
    }

    pub fn read(&mut self) {
        unsafe {
            if let Some(now) = cpu_times() {
                self.cpu = self.last.and_then(|l| load(l, now)).or(self.cpu);
                self.last = Some(now);
            }
            let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
            if GlobalMemoryStatusEx(&mut m).is_ok() {
                self.ram = m.dwMemoryLoad as f32 / 100.0;
            }
            let (mut free, mut all) = (0, 0);
            let dir = windows::core::HSTRING::from(std::env::var("SystemDrive").unwrap_or("C:".into()) + "\\");
            let ok = GetDiskFreeSpaceExW(&dir, None, Some(&mut all), Some(&mut free)).is_ok() && all > 0;
            self.disk = ok.then(|| 1.0 - free as f32 / all as f32);
        }
        self.read_battery();
    }

    pub fn read_battery(&mut self) {
        let mut p = SYSTEM_POWER_STATUS::default();
        let ok = unsafe { GetSystemPowerStatus(&mut p) }.is_ok();
        // 128 = bez batérie, 255 = nevie sa.
        self.battery = (ok && p.BatteryFlag & 128 == 0 && p.BatteryLifePercent <= 100)
            .then_some((p.BatteryLifePercent, p.ACLineStatus == 1));
    }
}

/// Nečinnosť a celý čas procesora od zapnutia.
pub fn cpu_times() -> Option<(u64, u64)> {
    let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
    let n = |t: FILETIME| (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64;
    // Čas jadra v sebe zahŕňa aj nečinnosť.
    Some((n(idle), n(kernel) + n(user)))
}

pub fn load((i0, t0): (u64, u64), (i1, t1): (u64, u64)) -> Option<f32> {
    let (idle, all) = (i1.checked_sub(i0)?, t1.checked_sub(t0).filter(|t| *t > 0)?);
    Some((1.0 - idle as f32 / all as f32).clamp(0.0, 1.0))
}

// --- Kreslenie ---

/// Čo dlaždice ukazujú.
pub struct Data<'a> {
    pub now: i64,
    pub sys: &'a Sys,
    pub place: Option<&'a Place>,
    pub weather: &'a Weather,
    pub track: Option<&'a Track>,
    pub reminders: &'a Reminders,
    pub theme: &'a Theme,
}

pub struct Page<'a> {
    pub data: Data<'a>,
    pub pins: &'a [Pin],
    /// Práve sa zadáva mesto.
    pub city: Option<&'a str>,
}

pub fn page(p: &Painter, ui: &mut Ui, d: &Page, typing: bool) {
    if let Some(city) = d.city {
        return city_page(p, ui, d, city, typing);
    }
    for (i, (kind, _)) in ALL.into_iter().enumerate() {
        let x = X + (TILE.0 + GAP) * (i % 3) as f32;
        let r = rect(x, 50.0 + (TILE.1 + GAP) * (i / 3) as f32, TILE.0, TILE.1);
        let open = match kind {
            Kind::Weather => Some(Action::City),
            Kind::Agenda => Some(Action::Day(crate::day::REMIND)),
            Kind::System => Some(Action::Tasks),
            _ => None,
        };
        let hot = open.is_some_and(|a| ui.hot(r, a));
        p.fill(r, ROUND_L, fade(WHITE, if hot { 0.14 } else { 0.08 }));
        tile(p, ui, kind, &d.data, (r.left, r.top));
        let on = d.pins.iter().any(|q| q.0 == kind);
        let b = rect(r.right - 27.0, r.top + 4.0, 23.0, 23.0);
        let over = ui.hot(b, Action::Pin(kind));
        p.fill(b, 11.5, fade(WHITE, if over { 0.2 } else { 0.0 }));
        let c = if on { rgb(0xf0c04a) } else { fade(WHITE, if over { 1.0 } else { 0.4 }) };
        p.icon(icons::PIN, b.left + 11.5, b.top + 11.5, 14.0, if on { 0.0 } else { 2.0 }, c);
        focus_ring(p, ui, b, 11.5, Action::Pin(kind));
    }
}

fn city_page(p: &Painter, ui: &mut Ui, d: &Page, city: &str, typing: bool) {
    let w = d.data.weather;
    p.text(tr("Počasie"), rect(X, 52.0, 300.0, 32.0), Font::Semibold, 21.0, Align::Left, WHITE);
    field(p, ui, rect(X - 9.0, 94.0, 430.0, 38.0), icons::SEARCH, tr("Zadaj mesto"), city, typing, 0.0, Action::City);
    let button = |ui: &mut Ui, r: Rect, t: &str, main: bool, a: Action| {
        let hot = ui.hot(r, a);
        p.fill(r, 18.0, if main { rgb(0xf2f1ed) } else { fade(WHITE, if hot { 0.22 } else { 0.13 }) });
        p.text(t, r, Font::Semibold, 13.5, Align::Center, if main { rgb(0x111111) } else { WHITE });
    };
    button(ui, rect(X + 431.0, 95.0, 112.0, 36.0), tr("Hľadať"), true, Action::CityFind);
    let note = match () {
        _ if w.searching => tr("Hľadám…"),
        _ if !w.note.is_empty() => tr(w.note),
        _ => tr("Mesto a jeho poloha sa pošlú službe Open-Meteo.com.\nPočasie sa potom obnovuje každú pol hodinu."),
    };
    let c = if w.note.is_empty() { fade(WHITE, 0.62) } else { rgb(0xe0913a) };
    p.text(note, rect(X, 144.0, 520.0, 44.0), Font::Regular, 14.0, Align::Left, c);
    button(ui, rect(X - 9.0, 206.0, 92.0, 36.0), tr("Späť"), false, Action::CityClose);
    if d.data.place.is_some() {
        button(ui, rect(X + 91.0, 206.0, 140.0, 36.0), tr("Vypnúť počasie"), false, Action::CityOff);
    }
}

/// Dlaždica s ľavým horným rohom v (`x`, `y`), bez pozadia.
pub fn tile(p: &Painter, ui: &mut Ui, kind: Kind, d: &Data, (x, y): (f32, f32)) {
    let at = |dx: f32, dy: f32, w: f32, h: f32| rect(x + dx, y + dy, w, h);
    let dim = fade(WHITE, 0.6);
    let wide = TILE.0 - 28.0;
    match kind {
        Kind::Clock => {
            let t = format!("{}:{:02}", d.now.rem_euclid(DAY) / 60, d.now.rem_euclid(60));
            let day = d.now.div_euclid(DAY);
            p.text(&t, at(14.0, 14.0, wide, 44.0), Font::Semibold, 38.0, Align::Left, WHITE);
            let t = lang::date("{0} {1}. {2}.", date(day), weekday(day));
            p.text(&t, at(14.0, 62.0, wide, 20.0), Font::Regular, 14.0, Align::Left, dim);
        }
        Kind::Weather => {
            let (Some(place), sky) = (d.place, d.weather.sky()) else {
                p.icon(icons::CLOUD, x + 32.0, y + 34.0, 34.0, 1.6, fade(WHITE, 0.75));
                p.text(tr("Zadaj mesto"), at(14.0, 62.0, wide, 20.0), Font::Regular, 14.0, Align::Left, dim);
                return;
            };
            let deg = |t: f32| format!("{}°", t.round() as i32);
            let (icon, c) = sky.map_or((icons::CLOUD, fade(WHITE, 0.4)), |s| look(s.code, s.day));
            p.icon(icon, x + 32.0, y + 33.0, 36.0, 1.6, c);
            let now = sky.map_or("–".into(), |s| deg(s.now));
            p.text(&now, at(60.0, 14.0, 84.0, 38.0), Font::Semibold, 32.0, Align::Left, WHITE);
            p.text(&place.name, at(14.0, 62.0, 88.0, 20.0), Font::Regular, 14.0, Align::Left, dim);
            if let Some(s) = sky {
                let t = format!("{} / {}", deg(s.high), deg(s.low));
                p.text(&t, at(98.0, 62.0, 60.0, 20.0), Font::Regular, 13.0, Align::Right, dim);
            }
        }
        Kind::System => {
            let rows = [("CPU", d.sys.cpu), ("RAM", Some(d.sys.ram)), (tr("Disk"), d.sys.disk)];
            for (i, (name, v)) in rows.into_iter().enumerate() {
                let dy = 13.0 + 24.0 * i as f32;
                p.text(name, at(14.0, dy, 36.0, 20.0), Font::Regular, 13.0, Align::Left, dim);
                // Prvý riadok je kratší, v rohu karty je pripínanie.
                let t = v.map_or("–".into(), |v| format!("{:.0} %", v * 100.0));
                p.text(&t, at(92.0, dy, 50.0, 20.0), Font::Semibold, 13.0, Align::Right, WHITE);
                p.fill(at(50.0, dy + 8.0, 50.0, 5.0), 2.5, fade(WHITE, 0.16));
                let v = v.unwrap_or(0.0);
                let c = if v > 0.9 { rgb(0xe5484d) } else { d.theme.accent };
                p.fill(at(50.0, dy + 8.0, 50.0 * v, 5.0), 2.5, c);
            }
        }
        Kind::Battery => {
            let (full, plugged) = d.sys.battery.unwrap_or((100, true));
            let c = match full {
                _ if plugged => rgb(0x5fbf8f),
                0..=20 => rgb(0xe5484d),
                _ => WHITE,
            };
            p.stroke(at(14.0, 22.0, 42.0, 22.0), 6.5, 1.8, fade(WHITE, 0.6));
            p.fill(at(58.5, 29.0, 3.0, 8.0), 1.5, fade(WHITE, 0.6));
            if d.sys.battery.is_none() {
                return p.text(tr("Bez batérie"), at(14.0, 62.0, wide, 20.0), Font::Regular, 14.0, Align::Left, dim);
            }
            p.fill(at(17.0, 25.0, 36.0 * full as f32 / 100.0, 16.0), 4.0, c);
            p.text(&format!("{full} %"), at(70.0, 14.0, 76.0, 38.0), Font::Semibold, 25.0, Align::Left, WHITE);
            let t = match full {
                100 if plugged => tr("Nabitá"),
                _ if plugged => tr("V zásuvke"),
                _ => tr("Na batérii"),
            };
            p.text(t, at(14.0, 62.0, wide, 20.0), Font::Regular, 14.0, Align::Left, dim);
        }
        Kind::Agenda => {
            let mut next: Vec<_> = d.reminders.items.iter().collect();
            next.sort_by_key(|r| r.due);
            p.icon(icons::BELL, x + 22.0, y + 22.0, 17.0, 2.0, rgb(0xe0913a));
            p.text(tr("Pripomienky"), at(36.0, 12.0, 106.0, 20.0), Font::Semibold, 13.5, Align::Left, WHITE);
            let Some(r) = next.first() else {
                return p.text(
                    tr("Nič naplánované"),
                    at(14.0, 62.0, wide, 20.0),
                    Font::Regular,
                    14.0,
                    Align::Left,
                    dim,
                );
            };
            p.text(&r.text, at(14.0, 40.0, wide, 20.0), Font::Semibold, 14.0, Align::Left, WHITE);
            let t = when(r.due, d.now);
            let t = if next.len() > 1 { tf("{} · ešte {}", &[&t, &(next.len() - 1)]) } else { t };
            p.text(&t, at(14.0, 62.0, wide, 20.0), Font::Regular, 13.0, Align::Left, dim);
        }
        Kind::Music => {
            let Some(t) = d.track else {
                p.icon(icons::MUSIC, x + 31.0, y + 33.0, 32.0, 1.6, fade(WHITE, 0.75));
                return p.text(tr("Nič nehrá"), at(14.0, 62.0, wide, 20.0), Font::Regular, 14.0, Align::Left, dim);
            };
            let c = tint(d.theme, t);
            match &t.art {
                Some((art, _)) => p.rounded_image(art, at(12.0, 12.0, 38.0, 38.0), ROUND_M),
                None => {
                    p.fill(at(12.0, 12.0, 38.0, 38.0), ROUND_M, fade(c, 0.2));
                    p.icon(icons::MUSIC, x + 31.0, y + 31.0, 20.0, 1.7, c);
                }
            }
            p.text(&t.title, at(59.0, 11.0, 84.0, 20.0), Font::Semibold, 13.5, Align::Left, WHITE);
            p.text(
                &t.artist,
                at(59.0, 30.0, 98.0, 19.0),
                Font::Regular,
                12.5,
                Align::Left,
                mix(c, p.tone(WHITE), 0.25),
            );
            let play = if t.playing { icons::PAUSE } else { icons::PLAY };
            let row =
                [(icons::PREV, Action::Prev, 17.0), (play, Action::Toggle, 20.0), (icons::NEXT, Action::Next, 17.0)];
            for (i, (icon, a, size)) in row.into_iter().enumerate() {
                let r = at(28.0 + 40.0 * i as f32, 56.0, 36.0, 32.0);
                let hot = ui.hot(r, a);
                p.fill(r, 12.0, fade(WHITE, if hot { 0.16 } else { 0.0 }));
                p.icon(icon, r.left + 18.0, r.top + 16.0, size, 0.0, WHITE);
            }
        }
    }
}

/// Ikona a farba podľa kódu počasia WMO.
pub(crate) fn look(code: u32, day: bool) -> (&'static str, Color) {
    match code {
        0 | 1 if day => (icons::SUN, rgb(0xf6c453)),
        0 | 1 => (icons::MOON, rgb(0xc9d4f0)),
        2 | 3 => (icons::CLOUD, rgb(0xd5dce6)),
        45 | 48 => (icons::FOG, rgb(0xb9c2cc)),
        71..=77 | 85 | 86 => (icons::SNOW, rgb(0xe3efff)),
        95.. => (icons::STORM, rgb(0xf6c453)),
        _ => (icons::RAIN, rgb(0x7fb4ee)),
    }
}

/// Celé okno widgetu na ploche.
pub fn window(p: &Painter, ui: &mut Ui, kind: Kind, d: &Data) {
    let r = rect(0.0, 0.0, TILE.0, TILE.1);
    let round = 20.0 * d.theme.round;
    p.fill(r, round, fade(d.theme.bg, 0.8 * d.theme.alpha));
    p.border(r, round, d.theme, 0.12);
    p.wear(Some(d.theme));
    tile(p, ui, kind, d, (0.0, 0.0));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_roundtrip_and_garbage() {
        let pins = vec![(Kind::Clock, -1200, 40), (Kind::Battery, 0, 99)];
        assert_eq!(pins_from(&pins_text(&pins)), pins);
        assert_eq!(
            pins_from("clock:1:2 clock:3:4 nic:1:1 music:1 system:x:1 agenda:999999999:1"),
            [(Kind::Clock, 1, 2)]
        );
        assert!(pins_from("").is_empty());
    }

    #[test]
    fn processor_load() {
        assert_eq!(load((100, 400), (175, 500)), Some(0.25));
        assert_eq!(load((100, 400), (100, 400)), None);
        assert_eq!(load((100, 400), (50, 300)), None);
    }

    #[test]
    fn weather_codes() {
        assert!(look(0, true).0 == icons::SUN && look(0, false).0 == icons::MOON);
        assert!(look(80, true).0 == icons::RAIN && look(75, true).0 == icons::SNOW && look(99, true).0 == icons::STORM);
    }
}
