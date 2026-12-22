//! Počasie z Open-Meteo. Kým používateľ nezadá mesto, na internet nejde nič.
use crate::net::{encode, get};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Data::Json::JsonObject;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::core::{HSTRING, Result};

#[derive(Clone, PartialEq, Debug)]
pub struct Place {
    pub name: String,
    pub lat: f32,
    pub lon: f32,
}

impl Place {
    /// Zápis v nastaveniach: `48.15,17.11,Bratislava`.
    pub fn parse(s: &str) -> Option<Self> {
        let mut it = s.splitn(3, ',');
        let mut num = |max: f32| it.next()?.trim().parse::<f32>().ok().filter(|v| v.abs() <= max);
        let (lat, lon) = (num(90.0)?, num(180.0)?);
        let name = it.next()?.trim();
        (!name.is_empty()).then(|| Self { name: name.into(), lat, lon })
    }

    pub fn to_text(&self) -> String {
        format!("{:.2},{:.2},{}", self.lat, self.lon, self.name)
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Sky {
    pub now: f32,
    pub high: f32,
    pub low: f32,
    /// Kód počasia podľa WMO.
    pub code: u32,
    pub day: bool,
}

type Reply = std::result::Result<(Place, Sky), &'static str>;

#[derive(Default)]
pub struct Weather {
    sky: Option<(Sky, Instant)>,
    /// Čo sa pri hľadaní mesta nepodarilo.
    pub note: &'static str,
    pub searching: bool,
    asked: Option<Instant>,
    /// Každá otázka má vlastnú schránku, neskorá odpoveď na starú sa tak zahodí.
    line: Arc<Mutex<Option<Reply>>>,
}

const FRESH: Duration = Duration::from_secs(30 * 60);
const RETRY: Duration = Duration::from_secs(5 * 60);
/// Staršie počasie bez internetu radšej neukazovať.
const OLD: Duration = Duration::from_secs(3 * 3600);

impl Weather {
    pub fn sky(&self) -> Option<&Sky> {
        self.sky.as_ref().filter(|s| s.1.elapsed() < OLD).map(|s| &s.0)
    }

    fn ask(&mut self, notify: HWND, message: u32, f: impl FnOnce() -> Reply + Send + 'static) {
        self.asked = Some(Instant::now());
        self.line = Default::default();
        let (out, to) = (self.line.clone(), notify.0 as isize);
        std::thread::spawn(move || {
            *out.lock().unwrap() = Some(f());
            unsafe { _ = PostMessageW(Some(HWND(to as _)), message, WPARAM(0), LPARAM(0)) };
        });
    }

    pub fn search(&mut self, city: &str, notify: HWND, message: u32) {
        (self.searching, self.note) = (true, "");
        let city = city.to_string();
        self.ask(notify, message, move || {
            let place = find(&city).map_err(|_| "Počasie je teraz nedostupné, skús to neskôr")?;
            let place = place.ok_or("Také mesto sa nenašlo")?;
            let sky = forecast(&place).map_err(|_| "Počasie je teraz nedostupné, skús to neskôr")?;
            Ok((place, sky))
        });
    }

    /// Najviac raz za pol hodinu, po chybe o päť minút.
    pub fn refresh(&mut self, place: &Place, notify: HWND, message: u32) {
        let wait = if self.sky.as_ref().is_some_and(|s| s.1.elapsed() < FRESH + RETRY) { FRESH } else { RETRY };
        if self.asked.is_some_and(|t| t.elapsed() < wait) {
            return;
        }
        let place = place.clone();
        self.ask(notify, message, move || {
            let sky = forecast(&place).map_err(|_| "")?;
            Ok((place, sky))
        });
    }

    /// Vráti mesto, ktoré používateľ práve našiel.
    pub fn collect(&mut self) -> Option<Place> {
        let reply = self.line.lock().unwrap().take()?;
        let searched = std::mem::take(&mut self.searching);
        match reply {
            Ok((place, sky)) => {
                self.sky = Some((sky, Instant::now()));
                searched.then_some(place)
            }
            Err(e) => {
                self.note = e;
                None
            }
        }
    }
}

fn find(city: &str) -> Result<Option<Place>> {
    let path = format!("/v1/search?count=1&language={}&name={}", crate::lang::code(), encode(city));
    parse_place(&get("geocoding-api.open-meteo.com", &path)?)
}

/// `None` = odpoveď prišla, ale mesto v nej nie je.
fn parse_place(body: &str) -> Result<Option<Place>> {
    let o = JsonObject::Parse(&HSTRING::from(body))?;
    let Ok(list) = o.GetNamedArray(&"results".into()) else {
        return if o.HasKey(&"generationtime_ms".into())? {
            Ok(None)
        } else {
            Err(windows::Win32::Foundation::E_FAIL.into())
        };
    };
    let o = list.GetObjectAt(0)?;
    let num = |k: &str| o.GetNamedNumber(&k.into()).map(|v| v as f32);
    let name: String = o.GetNamedString(&"name".into())?.to_string_lossy().chars().take(60).collect();
    Ok(Some(Place { name: name.replace(['\n', '\r'], " "), lat: num("latitude")?, lon: num("longitude")? }))
}

fn forecast(p: &Place) -> Result<Sky> {
    let path = format!(
        "/v1/forecast?latitude={:.2}&longitude={:.2}&current=temperature_2m,weather_code,is_day\
         &daily=temperature_2m_max,temperature_2m_min&timezone=auto&forecast_days=1",
        p.lat, p.lon
    );
    parse_sky(&get("api.open-meteo.com", &path)?)
}

fn parse_sky(body: &str) -> Result<Sky> {
    let o = JsonObject::Parse(&HSTRING::from(body))?;
    let (now, daily) = (o.GetNamedObject(&"current".into())?, o.GetNamedObject(&"daily".into())?);
    let num = |k: &str| now.GetNamedNumber(&k.into()).map(|v| v as f32);
    let first = |k: &str| daily.GetNamedArray(&k.into())?.GetNumberAt(0).map(|v| v as f32);
    Ok(Sky {
        now: num("temperature_2m")?,
        code: num("weather_code")? as u32,
        day: num("is_day")? != 0.0,
        high: first("temperature_2m_max")?,
        low: first("temperature_2m_min")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies() {
        let b = r#"{"current":{"temperature_2m":-3.4,"weather_code":71,"is_day":0},"daily":{"temperature_2m_max":[1.2],"temperature_2m_min":[-6.0]}}"#;
        assert_eq!(parse_sky(b).unwrap(), Sky { now: -3.4, high: 1.2, low: -6.0, code: 71, day: false });
        assert!(parse_sky(r#"{"error":true}"#).is_err());
        let b = r#"{"results":[{"name":"Žilina","latitude":49.22,"longitude":18.74}],"generationtime_ms":1}"#;
        let p = parse_place(b).unwrap().unwrap();
        assert_eq!(p, Place { name: "Žilina".into(), lat: 49.22, lon: 18.74 });
        assert_eq!(Place::parse(&p.to_text()), Some(p));
        assert_eq!(parse_place(r#"{"generationtime_ms":0.5}"#).unwrap(), None);
        assert!(parse_place(r#"{"error":true}"#).is_err() && parse_place("<html>").is_err());
    }

    #[test]
    fn broken_place_is_ignored() {
        for s in ["", "48,17", "999,17,X", "NaN,1,X", "48,17,  "] {
            assert_eq!(Place::parse(s), None, "{s}");
        }
    }

    #[test]
    #[ignore]
    fn pc_weather_from_internet() {
        let p = find("London").unwrap().unwrap();
        println!("{p:?} {:?}", forecast(&p).unwrap());
        assert_eq!(find("qqzzxxyyqq").unwrap(), None);
    }
}
