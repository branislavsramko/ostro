//! Pomocný proces `ostro.exe --agent <kto>`: spúšťa ho sám AI agent, keď začne, skončí alebo potrebuje povolenie.
//! Ostrovu pošle jeden riadok. Ak Ostro nebeží, hneď skončí a agent pokračuje, akoby tu nebol.
use crate::json::Json;
use crate::lang::{tf, tr};
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;
use windows::Win32::Foundation::*;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

/// Značka v `COPYDATASTRUCT`, aby sa správa nepomýlila s cudzou.
pub const MAGIC: usize = 0x4f73_7472;
/// Čo ostrov vráti: správu nestihol, prevzal, alebo na odpoveď treba počkať.
pub const TAKEN: isize = 1;
pub const WAIT: isize = 2;
/// Správa s odpoveďou pre čakajúci proces.
pub const ANSWER: u32 = WM_APP + 1;
/// Najdlhší príkaz, ktorý sa na karte ukáže celý.
pub const SHOWN: usize = 240;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Answer {
    /// Nech sa agent opýta sám vo svojom okne.
    Later = 0,
    Allow = 1,
    Deny = 2,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    /// Začal pracovať.
    Work,
    /// Ide spustiť nástroj.
    Start,
    /// Dokončil nástroj, teda ešte pracuje. Môže prísť oneskorene.
    Busy,
    /// Čaká na človeka, odpovedať sa dá iba v jeho okne.
    Wait,
    /// Pýta si povolenie a počká na odpoveď ostrova.
    Ask,
    Done,
    Fail,
    Stopped,
    /// Agent sa zatvoril.
    End,
}

const KINDS: [(Kind, &str); 9] = [
    (Kind::Work, "pracuje"),
    (Kind::Start, "zacina"),
    (Kind::Busy, "nastroj"),
    (Kind::Wait, "caka"),
    (Kind::Ask, "povolenie"),
    (Kind::Done, "hotovo"),
    (Kind::Fail, "chyba"),
    (Kind::Stopped, "prerusene"),
    (Kind::End, "koniec"),
];

#[derive(Clone, PartialEq, Debug)]
pub struct News {
    pub agent: String,
    pub session: String,
    pub kind: Kind,
    /// Priečinok, v ktorom agent pracuje.
    pub place: String,
    /// Čo dostal za úlohu, prázdne = nezmenilo sa.
    pub task: String,
    /// Čo chce spraviť, napríklad „Spustiť príkaz“.
    pub tool: String,
    /// Príkaz, súbor alebo posledná správa.
    pub text: String,
    /// `text` je celý, nič z neho nechýba.
    pub whole: bool,
    /// Píše pomocník (subagent), nie hlavný agent.
    pub sub: bool,
    /// Meno nástroja, tak ako ho píše agent.
    pub name: String,
    /// Koľko riadkov úprava pridá a uberie, napríklad „+3 −1“.
    pub change: String,
}

impl News {
    pub fn to_line(&self) -> String {
        let kind = KINDS.iter().find(|k| k.0 == self.kind).map_or("", |k| k.1);
        let flag = |b| if b { "1" } else { "" };
        let all = [&self.agent, &self.session, kind, &self.place, &self.task, &self.tool, &self.text];
        [&all[..], &[flag(self.whole), flag(self.sub), &self.name, &self.change]].concat().join("\t")
    }

    pub fn parse(line: &str) -> Option<Self> {
        let f: Vec<&str> = line.split('\t').collect();
        // Meno a zmenu starší pomocný proces neposiela.
        let [agent, session, kind, place, task, tool, text, whole, sub, ref more @ ..] = f[..] else { return None };
        let [name, change] = [0, 1].map(|i| more.get(i).copied().unwrap_or_default().to_string());
        let kind = KINDS.iter().find(|k| k.1 == kind)?.0;
        let [agent, session, place, task, tool, text] = [agent, session, place, task, tool, text].map(String::from);
        Some(Self { agent, session, kind, place, task, tool, text, whole: whole == "1", sub: sub == "1", name, change })
    }
}

// --- Čo agent posiela ---

/// Znaky, ktoré nevidno alebo otáčajú poradie písmen, by mohli zakryť, čo sa naozaj povoľuje.
pub fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{ad}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{3164}' | '\u{feff}' | '\u{ffa0}')
        || matches!(c as u32, 0x180b..=0x180f | 0x200b..=0x200f | 0x2028..=0x202e | 0x2060..=0x206f | 0xfe00..=0xfe0f | 0xfff0..=0xfffb | 0xe0000..=0xe0fff)
}

/// Presný text na schválenie: nové riadky a skryté znaky sú vidno. Vráti aj to, či sa zmestil celý.
fn exact(s: &str) -> (String, bool) {
    let mut out = String::new();
    for (n, c) in s.trim().replace("\r\n", "\n").chars().enumerate() {
        if n == SHOWN {
            return (out, false);
        }
        out.push(match c {
            '\n' => '⏎',
            c if hidden(c) => '�',
            c => c,
        });
    }
    (out, true)
}

/// Jeden riadok na čítanie, bez značiek Markdownu.
fn line(s: &str, max: usize) -> String {
    let s: String = s.chars().take(max * 4).filter(|c| !matches!(c, '*' | '`' | '#')).collect();
    let s = s.replace(|c| hidden(c) && !char::is_whitespace(c), "");
    s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(max).collect()
}

/// Správy, ktoré si agent píše sám sebe, začínajú značkou, napríklad `<task-notification>`.
fn task(s: &str) -> String {
    if s.trim_start().starts_with('<') { String::new() } else { line(s, 120) }
}

fn folder(cwd: &str) -> String {
    line(&Path::new(cwd).file_name().unwrap_or_default().to_string_lossy(), 40)
}

/// Časti vstupu, ktoré nemenia, čo sa schvaľuje. S inými sa ukáže celý vstup.
const MINOR: [&str; 8] =
    ["description", "timeout", "run_in_background", "dangerouslyDisableSandbox", "offset", "limit", "pages", "prompt"];

/// Čo nástroj spraví a s čím. Neznámy nástroj ukáže celý vstup, aby sa neschvaľovalo naslepo.
fn tool(name: &str, input: Option<&Json>) -> (String, String, bool) {
    let empty = Json::Map(Vec::new());
    let input = input.unwrap_or(&empty);
    let field = |keys: &[&str]| keys.iter().map(|k| input.at(k)).find(|s| !s.is_empty());
    let edits = matches!(name, "Edit" | "Write" | "MultiEdit" | "NotebookEdit");
    let main = match input {
        Json::Map(m) => m.iter().filter(|(k, _)| !MINOR.iter().any(|x| k.trim_matches('"') == *x)).count(),
        _ => 0,
    };
    let known = match name {
        "Bash" | "PowerShell" | "shell" | "exec_command" => {
            let title = if input.is_true("dangerouslyDisableSandbox") {
                tr("Spustiť príkaz mimo ochrany")
            } else {
                tr("Spustiť príkaz")
            };
            field(&["command", "cmd"]).map(|c| (title, c))
        }
        _ if edits => field(&["file_path", "notebook_path"]).map(|f| (tr("Zmeniť súbor, zmeny vidno v appke"), f)),
        "Read" => field(&["file_path"]).map(|f| (tr("Prečítať súbor"), f)),
        "WebFetch" => field(&["url"]).map(|u| (tr("Otvoriť stránku"), u)),
        "WebSearch" => field(&["query"]).map(|q| (tr("Hľadať na webe"), q)),
        _ => None,
    };
    let (title, text, named) = match known {
        Some((t, text)) if edits || main == 1 => (t.into(), text, true),
        _ => {
            let n = name.strip_prefix("mcp__").unwrap_or(name).replace("__", " · ");
            let short = line(&n, 60);
            let named = short == n;
            (tf("Použiť {}", &[&short]), if *input == empty { String::new() } else { input.compact() }, named)
        }
    };
    let (text, whole) = exact(&text);
    // Pri zmene súboru je vidno iba jeho názov, nie čo sa v ňom zmení.
    (title, text, whole && named && !edits)
}

/// Riadky, ktoré úprava pridá a uberie. Rovnaký začiatok a koniec sa nerátajú.
// shortcut: nezmenené riadky uprostred sa rátajú dvakrát, a Write nevie, čo v súbore bolo; presný diff až keď to bude vadiť
fn change(name: &str, input: Option<&Json>) -> String {
    let Some(input) = input else { return String::new() };
    let count = |old: &str, new: &str| {
        let (a, b): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
        let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
        let tail = a[head..].iter().rev().zip(b[head..].iter().rev()).take_while(|(x, y)| x == y).count();
        (b.len() - head - tail, a.len() - head - tail)
    };
    let pair = |e: &Json| count(&e.at("old_string"), &e.at("new_string"));
    let (add, del) = match (name, input.get("edits")) {
        ("Edit", _) => pair(input),
        ("MultiEdit", Some(Json::List(l))) => l.iter().map(pair).fold((0, 0), |s, x| (s.0 + x.0, s.1 + x.1)),
        ("Write", _) => count("", &input.at("content")),
        ("NotebookEdit", _) => count("", &input.at("new_source")),
        _ => return String::new(),
    };
    format!("+{add} −{del}")
}

/// Otázky pre človeka, nie povolenia. Schváliť ich zvonka by znamenalo odpovedať za neho naprázdno.
const QUESTIONS: [&str; 2] = ["AskUserQuestion", "ExitPlanMode"];

pub fn read(agent: &str, j: &Json) -> Option<News> {
    let empty = Json::Map(Vec::new());
    let extra = j.get("extra").unwrap_or(&empty);
    let first = |keys: &[&str]| keys.iter().map(|k| j.at(k)).find(|s| !s.is_empty()).unwrap_or_default();
    let workspace = match j.get("workspacePaths") {
        Some(Json::List(l)) => l.first().and_then(Json::string),
        _ => None,
    };
    let mut n = News {
        agent: agent.into(),
        session: line(&first(&["session_id", "conversationId"]), 80),
        kind: Kind::Work,
        place: folder(&workspace.unwrap_or_else(|| j.at("cwd"))),
        task: String::new(),
        tool: String::new(),
        text: String::new(),
        whole: false,
        sub: !j.at("agent_id").is_empty(),
        name: line(&j.at("tool_name"), 60),
        change: change(&j.at("tool_name"), j.get("tool_input")),
    };
    let asks = |n: &mut News, kind| {
        (n.tool, n.text, n.whole) = tool(&j.at("tool_name"), j.get("tool_input"));
        n.kind = kind;
    };
    match first(&["hook_event_name", "hookEventName"]).as_str() {
        "UserPromptSubmit" => n.task = task(&j.at("prompt")),
        "PostToolUse" => asks(&mut n, Kind::Busy),
        "PreToolUse" | "PermissionRequest" if QUESTIONS.contains(&j.at("tool_name").as_str()) => {
            n.kind = Kind::Wait;
            n.tool = if j.at("tool_name") == QUESTIONS[0] { tr("Má otázku") } else { tr("Má hotový plán") }.into();
        }
        "PermissionRequest" => asks(&mut n, Kind::Ask),
        "PreToolUse" => asks(&mut n, Kind::Start),
        // Antigravity hlási aj to, že skončil iba kus práce a zvyšok beží na pozadí.
        "Stop" if agent == "antigravity" => {
            n.kind = match j.at("terminationReason").as_str() {
                _ if j.get("fullyIdle") == Some(&Json::Token("false".into())) => Kind::Busy,
                "USER_CANCELED" => Kind::Stopped,
                "ERROR" => Kind::Fail,
                _ => Kind::Done,
            };
            n.text = line(&j.at("error"), 160);
        }
        "Stop" => (n.kind, n.text) = (Kind::Done, line(&j.at("last_assistant_message"), 160)),
        "StopFailure" => (n.kind, n.text) = (Kind::Fail, line(&first(&["error_details", "error"]), 160)),
        // Prerušenie Claude Code nehlási, iba po minúte povie, že je nečinný.
        "Interrupt" | "Notification" => n.kind = Kind::Stopped,
        "SessionEnd" | "on_session_finalize" => n.kind = Kind::End,
        "PreInvocation" => n.task = task(&j.at("lastUserInput")),
        "pre_llm_call" => n.task = task(&extra.at("user_message")),
        "pre_approval_request" => {
            (n.kind, n.tool) = (Kind::Wait, tr("Spustiť príkaz").into());
            (n.text, n.whole) = exact(&extra.at("command"));
        }
        "post_approval_response" => n.kind = Kind::Busy,
        "on_session_end" => {
            n.kind = match () {
                _ if extra.is_true("interrupted") => Kind::Stopped,
                _ if extra.is_true("failed") => Kind::Fail,
                _ => Kind::Done,
            }
        }
        _ => return None,
    }
    Some(n)
}

/// Stavy, ktoré môže vlastný agent napísať aj po anglicky.
const ENGLISH: [(&str, &str); 5] =
    [("working", "pracuje"), ("waiting", "caka"), ("done", "hotovo"), ("error", "chyba"), ("stopped", "prerusene")];

/// Vlastný agent: `ostro.exe --agent Meno pracuje "text"`.
fn custom(agent: &str, state: &str, text: &str) -> Option<News> {
    let state = ENGLISH.iter().find(|e| e.0 == state).map_or(state, |e| e.1);
    let kind = KINDS.iter().find(|k| k.1 == state).map(|k| k.0).filter(|k| *k != Kind::Ask)?;
    let cwd = std::env::current_dir().unwrap_or_default().to_string_lossy().into_owned();
    let (task, text) =
        if kind == Kind::Work { (line(text, 120), String::new()) } else { (String::new(), line(text, 160)) };
    Some(News {
        agent: line(agent, 40),
        session: line(&cwd, 300),
        kind,
        place: folder(&cwd),
        task,
        tool: String::new(),
        text,
        whole: false,
        sub: false,
        name: String::new(),
        change: String::new(),
    })
}

// --- Spojenie s ostrovom ---

/// Pošle riadok ostrovu. Ten môže mať práve ruky plné, preto viac pokusov.
fn send(view: HWND, from: HWND, line: &str) -> isize {
    let d = COPYDATASTRUCT { dwData: MAGIC, cbData: line.len() as u32, lpData: line.as_ptr() as _ };
    for _ in 0..6 {
        let mut r = 0usize;
        let (wp, lp) = (WPARAM(from.0 as usize), LPARAM(&raw const d as isize));
        unsafe { SendMessageTimeoutW(view, WM_COPYDATA, wp, lp, SMTO_ABORTIFHUNG, 500, Some(&mut r)) };
        if r != 0 {
            return r as isize;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    0
}

/// Pošle otázku a počká na kliknutie. Ak Ostro medzitým skončí, nechá otázku na agenta.
fn ask(view: HWND, line: &str) -> windows::core::Result<Answer> {
    unsafe {
        let me = CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            None,
            Default::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )?;
        if send(view, me, line) != WAIT {
            return Ok(Answer::Later);
        }
        let mut m = MSG::default();
        while IsWindow(Some(view)).as_bool() {
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                if m.message == ANSWER {
                    return Ok(match m.wParam.0 {
                        1 => Answer::Allow,
                        2 => Answer::Deny,
                        _ => Answer::Later,
                    });
                }
                DispatchMessageW(&m);
            }
            MsgWaitForMultipleObjects(None, false, 1000, QS_ALLINPUT);
        }
        Ok(Answer::Later)
    }
}

/// Bez rozhodnutia nevypíše nič, agent sa potom opýta sám.
fn reply(agent: &str, n: Option<&News>, a: Answer) -> String {
    let text = match a {
        Answer::Allow => {
            r#"{"hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":{"behavior":"allow"}}}"#
        }
        Answer::Deny => {
            r#"{"hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":{"behavior":"deny","message":"{0}"}}}"#
        }
        // Antigravity odpoveď vyžaduje vždy, pri konci aj s rozhodnutím.
        Answer::Later if agent != "antigravity" => "",
        Answer::Later if n.is_some_and(|n| n.kind != Kind::Work) => r#"{"decision":"stop"}"#,
        Answer::Later => "{}",
    };
    text.replace("{0}", tr("Používateľ to zamietol."))
}

/// Telo pomocného procesu.
pub fn serve(args: &[String]) {
    let agent = args.first().map_or("", |a| a.as_str());
    let news = match args.get(1) {
        Some(state) => custom(agent, state, args.get(2).map_or("", |a| a.as_str())),
        None => {
            // Vstup treba dočítať aj bez Ostra, inak by agent hlásil prerušené spojenie.
            let mut b = Vec::new();
            let _ = std::io::stdin().lock().read_to_end(&mut b);
            Json::parse(&String::from_utf8_lossy(&b)).and_then(|j| read(agent, &j))
        }
    };
    let mut answer = Answer::Later;
    if let Some(n) = &news
        && !agent.is_empty()
        && let Ok(view) = unsafe { FindWindowW(w!("OstroView"), None) }
    {
        if n.kind == Kind::Ask {
            answer = ask(view, &n.to_line()).unwrap_or(Answer::Later);
        } else {
            send(view, HWND::default(), &n.to_line());
        }
    }
    let _ = std::io::stdout().write_all(reply(agent, news.as_ref(), answer).as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(agent: &str, s: &str) -> News {
        read(agent, &Json::parse(s).unwrap()).unwrap()
    }

    #[test]
    fn claude_and_codex() {
        let n = get(
            "claude",
            r#"{"session_id":"s","cwd":"C:\\a\\notch","hook_event_name":"UserPromptSubmit","prompt":"Oprav\n **chybu**"}"#,
        );
        assert_eq!((n.kind, n.place.as_str(), n.task.as_str()), (Kind::Work, "notch", "Oprav chybu"));
        assert_eq!(News::parse(&n.to_line()), Some(n));
        let n = get(
            "claude",
            r#"{"hook_event_name":"PreToolUse","tool_name":"Edit","tool_input":{"file_path":"a","old_string":"x\ny\nz","new_string":"x\nq\nr\nz"}}"#,
        );
        assert_eq!((n.kind, n.name.as_str(), n.change.as_str()), (Kind::Start, "Edit", "+2 −1"));
        assert_eq!(News::parse(&n.to_line()), Some(n));
        let n = get("claude", r#"{"hook_event_name":"UserPromptSubmit","prompt":"<task-notification>x"}"#);
        assert_eq!(n.task, "");

        let n = get(
            "codex",
            r#"{"hook_event_name":"PermissionRequest","tool_name":"Bash","tool_input":{"command":"rm a\nrm b","description":"neškodné"}}"#,
        );
        assert_eq!(
            (n.kind, n.tool.as_str(), n.text.as_str(), n.whole),
            (Kind::Ask, "Spustiť príkaz", "rm a⏎rm b", true)
        );
        let n =
            get("claude", r#"{"hook_event_name":"PermissionRequest","tool_name":"AskUserQuestion","tool_input":{}}"#);
        assert_eq!(n.kind, Kind::Wait);
        assert_eq!(read("claude", &Json::parse(r#"{"hook_event_name":"Neznáme"}"#).unwrap()), None);
    }

    #[test]
    fn approval_shows_everything_or_says_so() {
        let long = format!(
            r#"{{"hook_event_name":"PermissionRequest","tool_name":"Bash","tool_input":{{"command":"echo {} & del x"}}}}"#,
            "a".repeat(SHOWN)
        );
        let n = get("claude", &long);
        assert!(!n.whole && n.text.chars().count() == SHOWN);
        // Znak otáčajúci smer a neznámy nástroj.
        assert_eq!(exact("a\u{202e}b\tc"), ("a�b�c".into(), true));
        let n = get(
            "claude",
            r#"{"hook_event_name":"PermissionRequest","tool_name":"mcp__mail__send","tool_input":{"to":"x@y.sk"}}"#,
        );
        assert_eq!((n.tool.as_str(), n.text.as_str()), ("Použiť mail · send", r#"{"to":"x@y.sk"}"#));
        assert!(n.whole);
        let ask = |name: &str, input: &str| tool(name, Some(&Json::parse(input).unwrap()));
        assert!(!ask("Write", r#"{"file_path":"a.txt","content":"x"}"#).2);
        assert!(!ask(&format!("mcp__a__{}", "b".repeat(60)), "{}").2);
        assert_eq!(ask("Bash", r#"{"command":"dir","timeout":5}"#), ("Spustiť príkaz".into(), "dir".into(), true));
        let (title, text, _) = ask("Bash", r#"{"command":"dir","workdir":"C:\\"}"#);
        assert!(title == "Použiť Bash" && text.contains("workdir"));
    }

    #[test]
    fn other_agents() {
        let n = get(
            "antigravity",
            r#"{"hookEventName":"Stop","conversationId":"c","workspacePaths":["C:\\web"],"terminationReason":"USER_CANCELED","fullyIdle":true}"#,
        );
        assert_eq!((n.kind, n.place.as_str(), n.session.as_str()), (Kind::Stopped, "web", "c"));
        assert_eq!(reply("antigravity", Some(&n), Answer::Later), r#"{"decision":"stop"}"#);
        let n = get("hermes", r#"{"hook_event_name":"on_session_end","session_id":"h","extra":{"failed":true}}"#);
        assert_eq!(n.kind, Kind::Fail);
        assert_eq!(reply("hermes", Some(&n), Answer::Later), "");
        assert_eq!(custom("Môj", "hotovo", "a\tb").unwrap().text, "a b");
        assert_eq!(custom("Môj", "waiting", ""), custom("Môj", "caka", ""));
        assert!(custom("Môj", "povolenie", "").is_none() && custom("Môj", "nic", "").is_none());
        for a in [Answer::Allow, Answer::Deny] {
            assert!(Json::parse(&reply("claude", None, a)).is_some());
        }
    }
}
