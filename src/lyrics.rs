//! Synchronizované texty z LRCLIB. Predvolene vypnuté: názov skladby odchádza na internet.
use crate::net::{encode, get};
use std::sync::{Arc, Mutex};
use windows::Data::Json::JsonArray;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::core::{HSTRING, Result};

pub type Lines = Vec<(f32, String)>;

/// Stropy pre odpoveď zo siete. Jeden riadok s tisíckami časov by inak zabral gigabajty.
const MAX_SONGS: u32 = 30;
const MAX_LINES: usize = 2000;
const MAX_TEXT: usize = 300;

/// Nájdené verzie skladby: dĺžka v sekundách a riadky s časmi.
type Found = Vec<(f32, Lines)>;

pub struct Lyrics {
    /// Skladba, ktorej texty patria (názov, interpret).
    pub song: (String, String),
    found: Arc<Mutex<Found>>,
    pub lines: Lines,
}

impl Lyrics {
    pub fn fetch(title: &str, artist: &str, notify: HWND, message: u32) -> Self {
        let found = Arc::new(Mutex::new(Vec::new()));
        let (out, to) = (found.clone(), notify.0 as isize);
        let (t, a) = clean(title, artist);
        std::thread::spawn(move || {
            let path = format!("/api/search?track_name={}&artist_name={}", encode(&t), encode(&a));
            match get("lrclib.net", &path).and_then(|body| parse_found(&body)) {
                Ok(f) => *out.lock().unwrap() = f,
                Err(e) => eprintln!("texty: {e:?}"),
            }
            unsafe { _ = PostMessageW(Some(HWND(to as _)), message, WPARAM(0), LPARAM(0)) };
        });
        Self { song: (title.into(), artist.into()), found, lines: Vec::new() }
    }

    /// Vyberie verziu s najbližšou dĺžkou. Iná dĺžka znamená iný strih, časy by nesedeli.
    pub fn choose(&mut self, len: f32) {
        let f = self.found.lock().unwrap();
        let best = f.iter().min_by(|a, b| (a.0 - len).abs().total_cmp(&(b.0 - len).abs()));
        self.lines = match best {
            Some((d, l)) if len <= 0.0 || (d - len).abs() <= 4.0 => l.clone(),
            _ => Vec::new(),
        };
    }

    /// Index riadku, ktorý sa práve spieva.
    pub fn at(&self, pos: f32) -> Option<usize> {
        self.lines.partition_point(|l| l.0 <= pos).checked_sub(1)
    }
}

/// Názvy z YouTube majú prídavky, s ktorými by sa skladba nenašla.
fn clean(title: &str, artist: &str) -> (String, String) {
    let mut t = title.to_string();
    for (a, b) in [('(', ')'), ('[', ']')] {
        while let Some(i) = t.find(a) {
            let Some(n) = t[i..].find(b) else { break };
            let inner = t[i + 1..i + n].to_lowercase();
            let junk = ["official", "video", "audio", "lyric", "remaster", "hd", "4k", "visualizer"];
            if !junk.iter().any(|j| inner.contains(j)) {
                break;
            }
            t.replace_range(i..=i + n, "");
        }
    }
    let mut a = artist.trim_end_matches(" - Topic").trim_end_matches("VEVO").to_string();
    if let Some((left, right)) = t.clone().split_once(" - ") {
        (a, t) = (left.into(), right.into());
    }
    (t.trim().into(), a.trim().into())
}

fn parse_found(body: &str) -> Result<Found> {
    let list = JsonArray::Parse(&HSTRING::from(body))?;
    let mut out = Vec::new();
    for i in 0..list.Size()?.min(MAX_SONGS) {
        let o = list.GetObjectAt(i)?;
        // Bez časov je tam null, takú verziu preskočiť.
        if let (Ok(d), Ok(s)) = (o.GetNamedNumber(&"duration".into()), o.GetNamedString(&"syncedLyrics".into())) {
            let lines = parse_lrc(&s.to_string_lossy());
            if !lines.is_empty() {
                out.push((d as f32, lines));
            }
        }
    }
    Ok(out)
}

/// Riadky `[mm:ss.xx] text`, jeden text môže mať viac časov.
fn parse_lrc(s: &str) -> Lines {
    let mut out = Vec::new();
    for line in s.lines() {
        let (mut rest, mut times) = (line.trim(), Vec::new());
        while let Some((tag, tail)) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
            let time =
                tag.split_once(':').and_then(|(m, s)| Some(m.parse::<f32>().ok()? * 60.0 + s.parse::<f32>().ok()?));
            let Some(t) = time else { break };
            times.push(t);
            rest = tail.trim();
        }
        if rest.len() > MAX_TEXT {
            continue;
        }
        let free = MAX_LINES - out.len();
        out.extend(times.into_iter().take(free).map(|t| (t, rest.to_string())));
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lrc_times_and_order() {
        let l = parse_lrc("[ar:Niekto]\n[00:12.50] Prvý\n[01:02.00][00:20.00]Refrén\n[00:15.00]\nbez času");
        let want = [(12.5, "Prvý"), (15.0, ""), (20.0, "Refrén"), (62.0, "Refrén")];
        assert_eq!(l, want.map(|(t, s)| (t, s.to_string())));
    }

    #[test]
    fn hostile_lyrics_stay_small() {
        assert_eq!(parse_lrc(&("[0:1]".repeat(50_000) + "a")).len(), MAX_LINES);
        assert!(parse_lrc(&("[0:1]".to_string() + &"a".repeat(MAX_TEXT + 1))).is_empty());
    }

    #[test]
    fn youtube_titles_are_cleaned() {
        let c = |t, a| clean(t, a);
        assert_eq!(c("Band - Song (Official Video) [4K]", "BandVEVO"), ("Song".into(), "Band".into()));
        assert_eq!(c("Song (Part II)", "Band - Topic"), ("Song (Part II)".into(), "Band".into()));
    }

    #[test]
    fn picks_matching_length() {
        let json = r#"[{"duration":300,"syncedLyrics":"[00:01.00] live"},{"duration":181,"syncedLyrics":"[00:01.00] album"},{"duration":180,"syncedLyrics":null}]"#;
        let found = Arc::new(Mutex::new(parse_found(json).unwrap()));
        let mut l = Lyrics { song: Default::default(), found, lines: vec![] };
        l.choose(180.0);
        assert_eq!((l.lines[0].1.as_str(), l.at(0.5), l.at(1.0)), ("album", None, Some(0)));
        l.choose(240.0);
        assert!(l.lines.is_empty());
    }
}
