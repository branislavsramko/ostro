//! Ďalšie zdroje hľadania: nastavenia Windows, otvorené okná, procesy, prevody jednotiek a záložky prehliadačov.
use crate::json::Json;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::*;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PWSTR;

/// Slovenský názov (prekladá sa cez `tr`), anglické slová na hľadanie a adresa.
pub const SETTINGS: [(&str, &str, &str); 22] = [
    ("Obrazovka", "display resolution screen", "ms-settings:display"),
    ("Zvuk", "sound audio volume", "ms-settings:sound"),
    ("Bluetooth", "bluetooth devices", "ms-settings:bluetooth"),
    ("Wi-Fi", "wifi wireless", "ms-settings:network-wifi"),
    ("Sieť a internet", "network internet ethernet", "ms-settings:network"),
    ("Napájanie a batéria", "power battery sleep", "ms-settings:powersleep"),
    ("Úložisko", "storage disk", "ms-settings:storagesense"),
    ("Nainštalované aplikácie", "apps uninstall programs", "ms-settings:appsfeatures"),
    ("Predvolené aplikácie", "default apps", "ms-settings:defaultapps"),
    ("Aplikácie po spustení", "startup apps", "ms-settings:startupapps"),
    ("Windows Update", "windows update", "ms-settings:windowsupdate"),
    ("Prispôsobenie", "personalization themes colors", "ms-settings:personalization"),
    ("Pozadie plochy", "background wallpaper", "ms-settings:personalization-background"),
    ("Panel úloh", "taskbar", "ms-settings:taskbar"),
    ("Myš", "mouse touchpad", "ms-settings:mousetouchpad"),
    ("Písanie a klávesnica", "keyboard typing", "ms-settings:typing"),
    ("Jazyk a oblasť", "language region", "ms-settings:regionlanguage"),
    ("Dátum a čas", "date time", "ms-settings:dateandtime"),
    ("Tlačiarne a skenery", "printers scanners", "ms-settings:printers"),
    ("Oznámenia", "notifications", "ms-settings:notifications"),
    ("Súkromie a zabezpečenie", "privacy security", "ms-settings:privacy"),
    ("O tomto počítači", "about system info", "ms-settings:about"),
];

/// Cesta k programu procesu, `None` keď doň appka nesmie.
pub fn exe_of(pid: u32) -> Option<PathBuf> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut n = buf.len() as u32;
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n);
        _ = CloseHandle(h);
        r.ok()?;
        Some(String::from_utf16_lossy(&buf[..n as usize]).into())
    }
}

/// Otvorené okno: číslo, titulok a program.
pub fn windows() -> Vec<(isize, String, PathBuf)> {
    let me = std::process::id();
    crate::taskbar::windows()
        .into_iter()
        .filter_map(|h| {
            let mut pid = 0;
            unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
            (pid != me).then(|| (h.0 as isize, crate::taskbar::title(h.0 as isize), exe_of(pid).unwrap_or_default()))
        })
        .collect()
}

/// Procesy, ktoré sa dajú ukončiť bez práv správcu, bez Ostra samotného.
pub fn processes() -> Vec<(u32, PathBuf)> {
    let me = std::env::current_exe().ok().and_then(|p| p.file_name().map(|n| n.to_os_string()));
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snap, &mut e).is_ok();
        while more {
            let pid = e.th32ProcessID;
            if pid != std::process::id()
                && let Some(p) = exe_of(pid)
                && p.file_name().map(|n| n.to_os_string()) != me
            {
                out.push((pid, p));
            }
            more = Process32NextW(snap, &mut e).is_ok();
        }
        _ = CloseHandle(snap);
    }
    out
}

/// Ukončí všetky procesy z tohto súboru.
pub fn kill(exe: &Path) {
    for (pid, _) in processes().into_iter().filter(|p| p.1 == exe) {
        unsafe {
            if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                if let Err(e) = TerminateProcess(h, 1) {
                    eprintln!("ukončenie {pid}: {e:?}");
                }
                _ = CloseHandle(h);
            }
        }
    }
}

/// Jednotka, druh a koľko je to v základnej jednotke druhu.
const UNITS: [(&str, u8, f64); 33] = [
    ("mm", 0, 0.001),
    ("cm", 0, 0.01),
    ("m", 0, 1.0),
    ("km", 0, 1000.0),
    ("in", 0, 0.0254),
    ("ft", 0, 0.3048),
    ("yd", 0, 0.9144),
    ("mi", 0, 1609.344),
    ("mg", 1, 0.000001),
    ("g", 1, 0.001),
    ("kg", 1, 1.0),
    ("t", 1, 1000.0),
    ("oz", 1, 0.028349523125),
    ("lb", 1, 0.45359237),
    ("ml", 2, 0.001),
    ("dl", 2, 0.1),
    ("l", 2, 1.0),
    ("gal", 2, 3.785411784),
    ("km/h", 3, 1.0 / 3.6),
    ("kmh", 3, 1.0 / 3.6),
    ("mph", 3, 0.44704),
    ("m/s", 3, 1.0),
    ("b", 4, 1.0),
    ("kb", 4, 1024.0),
    ("mb", 4, 1048576.0),
    ("gb", 4, 1073741824.0),
    ("tb", 4, 1099511627776.0),
    ("s", 5, 1.0),
    ("min", 5, 60.0),
    ("h", 5, 3600.0),
    ("d", 5, 86400.0),
    ("m2", 6, 1.0),
    ("ha", 6, 10000.0),
];

/// `10 km to mi`, `5kg v lb`, `100 f in c`. Výsledok je číslo a jednotka.
pub fn convert(q: &str) -> Option<(String, String)> {
    let q = q.trim().to_lowercase();
    let end = q.find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | ',' | '-')))?;
    let v: f64 = q[..end].replace(',', ".").parse().ok()?;
    let words: Vec<&str> = q[end..].split_whitespace().collect();
    let [from, word, to] = words[..] else { return None };
    if !["to", "in", "na", "v", "=", "->"].contains(&word) {
        return None;
    }
    let temp = |u: &str| ["c", "f", "k"].contains(&u.trim_start_matches('°'));
    let out = if temp(from) && temp(to) {
        let c = match from.trim_start_matches('°') {
            "f" => (v - 32.0) / 1.8,
            "k" => v - 273.15,
            _ => v,
        };
        match to.trim_start_matches('°') {
            "f" => c * 1.8 + 32.0,
            "k" => c + 273.15,
            _ => c,
        }
    } else {
        let find = |u: &str| UNITS.iter().find(|x| x.0 == u);
        let (a, b) = (find(from)?, find(to)?);
        if a.1 != b.1 {
            return None;
        }
        v * a.2 / b.2
    };
    // Šesť platných číslic, bez núl na konci.
    let places = (5 - out.abs().max(1e-9).log10().floor() as i64).clamp(0, 9) as usize;
    let mut s = format!("{out:.places$}");
    if s.contains('.') {
        s = s.trim_end_matches('0').trim_end_matches('.').into();
    }
    Some((s, to.into()))
}

/// Iba webové adresy: záložka `javascript:` či `file:` by sa inak spustila cez shell.
fn collect(j: &Json, out: &mut Vec<(String, String)>) {
    let url = j.at("url");
    if url.starts_with("https://") || url.starts_with("http://") {
        out.push((j.at("name"), url));
    }
    if let Some(Json::List(l)) = j.get("children") {
        l.iter().for_each(|c| collect(c, out));
    }
}

fn parse_bookmarks(s: &str, out: &mut Vec<(String, String)>) {
    let Some(j) = Json::parse(s) else { return };
    let Some(Json::Map(roots)) = j.get("roots") else { return };
    roots.iter().for_each(|r| collect(&r.1, out));
}

/// Záložky Chrome, Edge a Brave zo všetkých profilov: názov a adresa.
pub fn bookmarks() -> Vec<(String, String)> {
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default());
    let mut out = Vec::new();
    for browser in [r"Google\Chrome", r"Microsoft\Edge", r"BraveSoftware\Brave-Browser"] {
        let data = local.join(browser).join("User Data");
        for profile in std::fs::read_dir(data).into_iter().flatten().flatten() {
            if let Ok(s) = std::fs::read_to_string(profile.path().join("Bookmarks")) {
                parse_bookmarks(&s, &mut out);
            }
        }
    }
    out.sort();
    out.dedup_by(|a, b| a.1 == b.1);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units() {
        let is =
            |q: &str, v: &str| assert_eq!(convert(q).map(|x| format!("{} {}", x.0, x.1)).as_deref(), Some(v), "{q}");
        is("10 km to mi", "6.21371 mi");
        is("5kg v lb", "11.0231 lb");
        is("100 f in c", "37.7778 c");
        is("-40 °c na f", "-40 f");
        is("1,5 gb = mb", "1536 mb");
        is("5 in in cm", "12.7 cm");
        for q in ["10 km", "10 km to kg", "km to mi", "5 clock in paint", "2+3", ""] {
            assert_eq!(convert(q), None, "{q}");
        }
    }

    #[test]
    fn only_web_bookmarks_are_read() {
        let s = r#"{"roots":{"bookmark_bar":{"children":[{"name":"A","url":"https://a.sk"},
            {"name":"zlá","url":"javascript:alert(1)"},{"children":[{"name":"B","url":"http://b.sk"}]}]},"other":{}}}"#;
        let mut out = Vec::new();
        parse_bookmarks(s, &mut out);
        assert_eq!(out, [("A".into(), "https://a.sk".into()), ("B".into(), "http://b.sk".into())]);
    }
}
