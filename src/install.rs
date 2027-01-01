//! Inštalácia pre jedného používateľa, bez práv správcu a bez ďalších programov. Inštalátor je ten istý súbor
//! s názvom `Ostro-instalator.exe`.
use crate::lang::{tf, tr};
use crate::takeover::{self, Take};
use crate::{links, settings};
use std::path::{Path, PathBuf};
use std::{fs, io};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, Interface, PCWSTR, Result, w};

/// Záznam v nastaveniach Windows medzi nainštalovanými appkami.
const ENTRY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Ostro");

fn local() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").unwrap_or_default().into()
}

fn target() -> PathBuf {
    local().join("Programs\\Ostro\\ostro.exe")
}

fn shortcut() -> PathBuf {
    let roaming = PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default());
    roaming.join("Microsoft\\Windows\\Start Menu\\Programs\\Ostro.lnk")
}

/// Prehliadač môže k názvu pridať napríklad „ (1)“.
pub fn is_installer(exe: &Path) -> bool {
    exe.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase().starts_with("ostro-instalator"))
}

/// Samostatný správca súborov je ten istý súbor s názvom `Ostro-subory.exe`.
pub fn is_manager(exe: &Path) -> bool {
    exe.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase().starts_with("ostro-subory"))
}

/// Čím sa otvára správca súborov: samostatnou appkou, a kým nie je, týmto programom.
pub fn manager() -> PathBuf {
    let alone = local().join("Programs\\Ostro Subory\\Ostro-subory.exe");
    if alone.is_file() { alone } else { std::env::current_exe().unwrap_or_default() }
}

/// `--predvolit`: správca ako samostatná appka v ponuke Štart, ktorá otvára priečinky, disky, archívy a Win+E.
pub fn make_default() {
    let to = local().join("Programs\\Ostro Subory\\Ostro-subory.exe");
    stop(w!("OstroSubory"));
    let done = std::env::current_exe().and_then(|me| put(&me, &to)).and_then(|_| {
        unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let menu = shortcut().with_file_name("Ostro Súbory.lnk");
        Ok(link(&menu, &to, 1, tr("Správca súborov"))?)
    });
    if let Err(e) = done {
        say(&tf("Inštalácia sa nepodarila: {}", &[&e]), MB_ICONERROR);
        return;
    }
    for t in [Take::Folders, Take::WinE] {
        takeover::set_to(t, &to, true);
    }
}

fn say(text: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    unsafe { MessageBoxW(None, &HSTRING::from(text), w!("Ostro"), style | MB_SETFOREGROUND) }
}

pub fn install() {
    let to = target();
    let ask = tf("Nainštalovať Ostro?\n\nSkopíruje sa do {}. Práva správcu netreba.", &[&to.display()]);
    if say(&ask, MB_OKCANCEL | MB_ICONINFORMATION) != IDOK {
        return;
    }
    stop_running();
    let done = std::env::current_exe().and_then(|me| {
        put(&me, &to)?;
        // Zvyšok zapíše už nainštalovaný súbor, lebo pozná svoju cestu. Priečinok inštalátora (Stiahnuté) nezdedí.
        std::process::Command::new(&to).arg("--nainstalovane").current_dir(crate::apps::system_dir()).spawn()
    });
    if let Err(e) = done {
        say(&tf("Inštalácia sa nepodarila: {}", &[&e]), MB_ICONERROR);
    }
}

/// Nový súbor na miesto starého. Bežiaci sa nedá prepísať, dá sa však premenovať.
fn put(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to.parent().unwrap_or(to))?;
    let (new, old) = (to.with_extension("nove"), to.with_extension("stare"));
    // Čítanie a zápis, nie kópia: tá by preniesla aj značku súboru stiahnutého z internetu.
    fs::write(&new, fs::read(from)?)?;
    let _ = fs::remove_file(&old);
    if to.exists() {
        fs::rename(to, &old)?;
    }
    fs::rename(&new, to).inspect_err(|_| _ = fs::rename(&old, to))?;
    let _ = fs::remove_file(&old);
    Ok(())
}

/// Ukončí bežiace Ostro aj správcu súborov, oba držia ten istý program. Staršie verzie na zavretie okna nereagujú, tie skončí Windows.
fn stop_running() {
    for class in [w!("OstroView"), w!("OstroSubory")] {
        stop(class);
    }
}

fn stop(class: PCWSTR) {
    unsafe {
        let Ok(h) = FindWindowW(class, None) else { return };
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let Ok(p) = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, false, pid) else { return };
        let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
        // shortcut: rozrobené kopírovanie správcu súborov sa po 4 s preruší (originály ostanú), čakať, ak to bude vadiť.
        if WaitForSingleObject(p, 4000) != WAIT_OBJECT_0 {
            let _ = TerminateProcess(p, 0);
            WaitForSingleObject(p, 2000);
        }
        let _ = CloseHandle(p);
    }
}

/// Prvé spustenie po inštalácii: ponuka Štart, zoznam nainštalovaných appiek a cesta pri spúšťaní s Windows.
pub fn register() {
    let r = link(&shortcut(), &target(), 0, tr("Ostrov na okraji obrazovky")).and_then(|_| entry(ENTRY, &target()));
    if let Err(e) = r {
        say(&tf("Ostro je nainštalované, ale chýba v ponuke Štart alebo v zozname appiek: {}", &[&e]), MB_ICONWARNING);
    }
    if settings::autostart() {
        settings::set_autostart(true);
    }
    // Zapnuté voľby z inej kópie majú odteraz viesť na nainštalovanú.
    for t in [Take::Folders, Take::WinE] {
        if takeover::on(t) {
            takeover::set(t, true);
        }
    }
}

fn link(at: &Path, exe: &Path, icon: i32, about: &str) -> Result<()> {
    unsafe {
        let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        l.SetPath(&HSTRING::from(exe))?;
        l.SetIconLocation(&HSTRING::from(exe), icon)?;
        l.SetDescription(&HSTRING::from(about))?;
        l.cast::<IPersistFile>()?.Save(&HSTRING::from(at), true)
    }
}

fn entry(key: PCWSTR, exe: &Path) -> Result<()> {
    let text = |name: PCWSTR, v: String| {
        let v = HSTRING::from(v);
        let size = (v.len() as u32 + 1) * 2;
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key, name, REG_SZ.0, Some(v.as_ptr().cast()), size) }.ok()
    };
    let number = |name: PCWSTR, v: u32| {
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key, name, REG_DWORD.0, Some((&raw const v).cast()), 4) }.ok()
    };
    text(w!("DisplayName"), "Ostro".into())?;
    text(w!("DisplayVersion"), env!("CARGO_PKG_VERSION").into())?;
    text(w!("Publisher"), "Ostro".into())?;
    text(w!("DisplayIcon"), exe.display().to_string())?;
    text(w!("InstallLocation"), exe.parent().unwrap_or(exe).display().to_string())?;
    text(w!("UninstallString"), format!("\"{}\" --odinstaluj", exe.display()))?;
    number(w!("EstimatedSize"), fs::metadata(exe).map_or(0, |m| m.len() as u32 / 1024))?;
    number(w!("NoModify"), 1)?;
    number(w!("NoRepair"), 1)
}

pub fn uninstall() {
    let me = std::env::current_exe().unwrap_or_default();
    if !me.to_string_lossy().eq_ignore_ascii_case(&target().to_string_lossy()) {
        say(tr("Toto Ostro nie je nainštalované, stačí zmazať jeho súbor."), MB_ICONINFORMATION);
        return;
    }
    if say(tr("Odinštalovať Ostro?"), MB_YESNO | MB_ICONQUESTION) != IDYES {
        return;
    }
    let ask =
        tr("Zmazať aj tvoje dáta? Sú to nastavenia, pripomienky, štatistiky, pripnuté položky schránky, kópie na \
               polici a prihlásenia v paneli s webom. Nedá sa to vrátiť.");
    let wipe = say(ask, MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES;
    stop_running();
    crate::taskbar::give_back_space();
    crate::banners::give_back();
    crate::accent::give_back();
    // Hook, ktorý vedie na zmazaný súbor, by agentovi pri každom kroku hlásil chybu.
    for i in (0..links::AGENTS.len()).filter(|i| links::status(*i) == links::Status::On) {
        links::set(i, false);
    }
    settings::set_autostart(false);
    // Inak by priečinky a Win+E viedli na zmazaný súbor.
    takeover::set(Take::Folders, false);
    takeover::set(Take::WinE, false);
    unsafe { _ = RegDeleteTreeW(HKEY_CURRENT_USER, ENTRY) };
    let _ = fs::remove_file(shortcut());
    let mut left = Vec::new();
    if wipe {
        for d in [settings::dir(), local().join("Ostro")] {
            if d.exists() && fs::remove_dir_all(&d).is_err() {
                left.push(d);
            }
        }
    }
    if remove_self(&me).is_err() {
        left.push(me.parent().unwrap_or(&me).into());
    }
    let mut text = tr("Ostro je odinštalované.").to_string();
    if !left.is_empty() {
        text += "\n\n";
        text += tr("Zmazať sa nepodarilo, spravíš to ručne:");
        left.iter().for_each(|d| text += &format!("\n{}", d.display()));
    }
    say(&text, MB_ICONINFORMATION);
}

/// Bežiaci súbor sa nedá zmazať, preto ide do dočasných súborov, ktoré Windows upratuje sám.
fn remove_self(me: &Path) -> io::Result<()> {
    let to = std::env::temp_dir().join(format!("ostro-odinstalovane-{}.exe", std::process::id()));
    fs::rename(me, to)?;
    fs::remove_dir(me.parent().unwrap_or(me))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installer_by_name() {
        assert!(is_installer(Path::new("C:\\Stiahnuté\\Ostro-Instalator (1).exe")));
        assert!(!is_installer(Path::new("C:\\ostro-instalator\\ostro.exe")));
    }

    #[test]
    fn file_replaces_older_one() {
        let d = std::env::temp_dir().join(format!("ostro-inst-{}", std::process::id()));
        let (from, to) = (d.join("zdroj.exe"), d.join("a\\b\\ostro.exe"));
        fs::create_dir_all(&d).unwrap();
        for v in ["jedna", "dva"] {
            fs::write(&from, v).unwrap();
            put(&from, &to).unwrap();
            assert_eq!(fs::read_to_string(&to).unwrap(), v);
            assert_eq!(fs::read_dir(to.parent().unwrap()).unwrap().count(), 1, "nič po sebe nenechá");
        }
        fs::remove_dir_all(d).unwrap();
    }
}
