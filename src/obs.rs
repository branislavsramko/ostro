//! Nahrávanie v OBS. Začiatok a koniec si OBS zapisuje do svojho denníka, netreba tak heslo ani doplnok.
use crate::plan::DAY;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
use windows::core::w;

/// Ako často sa kontroluje, či OBS beží.
pub const EVERY: u32 = 2000;

// shortcut: pozastavenie OBS do denníka nepíše, čas vtedy beží ďalej. Presný čas vie iba obs-websocket s heslom.
#[derive(Default)]
pub struct Obs {
    log: PathBuf,
    read: u64,
    start: Option<Instant>,
}

impl Obs {
    /// Koľko sekúnd sa nahráva.
    pub fn seconds(&self) -> Option<f32> {
        self.start.map(|s| s.elapsed().as_secs_f32())
    }

    /// Vráti, či nahrávanie práve začalo alebo skončilo.
    pub fn poll(&mut self) -> bool {
        let before = self.start.is_some();
        // Po páde OBS ostane v denníku začiatok bez konca, preto rozhoduje, či ešte beží.
        if !running() {
            *self = Self::default();
        } else if let Some(p) = newest() {
            if p != self.log {
                *self = Self { log: p, ..Default::default() };
            }
            if let Some(at) = self.news().and_then(|t| last_event(&t)) {
                self.start = at.map(|ms| {
                    let ago = Duration::from_millis((now_ms() - ms).rem_euclid(DAY_MS) as u64);
                    Instant::now().checked_sub(ago).unwrap_or_else(Instant::now)
                });
            }
        }
        before != self.start.is_some()
    }

    /// Celé riadky, ktoré v denníku pribudli.
    fn news(&mut self) -> Option<String> {
        if std::fs::metadata(&self.log).ok()?.len() == self.read {
            return None;
        }
        let mut f = File::open(&self.log).ok()?;
        f.seek(SeekFrom::Start(self.read)).ok()?;
        let mut b = Vec::new();
        f.read_to_end(&mut b).ok()?;
        b.truncate(b.iter().rposition(|c| *c == b'\n')? + 1);
        self.read += b.len() as u64;
        Some(String::from_utf8_lossy(&b).into_owned())
    }
}

const DAY_MS: i64 = DAY * 60_000;

fn now_ms() -> i64 {
    let t = unsafe { GetLocalTime() };
    ((t.wHour as i64 * 60 + t.wMinute as i64) * 60 + t.wSecond as i64) * 1000 + t.wMilliseconds as i64
}

fn running() -> bool {
    unsafe {
        let m = OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, w!("OBSStudioCore"));
        m.map(|m| _ = CloseHandle(m)).is_ok()
    }
}

/// Názov denníka je dátum a čas spustenia, takže najnovší je posledný podľa abecedy.
fn newest() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("APPDATA")?).join("obs-studio\\logs");
    std::fs::read_dir(dir).ok()?.flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "txt")).max()
}

/// Posledná udalosť: `Some(Some(ms))` začiatok nahrávania v danom čase dňa, `Some(None)` koniec.
fn last_event(text: &str) -> Option<Option<i64>> {
    text.lines().rev().find_map(|l| {
        let (time, what) = l.split_once(": ")?;
        if what.starts_with("==== Recording Stop =") {
            return Some(None);
        }
        what.starts_with("==== Recording Start =").then(|| clock(time)).flatten().map(Some)
    })
}

/// `21:51:59.300`
fn clock(t: &str) -> Option<i64> {
    let (hms, ms) = t.split_once('.')?;
    let mut n = hms.split(':').map(|x| x.parse::<i64>().ok());
    let (h, m, s) = (n.next()??, n.next()??, n.next()??);
    Some(((h * 60 + m) * 60 + s) * 1000 + ms.parse::<i64>().ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_from_log() {
        let on =
            "21:49:23.649: ==== Startup complete ====\n21:51:59.300: ==== Recording Start =====\r\n21:52:00.000: x\n";
        assert_eq!(last_event(on), Some(Some(78_719_300)));
        assert_eq!(last_event(&format!("{on}22:05:37.136: ==== Recording Stop ====\n")), Some(None));
        assert_eq!(last_event("21:49:23.649: ==== Streaming Start ====\nnic\n"), None);
        assert_eq!(last_event("zle: ==== Recording Start ====\n"), None);
    }

    #[test]
    fn log_is_read_by_whole_lines() {
        let log = std::env::temp_dir().join(format!("ostro-obs-{}.txt", std::process::id()));
        std::fs::write(&log, "a\nb").unwrap();
        let mut o = Obs { log: log.clone(), ..Default::default() };
        assert_eq!(o.news().as_deref(), Some("a\n"));
        assert_eq!(o.news(), None);
        std::fs::write(&log, "a\nbc\n").unwrap();
        assert_eq!(o.news().as_deref(), Some("bc\n"));
        assert_eq!(o.news(), None);
        std::fs::remove_file(log).unwrap();
    }
}
