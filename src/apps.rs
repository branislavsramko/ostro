//! Spúšťač: zoznam appiek z ponuky Štart, hľadanie a pripnuté.
use crate::settings;
use std::io::{self, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PWSTR, Result, w};

#[derive(Clone, PartialEq, Debug)]
pub struct App {
    pub name: String,
    /// `shell:AppsFolder\…`, rovnaká pre klasické appky aj pre appky zo Storu.
    pub path: PathBuf,
    pub pinned: bool,
}

const FOLDER: &str = "shell:AppsFolder\\";

/// Cesta appky podľa jej identifikátora vo Windows.
pub fn by_id(id: &str) -> PathBuf {
    format!("{FOLDER}{id}").into()
}

pub fn is_app(p: &Path) -> bool {
    p.to_str().is_some_and(|s| s.starts_with(FOLDER))
}

fn pins_file() -> PathBuf {
    settings::dir().join("spustac.txt")
}

pub struct Apps {
    pub all: Vec<App>,
    /// Čo sa práve zobrazuje, indexy do `all`.
    pub shown: Vec<usize>,
    pub query: String,
    loaded: Arc<Mutex<Option<Vec<App>>>>,
}

impl Apps {
    pub fn new() -> Self {
        Self { all: Vec::new(), shown: Vec::new(), query: String::new(), loaded: Default::default() }
    }

    /// Zoznam sa číta pri každom otvorení stránky, medzitým mohla pribudnúť appka.
    pub fn load(&self, notify: HWND, message: u32) {
        let (out, hwnd) = (self.loaded.clone(), notify.0 as isize);
        std::thread::spawn(move || {
            match Helper::start().and_then(|mut h| h.ask(LIST)) {
                Ok(b) => *out.lock().unwrap() = Some(from_text(&String::from_utf8_lossy(&b))),
                Err(e) => eprintln!("zoznam appiek: {e}"),
            }
            unsafe { _ = PostMessageW(Some(HWND(hwnd as _)), message, WPARAM(0), LPARAM(0)) };
        });
    }

    pub fn collect(&mut self) {
        let Some(mut new) = self.loaded.lock().unwrap().take() else { return };
        let pins = std::fs::read_to_string(pins_file()).unwrap_or_default();
        for a in &mut new {
            a.pinned = pins.lines().any(|p| Path::new(p) == a.path);
        }
        self.all = new;
        self.filter();
    }

    pub fn filter(&mut self) {
        let q = self.query.trim();
        let mut found: Vec<_> = self
            .all
            .iter()
            .enumerate()
            .filter_map(|(i, a)| Some((if q.is_empty() { 1 } else { rank(&a.name, q)? }, !a.pinned, i)))
            .collect();
        found.sort();
        self.shown = found.into_iter().map(|f| f.2).collect();
    }

    pub fn toggle_pin(&mut self, i: usize) -> std::io::Result<()> {
        let Some(a) = self.all.get_mut(i) else { return Ok(()) };
        a.pinned = !a.pinned;
        self.filter();
        std::fs::create_dir_all(settings::dir())?;
        let pins = self.all.iter().filter(|a| a.pinned);
        std::fs::write(pins_file(), pins.map(|a| a.path.to_string_lossy() + "\n").collect::<String>())
    }
}

// --- Pomocný proces ---

/// Ponuka Štart a ikony zaberú Prieskumníku v pamäti desiatky MB, ktoré už nevráti.
/// Preto ich číta druhé Ostro (`--appky`), ktoré beží iba kým je spúšťač otvorený.
pub struct Helper(Child);

const LIST: &str = "zoznam";
const MAX_REPLY: usize = 8 << 20;

impl Helper {
    pub fn start() -> io::Result<Self> {
        let mut c = Command::new(std::env::current_exe()?);
        c.arg("--appky").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        c.creation_flags(CREATE_NO_WINDOW.0).spawn().map(Self)
    }

    /// Otázka je riadok, odpoveď má pred sebou dĺžku.
    fn ask(&mut self, q: &str) -> io::Result<Vec<u8>> {
        let (Some(i), Some(o)) = (&mut self.0.stdin, &mut self.0.stdout) else {
            return Err(io::ErrorKind::BrokenPipe.into());
        };
        i.write_all(format!("{q}\n").as_bytes())?;
        let mut n = [0; 4];
        o.read_exact(&mut n)?;
        let n = u32::from_le_bytes(n) as usize;
        if n > MAX_REPLY {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut b = vec![0; n];
        o.read_exact(&mut b)?;
        Ok(b)
    }

    /// Ikona ako BGRA `ICON`×`ICON`.
    pub fn icon(&mut self, p: &Path) -> Option<Vec<u8>> {
        self.ask(p.to_str()?).ok().filter(|b| b.len() == (ICON * ICON * 4) as usize)
    }
}

/// Telo pomocného procesu. Skončí, keď Ostro zavrie rúru, aj keby spadlo.
pub fn serve() {
    unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let mut out = io::stdout().lock();
    for q in io::stdin().lines().map_while(io::Result::ok) {
        let b = if q == LIST {
            to_text(&start_menu().unwrap_or_default())
        } else {
            icon(Path::new(&q)).unwrap_or_default()
        };
        if out.write_all(&(b.len() as u32).to_le_bytes()).and(out.write_all(&b)).and(out.flush()).is_err() {
            return;
        }
    }
}

fn to_text(list: &[App]) -> Vec<u8> {
    let line = |a: &App| format!("{}\t{}\n", a.path.display(), a.name.replace(['\t', '\n'], " "));
    list.iter().map(line).collect::<String>().into_bytes()
}

fn from_text(s: &str) -> Vec<App> {
    let app = |(path, name): (&str, &str)| App { name: name.into(), path: path.into(), pinned: false };
    s.lines().filter_map(|l| l.split_once('\t')).map(app).collect()
}

/// Bez rozdielu veľkosti písmen a diakritiky: „nas“ nájde „Nástroj“. Začiatok slova má prednosť.
fn rank(name: &str, q: &str) -> Option<u8> {
    let (n, q): (Vec<u16>, Vec<u16>) = (name.encode_utf16().collect(), q.encode_utf16().collect());
    let flags = FIND_FROMSTART | (NORM_IGNORECASE | NORM_IGNORENONSPACE).0;
    let mut from = 0;
    let mut best = None;
    while from < n.len() {
        // Neutrálny jazyk: v slovenčine by „c“ nenašlo „ch“.
        let i = unsafe { FindNLSStringEx(w!(""), flags, &n[from..], &q, None, None, None, LPARAM(0)) };
        if i < 0 {
            break;
        }
        let at = from + i as usize;
        if at == 0 {
            return Some(0);
        }
        best = if n[at - 1] == b' ' as u16 { Some(1) } else { best.or(Some(2)) };
        from = at + 1;
    }
    best
}

/// V ponuke Štart sú aj odkazy na weby, návody a odinštalovanie, tie do spúšťača nepatria.
fn wanted(name: &str, id: &str) -> bool {
    let (name, id) = (name.to_lowercase(), id.to_lowercase());
    let doc = [".txt", ".url", ".pdf", ".chm", ".html", ".htm", ".rtf", ".md"].iter().any(|e| id.ends_with(e));
    !doc && !id.contains("://") && !["uninstall", "odinštal"].iter().any(|w| name.starts_with(w))
}

fn text(p: PWSTR) -> String {
    unsafe {
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0.cast()));
        s
    }
}

fn start_menu() -> Result<Vec<App>> {
    unsafe {
        let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
        let items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
        let mut out = Vec::new();
        loop {
            let mut one = [None];
            let _ = items.Next(&mut one, None);
            let [Some(item)] = one else { break };
            let (Ok(name), Ok(id)) =
                (item.GetDisplayName(SIGDN_NORMALDISPLAY), item.GetDisplayName(SIGDN_PARENTRELATIVEPARSING))
            else {
                continue;
            };
            let (name, id) = (text(name), text(id));
            if wanted(&name, &id) {
                out.push(App { name, path: format!("{FOLDER}{id}").into(), pinned: false });
            }
        }
        out.sort_by_cached_key(|a| a.name.to_lowercase());
        Ok(out)
    }
}

pub const ICON: u32 = 64;

/// Ikona ako BGRA s vynásobenou priehľadnosťou.
fn icon(p: &Path) -> Result<Vec<u8>> {
    unsafe {
        let item: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(p), None)?;
        let side = ICON as i32;
        let bmp = item.GetImage(SIZE { cx: side, cy: side }, SIIGBF_ICONONLY | SIIGBF_RESIZETOFIT)?;
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: side,
                // Záporná výška = riadky zhora nadol.
                biHeight: -side,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut px = vec![0u8; (ICON * ICON * 4) as usize];
        let dc = CreateCompatibleDC(None);
        let n = GetDIBits(dc, bmp, 0, ICON, Some(px.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);
        let _ = DeleteDC(dc);
        let _ = DeleteObject(bmp.into());
        if n == side { Ok(px) } else { Err(E_FAIL.into()) }
    }
}

pub fn system_dir() -> PathBuf {
    let mut dir = [0u16; 260];
    let n = unsafe { windows::Win32::System::SystemInformation::GetSystemDirectoryW(Some(&mut dir)) } as usize;
    String::from_utf16_lossy(&dir[..n]).into()
}

/// Spúšťa sa na vlastnom vlákne, pomalá appka by inak zastavila ostrov.
pub fn launch(p: PathBuf) {
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let r = ShellExecuteW(None, w!("open"), &HSTRING::from(p.as_path()), None, None, SW_SHOWNORMAL);
        if r.0 as usize <= 32 {
            let t = HSTRING::from("Appku sa nepodarilo spustiť. Možno je už odinštalovaná.");
            MessageBoxW(None, &t, w!("Ostro"), MB_ICONWARNING | MB_SETFOREGROUND);
        }
        CoUninitialize();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_manager_is_in_system_dir() {
        assert!(system_dir().is_absolute() && system_dir().join("taskmgr.exe").is_file());
    }

    #[test]
    fn search() {
        assert_eq!(rank("Nástroj na výstrižky", "nas"), Some(0));
        assert_eq!(rank("Nástroj na výstrižky", "VYS"), Some(1));
        assert_eq!(rank("Google Chrome", "c"), Some(1));
        assert_eq!(rank("Visual Studio Code", "udio"), Some(2));
        assert_eq!(rank("Discord", "xyz"), None);
        let app = |n: &str, pinned| App { name: n.into(), path: n.into(), pinned };
        let mut a = Apps::new();
        a.all = vec![app("Kód", false), app("Discord", false), app("Studio Kod", true)];
        a.filter();
        assert_eq!(a.shown, [2, 0, 1], "pripnuté sú prvé");
        a.query = "kod".into();
        a.filter();
        assert_eq!(a.shown, [0, 2]);
    }

    #[test]
    fn junk_is_left_out() {
        assert!(wanted("Discord", "com.squirrel.Discord.Discord"));
        assert!(!wanted("Acer Legal", "https://www.acer.com/legal"));
        assert!(!wanted("Čítaj", "{6D80}\\App\\README.txt"));
        assert!(!wanted("Uninstall App", "x.exe"));
    }

    #[test]
    #[ignore]
    fn pc_icon_speed() {
        for mode in [COINIT_MULTITHREADED, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, COINIT_APARTMENTTHREADED] {
            std::thread::spawn(move || {
                unsafe { _ = CoInitializeEx(None, mode) };
                let list = start_menu().unwrap();
                let t = std::time::Instant::now();
                let ms: Vec<_> = list[..24]
                    .iter()
                    .map(|a| {
                        let t = std::time::Instant::now();
                        _ = icon(&a.path);
                        t.elapsed().as_millis()
                    })
                    .collect();
                println!("{mode:?} {:?} {ms:?}", t.elapsed());
            })
            .join()
            .unwrap();
        }
    }

    #[test]
    fn start_menu_has_apps_with_icons() {
        unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let list = start_menu().unwrap();
        assert!(list.len() > 5 && list.iter().all(|a| is_app(&a.path) && !a.name.is_empty()));
        assert_eq!(from_text(&String::from_utf8(to_text(&list)).unwrap()), list);
        assert!(icon(&list[0].path).unwrap().iter().any(|b| *b != 0));
    }
}
