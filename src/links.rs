//! Pripojenie AI agentov: záznam v ich nastaveniach, ktorý pri udalosti spustí `ostro.exe --agent`.
//! Zapisuje sa iba po kliknutí. Predošlý súbor ostane vedľa s príponou `.ostro-zaloha`.
use crate::json::{Json, quote};
use std::path::{Path, PathBuf};
use std::{fs, io};

pub struct Agent {
    pub id: &'static str,
    pub name: &'static str,
    /// Čo ešte treba spraviť po pripojení.
    pub after: &'static str,
}

pub const AGENTS: [Agent; 4] = [
    Agent { id: "claude", name: "Claude Code", after: "Pripojené. Platí hneď, aj v appke Claude." },
    Agent { id: "codex", name: "Codex", after: "Pripojené. V Codexe to ešte potvrď cez /hooks." },
    Agent { id: "antigravity", name: "Antigravity", after: "Pripojené. Antigravity treba reštartovať." },
    Agent { id: "hermes", name: "Hermes", after: "Pripojené. Hermes si pri spustení vypýta súhlas." },
];
const HERMES: usize = 3;

#[derive(Clone, PartialEq, Debug)]
pub enum Status {
    /// Agent na tomto PC nie je.
    Missing,
    Off,
    On,
    /// Záznam ukazuje na iné Ostro alebo je zo staršej verzie.
    Old,
    Broken(&'static str),
}

const UNREADABLE: &str = "Jeho nastaveniam nerozumiem, nič som nezmenil.";
const TAKEN: &str = "Má už vlastné hooks, tie Ostro neprepíše.";

pub fn file(i: usize) -> PathBuf {
    let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    let home = var("USERPROFILE").unwrap_or_default();
    match i {
        0 => var("CLAUDE_CONFIG_DIR").unwrap_or(home.join(".claude")).join("settings.json"),
        1 => var("CODEX_HOME").unwrap_or(home.join(".codex")).join("hooks.json"),
        2 => home.join(".gemini\\config\\hooks.json"),
        _ => {
            let local = var("LOCALAPPDATA").unwrap_or_default().join("hermes");
            var("HERMES_HOME").unwrap_or(local).join("config.yaml")
        }
    }
}

fn exe() -> String {
    std::env::current_exe().unwrap_or_default().to_string_lossy().into_owned()
}

/// Príkaz, ktorým sa Ostru ozve vlastný agent.
pub fn example() -> String {
    format!("\"{}\" {}", exe(), crate::lang::tr("--agent \"Môj agent\" pracuje \"Názov úlohy\""))
}

/// Príkaz pre `cmd /C`. Úvodzovky iba keď treba, nie každý agent ich odovzdá správne.
// shortcut: cestu s medzerou overí až inštalátor vo fáze 11, dovtedy exe v takej ceste nie je
fn command(exe: &str, id: &str) -> String {
    let plain = exe.chars().all(|c| c.is_alphanumeric() || "\\/:._-".contains(c));
    if plain { format!("{exe} --agent {id}") } else { format!("\"{exe}\" --agent {id}") }
}

/// Naše záznamy pre agenta s nastaveniami v JSON: udalosť a skupina, ktorá pod ňu patrí.
fn groups(i: usize, exe: &str) -> Vec<(&'static str, Json)> {
    let id = AGENTS[i].id;
    let run = if i == 0 {
        // Bez príkazového riadku, na ceste ani úvodzovkách potom nezáleží.
        format!(r#""command":{},"args":["--agent","{id}"]"#, quote(exe))
    } else {
        format!(r#""command":{}"#, quote(&command(exe, id)))
    };
    // Na pozadí beží to, na čo agent nemusí čakať.
    const BACK: &str = r#","async":true"#;
    const ASK: &str = r#","timeout":600"#;
    let events: &[(&str, &str, &str)] = match i {
        0 => &[
            ("UserPromptSubmit", "", BACK),
            ("PreToolUse", "AskUserQuestion|ExitPlanMode", BACK),
            ("PostToolUse", "", BACK),
            ("PermissionRequest", "", ASK),
            ("Notification", "idle_prompt", BACK),
            ("Stop", "", ""),
            ("StopFailure", "", ""),
            ("SessionEnd", "", ""),
        ],
        1 => &[
            ("UserPromptSubmit", "", BACK),
            ("PostToolUse", "", BACK),
            ("PermissionRequest", "", r#","timeout":600,"statusMessage":"Čaká sa na odpoveď v Ostre""#),
            ("Stop", "", ""),
            ("Interrupt", "", ""),
            ("SessionEnd", "", ""),
        ],
        _ => &[("PreInvocation", "", r#","timeout":10"#), ("Stop", "", r#","timeout":10"#)],
    };
    let one = |&(event, matcher, more): &(&'static str, &str, &str)| {
        let hook = format!(r#"{{"type":"command",{run}{more}}}"#);
        let m = if matcher.is_empty() { String::new() } else { format!(r#""matcher":"{matcher}","#) };
        let text = if i == 2 { hook } else { format!(r#"{{{m}"hooks":[{hook}]}}"#) };
        (event, Json::parse(&text).expect("vlastný záznam"))
    };
    events.iter().map(one).collect()
}

/// Spúšťa tento záznam Ostro?
fn ours(hook: &Json) -> bool {
    let c = hook.at("command");
    let args = hook.get("args").map(Json::compact).unwrap_or_default();
    c.to_lowercase().contains("ostro") && (c.contains("--agent") || args.contains("--agent"))
}

/// Vyberie naše záznamy, cudzie nechá na mieste. Vráti ich spolu s udalosťou.
fn strip(root: &mut Json) -> Result<Vec<(String, Json)>, &'static str> {
    let Json::Map(top) = root else { return Err(UNREADABLE) };
    let Some(at) = top.iter().position(|x| x.0 == "\"hooks\"") else { return Ok(Vec::new()) };
    let Json::Map(events) = &mut top[at].1 else { return Err(UNREADABLE) };
    let mut found = Vec::new();
    for (event, list) in events.iter_mut() {
        let Json::List(list) = list else { continue };
        list.retain_mut(|g| {
            let whole = g.clone();
            let Some(Json::List(hooks)) = g.get_mut("hooks") else { return true };
            let before = hooks.len();
            hooks.retain(|h| !ours(h));
            if hooks.len() < before {
                found.push((event.trim_matches('"').to_string(), whole));
            }
            hooks.len() == before || !hooks.is_empty()
        });
    }
    if !found.is_empty() {
        events.retain(|e| e.1 != Json::List(Vec::new()));
        if events.is_empty() {
            top.remove(at);
        }
    }
    Ok(found)
}

const OSTRO: &str = "\"ostro\"";

/// Nový obsah súboru a stav, v akom bol predtým.
fn edit(i: usize, text: &str, exe: &str, on: bool) -> Result<(String, Status), &'static str> {
    if i == HERMES {
        return hermes(text, exe, on);
    }
    let text = if text.trim().is_empty() { "{}" } else { text };
    let mut root = Json::parse(text).ok_or(UNREADABLE)?;
    let want = groups(i, exe);
    let same = |old: &[(String, Json)]| old.iter().map(|x| (x.0.as_str(), &x.1)).eq(want.iter().map(|x| (x.0, &x.1)));
    let status;
    if i == 2 {
        // Antigravity má pod každým menom vlastnú sadu, naša sa volá „ostro“.
        let set = Json::Map(want.iter().map(|(e, h)| (quote(e), Json::List(vec![h.clone()]))).collect());
        let Json::Map(top) = &mut root else { return Err(UNREADABLE) };
        let old = top.iter().position(|x| x.0 == OSTRO).map(|n| top.remove(n).1);
        status = match old {
            None => Status::Off,
            Some(o) if o == set => Status::On,
            Some(_) => Status::Old,
        };
        if on {
            top.push((OSTRO.into(), set));
        }
    } else {
        let mut old = strip(&mut root)?;
        let place = |e: &str| want.iter().position(|w| w.0 == e);
        old.sort_by_key(|x| place(&x.0));
        status = match () {
            _ if old.is_empty() => Status::Off,
            _ if same(&old) => Status::On,
            _ => Status::Old,
        };
        if on {
            let Json::Map(top) = &mut root else { return Err(UNREADABLE) };
            if !top.iter().any(|x| x.0 == "\"hooks\"") {
                top.push(("\"hooks\"".into(), Json::Map(Vec::new())));
            }
            for (event, group) in want {
                let Some(Json::Map(events)) = root.get_mut("hooks") else { return Err(UNREADABLE) };
                let key = quote(event);
                match events.iter_mut().find(|e| e.0 == key) {
                    Some((_, Json::List(l))) => l.push(group),
                    Some(_) => return Err(UNREADABLE),
                    None => events.push((key, Json::List(vec![group]))),
                }
            }
        }
    }
    let empty = root == Json::Map(Vec::new());
    Ok((if empty { String::new() } else { root.pretty() }, status))
}

const FROM: &str = "# Ostro - začiatok";
const TO: &str = "# Ostro - koniec\n";

/// Hermes má nastavenia v YAML. Ostro pridá iba vlastný blok na koniec, zvyšok súboru nečíta ani nemení.
fn hermes(text: &str, exe: &str, on: bool) -> Result<(String, Status), &'static str> {
    // Hermes delí príkaz ako unixový shell, spätné lomky by z cesty zmizli.
    let run = format!("\"{}\" --agent hermes", exe.replace('\\', "/")).replace('\'', "''");
    let mut block = format!("{FROM}\nhooks:\n");
    for e in ["pre_llm_call", "pre_approval_request", "post_approval_response", "on_session_end", "on_session_finalize"]
    {
        block += &format!("  {e}:\n    - command: '{run}'\n      timeout: 10\n");
    }
    block += TO;
    let (mut rest, mut status) = (text.to_string(), Status::Off);
    if let Some(a) = text.find(FROM) {
        let b = a + text[a..].find(TO).ok_or(UNREADABLE)? + TO.len();
        status = if text[a..b] == block { Status::On } else { Status::Old };
        rest.replace_range(a..b, "");
    }
    if rest.lines().any(|l| l.starts_with("hooks:")) {
        return Err(TAKEN);
    }
    if on {
        if !rest.is_empty() && !rest.ends_with('\n') {
            rest.push('\n');
        }
        rest += &block;
    }
    Ok((rest, status))
}

fn load(path: &Path) -> Result<String, &'static str> {
    match fs::read_to_string(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        r => r.map_err(|_| UNREADABLE),
    }
}

pub fn status(i: usize) -> Status {
    let path = file(i);
    if !path.parent().is_some_and(Path::is_dir) {
        return Status::Missing;
    }
    load(&path).and_then(|t| edit(i, &t, &exe(), false)).map_or_else(Status::Broken, |x| x.1)
}

pub fn set(i: usize, on: bool) -> Status {
    let write = || {
        // Odkaz na súbor inde musí ostať odkazom.
        let path = file(i);
        let path = fs::canonicalize(&path).unwrap_or(path);
        let old = load(&path)?;
        let (new, _) = edit(i, &old, &exe(), on)?;
        save(&path, &old, &new).map_err(|_| "Súbor s nastaveniami sa nepodarilo zapísať.")
    };
    match write() {
        Ok(()) => status(i),
        Err(e) => Status::Broken(e),
    }
}

/// Záloha a potom výmena naraz, takže agent nikdy neprečíta polovicu súboru.
fn save(path: &Path, old: &str, new: &str) -> io::Result<()> {
    let near = |end: &str| {
        let mut p = path.as_os_str().to_owned();
        p.push(end);
        PathBuf::from(p)
    };
    if !old.is_empty() {
        fs::copy(path, near(".ostro-zaloha"))?;
    }
    if new.is_empty() {
        return if old.is_empty() { Ok(()) } else { fs::remove_file(path) };
    }
    fs::write(near(".ostro-tmp"), new)?;
    fs::rename(near(".ostro-tmp"), path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = r"C:\x\ostro.exe";

    fn on(i: usize, t: &str) -> String {
        edit(i, t, EXE, true).unwrap().0
    }

    fn state(i: usize, t: &str, exe: &str) -> Status {
        edit(i, t, exe, false).unwrap().1
    }

    #[test]
    fn others_hooks_survive() {
        // Cudzí záznam pri rovnakej udalosti, poradie kľúčov aj číslo 1.0 ostávajú.
        let mine = "{\n  \"theme\": \"dark\",\n  \"hooks\": {\n    \"Stop\": [\n      {\n        \"hooks\": [\n          {\n            \"type\": \"command\",\n            \"command\": \"echo ostrovcek\",\n            \"timeout\": 1.0\n          }\n        ]\n      }\n    ]\n  },\n  \"a\": 1\n}\n";
        for i in 0..2 {
            let new = on(i, mine);
            assert!(new.contains("echo ostrovcek") && new.contains("--agent"));
            assert_eq!((state(i, mine, EXE), state(i, &new, EXE)), (Status::Off, Status::On));
            assert_eq!(state(i, &new, r"D:\ostro.exe"), Status::Old);
            // Opätovné pripojenie nič nezdvojí a odpojenie vráti pôvodný súbor.
            assert_eq!(on(i, &new), new);
            assert_eq!(edit(i, &new, EXE, false).unwrap().0, mine);
        }
    }

    #[test]
    fn hook_added_later_does_not_matter() {
        let mut j = Json::parse(&on(0, "{}")).unwrap();
        let Some(Json::Map(e)) = j.get_mut("hooks") else { panic!() };
        e.insert(0, ("\"Stop\"".into(), Json::parse(r#"[{"hooks":[{"command":"iny"}]}]"#).unwrap()));
        e.rotate_left(3);
        assert_eq!(state(0, &j.pretty(), EXE), Status::On);
    }

    #[test]
    fn empty_and_broken_files() {
        for i in 0..4 {
            let new = on(i, "");
            assert_eq!(state(i, &new, EXE), Status::On, "{i}");
            assert_eq!(edit(i, &new, EXE, false).unwrap().0, "", "{i}");
        }
        for t in ["{\"hooks\":", "[]", "{\"hooks\":3}", "{\"hooks\":{\"Stop\":1}}", "// pozn\n{}"] {
            assert!(edit(0, t, EXE, true).is_err(), "{t}");
        }
    }

    #[test]
    fn hermes_block() {
        let mine = "model: x\nagent:\n  hooks: 1";
        let new = on(HERMES, mine);
        assert!(new.starts_with(mine) && new.contains("- command: '\"C:/x/ostro.exe\" --agent hermes'"));
        assert_eq!((state(HERMES, &new, EXE), state(HERMES, &new, "D:\\ostro.exe")), (Status::On, Status::Old));
        assert_eq!(edit(HERMES, &new, EXE, false).unwrap().0, format!("{mine}\n"));
        assert_eq!(edit(HERMES, "hooks:\n  a: 1\n", EXE, true), Err(TAKEN));
    }

    #[test]
    fn backup_and_replace() {
        let dir = std::env::temp_dir().join(format!("ostro-links-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let f = dir.join("hooks.json");
        save(&f, "", "nové").unwrap();
        save(&f, "nové", "novšie").unwrap();
        assert_eq!(fs::read_to_string(&f).unwrap(), "novšie");
        assert_eq!(fs::read_to_string(dir.join("hooks.json.ostro-zaloha")).unwrap(), "nové");
        save(&f, "novšie", "").unwrap();
        assert!(!f.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn path_with_space_is_quoted() {
        assert_eq!(command(EXE, "codex"), r"C:\x\ostro.exe --agent codex");
        assert_eq!(command(r"C:\Jan Novák\ostro.exe", "codex"), "\"C:\\Jan Novák\\ostro.exe\" --agent codex");
    }
}
