//! Správca súborov namiesto Prieskumníka: priečinky a Win+E. Iba register tohto používateľa, vypnutím sa všetko vráti.
use crate::bin;
use crate::lang::tr;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, Result, w};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Take {
    Folders,
    WinE,
}

const CLASSES: &str = "Software\\Classes";
/// Okno, ktoré Windows otvára na Win+E.
const WIN_E: &str = "CLSID\\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}";
/// Skutočné priečinky, disky, archívy (ZIP; 7z, RAR, TAR) a Kôš. Triedu `Folder` nie, patrí k nej aj Ovládací panel.
/// Ak si človek pre archív vybral vo Windows inú appku, ostane mu ona.
const BIN: &str = "CLSID\\{645FF040-5081-101B-9F08-00AA002F954E}";
const FOLDERS: [&str; 5] = ["Directory", "Drive", "CompressedFolder", "ArchiveFolder", BIN];
const VERB: &str = "Ostro";
/// Sem sa odloží, čo na mieste bolo pred Ostrom.
const BEFORE: &str = "OstroPredtym";
const ARG: &str = " --subory";

pub fn on(what: Take) -> bool {
    on_at(CLASSES, what)
}

pub fn set(what: Take, on: bool) {
    set_to(what, &std::env::current_exe().unwrap_or_default(), on);
}

/// To isté, ale voľba povedie na `exe`.
pub fn set_to(what: Take, exe: &std::path::Path, on: bool) {
    if let Err(e) = set_at(CLASSES, what, &exe.display().to_string(), on) {
        eprintln!("register: {e}");
    }
}

/// Otvorí v Prieskumníkovi. Sloveso `open` vymenované, inak by predvolené znova spustilo Ostro.
pub fn explorer(path: Option<&str>) {
    // Kôš priamo cez explorer.exe: sloveso by sa mohlo vrátiť k Ostru.
    if path == Some(bin::PATH) {
        let exe = crate::apps::system_dir().with_file_name("explorer.exe");
        if let Err(e) = std::process::Command::new(exe).arg(bin::PATH).spawn() {
            eprintln!("Kôš: {e}");
        }
        return;
    }
    let Some(path) = target(path) else { return };
    let path = HSTRING::from(path);
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        ShellExecuteW(None, w!("open"), &path, None, None, SW_SHOWNORMAL);
    }
}

/// Čo smie ísť do `ShellExecuteW`: z cesty, ktorá neexistuje, by mohol spustiť program s rovnakým názvom.
fn target(path: Option<&str>) -> Option<String> {
    // Bez cesty (Win+E) Domov.
    let Some(p) = path else { return Some("shell:::{f874310e-b6b7-47dc-bc84-b9e6b38f5903}".into()) };
    let real = std::path::Path::new(p);
    if real.is_dir() {
        // S lomkou na konci ho shell neberie ako názov programu.
        return Some(format!("{}\\", p.trim_end_matches('\\')));
    }
    (real.is_absolute() && real.is_file() && crate::archive::known(real)).then(|| p.into())
}

fn on_at(root: &str, what: Take) -> bool {
    match what {
        Take::Folders => FOLDERS.iter().any(|c| read(&format!("{root}\\{c}\\shell"), "").as_deref() == Some(VERB)),
        Take::WinE => read(&win_e(root), "").is_some_and(|c| ours(&c)),
    }
}

fn win_e(root: &str) -> String {
    format!("{root}\\{WIN_E}\\shell\\opennewwindow\\command")
}

fn ours(command: &str) -> bool {
    command.ends_with(ARG)
}

fn set_at(root: &str, what: Take, exe: &str, on: bool) -> Result<()> {
    match what {
        Take::Folders => {
            for class in FOLDERS {
                let shell = format!("{root}\\{class}\\shell");
                let verb = format!("{shell}\\{VERB}");
                let now = read(&shell, "");
                let taken = now.as_deref() == Some(VERB);
                if on {
                    if let Some(before) = now.filter(|_| !taken) {
                        write(&verb, BEFORE, &before)?;
                    }
                    write(&verb, "", tr("Otvoriť v Ostre"))?;
                    let what = if class == BIN { bin::PATH } else { "\"%1\"" };
                    write(&format!("{verb}\\command"), "", &format!("\"{exe}\"{ARG} {what}"))?;
                    write(&shell, "", VERB)?;
                } else {
                    // Ak si priečinky medzitým vzala iná appka, ostanú jej.
                    if taken {
                        match read(&verb, BEFORE) {
                            Some(before) => write(&shell, "", &before)?,
                            None => erase(&shell, ""),
                        }
                    }
                    unsafe { _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(&verb)) };
                    drop_empty(&shell);
                    drop_empty(&format!("{root}\\{class}"));
                    if class == BIN {
                        drop_empty(&format!("{root}\\CLSID"));
                    }
                }
            }
        }
        Take::WinE => {
            let key = win_e(root);
            let now = read(&key, "");
            let mine = now.as_deref().is_some_and(ours);
            if on {
                if let Some(before) = now.filter(|_| !mine) {
                    write(&key, BEFORE, &before)?;
                }
                write(&key, "", &format!("\"{exe}\"{ARG}"))?;
                // Prázdna hodnota zakryje tú od Windows, inak by príkaz nebral.
                // shortcut: cudziu neprázdnu hodnotu neodkladáme, doplniť, ak sa taká appka objaví.
                write(&key, "DelegateExecute", "")?;
            } else if mine {
                if let Some(before) = read(&key, BEFORE) {
                    write(&key, "", &before)?;
                    erase(&key, BEFORE);
                } else {
                    erase(&key, "");
                    erase(&key, "DelegateExecute");
                    // Aj prázdny kľúč by prekryl ten od Windows a Win+E by prestalo fungovať.
                    let mut k = key.as_str();
                    while k.len() > root.len() + "\\CLSID".len() {
                        drop_empty(k);
                        k = &k[..k.rfind('\\').unwrap_or(0)];
                    }
                }
            }
        }
    }
    Ok(())
}

fn read(key: &str, name: &str) -> Option<String> {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    let mut buf = [0u16; 2048];
    let mut size = size_of_val(&buf) as u32;
    let into = Some(buf.as_mut_ptr().cast());
    unsafe { RegGetValueW(HKEY_CURRENT_USER, &key, &name, RRF_RT_REG_SZ, None, into, Some(&mut size)) }.ok().ok()?;
    Some(String::from_utf16_lossy(&buf[..(size as usize / 2).saturating_sub(1)]))
}

fn write(key: &str, name: &str, value: &str) -> Result<()> {
    let (key, name, v) = (HSTRING::from(key), HSTRING::from(name), HSTRING::from(value));
    let size = (v.len() as u32 + 1) * 2;
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &key, &name, REG_SZ.0, Some(v.as_ptr().cast()), size) }.ok()
}

fn erase(key: &str, name: &str) {
    unsafe { _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name)) };
}

/// Zmaže kľúč, iba ak v ňom nič nie je.
fn drop_empty(key: &str) {
    let key = HSTRING::from(key);
    unsafe {
        let mut h = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, &key, None, KEY_READ, &mut h).is_err() {
            return;
        }
        let (mut keys, mut values) = (0, 0);
        let r = RegQueryInfoKeyW(
            h,
            None,
            None,
            None,
            Some(&mut keys),
            None,
            None,
            Some(&mut values),
            None,
            None,
            None,
            None,
        );
        let _ = RegCloseKey(h);
        if r.is_ok() && keys == 0 && values == 0 {
            let _ = RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exists(key: &str) -> bool {
        let mut h = HKEY::default();
        let found = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(key), None, KEY_READ, &mut h) }.is_ok();
        if found {
            unsafe { _ = RegCloseKey(h) };
        }
        found
    }

    #[test]
    fn only_folders_and_archives_go_to_the_shell() {
        let d = std::env::temp_dir().join(format!("ostro-shell-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        for f in ["a.zip", "b.exe"] {
            std::fs::write(d.join(f), "").unwrap();
        }
        let of = |n: &str| target(Some(&d.join(n).display().to_string()));
        assert!(of("a.zip").is_some() && of("b.exe").is_none() && of("b").is_none());
        assert!(target(Some(&d.display().to_string())).unwrap().ends_with('\\'));
        std::fs::remove_dir_all(d).unwrap();
    }

    /// Na skúšobnom mieste registra, skutočného Prieskumníka sa nedotkne.
    #[test]
    fn taking_over_and_giving_back() {
        let top = format!("Software\\OstroTest-{}", std::process::id());
        let root = format!("{top}\\Classes");
        let exe = "C:\\Môj priečinok\\ostro.exe";
        let dir = format!("{root}\\Directory\\shell");
        let both = [Take::Folders, Take::WinE];

        // Na prázdnom mieste po vypnutí nič neostane.
        for what in both {
            assert!(!on_at(&root, what));
            set_at(&root, what, exe, true).unwrap();
            assert!(on_at(&root, what));
        }
        assert_eq!(read(&win_e(&root), "").unwrap(), format!("\"{exe}\" --subory"));
        assert_eq!(read(&win_e(&root), "DelegateExecute").unwrap(), "");
        assert_eq!(read(&format!("{dir}\\Ostro\\command"), "").unwrap(), format!("\"{exe}\" --subory \"%1\""));
        for what in both {
            set_at(&root, what, exe, false).unwrap();
            assert!(!on_at(&root, what));
        }
        assert!(!exists(&format!("{root}\\{WIN_E}")), "prázdny kľúč by rozbil Win+E");
        assert!(FOLDERS.iter().all(|c| !exists(&format!("{root}\\{c}"))));

        // Čo tu mala iná appka, sa vráti aj po dvoch zapnutiach.
        write(&dir, "", "iny").unwrap();
        write(&win_e(&root), "", "iny.exe").unwrap();
        for what in both {
            set_at(&root, what, exe, true).unwrap();
            set_at(&root, what, exe, true).unwrap();
            set_at(&root, what, exe, false).unwrap();
        }
        assert_eq!(read(&dir, "").unwrap(), "iny");
        assert_eq!(read(&win_e(&root), "").unwrap(), "iny.exe");
        // Vypnutie bez zapnutia cudzie nezmaže.
        set_at(&root, Take::WinE, exe, false).unwrap();
        assert_eq!(read(&win_e(&root), "").unwrap(), "iny.exe");

        unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(&top)) }.ok().unwrap();
    }
}
