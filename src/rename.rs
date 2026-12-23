//! Hromadné premenovanie bez okna: nové názvy, čo je na nich zlé a bezpečné poradie. Samotné premenovanie robí fronta v `jobs.rs`.
use crate::jobs::{TEMP, valid_name};
use crate::lang::tr;
use regex::{NoExpand, Regex, RegexBuilder};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Čo sa v názvoch nahradí a čím.
#[derive(Clone, Default, Debug)]
pub struct Rule {
    /// Prázdne = celý názov.
    pub find: String,
    /// `{n}` je poradové číslo, `{nnn}` s nulami, pri regulárnom výraze aj `$1`.
    pub put: String,
    pub regex: bool,
    pub case: bool,
    /// Meniť aj príponu.
    pub ext: bool,
}

/// Riadok ukážky: pôvodný názov a nový, alebo prečo nejde.
#[derive(Clone, PartialEq, Debug)]
pub struct Row {
    pub old: String,
    pub new: String,
    pub bad: bool,
}

#[derive(Default, Debug)]
pub struct Plan {
    /// V poradí, v akom sa majú premenovať.
    pub pairs: Vec<(PathBuf, PathBuf)>,
    /// Iba čo sa zmení, chybné sú prvé.
    pub rows: Vec<Row>,
    pub bad: usize,
}

/// Windows nerozlišuje veľkosť písmen, `A` a `a` je ten istý súbor.
pub fn low(p: &Path) -> String {
    p.to_string_lossy().to_lowercase()
}

/// Súkromné znaky Unicode, ktoré v názve nikto nemá: číslica počítadla a jeho koniec.
const DIGIT: char = '\u{e000}';
const END: char = '\u{e001}';

/// Dosadí poradové číslo.
fn count(s: &str, n: usize) -> String {
    let mut out = String::new();
    let mut digits = 0;
    for c in s.chars() {
        match c {
            DIGIT => digits += 1,
            END => out += &format!("{n:0w$}", w = std::mem::take(&mut digits)),
            c => out.push(c),
        }
    }
    out
}

/// `files` sú cesty a či je to priečinok, v poradí na obrazovke. `taken` sú známe obsadené cesty cez `low`.
pub fn plan(files: &[(PathBuf, bool)], taken: &HashSet<String>, r: &Rule) -> Result<Plan, regex::Error> {
    let own = |s: &str| Regex::new(s).expect("vlastný výraz");
    let put = own("\\{(n+)\\}")
        .replace_all(&r.put, |c: &regex::Captures| format!("{}{END}", DIGIT.to_string().repeat(c[1].len())));
    // Bez zátvoriek by `$1_` bola skupina s názvom `1_`, ktorá nie je, a text by potichu zmizol.
    let put = if r.regex && !r.find.is_empty() { own("\\$(\\d+)").replace_all(&put, "$${${1}}") } else { put };
    let find = if r.regex { r.find.clone() } else { regex::escape(&r.find) };
    let find = RegexBuilder::new(&find).case_insensitive(!r.case).build()?;

    let mut p = Plan::default();
    let mut fine = Vec::new();
    for (i, (path, dir)) in files.iter().enumerate() {
        let Some(name) = path.file_name().map(|n| n.to_string_lossy()) else { continue };
        let dot = name.rfind('.').filter(|i| *i > 0 && !dir && !r.ext).unwrap_or(name.len());
        let (stem, ext) = name.split_at(dot);
        let new = match () {
            _ if r.find.is_empty() && r.put.is_empty() => continue,
            _ if r.find.is_empty() => put.as_ref().into(),
            _ if r.regex => find.replace_all(stem, put.as_ref()),
            _ => find.replace_all(stem, NoExpand(&put)),
        };
        let new = format!("{}{ext}", count(&new, i + 1));
        if new == name {
            continue;
        }
        match valid_name(&new) {
            Ok(n) if n == name => {}
            Ok(n) => fine.push((path, name.into_owned(), path.with_file_name(&n), n)),
            Err(new) => p.rows.push(Row { old: name.into_owned(), new, bad: true }),
        }
    }
    let leaving: HashSet<String> = fine.iter().map(|f| low(f.0)).collect();
    let mut used = HashSet::new();
    let mut good = Vec::new();
    for (path, old, to, new) in fine {
        let key = low(&to);
        let free = leaving.contains(&key) || !taken.contains(&key);
        if used.insert(key) && free {
            good.push(Row { old, new, bad: false });
            p.pairs.push((path.clone(), to));
        } else {
            p.rows.push(Row { old, new: format!("{new} – {}", tr("Taký názov tu už je")), bad: true });
        }
    }
    p.bad = p.rows.len();
    p.rows.extend(good);
    // Obsah skôr než jeho priečinok, inak by sa cesta k nemu medzitým zmenila.
    p.pairs.sort_by_key(|x| std::cmp::Reverse(x.0.components().count()));
    p.pairs = sequence(p.pairs);
    Ok(p)
}

/// Poradie, v ktorom je nový názov vždy už voľný. Kruh (a → b, b → a) sa rozpojí dočasným názvom.
fn sequence(mut pairs: Vec<(PathBuf, PathBuf)>) -> Vec<(PathBuf, PathBuf)> {
    let at: HashMap<String, usize> = pairs.iter().enumerate().map(|(i, p)| (low(&p.0), i)).collect();
    let mut done = vec![false; pairs.len()];
    let mut out = Vec::with_capacity(pairs.len());
    for i in 0..pairs.len() {
        // Od súboru k tomu, ktorý mu drží miesto, a k ďalšiemu.
        let (mut chain, mut next) = (Vec::new(), Some(i));
        while let Some(j) = next.filter(|&j| !done[j]) {
            done[j] = true;
            chain.push(j);
            next = at.get(&low(&pairs[j].1)).copied().filter(|&k| k != j);
        }
        if chain.len() > 1 && next == Some(i) {
            let from = pairs[i].0.clone();
            // Pôvodný názov je aj v dočasnom, keby prácu niečo prerušilo.
            let temp = format!("{TEMP}{i}-{}", from.file_name().unwrap_or_default().to_string_lossy());
            pairs[i].0 = from.with_file_name(temp);
            out.push((from, pairs[i].0.clone()));
        }
        out.extend(chain.into_iter().rev().map(|j| pairs[j].clone()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(names: &[&str]) -> Vec<(PathBuf, bool)> {
        names.iter().map(|n| (Path::new("C:\\d").join(n), n.ends_with("_dir"))).collect()
    }

    fn rule(find: &str, put: &str) -> Rule {
        Rule { find: find.into(), put: put.into(), ..Default::default() }
    }

    /// Nové názvy v pôvodnom poradí, `!` = chyba.
    fn names(all: &[&str], taken: &[&str], r: &Rule) -> Vec<String> {
        let taken = files(taken).iter().chain(&files(all)).map(|f| low(&f.0)).collect();
        let p = plan(&files(all), &taken, r).unwrap();
        assert_eq!(p.bad, p.rows.iter().filter(|r| r.bad).count());
        let new = |n: &&str| match p.rows.iter().find(|r| r.old == **n) {
            Some(r) if r.bad => "!".into(),
            Some(r) => r.new.clone(),
            None => n.to_string(),
        };
        all.iter().map(new).collect()
    }

    #[test]
    fn replaces_text_and_keeps_the_extension() {
        assert_eq!(names(&["IMG_1.img", "x.txt"], &[], &rule("img", "foto")), ["foto_1.img", "x.txt"]);
        let ext = Rule { ext: true, ..rule("img", "foto") };
        assert_eq!(names(&["IMG_1.img", "img.v2_dir"], &[], &ext), ["foto_1.foto", "foto.v2_dir"]);
        assert_eq!(names(&["IMG.a", "img.b"], &[], &Rule { case: true, ..rule("img", "x") }), ["IMG.a", "x.b"]);
        // Bez regulárneho výrazu znaky nič neznamenajú.
        assert_eq!(names(&["a.b (1).c", "axb.c"], &[], &rule(".b (1)", "$1")), ["a$1.c", "axb.c"]);
        assert_eq!(names(&["a.c"], &[], &rule("", "")), ["a.c"]);
    }

    #[test]
    fn counts_and_groups() {
        let two = ["x.jpg", "y.jpg"];
        assert_eq!(names(&two, &[], &rule("", "leto {nnn}")), ["leto 001.jpg", "leto 002.jpg"]);
        assert_eq!(names(&two, &[], &rule("", "{n}{n}-{x}")), ["11-{x}.jpg", "22-{x}.jpg"]);
        let re = |f: &str, p: &str| Rule { regex: true, ..rule(f, p) };
        let day = re("(\\d+)-(\\d+)", "$2_$1x");
        assert_eq!(names(&["2026-12.txt"], &[], &day), ["12_2026x.txt"]);
        // Číslo za skupinou sa s ňou nesmie zliať do inej.
        assert_eq!(names(&["a7.txt"], &[], &re("a(\\d)", "$1{n}")), ["71.txt"]);
        assert!(plan(&files(&["a"]), &HashSet::new(), &re("(", "")).is_err());
    }

    #[test]
    fn bad_names_are_shown_first() {
        assert_eq!(names(&["a.x", "b.x"], &[], &rule("", "c")), ["c.x", "!"]);
        assert_eq!(names(&["a.x"], &["B.X"], &rule("a", "b")), ["!"]);
        assert_eq!(names(&["a.x", "b.x"], &[], &rule("a", "?")), ["!", "b.x"]);
        assert_eq!(names(&["a"], &[], &rule("a", "")), ["!"]);
        // Iná veľkosť písmen toho istého súboru nie je kolízia.
        assert_eq!(names(&["a.x"], &[], &rule("a", "A")), ["A.x"]);
        let p = plan(&files(&["b", "a"]), &HashSet::new(), &rule("a", ":")).unwrap();
        assert!(p.rows[0].bad && p.pairs.is_empty());
    }

    /// Spraví premenovania nanečisto, žiadny krok nesmie trafiť obsadený názov.
    fn play(pairs: &[(PathBuf, PathBuf)], start: &[&str]) -> Vec<String> {
        let mut now: Vec<(String, usize)> = start.iter().enumerate().map(|(i, n)| (n.to_string(), i)).collect();
        for (a, b) in pairs {
            let (a, b) = [a, b].map(|p| p.file_name().unwrap().to_str().unwrap().to_string()).into();
            assert!(!now.iter().any(|x| x.0 == b), "{a} → {b}");
            now.iter_mut().find(|x| x.0 == a).unwrap().0 = b;
        }
        now.into_iter().map(|x| x.0).collect()
    }

    #[test]
    fn order_never_hits_a_used_name() {
        let d = Path::new("C:\\d");
        let seq = |p: &[(&str, &str)]| sequence(p.iter().map(|(a, b)| (d.join(a), d.join(b))).collect());
        assert_eq!(play(&seq(&[("1", "2"), ("2", "3"), ("3", "4")]), &["1", "2", "3"]), ["2", "3", "4"]);
        assert_eq!(play(&seq(&[("3", "4"), ("1", "2"), ("2", "3")]), &["1", "2", "3"]), ["2", "3", "4"]);
        let ring = seq(&[("a", "b"), ("b", "c"), ("c", "a"), ("x", "y")]);
        assert_eq!(
            (ring.len(), play(&ring, &["a", "b", "c", "x"])),
            (5, ["b", "c", "a", "y"].map(String::from).into())
        );
        assert_eq!(seq(&[("a", "A")]).len(), 1);
        // Súbor v priečinku ide pred ním.
        let p = plan(&files(&["xa_dir", "xa_dir\\xa"]), &HashSet::new(), &rule("x", "")).unwrap();
        assert_eq!(p.pairs[0], (d.join("xa_dir\\xa"), d.join("xa_dir\\a")));
    }
}
