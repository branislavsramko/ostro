//! Jazyky appky. V kóde sú slovenské texty, preklady k nim drží `lang.txt`. Nový text patrí do oboch.
use std::collections::HashMap;
use std::fmt::Display;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

/// Kód a názov. Prvá je predvolená.
pub const LANGS: [(&str, &str); 6] = [
    ("en", "English"),
    ("sk", "Slovenčina"),
    ("cs", "Čeština"),
    ("de", "Deutsch"),
    ("es", "Español"),
    ("fr", "Français"),
];
pub const SK: usize = 1;

// Testy porovnávajú slovenské texty z kódu.
static NOW: AtomicUsize = AtomicUsize::new(if cfg!(test) { SK } else { 0 });
static TEXTS: LazyLock<HashMap<String, [String; LANGS.len()]>> =
    LazyLock::new(|| rows(include_str!("lang.txt")).collect());

fn rows(text: &str) -> impl Iterator<Item = (String, [String; LANGS.len()])> {
    text.lines().filter(|l| !l.is_empty() && !l.starts_with('#')).map(|l| {
        let l = l.replace("\\n", "\n").replace("\\\"", "\"").replace("\\\\", "\\");
        let mut c: Vec<String> = l.split(" | ").map(String::from).collect();
        let sk = c[0].clone();
        c.swap(0, SK);
        (sk, c.try_into().unwrap_or_else(|_| panic!("lang.txt: {l}")))
    })
}

pub fn now() -> usize {
    NOW.load(Relaxed)
}

pub fn set(i: usize) {
    NOW.store(i, Relaxed);
}

pub fn code() -> &'static str {
    LANGS[now()].0
}

/// Jazyk z nastavení. Pomocné procesy si ho čítajú samy.
pub fn load() {
    set(crate::settings::Settings::load().language);
}

/// Text v jazyku appky.
pub fn tr(s: &'static str) -> &'static str {
    tr_in(now(), s)
}

pub fn tr_in(lang: usize, s: &'static str) -> &'static str {
    TEXTS.get(s).map_or(s, |t| &t[lang])
}

/// Text s hodnotami: `{}` berie ďalšiu v poradí, `{0}` konkrétnu.
pub fn tf(s: &'static str, values: &[&dyn Display]) -> String {
    let mut parts = tr(s).split('{');
    let mut out = parts.next().unwrap_or_default().to_string();
    for (n, p) in parts.enumerate() {
        let (i, rest) = p.split_once('}').unwrap_or_default();
        if let Some(v) = values.get(i.parse().unwrap_or(n)) {
            out += &v.to_string();
        }
        out += rest;
    }
    out
}

/// Desatinná bodka alebo čiarka.
pub fn decimal(s: String) -> String {
    if now() == 0 { s } else { s.replace('.', ",") }
}

/// Dátum podľa zvyku jazyka, `s` je jeden z dátumov v `lang.txt`.
pub fn date(s: &'static str, (y, m, d): (i64, i64, i64), day: usize) -> String {
    let month: String = tr(crate::day::MONTHS[m as usize - 1]).chars().take(3).collect();
    tf(s, &[&tr(crate::plan::WEEK[day]), &d, &m, &y, &month])
}

/// Stránka pre mobil, texty na preklad sú v nej ako `{{text}}`.
pub fn page(html: &str) -> String {
    let mut parts = html.split("{{");
    let mut out = parts.next().unwrap_or_default().replace("lang=\"sk\"", &format!("lang=\"{}\"", code()));
    for p in parts {
        match p.split_once("}}").map(|(s, rest)| (TEXTS.get(s), rest)) {
            Some((Some(t), rest)) => out += &(t[now()].clone() + rest),
            _ => out += &format!("{{{{{p}"),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_complete() {
        let all: Vec<_> = rows(include_str!("lang.txt")).collect();
        assert_eq!(all.len(), TEXTS.len(), "rovnaký text je tam dvakrát");
        for (sk, t) in &all {
            let holes = |s: &str| s.matches("{}").count();
            assert!(t.iter().all(|x| !x.trim().is_empty() && holes(x) == holes(sk)), "{sk}");
            // Texty idú aj do skriptu na stránke pre mobil.
            assert!(t.iter().all(|x| !x.contains('\'')), "{sk}");
        }
    }

    /// Každý text v `tr("…")`, `tf("…")` a `{{…}}` má preklad.
    #[test]
    fn every_text_is_translated() {
        let mut n = 0;
        for f in std::fs::read_dir("src").unwrap().map(|f| f.unwrap().path()) {
            let s = std::fs::read_to_string(&f).unwrap().replace("\r\n", "\n");
            if f.extension().is_none_or(|e| e != "rs") || f.ends_with("lang.rs") {
                continue;
            }
            for call in ["tr(", "tf(", "date("] {
                let whole = |at: usize| !s[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_');
                let calls = s.match_indices(call).filter(|m| whole(m.0)).map(|m| s[m.0 + call.len()..].trim_start());
                for p in calls.filter_map(|p| p.strip_prefix('"')) {
                    let raw = p.replace("\\\"", "\u{1}");
                    let mut lines = raw.split('"').next().unwrap().split("\\\n");
                    let mut key = lines.next().unwrap().to_string();
                    lines.for_each(|l| key += l.trim_start());
                    let key = key.replace("\\n", "\n").replace('\u{1}', "\"").replace("\\\\", "\\");
                    let key = key.replace("\\u{2011}", "\u{2011}");
                    assert!(TEXTS.contains_key(&key), "{}: {key}", f.display());
                    n += 1;
                }
            }
        }
        assert!(n > 200, "{n}");
        for html in [include_str!("../assets/deck.html"), include_str!("../assets/subory.html")] {
            assert!(page(html).replace("{{zoznam}}", "").split("{{").count() == 1);
        }
    }

    #[test]
    fn values_and_dates() {
        assert_eq!(tf("{} · čaká ešte {}", &[&"a", &2]), "a · čaká ešte 2");
        assert_eq!(date("{0} {1}. {2}.", (2026, 12, 22), 1), "utorok 22. 12.");
        assert_eq!(rows("{1}. {2}. | {4} {1} | a | b | c | d").next().unwrap().1[0], "{4} {1}");
    }
}
