//! Prehrávanie z hocijakej appky, ktorá ho hlási Windowsu (System Media Transport Controls).
//! Všetko beží na vlastnom vlákne, ktoré spí, kým sa niečo nezmení.
use crate::anim::smooth;
use crate::picture;
use crate::theme::rgb;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session, GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Storage::Streams::DataReader;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F as Color;
use windows::Win32::System::Com::*;
use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::core::Result;

/// Strana štvorcového obalu v pixeloch.
pub const ART: usize = 256;

pub enum Cmd {
    /// Iná appka začala hrať.
    Session,
    Track,
    Timing,
    Toggle,
    Next,
    Prev,
    Seek(f32),
}

pub struct Art {
    pub px: Vec<u8>,
    pub accent: Color,
}

#[derive(Clone)]
pub struct Now {
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub seekable: bool,
    /// Dĺžka v sekundách, 0 = appka ju nehlási.
    pub len: f32,
    pub pos: f32,
    /// Kedy platila poloha `pos`.
    pub at: Instant,
    pub rate: f32,
    pub art: Option<Arc<Art>>,
}

impl Now {
    /// Poloha sa dopočíta z času, appky ju hlásia len občas.
    pub fn position(&self) -> f32 {
        let run = if self.playing { self.at.elapsed().as_secs_f32() * self.rate } else { 0.0 };
        (self.pos + run).clamp(0.0, self.len.max(0.0))
    }
}

pub struct Media {
    tx: Sender<Cmd>,
    now: Arc<Mutex<Option<Now>>>,
}

impl Media {
    pub fn start(notify: HWND, message: u32) -> Self {
        let (tx, rx) = channel();
        let now = Arc::new(Mutex::new(None));
        let w = Worker { tx: tx.clone(), now: now.clone(), notify: notify.0 as isize, message };
        std::thread::Builder::new()
            .stack_size(256 << 10)
            .spawn(move || {
                if let Err(e) = w.run(&rx) {
                    eprintln!("hudba nie je dostupná: {e:?}");
                }
            })
            .expect("vlákno hudby");
        Self { tx, now }
    }

    pub fn send(&self, c: Cmd) {
        let _ = self.tx.send(c);
    }

    pub fn now(&self) -> Option<Now> {
        self.now.lock().unwrap().clone()
    }
}

struct Worker {
    tx: Sender<Cmd>,
    now: Arc<Mutex<Option<Now>>>,
    notify: isize,
    message: u32,
}

/// Pripojená appka. Pri odpojení treba zrušiť odbery, inak by udalosti chodili dvakrát.
struct Bound {
    s: Session,
    tokens: [i64; 3],
}

impl Drop for Bound {
    fn drop(&mut self) {
        let _ = self.s.RemoveMediaPropertiesChanged(self.tokens[0]);
        let _ = self.s.RemovePlaybackInfoChanged(self.tokens[1]);
        let _ = self.s.RemoveTimelinePropertiesChanged(self.tokens[2]);
    }
}

impl Worker {
    fn run(&self, rx: &Receiver<Cmd>) -> Result<()> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        let mgr = Manager::RequestAsync()?.join()?;
        let tx = self.tx.clone();
        mgr.CurrentSessionChanged(&TypedEventHandler::new(move |_, _| {
            let _ = tx.send(Cmd::Session);
            Ok(())
        }))?;
        let mut bound = self.bind(&mgr);
        let (mut track, mut timing) = (true, true);
        loop {
            if track || timing {
                let old = self.now.lock().unwrap().clone();
                let new = bound.as_ref().and_then(|b| read(&b.s, old, track).ok());
                *self.now.lock().unwrap() = new;
                unsafe { _ = PostMessageW(Some(HWND(self.notify as _)), self.message, WPARAM(0), LPARAM(0)) };
                (track, timing) = (false, false);
            }
            // Appky posielajú pri zmene skladby celú dávku udalostí, spracujú sa naraz.
            let Ok(mut cmd) = rx.recv() else { return Ok(()) };
            loop {
                let s = bound.as_ref().map(|b| &b.s);
                match cmd {
                    Cmd::Session => {
                        bound = self.bind(&mgr);
                        track = true;
                    }
                    Cmd::Track => track = true,
                    Cmd::Timing => timing = true,
                    Cmd::Toggle => _ = s.map(|s| s.TryTogglePlayPauseAsync()),
                    Cmd::Next => _ = s.map(|s| s.TrySkipNextAsync()),
                    Cmd::Prev => _ = s.map(|s| s.TrySkipPreviousAsync()),
                    Cmd::Seek(t) => _ = s.map(|s| s.TryChangePlaybackPositionAsync((t as f64 * 1e7) as i64)),
                }
                match rx.recv_timeout(Duration::from_millis(50)) {
                    Ok(c) => cmd = c,
                    Err(_) => break,
                }
            }
        }
    }

    fn bind(&self, mgr: &Manager) -> Option<Bound> {
        let s = mgr.GetCurrentSession().ok()?;
        let (a, b, c) = (self.tx.clone(), self.tx.clone(), self.tx.clone());
        let tokens = [
            s.MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| {
                let _ = a.send(Cmd::Track);
                Ok(())
            }))
            .ok()?,
            s.PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| {
                let _ = b.send(Cmd::Timing);
                Ok(())
            }))
            .ok()?,
            s.TimelinePropertiesChanged(&TypedEventHandler::new(move |_, _| {
                let _ = c.send(Cmd::Timing);
                Ok(())
            }))
            .ok()?,
        ];
        Some(Bound { s, tokens })
    }
}

fn read(s: &Session, old: Option<Now>, track: bool) -> Result<Now> {
    let mut n = match old {
        Some(old) if !track => old,
        _ => {
            let p = s.TryGetMediaPropertiesAsync()?.join()?;
            Now {
                title: p.Title()?.to_string_lossy(),
                artist: p.Artist()?.to_string_lossy(),
                playing: false,
                seekable: false,
                len: 0.0,
                pos: 0.0,
                at: Instant::now(),
                rate: 1.0,
                art: thumbnail(&p).ok().map(Arc::new),
            }
        }
    };
    let info = s.GetPlaybackInfo()?;
    n.playing = info.PlaybackStatus()? == Status::Playing;
    n.seekable = info.Controls()?.IsPlaybackPositionEnabled()?;
    n.rate = info.PlaybackRate().and_then(|r| r.Value()).unwrap_or(1.0) as f32;
    let t = s.GetTimelineProperties()?;
    let start = t.StartTime()?.duration;
    let sec = |v: i64| (v as f64 / 1e7) as f32;
    n.len = sec(t.EndTime()?.duration - start).max(0.0);
    let ft = unsafe { GetSystemTimeAsFileTime() };
    let now = (ft.dwHighDateTime as i64) << 32 | ft.dwLowDateTime as i64;
    let stamp = t.LastUpdatedTime()?.universal_time;
    // Niektoré appky čas poslednej zmeny nevyplnia, vtedy platí poloha tak, ako je.
    let age = if n.playing && stamp > 0 { sec(now - stamp).max(0.0) * n.rate } else { 0.0 };
    n.pos = (sec(t.Position()?.duration - start) + age).clamp(0.0, n.len);
    n.at = Instant::now();
    Ok(n)
}

fn thumbnail(p: &windows::Media::Control::GlobalSystemMediaTransportControlsSessionMediaProperties) -> Result<Art> {
    let stream = p.Thumbnail()?.OpenReadAsync()?.join()?;
    let size = stream.Size()?.min(16 << 20) as u32;
    let reader = DataReader::CreateDataReader(&stream)?;
    let size = reader.LoadAsync(size)?.join()?;
    let mut bytes = vec![0; size as usize];
    reader.ReadBytes(&mut bytes)?;
    let px = decode(&bytes)?;
    let accent = accent(&px);
    Ok(Art { px, accent })
}

/// Obrázok orezaný na štvorec a zmenšený na `ART`×`ART` pixelov BGRA. Dodáva ho cudzia appka.
fn decode(bytes: &[u8]) -> Result<Vec<u8>> {
    let wic = picture::factory()?;
    picture::from_bytes(&wic, bytes, |f| picture::cover(&wic, f, ART as u32, ART as u32, 4096))
}

/// Najvýraznejšia farba obalu, zosvetlená tak, aby bola na tmavej karte čitateľná.
pub fn accent(px: &[u8]) -> Color {
    let mut bins = [[0.0f32; 4]; 12];
    for q in px.as_chunks::<4>().0.iter().step_by(7) {
        let [b, g, r] = [q[0], q[1], q[2]].map(|v| v as f32 / 255.0);
        let (hi, lo) = (r.max(g).max(b), r.min(g).min(b));
        let d = hi - lo;
        if d < 0.12 {
            continue;
        }
        let hue = if hi == r {
            ((g - b) / d).rem_euclid(6.0)
        } else if hi == g {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        };
        let weight = d * smooth(0.1, 0.5, hi);
        let bin = &mut bins[(hue * 2.0) as usize % 12];
        for (s, v) in bin.iter_mut().zip([r * weight, g * weight, b * weight, weight]) {
            *s += v;
        }
    }
    let best = bins.iter().max_by(|a, b| a[3].total_cmp(&b[3])).unwrap();
    if best[3] < px.len() as f32 / 28.0 * 0.01 {
        return rgb(0xd2d6da);
    }
    let [mut r, mut g, mut b] = [best[0], best[1], best[2]].map(|v| v / best[3]);
    let light = |r: f32, g: f32, b: f32| 0.3 * r + 0.59 * g + 0.11 * b;
    while light(r, g, b) < 0.58 {
        [r, g, b] = [r, g, b].map(|v| v + (1.0 - v) * 0.06);
    }
    Color { r, g, b, a: 1.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(b: u8, g: u8, r: u8) -> Vec<u8> {
        [b, g, r, 255].repeat(ART * ART)
    }

    #[test]
    fn accent_is_vivid_and_readable() {
        let c = accent(&flat(120, 10, 20)); // tmavomodrá
        assert!(c.b > c.r && c.b > c.g && 0.3 * c.r + 0.59 * c.g + 0.11 * c.b >= 0.58);
        assert_eq!(accent(&flat(90, 90, 90)), rgb(0xd2d6da), "sivý obal dostane neutrálnu farbu");
    }

    #[test]
    fn oversized_art_is_refused() {
        unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
        let bmp = |w: u32, h: u32| {
            let size = w * h * 4;
            let mut b = b"BM".to_vec();
            for v in [54 + size, 0, 54, 40, w, h, 1 | 32 << 16, 0, size, 0, 0, 0, 0] {
                b.extend(v.to_le_bytes());
            }
            b.resize((54 + size) as usize, 200);
            b
        };
        assert_eq!(decode(&bmp(3, 2)).unwrap().len(), ART * ART * 4);
        assert!(decode(&bmp(4097, 1)).is_err());
    }

    #[test]
    fn position_runs_only_while_playing() {
        let mut n = Now {
            title: String::new(),
            artist: String::new(),
            playing: true,
            seekable: true,
            len: 100.0,
            pos: 99.0,
            at: Instant::now() - Duration::from_secs(5),
            rate: 1.0,
            art: None,
        };
        assert_eq!(n.position(), 100.0);
        n.pos = 10.0;
        assert!((n.position() - 15.0).abs() < 0.1);
        n.playing = false;
        assert_eq!(n.position(), 10.0);
    }
}
