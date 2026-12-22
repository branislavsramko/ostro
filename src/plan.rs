//! Pripomienky, kalendár a sústredenie: iba počítanie a súbory, bez okien.
//! Čas je všade miestny, v minútach od 1. 1. 1970. „Každý deň o 8:00“ tak platí aj po zmene na letný čas.
use crate::lang::{self, tf, tr};
use crate::settings;
use std::collections::BTreeMap;
use std::io;
use std::time::{Duration, Instant};
use windows::Win32::System::SystemInformation::GetLocalTime;

pub const DAY: i64 = 1440;
pub const SNOOZE: i64 = 10;

pub fn now() -> i64 {
    let t = unsafe { GetLocalTime() };
    days(t.wYear as i64, t.wMonth as i64, t.wDay as i64) * DAY + t.wHour as i64 * 60 + t.wMinute as i64
}

/// Dni od 1. 1. 1970 v gregoriánskom kalendári, rok sa počíta od marca.
pub fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

pub fn date(day: i64) -> (i64, i64, i64) {
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = (mp + 2) % 12 + 1;
    (yoe + era * 400 + (m <= 2) as i64, m, doy - (153 * mp + 2) / 5 + 1)
}

pub fn month_len(y: i64, m: i64) -> i64 {
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    days(ny, nm, 1) - days(y, m, 1)
}

/// Pondelok je 0.
pub fn weekday(day: i64) -> usize {
    (day + 3).rem_euclid(7) as usize
}

pub const WEEK: [&str; 7] = ["pondelok", "utorok", "streda", "štvrtok", "piatok", "sobota", "nedeľa"];

pub fn when(at: i64, now: i64) -> String {
    let day = at.div_euclid(DAY);
    let time = format!("{}:{:02}", at.rem_euclid(DAY) / 60, at.rem_euclid(60));
    let ymd = date(day);
    match day - now.div_euclid(DAY) {
        -1 => tf("Včera {}", &[&time]),
        0 => tf("Dnes {}", &[&time]),
        1 => tf("Zajtra {}", &[&time]),
        2..7 => format!("{} {time}", tr(WEEK[weekday(day)])),
        _ if ymd.0 == date(now.div_euclid(DAY)).0 => lang::date("{1}. {2}.", ymd, weekday(day)) + " " + &time,
        _ => lang::date("{1}. {2}. {3}", ymd, weekday(day)) + " " + &time,
    }
}

// --- Pripomienky ---

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Repeat {
    Never,
    Daily,
    Workdays,
    Weekly,
    Monthly,
    Yearly,
}

const REPEATS: [(Repeat, &str, &str); 6] = [
    (Repeat::Never, "raz", ""),
    (Repeat::Daily, "denne", "každý deň"),
    (Repeat::Workdays, "pracovne", "v pracovné dni"),
    (Repeat::Weekly, "tyzdenne", "každý týždeň"),
    (Repeat::Monthly, "mesacne", "každý mesiac"),
    (Repeat::Yearly, "rocne", "každý rok"),
];

impl Repeat {
    pub fn name(self) -> &'static str {
        tr(REPEATS[self as usize].2)
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Reminder {
    /// Platí iba počas behu.
    pub id: u64,
    /// Prvý termín. Nemení sa, aby „31. každý mesiac“ po februári neskĺzlo na 28.
    pub first: i64,
    /// Kedy sa ozve najbližšie, aj po odložení.
    pub due: i64,
    pub repeat: Repeat,
    pub text: String,
}

impl Reminder {
    /// Pripadá na tento deň? Kratší mesiac použije svoj posledný deň.
    pub fn on(&self, day: i64) -> bool {
        let start = self.first.div_euclid(DAY);
        let ((_, fm, fd), (y, m, d)) = (date(start), date(day));
        let same_day = d == fd.min(month_len(y, m));
        day >= start
            && match self.repeat {
                Repeat::Never => day == self.due.div_euclid(DAY),
                Repeat::Daily => true,
                Repeat::Workdays => weekday(day) < 5,
                Repeat::Weekly => (day - start) % 7 == 0,
                Repeat::Monthly => same_day,
                Repeat::Yearly => m == fm && same_day,
            }
    }

    /// Najbližší termín po `after`.
    fn next(&self, after: i64) -> i64 {
        let time = self.first.rem_euclid(DAY);
        let from = after.max(self.first - 1).div_euclid(DAY);
        // Najdlhšia medzera je rok.
        (from..from + 368).filter(|d| self.on(*d)).map(|d| d * DAY + time).find(|t| *t > after).unwrap_or(self.first)
    }
}

pub struct Reminders {
    pub items: Vec<Reminder>,
    last_id: u64,
}

const FILE: &str = "pripomienky.txt";

fn stamp(at: i64) -> String {
    let (y, m, d) = date(at.div_euclid(DAY));
    format!("{y}-{m:02}-{d:02} {:02}:{:02}", at.rem_euclid(DAY) / 60, at.rem_euclid(60))
}

fn day_from(s: &str) -> Option<i64> {
    let mut n = s.splitn(3, '-').map(|x| x.parse::<i64>().ok());
    let (y, m, d) = (n.next()??, n.next()??, n.next()??);
    ((1970..10_000).contains(&y) && (1..=12).contains(&m) && (1..=month_len(y, m)).contains(&d)).then(|| days(y, m, d))
}

fn clock(s: &str) -> Option<i64> {
    let (h, m) = s.split_once(':')?;
    let (h, m) = (h.parse::<i64>().ok()?, m.parse::<i64>().ok().filter(|_| m.len() == 2)?);
    ((0..24).contains(&h) && (0..60).contains(&m)).then_some(h * 60 + m)
}

fn from_stamp(s: &str) -> Option<i64> {
    let (d, t) = s.split_once(' ')?;
    Some(day_from(d)? * DAY + clock(t)?)
}

impl Reminders {
    pub fn load() -> Self {
        Self::parse(&settings::read(FILE))
    }

    fn parse(text: &str) -> Self {
        let mut r = Self { items: Vec::new(), last_id: 0 };
        for l in text.lines() {
            let mut p = l.splitn(4, '\t');
            let mut part = || p.next().unwrap_or_default();
            let (first, due, kind, text) = (from_stamp(part()), from_stamp(part()), part(), part());
            let repeat = REPEATS.iter().find(|x| x.1 == kind);
            if let (Some(first), Some(due), Some(repeat)) = (first, due, repeat) {
                r.push(first, due, repeat.0, text.into());
            }
        }
        r
    }

    fn push(&mut self, first: i64, due: i64, repeat: Repeat, text: String) {
        self.last_id += 1;
        self.items.push(Reminder { id: self.last_id, first, due, repeat, text });
        self.items.sort_by_key(|r| r.due);
    }

    fn to_text(&self) -> String {
        let line = |r: &Reminder| {
            format!("{}\t{}\t{}\t{}\n", stamp(r.first), stamp(r.due), REPEATS[r.repeat as usize].1, r.text)
        };
        self.items.iter().map(line).collect()
    }

    fn save(&mut self) -> io::Result<()> {
        self.items.sort_by_key(|r| r.due);
        settings::write(FILE, &self.to_text())
    }

    pub fn add(&mut self, d: &Draft) -> io::Result<()> {
        if let Some(at) = d.at {
            let text = if d.text.is_empty() { tr("Pripomienka").into() } else { d.text.clone() };
            self.push(at, at, d.repeat, text);
        }
        self.save()
    }

    /// Čo už malo zaznieť a čaká na odpoveď.
    pub fn ringing(&self, now: i64) -> impl Iterator<Item = &Reminder> {
        self.items.iter().filter(move |r| r.due <= now)
    }

    pub fn get(&self, id: u64) -> Option<&Reminder> {
        self.items.iter().find(|r| r.id == id)
    }

    pub fn snooze(&mut self, id: u64, now: i64) -> io::Result<()> {
        if let Some(r) = self.items.iter_mut().find(|r| r.id == id) {
            r.due = now + SNOOZE;
        }
        self.save()
    }

    /// Opakovaná sa posunie na ďalší termín, jednorazová zmizne.
    pub fn done(&mut self, id: u64, now: i64) -> io::Result<()> {
        match self.items.iter_mut().find(|r| r.id == id) {
            Some(r) if r.repeat != Repeat::Never => r.due = r.next(now.max(r.due)),
            _ => return self.remove(id),
        }
        self.save()
    }

    pub fn remove(&mut self, id: u64) -> io::Result<()> {
        self.items.retain(|r| r.id != id);
        self.save()
    }
}

// --- Rýchle písanie ---

/// Čo Ostro vyčítalo z napísanej vety.
#[derive(PartialEq, Debug)]
pub struct Draft {
    pub text: String,
    pub at: Option<i64>,
    pub repeat: Repeat,
}

/// Malé písmená bez diakritiky.
fn plain(s: &str) -> String {
    let flat = |c| match c {
        'á' | 'ä' | 'à' | 'â' => 'a',
        'č' | 'ç' => 'c',
        'ď' => 'd',
        'é' | 'ě' | 'è' | 'ê' => 'e',
        'í' => 'i',
        'ľ' | 'ĺ' => 'l',
        'ň' | 'ñ' => 'n',
        'ó' | 'ô' | 'ö' => 'o',
        'ŕ' | 'ř' => 'r',
        'š' => 's',
        'ť' => 't',
        'ú' | 'ů' | 'ü' | 'û' => 'u',
        'ý' => 'y',
        'ž' => 'z',
        '’' => '\'',
        c => c,
    };
    s.trim_end_matches(',').to_lowercase().chars().map(flat).collect()
}

/// Slová ostatných jazykov v poradí `LANGS`. Pred čítaním sa zmenia na slovenské, aby vetu čítal jeden kód.
const WORDS: [&[(&str, &str)]; lang::LANGS.len()] = [
    &[
        ("za", "in|in a|in an"),
        ("polhodina", "in half an hour"),
        ("o", "at|@"),
        ("v", "on"),
        ("od", "from"),
        ("kazdy", "every|each"),
        ("denne", "daily"),
        ("pracovne", "every weekday|on weekdays|weekdays|every workday"),
        ("minut", "min|mins|minute|minutes"),
        ("hodin", "h|hr|hrs|hour|hours"),
        ("den", "day|days"),
        ("tyzden", "week|weeks"),
        ("mesiac", "month"),
        ("rok", "year"),
        ("dnes", "today"),
        ("zajtra", "tomorrow"),
        ("pozajtra", "day after tomorrow|the day after tomorrow"),
        ("pondelok", "monday|mondays"),
        ("utorok", "tuesday|tuesdays"),
        ("streda", "wednesday|wednesdays"),
        ("stvrtok", "thursday|thursdays"),
        ("piatok", "friday|fridays"),
        ("sobota", "saturday|saturdays"),
        ("nedela", "sunday|sundays"),
        ("am", "am|a.m."),
        ("pm", "pm|p.m."),
    ],
    &[],
    &[
        ("za", "za"),
        ("polhodina", "za pul hodiny"),
        ("o", "v|ve"),
        ("od", "od|na"),
        ("kazdy", "kazdy|kazda|kazdou|kazde"),
        ("denne", "denne"),
        ("pracovne", "kazdy pracovni den|v pracovni dny"),
        ("minut", "min|minutu|minuty|minut"),
        ("hod", "h|hod"),
        ("hodin", "hodinu|hodiny|hodin"),
        ("den", "den|dny|dni"),
        ("tyzden", "tyden|tydny|tydnu"),
        ("mesiac", "mesic"),
        ("rok", "rok"),
        ("dnes", "dnes"),
        ("zajtra", "zitra"),
        ("pozajtra", "pozitri"),
        ("pondelok", "pondeli"),
        ("utorok", "utery"),
        ("streda", "streda|stredu"),
        ("stvrtok", "ctvrtek"),
        ("piatok", "patek"),
        ("sobota", "sobota|sobotu"),
        ("nedela", "nedele|nedeli"),
    ],
    &[
        ("za", "in|in einer|in einem"),
        ("polhodina", "in einer halben stunde"),
        ("o", "um"),
        ("v", "am"),
        ("od", "ab"),
        ("kazdy", "jeden|jede|jedes"),
        ("denne", "taglich|jeden morgen"),
        ("pracovne", "werktags|jeden werktag"),
        ("minut", "min|minute|minuten"),
        ("hodin", "h|std|stunde|stunden"),
        ("den", "tag|tage|tagen"),
        ("tyzden", "woche|wochen"),
        ("mesiac", "monat"),
        ("rok", "jahr"),
        ("dnes", "heute"),
        ("zajtra", "morgen"),
        ("pozajtra", "ubermorgen"),
        ("pondelok", "montag|montags"),
        ("utorok", "dienstag|dienstags"),
        ("streda", "mittwoch|mittwochs"),
        ("stvrtok", "donnerstag|donnerstags"),
        ("piatok", "freitag|freitags"),
        ("sobota", "samstag|samstags|sonnabend"),
        ("nedela", "sonntag|sonntags"),
        ("uhr", "uhr"),
    ],
    &[
        ("za", "en|en un|en una|dentro de"),
        ("polhodina", "en media hora"),
        ("o", "a las|a la"),
        ("v", "el|los"),
        ("od", "desde"),
        ("kazdy", "cada|todos los"),
        ("denne", "todos los dias|cada manana"),
        ("pracovne", "entre semana|cada dia laborable"),
        ("minut", "min|minuto|minutos"),
        ("hodin", "h|hora|horas"),
        ("den", "dia|dias"),
        ("tyzden", "semana|semanas"),
        ("mesiac", "mes"),
        ("rok", "ano"),
        ("dnes", "hoy"),
        ("zajtra", "manana"),
        ("pozajtra", "pasado manana"),
        ("pondelok", "lunes"),
        ("utorok", "martes"),
        ("streda", "miercoles"),
        ("stvrtok", "jueves"),
        ("piatok", "viernes"),
        ("sobota", "sabado|sabados"),
        ("nedela", "domingo|domingos"),
        ("am", "de la manana"),
        ("pm", "de la tarde|de la noche"),
    ],
    &[
        ("za", "dans|dans un|dans une"),
        ("polhodina", "dans une demi-heure"),
        ("o", "a"),
        ("v", "le"),
        ("od", "des"),
        ("kazdy", "chaque|tous les|toutes les"),
        ("denne", "tous les jours"),
        ("pracovne", "en semaine"),
        ("minut", "min|minute|minutes"),
        ("hodin", "h|heure|heures"),
        ("den", "jour|jours"),
        ("tyzden", "semaine|semaines"),
        ("mesiac", "mois"),
        ("rok", "an|annee|ans"),
        ("dnes", "aujourd'hui|ce soir"),
        ("zajtra", "demain"),
        ("pozajtra", "apres-demain"),
        ("pondelok", "lundi|lundis"),
        ("utorok", "mardi|mardis"),
        ("streda", "mercredi|mercredis"),
        ("stvrtok", "jeudi|jeudis"),
        ("piatok", "vendredi|vendredis"),
        ("sobota", "samedi|samedis"),
        ("nedela", "dimanche|dimanches"),
        ("am", "du matin"),
        ("pm", "du soir|de l'apres-midi"),
    ],
];

/// Mesiac v anglickom dátume „Dec 24“, ako ho Ostro aj píše.
fn month(w: &str) -> Option<i64> {
    let all = "january february march april may june july august september october november december";
    let i = all.split(' ').position(|m| w == m || w == &m[..3])?;
    Some(i as i64 + 1)
}

/// Dvojice: čo človek napísal a slovenské slovo, ktorému to zodpovedá. Neznáme slovo je prázdne.
fn words(lang: usize, input: &str) -> Vec<(String, String)> {
    let raw: Vec<&str> = input.split_whitespace().collect();
    let flat: Vec<String> = raw.iter().map(|s| plain(s)).collect();
    if lang == lang::SK {
        return raw.iter().map(|s| s.to_string()).zip(flat).collect();
    }
    let mut out: Vec<(String, String)> = Vec::new();
    let mut i = 0;
    while i < raw.len() {
        // Najdlhšia zhoda vyhráva: „every weekday“ pred „every“.
        let hit = (1..=4.min(raw.len() - i)).rev().find_map(|n| {
            let s = flat[i..i + n].join(" ");
            WORDS[lang].iter().find(|w| w.1.split('|').any(|x| x == s)).map(|w| (n, w.0.to_string()))
        });
        let (n, w) = hit.unwrap_or_else(|| {
            let s = &flat[i];
            let day = |s: &str| s.trim_end_matches(|c| "stndrh".contains(c)).parse::<i64>().ok();
            let pair = |m: usize, d: usize| Some((month(flat.get(m)?)?, day(flat.get(d)?)?));
            match pair(i, i + 1).or_else(|| pair(i + 1, i)).filter(|_| lang == 0) {
                Some((m, d)) => (2, format!("{d}.{m}.")),
                _ if s.starts_with(|c: char| c.is_ascii_digit()) => (1, number(lang, s, out.last())),
                _ => (1, String::new()),
            }
        });
        out.push((raw[i..i + n].join(" "), w));
        i += n;
    }
    out
}

/// Čísla po svojom: francúzske „18h30“ a dátumy s lomkou. Zlomky ako 1/2 ostanú textom.
fn number(lang: usize, s: &str, before: Option<&(String, String)>) -> String {
    if let Some((h, m)) = s.split_once('h').filter(|_| lang::LANGS[lang].0 == "fr")
        && before.is_none_or(|b| b.1 != "za")
    {
        return format!("{h}:{}", if m.is_empty() { "00" } else { m });
    }
    let p: Vec<_> = s.split('/').collect();
    match p[..] {
        [d, m] if lang != 0 && !matches!(s, "1/2" | "1/3" | "2/3" | "1/4" | "3/4") => format!("{d}.{m}."),
        [d, m, y] if lang != 0 => format!("{d}.{m}.{y}"),
        _ => s.into(),
    }
}

/// „5 pm“, „5:30pm“, „8 Uhr“.
fn clock_word(s: &str) -> Option<i64> {
    let (n, end) = s.split_at(s.find(|c: char| c.is_ascii_alphabetic())?);
    let t = clock(n).or_else(|| n.parse::<i64>().ok().filter(|h| (0..24).contains(h)).map(|h| h * 60))?;
    let noon = t / 60 == 12;
    Some(match end {
        "am" if t < 13 * 60 => t - if noon { 720 } else { 0 },
        "pm" if t < 13 * 60 => t + if noon { 0 } else { 720 },
        "pm" | "uhr" => t,
        _ => return None,
    })
}

/// Číslo zlepené s jednotkou: „10min“.
fn glued(s: &str) -> Option<i64> {
    let (n, u) = s.split_at(s.find(|c: char| c.is_ascii_alphabetic())?);
    n.parse::<i64>().ok().filter(|n| (1..100_000).contains(n)).zip(unit(u)).map(|(n, u)| n * u)
}

fn unit(w: &str) -> Option<i64> {
    Some(match w {
        "min" | "minutu" | "minuty" | "minut" => 1,
        "h" | "hod" | "hodinu" | "hodiny" | "hodin" => 60,
        "den" | "dni" => DAY,
        "tyzden" | "tyzdne" | "tyzdnov" => 7 * DAY,
        _ => return None,
    })
}

fn week_day(w: &str) -> Option<i64> {
    let forms = ["pondelok", "utorok", "stred", "stvrtok", "piatok", "sobot", "nedel"];
    let i = forms.iter().position(|f| w == *f || (matches!(w.strip_prefix(f), Some("a" | "u")) && f.len() <= 5))?;
    Some(i as i64)
}

/// `24.12.` alebo `24.12.2027`. Bez poslednej bodky to môže byť aj desatinné číslo.
fn day_month(w: &str) -> Option<(i64, i64, Option<i64>)> {
    let p: Vec<_> = w.split('.').collect();
    let n = |s: &str| s.parse::<i64>().ok();
    let (d, m, y) = match p[..] {
        [d, m, ""] => (n(d)?, n(m)?, None),
        [d, m, y] if y.len() == 4 => (n(d)?, n(m)?, Some(n(y)?)),
        _ => return None,
    };
    let len = month_len(y.unwrap_or(2024), if (1..=12).contains(&m) { m } else { return None });
    ((1..=len).contains(&d) && y.is_none_or(|y| y >= 1970)).then_some((d, m, y))
}

enum On {
    Today(i64),
    Week(i64),
    Date(i64, i64, Option<i64>),
}

/// Rozumie bežným vetám v jazyku appky, napríklad „zajtra 9:00 zubár“, „za 10 min čaj“, „každý pondelok o 8 porada“.
/// Čo nepozná, ostane v texte.
pub fn read(input: &str, now: i64) -> Draft {
    read_in(lang::now(), input, now)
}

pub fn read_in(lang: usize, input: &str, now: i64) -> Draft {
    let w = words(lang, input);
    let at = |i: usize| w.get(i).map_or("", |s| s.1.as_str());
    let mut used = vec![false; w.len()];
    let (mut wait, mut on, mut time, mut repeat) = (None, None, None, Repeat::Never);
    let mut i = 0;
    while i < w.len() {
        let hour = || at(i + 1).parse::<i64>().ok().filter(|h| (0..24).contains(h));
        let half_day = |i: usize| clock_word(&format!("{}{}", at(i), at(i + 1))).filter(|_| unit(at(i + 1)).is_none());
        let n = match at(i) {
            "polhodina" => {
                wait = Some(30);
                1
            }
            "o" if half_day(i + 1).is_some() => {
                time = half_day(i + 1);
                if clock_word(at(i + 1)).is_some() { 2 } else { 3 }
            }
            "za" if glued(at(i + 1)).is_some() => {
                wait = glued(at(i + 1));
                2
            }
            "za" | "o" if at(i + 1) == "pol" && at(i + 2) == "hodiny" => {
                wait = Some(30);
                3
            }
            // „o 15 hod“ je čas, „o 2 hodiny“ a „za 15 hod“ je odstup.
            "o" if hour().is_some() && (unit(at(i + 2)).is_none() || matches!(at(i + 2), "h" | "hod")) => {
                time = hour().map(|h| h * 60);
                if matches!(at(i + 2), "h" | "hod" | "hodine") { 3 } else { 2 }
            }
            "o" if clock(at(i + 1)).is_some() => {
                time = clock(at(i + 1));
                2
            }
            "za" | "o" => {
                let many = at(i + 1).parse::<i64>().ok().filter(|n| (1..100_000).contains(n));
                match (many.zip(unit(at(i + 2))), unit(at(i + 1))) {
                    (Some((n, u)), _) => {
                        wait = Some(n * u);
                        3
                    }
                    (_, Some(u)) => {
                        wait = Some(u);
                        2
                    }
                    _ => 0,
                }
            }
            "kazdy" | "kazda" | "kazdu" | "kazde" => match at(i + 1) {
                "den" => {
                    repeat = Repeat::Daily;
                    2
                }
                "pracovny" if at(i + 2) == "den" => {
                    repeat = Repeat::Workdays;
                    3
                }
                "tyzden" => {
                    repeat = Repeat::Weekly;
                    2
                }
                "mesiac" => {
                    repeat = Repeat::Monthly;
                    2
                }
                "rok" => {
                    repeat = Repeat::Yearly;
                    2
                }
                d => match week_day(d) {
                    Some(d) => {
                        (repeat, on) = (Repeat::Weekly, Some(On::Week(d)));
                        2
                    }
                    None => 0,
                },
            },
            "pracovne" => {
                repeat = Repeat::Workdays;
                1
            }
            "denne" => {
                repeat = Repeat::Daily;
                1
            }
            "dnes" => {
                on = Some(On::Today(0));
                1
            }
            "zajtra" => {
                on = Some(On::Today(1));
                1
            }
            "pozajtra" => {
                on = Some(On::Today(2));
                1
            }
            s => {
                let two = format!("{s}{}", at(i + 1));
                if let Some(d) = week_day(s) {
                    on = Some(On::Week(d));
                    1
                } else if let Some(t) = clock(s) {
                    time = Some(t);
                    1
                } else if let Some(t) = half_day(i) {
                    time = Some(t);
                    if clock_word(s).is_some() { 1 } else { 2 }
                } else if let Some((d, m, y)) = day_month(s) {
                    on = Some(On::Date(d, m, y));
                    1
                } else if let Some((d, m, y)) = day_month(&two).filter(|_| s.ends_with('.')) {
                    on = Some(On::Date(d, m, y));
                    2
                } else {
                    0
                }
            }
        };
        used[i..(i + n).min(w.len())].fill(true);
        i += n.max(1);
    }
    // „v piatok“, „na zajtra“: predložka patrí k času.
    for i in 1..w.len() {
        if used[i]
            && !used[i - 1]
            && (matches!(at(i - 1), "v" | "vo" | "na" | "od") || lang::LANGS[lang].0 == "cs" && at(i - 1) == "o")
        {
            used[i - 1] = true;
        }
    }
    let text: Vec<_> = w.iter().zip(&used).filter(|x| !x.1).map(|x| x.0.0.as_str()).collect();

    let today = now.div_euclid(DAY);
    let set = wait.is_some() || on.is_some() || time.is_some() || repeat != Repeat::Never;
    let t = time.unwrap_or(9 * 60);
    let mut due = match (wait, &on) {
        (Some(w), _) => now + w,
        (_, None) => today * DAY + t + if today * DAY + t <= now { DAY } else { 0 },
        (_, Some(On::Today(n))) => (today + n) * DAY + t,
        (_, Some(On::Week(d))) => {
            let at = (today + (d - weekday(today) as i64).rem_euclid(7)) * DAY + t;
            if at <= now { at + 7 * DAY } else { at }
        }
        (_, Some(On::Date(d, m, y))) => {
            let this = date(today).0;
            let in_year = |y: i64| days(y, *m, (*d).min(month_len(y, *m))) * DAY + t;
            let at = in_year(y.unwrap_or(this));
            if y.is_none() && at <= now { in_year(this + 1) } else { at }
        }
    };
    if repeat != Repeat::Never && due > now {
        // „Každý pracovný deň“ napísaný v piatok večer začína pondelkom.
        due = Reminder { id: 0, first: due, due, repeat, text: String::new() }.next(due - 1);
    }
    Draft { text: text.join(" "), at: set.then_some(due), repeat }
}

// --- Sústredenie ---

pub struct Run {
    pub rest: bool,
    pub total: Duration,
    done: Duration,
    /// `None` = pozastavené.
    since: Option<Instant>,
}

impl Run {
    pub fn new(minutes: u32, rest: bool) -> Self {
        let total = Duration::from_secs(minutes as u64 * 60);
        Self { rest, total, done: Duration::ZERO, since: Some(Instant::now()) }
    }

    pub fn done(&self) -> Duration {
        (self.done + self.since.map_or(Duration::ZERO, |s| s.elapsed())).min(self.total)
    }

    pub fn left(&self) -> Duration {
        self.total - self.done()
    }

    pub fn paused(&self) -> bool {
        self.since.is_none()
    }

    pub fn toggle(&mut self) {
        self.done = self.done();
        self.since = if self.paused() { Some(Instant::now()) } else { None };
    }
}

/// Minúty sústredenia za jednotlivé dni.
pub struct Stats(BTreeMap<i64, u32>);

const STATS: &str = "sustredenie.txt";

impl Stats {
    pub fn load() -> Self {
        Self::parse(&settings::read(STATS))
    }

    fn parse(text: &str) -> Self {
        let line = |l: &str| l.split_once(' ').and_then(|(d, n)| Some((day_from(d)?, n.trim().parse().ok()?)));
        Self(text.lines().filter_map(line).collect())
    }

    fn to_text(&self) -> String {
        self.0.iter().map(|(d, n)| format!("{} {n}\n", &stamp(d * DAY)[..10])).collect()
    }

    pub fn add(&mut self, day: i64, minutes: u32) -> io::Result<()> {
        if minutes == 0 {
            return Ok(());
        }
        *self.0.entry(day).or_default() += minutes;
        settings::write(STATS, &self.to_text())
    }

    pub fn on(&self, day: i64) -> u32 {
        self.0.get(&day).copied().unwrap_or(0)
    }

    /// Koľko dní po sebe. Dnešok sériu nepreruší, kým sa neskončí.
    pub fn streak(&self, today: i64) -> usize {
        let from = if self.on(today) > 0 { today } else { today - 1 };
        (0..).take_while(|i| self.on(from - i) > 0).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Utorok 22. 12. 2026 12:00.
    fn noon() -> i64 {
        days(2026, 12, 22) * DAY + 720
    }

    #[test]
    fn dates_match_the_calendar() {
        assert_eq!((days(1970, 1, 1), days(2000, 3, 1), weekday(days(2026, 12, 22))), (0, 11_017, 1));
        assert!((-800_000..800_000).step_by(37).all(|d| {
            let (y, m, dd) = date(d);
            days(y, m, dd) == d && (1..=month_len(y, m)).contains(&dd)
        }));
        assert_eq!([(2024, 2), (2026, 2), (2100, 2), (2026, 12)].map(|(y, m)| month_len(y, m)), [29, 28, 28, 31]);
    }

    #[test]
    fn sentences() {
        for (input, text, at) in [
            ("zavolať mame o 15", "zavolať mame", "2026-12-22 15:00"),
            ("o 9:30 porada", "porada", "2026-12-23 09:30"),
            ("za 10 min vypnúť rúru", "vypnúť rúru", "2026-12-22 12:10"),
            ("čaj o 5 minút", "čaj", "2026-12-22 12:05"),
            ("Zajtra 9:00 zubár", "zubár", "2026-12-23 09:00"),
            ("bicykel za hodinu", "bicykel", "2026-12-22 13:00"),
            ("obed vo štvrtok o 12 hod", "obed", "2026-12-24 12:00"),
            ("v utorok o 8 smeti", "smeti", "2026-12-29 08:00"),
            ("v stredu tréning", "tréning", "2026-12-23 09:00"),
            ("24. 12. 17:00 večera", "večera", "2026-12-24 17:00"),
            ("5.1. poistka", "poistka", "2027-01-05 09:00"),
            ("5.1.2028 poistka", "poistka", "2028-01-05 09:00"),
            ("dnes 8:00 neskoro", "neskoro", "2026-12-22 08:00"),
        ] {
            let d = read(input, noon());
            assert_eq!((d.text.as_str(), d.at.map(stamp).as_deref()), (text, Some(at)), "{input}");
        }
        for (input, repeat, at) in [
            ("každý deň 8:00 lieky", Repeat::Daily, "2026-12-23 08:00"),
            ("lieky každý pracovný deň o 7", Repeat::Workdays, "2026-12-23 07:00"),
            ("lieky každú stredu o 7", Repeat::Weekly, "2026-12-23 07:00"),
            ("31.12. každý mesiac lieky", Repeat::Monthly, "2026-12-31 09:00"),
        ] {
            let d = read(input, noon());
            assert_eq!((d.text.as_str(), d.repeat, d.at.map(stamp).as_deref()), ("lieky", repeat, Some(at)), "{input}");
        }
        // Obyčajný text bez času ostane celý.
        for s in ["zaplatiť za 2 lístky", "kúpiť 1.5 litra mlieka", "99.99. 25:00 o 77", "", "za", "o"] {
            assert_eq!(read(s, noon()), Draft { text: s.into(), at: None, repeat: Repeat::Never }, "{s}");
        }
        // V piatok večer sa pracovné dni začnú pondelkom.
        let friday = days(2026, 12, 25) * DAY + 1200;
        assert_eq!(read("každý pracovný deň 7:00", friday).at.map(stamp).as_deref(), Some("2026-12-28 07:00"));
    }

    #[test]
    fn sentences_in_other_languages() {
        for (lang, input, text, at) in [
            ("en", "tomorrow 9:00 dentist", "dentist", "2026-12-23 09:00"),
            ("en", "Call mom at 5 pm", "Call mom", "2026-12-22 17:00"),
            ("en", "call mom at 12:30am", "call mom", "2026-12-23 00:30"),
            ("en", "in an hour tea", "tea", "2026-12-22 13:00"),
            ("en", "tea in 10min", "tea", "2026-12-22 12:10"),
            ("en", "tea in half an hour", "tea", "2026-12-22 12:30"),
            ("en", "meeting on Monday at 8", "meeting", "2026-12-28 08:00"),
            ("en", "Dec 24 17:00 dinner", "dinner", "2026-12-24 17:00"),
            ("en", "dinner 24th December 7pm", "dinner", "2026-12-24 19:00"),
            ("cs", "zubař zítra v 8", "zubař", "2026-12-23 08:00"),
            ("cs", "v pátek smetí", "smetí", "2026-12-25 09:00"),
            ("de", "morgen um 8 Uhr Zahnarzt", "Zahnarzt", "2026-12-23 08:00"),
            ("de", "am Freitag Müll", "Müll", "2026-12-25 09:00"),
            ("es", "llamar a mamá mañana a las 5 de la tarde", "llamar a mamá", "2026-12-23 17:00"),
            ("es", "el 24/12 cena", "cena", "2026-12-24 09:00"),
            ("fr", "demain à 18h30 dîner", "dîner", "2026-12-23 18:30"),
            ("fr", "thé dans 2h", "thé", "2026-12-22 14:00"),
        ] {
            let i = lang::LANGS.iter().position(|l| l.0 == lang).unwrap();
            let d = read_in(i, input, noon());
            assert_eq!((d.text.as_str(), d.at.map(stamp).as_deref()), (text, Some(at)), "{input}");
        }
        for (i, s, repeat) in [
            (0, "every weekday 7:00", Repeat::Workdays),
            (0, "every Monday at 7", Repeat::Weekly),
            (3, "jeden Montag", Repeat::Weekly),
            (4, "todos los días a las 7", Repeat::Daily),
            (5, "chaque mois", Repeat::Monthly),
        ] {
            assert_eq!((read_in(i, s, noon()).repeat, read_in(i, s, noon()).text), (repeat, String::new()), "{s}");
        }
        for (i, s) in [
            (0, "buy 2 tickets at home"),
            (0, "1/2 cup, in love"),
            (4, "4 o 5 panes"),
            (3, "za 10 min"),
            (5, "1/2 baguette a"),
        ] {
            assert_eq!(read_in(i, s, noon()), Draft { text: s.into(), at: None, repeat: Repeat::Never }, "{s}");
        }
    }

    #[test]
    fn repeats_keep_their_day() {
        let r = |first, repeat| Reminder { id: 1, first, due: first, repeat, text: String::new() };
        let m = r(days(2027, 1, 31) * DAY + 540, Repeat::Monthly);
        let feb = m.next(m.first);
        assert_eq!((stamp(feb), stamp(m.next(feb))), ("2027-02-28 09:00".into(), "2027-03-31 09:00".into()));
        let y = r(days(2028, 2, 29) * DAY, Repeat::Yearly);
        assert_eq!(stamp(y.next(y.first)), "2029-02-28 00:00");
        // Po mesiaci vypnutého PC sa ozve raz, nie za každý zmeškaný deň.
        let d = r(noon(), Repeat::Daily);
        assert_eq!(d.next(noon() + 30 * DAY + 5), noon() + 31 * DAY);
    }

    #[test]
    fn reminders_survive_restart() {
        let mut r = Reminders::parse("");
        r.push(noon() + 5, noon() + 5, Repeat::Never, "čaj".into());
        r.push(noon(), noon() + 10, Repeat::Weekly, "smeti\tvon".into());
        let back = Reminders::parse(&(r.to_text() + "pokazený riadok\n2026-13-40 99:99\t\t\n"));
        assert_eq!(back.to_text(), r.to_text());
        assert_eq!(back.ringing(noon() + 5).map(|r| r.text.as_str()).collect::<Vec<_>>(), ["čaj"]);
    }

    #[test]
    fn focus_stops_at_its_length_and_counts_days() {
        let mut f = Run::new(1, false);
        f.toggle();
        assert!(f.paused() && f.done() < Duration::from_secs(1));
        f.done = Duration::from_secs(59);
        f.toggle();
        f.since = Instant::now().checked_sub(Duration::from_secs(30));
        assert_eq!((f.done(), f.left()), (f.total, Duration::ZERO));

        let s = Stats::parse("2026-12-19 5\n2026-12-20 25\n2026-12-21 50\nzle\n");
        let today = noon() / DAY;
        assert_eq!((s.streak(today), s.streak(today + 1), s.on(today - 1)), (3, 0, 50));
        assert_eq!(Stats::parse(&s.to_text()).to_text(), s.to_text());
    }
}
