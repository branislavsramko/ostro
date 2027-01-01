//! Vyskakovacie bannery Windows. Kým ich ukazuje ostrov, vypnú sa pri každej appke zvlášť, v centre oznámení ostanú.
//! Iba register tohto používateľa. Čo sa zmenilo, je v súbore, podľa neho sa všetko vráti.
use crate::settings;
use std::collections::BTreeMap;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::*;
use windows::core::{HSTRING, PWSTR, w};

const ROOT: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Notifications\\Settings";
/// Riadok `-appka`: banner vypnulo Ostro. `+appka`: používateľ si ho vo Windows znova zapol, už sa ho nedotýkať.
const FILE: &str = "bannery.txt";

type Marks = BTreeMap<String, bool>;

/// Bezpečnosť a systém, budíky a hovory cez Prepojenie s telefónom majú tlačidlá, ktoré ostrov nemá.
fn untouched(app: &str) -> bool {
    app.starts_with("Windows.")
        || app.contains("WindowsAlarms")
        || (app.contains(".YourPhone_") && !app.contains("YourPhoneNotifications_"))
}

/// Volá sa po každej zmene notifikácií, nová appka tak ukáže banner najviac raz.
pub fn hide() {
    let old = parse(&settings::read(FILE));
    let (marks, off) = plan(ROOT, old.clone());
    // Bez zápisu by sa nedalo vrátiť, čo bolo predtým.
    if marks != old
        && let Err(e) = settings::write(FILE, &text(&marks))
    {
        return eprintln!("bannery: {e}");
    }
    for app in off {
        set(ROOT, &app, Some(0));
    }
}

/// Keď Ostro končí alebo notifikácie neukazuje. Zapamätá si iba appky, ktoré si používateľ zapol sám.
pub fn give_back() {
    let old = settings::read(FILE);
    if old.is_empty() {
        return;
    }
    if let Err(e) = settings::write(FILE, &text(&undo(ROOT, parse(&old)))) {
        eprintln!("bannery: {e}");
    }
}

fn parse(s: &str) -> Marks {
    s.lines().filter_map(|l| Some((l.get(1..)?.to_string(), l.starts_with('+')))).collect()
}

fn text(m: &Marks) -> String {
    m.iter().map(|(app, own)| format!("{}{app}\n", if *own { '+' } else { '-' })).collect()
}

/// Nové poznámky a appky, ktorým treba banner vypnúť. Čo si používateľ vypol sám, sa nezapisuje.
fn plan(root: &str, mut marks: Marks) -> (Marks, Vec<String>) {
    let mut off = Vec::new();
    for app in apps(root).into_iter().filter(|a| !untouched(a)) {
        let shown = get(root, &app) != Some(0);
        match marks.get(&app) {
            None if shown => {
                marks.insert(app.clone(), false);
                off.push(app);
            }
            Some(false) if shown => _ = marks.insert(app, true),
            _ => {}
        }
    }
    (marks, off)
}

fn undo(root: &str, mut marks: Marks) -> Marks {
    for (app, own) in &mut marks {
        if get(root, app) == Some(0) {
            if !*own {
                set(root, app, None);
            }
        } else {
            *own = true;
        }
    }
    marks.retain(|_, own| *own);
    marks
}

fn apps(root: &str) -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(root), None, KEY_READ, &mut key).is_err() {
            return out;
        }
        let mut name = [0u16; 256];
        for i in 0.. {
            let mut n = name.len() as u32;
            let to = Some(PWSTR(name.as_mut_ptr()));
            if RegEnumKeyExW(key, i, to, &mut n, None, None, None, None) != ERROR_SUCCESS {
                break;
            }
            out.push(String::from_utf16_lossy(&name[..n as usize]));
        }
        let _ = RegCloseKey(key);
    }
    out
}

fn get(root: &str, app: &str) -> Option<u32> {
    let (mut v, mut n) = (0u32, 4);
    let key = HSTRING::from(format!("{root}\\{app}"));
    let to = Some((&raw mut v).cast());
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, &key, w!("ShowBanner"), RRF_RT_REG_DWORD, None, to, Some(&mut n)) };
    r.is_ok().then_some(v)
}

/// `None` hodnotu zmaže, bez nej Windows banner ukazuje.
fn set(root: &str, app: &str, v: Option<u32>) {
    let key = HSTRING::from(format!("{root}\\{app}"));
    let name = w!("ShowBanner");
    let r = unsafe {
        match &v {
            Some(v) => RegSetKeyValueW(HKEY_CURRENT_USER, &key, name, REG_DWORD.0, Some((&raw const *v).cast()), 4),
            None => RegDeleteKeyValueW(HKEY_CURRENT_USER, &key, name),
        }
    };
    if r.is_err() {
        eprintln!("banner {app}: {r:?}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Na skúšobnom mieste registra, skutočných appiek sa nedotkne.
    #[test]
    fn banners_come_back() {
        let root = format!("Software\\OstroTest-bannery-{}", std::process::id());
        let mail = "Posta".to_string();
        for (app, v) in [("Posta", 1), ("Chat", 1), ("Ticho", 0), ("Windows.Defender.SecurityCenter", 1)] {
            set(&root, app, Some(v));
        }
        let hide = |m| {
            let (m, off) = plan(&root, m);
            off.iter().for_each(|a| set(&root, a, Some(0)));
            m
        };
        let m = hide(Marks::new());
        assert_eq!(text(&m), "-Chat\n-Posta\n");
        assert_eq!(parse(&text(&m)), m);
        assert_eq!(get(&root, "Posta"), Some(0));
        assert_eq!(get(&root, "Windows.Defender.SecurityCenter"), Some(1), "bezpečnosť ostáva");

        // Používateľ si poštu vo Windows zapol, Ostro ju nechá aj po reštarte.
        set(&root, &mail, Some(1));
        let m = hide(m);
        assert_eq!(get(&root, "Posta"), Some(1));
        let m = undo(&root, m);
        assert_eq!(text(&m), "+Posta\n");
        assert_eq!((get(&root, "Chat"), get(&root, "Ticho")), (None, Some(0)), "vypnuté používateľom ostane vypnuté");
        let m = hide(m);
        assert_eq!((get(&root, "Posta"), get(&root, "Chat")), (Some(1), Some(0)));

        undo(&root, m);
        unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(&root)) }.ok().unwrap();
    }
}
