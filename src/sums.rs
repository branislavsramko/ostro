//! Kontrolné súčty bez okna: výpočet cez Windows, čítanie súborov so súčtami a názvy častí rozdeleného súboru.
//! Celé súbory číta a zapisuje fronta v `jobs.rs`.
use crate::lang::tr;
use regex::Regex;
use std::io;
use std::path::{Component, Path, PathBuf};
use windows::Win32::Foundation::NTSTATUS;
use windows::Win32::Security::Cryptography::*;
use windows::core::Owned;

/// Prípona a počet bajtov, podľa nich sa spozná druh.
const KINDS: [(&str, usize, BCRYPT_ALG_HANDLE); 4] = [
    ("sha256", 32, BCRYPT_SHA256_ALG_HANDLE),
    ("sha512", 64, BCRYPT_SHA512_ALG_HANDLE),
    ("sha1", 20, BCRYPT_SHA1_ALG_HANDLE),
    ("md5", 16, BCRYPT_MD5_ALG_HANDLE),
];
pub const SHA256: usize = 0;

/// Druh podľa prípony súboru so súčtami.
pub fn by_ext(p: &Path) -> Option<usize> {
    let e = p.extension()?;
    KINDS.iter().position(|k| e.eq_ignore_ascii_case(k.0))
}

/// Druh podľa dĺžky napísaného súčtu.
pub fn by_text(hex: &str) -> Option<usize> {
    KINDS.iter().position(|k| hex.len() == 2 * k.1 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Je to súbor, v ktorom sú súčty iných? Aj `SHA256SUMS` a `md5sum.txt`.
pub fn known(p: &Path) -> bool {
    let name = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    by_ext(p).is_some() || KINDS.iter().any(|k| name.starts_with(&format!("{}sum", k.0)))
}

pub struct Sum(Owned<BCRYPT_HASH_HANDLE>, usize);

fn check(s: NTSTATUS) -> io::Result<()> {
    s.ok().map_err(|e| io::Error::other(e.message()))
}

impl Sum {
    pub fn new(kind: usize) -> io::Result<Self> {
        let mut h = BCRYPT_HASH_HANDLE::default();
        unsafe {
            check(BCryptCreateHash(KINDS[kind].2, &mut h, None, None, 0))?;
            Ok(Self(Owned::new(h), KINDS[kind].1))
        }
    }

    pub fn add(&mut self, b: &[u8]) -> io::Result<()> {
        check(unsafe { BCryptHashData(*self.0, b, 0) })
    }

    pub fn end(self) -> io::Result<Vec<u8>> {
        let mut out = vec![0; self.1];
        check(unsafe { BCryptFinishHash(*self.0, &mut out, 0) })?;
        Ok(out)
    }
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

/// Súčty zo súboru `list`: cesta k súboru a jeho súčet. Číta zápis GNU, BSD aj samotný súčet bez názvu.
pub fn parse(text: &str, list: &Path) -> Vec<(PathBuf, String)> {
    let one = "^\\\\?([0-9A-Fa-f]{32,128})(?:\\s+\\*?(.+?))?\\s*$";
    let other = "^\\w+ ?\\((.+)\\) ?= ?([0-9A-Fa-f]{32,128})\\s*$";
    let [gnu, bsd] = [one, other].map(|s| Regex::new(s).expect("vlastný výraz"));
    let dir = list.parent().unwrap_or(Path::new(""));
    let line = |l: &str| {
        let (name, sum) = if let Some(c) = gnu.captures(l) {
            (c.get(2).map(|n| n.as_str().to_string()), c[1].to_lowercase())
        } else {
            let c = bsd.captures(l)?;
            (Some(c[1].to_string()), c[2].to_lowercase())
        };
        by_text(&sum)?;
        let path = match name {
            Some(n) => dir.join(below(&n)?),
            None => list.with_extension(""),
        };
        Some((path, sum))
    };
    text.trim_start_matches('\u{feff}').lines().filter_map(line).collect()
}

/// Cesta, ktorá ostáva v priečinku. Cudzí zoznam by inak siahol inam, aj na server v sieti.
fn below(name: &str) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for c in Path::new(&name.replace('/', "\\")).components() {
        match c {
            Component::Normal(c) => out.push(c),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

// --- Časti súboru ---

/// Viac častí sa pod trojmiestne číslo nezmestí.
pub const PARTS: u64 = 999;

/// `film.mkv` a 1 je `film.mkv.001`.
pub fn part(whole: &Path, n: u64) -> PathBuf {
    let mut s = whole.as_os_str().to_owned();
    s.push(format!(".{n:03}"));
    s.into()
}

/// Súčet celku, ktorý leží pri častiach.
pub fn beside(whole: &Path) -> PathBuf {
    let mut s = whole.as_os_str().to_owned();
    s.push(".sha256");
    s.into()
}

/// Súbor, ktorého časťou toto je.
pub fn whole(p: &Path) -> Option<PathBuf> {
    let e = p.extension()?.to_str()?;
    (e.len() == 3 && e.bytes().all(|b| b.is_ascii_digit()) && e != "000").then(|| p.with_extension(""))
}

/// Všetky časti v poradí. `Err` je dôvod, prečo sa spojiť nedajú.
pub fn parts(whole: &Path) -> Result<Vec<PathBuf>, String> {
    let last = (1..=PARTS).rev().find(|&n| part(whole, n).is_file()).unwrap_or(0);
    let all: Vec<PathBuf> = (1..=last).map(|n| part(whole, n)).collect();
    match all.iter().find(|p| !p.is_file()) {
        Some(p) => Err(crate::lang::tf("Chýba časť {}", &[&crate::browse::label(p)])),
        None if all.is_empty() => Err(tr("Najprv označ prvú časť súboru, má príponu .001").into()),
        None => Ok(all),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_match_the_standards() {
        let sum = |kind| {
            let mut s = Sum::new(kind).unwrap();
            s.add(b"a").unwrap();
            s.add(b"bc").unwrap();
            hex(&s.end().unwrap())
        };
        assert_eq!(sum(SHA256), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(
            (sum(2).as_str(), sum(3).as_str()),
            ("a9993e364706816aba3e25717850c26c9cd0d89d", "900150983cd24fb0d6963f7d28e17f72")
        );
        assert!(sum(1).starts_with("ddaf35a193617aba"));
        assert!((0..4).all(|k| by_text(&sum(k)) == Some(k)));
        assert_eq!((by_text("abc"), by_text(&"g".repeat(64))), (None, None));
    }

    #[test]
    fn lists_people_download() {
        let (a, b) = ("AB".repeat(32), "cd".repeat(16));
        let list = Path::new("C:\\x\\a.iso.sha256");
        let text = format!("\u{feff}# komentár\r\n{a} *môj súbor.iso\r\n{b}  pod/b.txt\nMD5 (c (1).txt) = {b}\n{a}\n");
        let got: Vec<_> = parse(&text, list).into_iter().map(|p| p.0).collect();
        assert_eq!(
            got,
            ["C:\\x\\môj súbor.iso", "C:\\x\\pod\\b.txt", "C:\\x\\c (1).txt", "C:\\x\\a.iso"].map(PathBuf::from)
        );
        // Zoznam z internetu nesmie siahnuť mimo svojho priečinka.
        for bad in ["..\\x", "C:\\x", "\\\\server\\x", "/x", "a/../../x", "C:x"] {
            assert!(parse(&format!("{a}  {bad}"), list).is_empty(), "{bad}");
        }
        assert!(parse("abc  x\n\n", list).is_empty());
        assert!(
            known(list)
                && known(Path::new("SHA256SUMS"))
                && known(Path::new("md5sum.txt"))
                && !known(Path::new("a.txt"))
        );
    }

    #[test]
    fn parts_have_numbers() {
        assert_eq!(part(Path::new("C:\\a.b"), 7), Path::new("C:\\a.b.007"));
        assert_eq!(whole(Path::new("C:\\a.b.012")), Some("C:\\a.b".into()));
        assert_eq!(
            [whole(Path::new("a.000")), whole(Path::new("a.0x1")), whole(Path::new("a.1234"))],
            [None, None, None]
        );
    }
}
