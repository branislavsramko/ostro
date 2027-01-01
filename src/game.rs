//! Herný pás: tenký pruh nad hrou na celej obrazovke. Čísla dáva jadro Windows, do hry sa nič nevkladá
//! a netreba na to práva správcu.
use crate::gfx::*;
use crate::settings::Edge;
use crate::theme::*;
use crate::widgets::Sys;
use crate::{mic, shape};
use std::time::Instant;
use windows::Wdk::Graphics::Direct3D::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_INFORMATION};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PWSTR, Result, w};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Show {
    Off,
    Games,
    Always,
}

/// Poradie v nastaveniach a kľúč v súbore.
pub const SHOW: [(Show, &str); 3] = [(Show::Off, "off"), (Show::Games, "games"), (Show::Always, "always")];

// --- Ktorá hra je na obrazovke ---

/// Proces okna, ktoré je v popredí a zakrýva celý monitor.
pub fn front(mon: &RECT) -> Option<u32> {
    let pid = |h| {
        let mut p = 0;
        unsafe { GetWindowThreadProcessId(h, Some(&mut p)) };
        p
    };
    unsafe {
        let h = GetForegroundWindow();
        let mut r = RECT::default();
        GetWindowRect(h, &mut r).ok()?;
        let whole = r.left <= mon.left && r.top <= mon.top && r.right >= mon.right && r.bottom >= mon.bottom;
        // Plocha a prepínač okien Prieskumníka sú tiež cez celú obrazovku.
        (whole && pid(h) != pid(GetShellWindow())).then(|| pid(h))
    }
}

pub fn is_game(pid: u32) -> bool {
    mic::process_path(pid).is_ok_and(|p| in_library(&p) || known(&p))
}

/// Priečinky, do ktorých hry inštalujú obchody.
fn in_library(path: &str) -> bool {
    let p = path.to_lowercase();
    ["\\steamapps\\common\\", "\\epic games\\", "\\gog galaxy\\games\\", "\\gog games\\", "\\xboxgames\\"]
        .iter()
        .any(|d| p.contains(d))
}

/// Zoznam hier, ktoré už rozpoznal Windows (Game Bar).
fn known(path: &str) -> bool {
    unsafe {
        let mut all = HKEY::default();
        let key = w!("System\\GameConfigStore\\Children");
        if RegOpenKeyExW(HKEY_CURRENT_USER, key, None, KEY_READ, &mut all).is_err() {
            return false;
        }
        let mut found = false;
        for i in 0.. {
            let (mut name, mut n) = ([0u16; 256], 256);
            let to = PWSTR(name.as_mut_ptr());
            if found || RegEnumKeyExW(all, i, Some(to), &mut n, None, None, None, None).is_err() {
                break;
            }
            let (mut exe, mut size) = ([0u16; 1024], 2048);
            let (value, buf) = (w!("MatchedExeFullPath"), exe.as_mut_ptr().cast());
            if RegGetValueW(all, to, value, RRF_RT_REG_SZ, None, Some(buf), Some(&mut size)).is_ok() {
                let len = exe.iter().position(|c| *c == 0).unwrap_or(0);
                found = String::from_utf16_lossy(&exe[..len]).to_lowercase() == path.to_lowercase();
            }
        }
        let _ = RegCloseKey(all);
        found
    }
}

// --- Meranie ---

/// Čo ukazuje pás. `None` = Windows alebo ovládač to nepovie.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct Rates {
    fps: Option<f32>,
    gpu: Option<f32>,
    /// °C
    heat: Option<f32>,
}

/// Stav počítadiel jednej grafiky.
#[derive(Clone, Default)]
struct Counters {
    /// Čas práce každej jednotky grafiky v 100 ns.
    busy: Vec<i64>,
    /// Koľko z neho patrí hre a koľko snímok odovzdala. `None` = proces sa nedal otvoriť.
    game: Option<(i64, u32)>,
}

struct Card {
    handle: u32,
    luid: LUID,
    nodes: u32,
    last: Option<Counters>,
}

struct Meter {
    game: HANDLE,
    cards: Vec<Card>,
    at: Instant,
}

impl Meter {
    fn new(pid: u32) -> Self {
        let mut list = [D3DKMT_ADAPTERINFO::default(); 16];
        let mut e = D3DKMT_ENUMADAPTERS2 { NumAdapters: 16, pAdapters: list.as_mut_ptr() };
        let ok = unsafe { D3DKMTEnumAdapters2(&mut e) }.is_ok();
        let found = if ok { &list[..(e.NumAdapters as usize).min(16)] } else { &[] };
        let card = |a: &D3DKMT_ADAPTERINFO| {
            let luid = a.AdapterLuid;
            let nodes = stats(luid, HANDLE::default(), D3DKMT_QUERYSTATISTICS_ADAPTER, 0)
                .map_or(0, |r| unsafe { r.AdapterInformation.NodeCount });
            Card { handle: a.hAdapter, luid, nodes, last: None }
        };
        // Obyčajné PROCESS_QUERY_LIMITED_INFORMATION na počítadlá procesu nestačí.
        let game = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION, false, pid) }.unwrap_or_default();
        Self { game, cards: found.iter().map(card).collect(), at: Instant::now() }
    }

    fn read(&mut self) -> Rates {
        let dt = self.at.elapsed().as_secs_f32();
        self.at = Instant::now();
        let mut best = (-1.0, Rates::default());
        for c in &mut self.cards {
            let now = c.read(self.game);
            if let Some(last) = c.last.replace(now.clone()) {
                let (own, mut r) = rates(&last, &now, dt);
                // Notebook môže mať dve grafiky, zaujíma nás tá, na ktorej beží hra.
                let weight = own + r.gpu.unwrap_or(0.0) / 1000.0;
                if weight > best.0 {
                    r.heat = c.heat();
                    best = (weight, r);
                }
            }
        }
        best.1
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        unsafe {
            if !self.game.is_invalid() {
                let _ = CloseHandle(self.game);
            }
            for c in &self.cards {
                let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: c.handle });
            }
        }
    }
}

impl Card {
    fn read(&self, game: HANDLE) -> Counters {
        let node = |h, kind, n| stats(self.luid, h, kind, n);
        let busy = |n| {
            node(HANDLE::default(), D3DKMT_QUERYSTATISTICS_NODE, n)
                .map_or(0, |r| unsafe { r.NodeInformation.GlobalInformation.RunningTime })
        };
        let own = |(time, frames): (i64, u32), n| {
            let r = node(game, D3DKMT_QUERYSTATISTICS_PROCESS_NODE, n)?;
            let i = unsafe { r.ProcessNodeInformation };
            // shortcut: odovzdanie snímky je v rade grafiky softvérový paket, nikde to však nie je zaručené. Overené
            // na Iris Xe v D3D11, D3D12 a OpenGL. Ak by na inej grafike FPS nesedeli, treba ETW a skupinu
            // Performance Log Users.
            let sent = i.PacketStatistics.QueuePacket[D3DKMT_SoftwareCommandBuffer.0 as usize].PacketSubmited;
            Some((time + i.RunningTime, frames.wrapping_add(sent)))
        };
        Counters {
            busy: (0..self.nodes).map(busy).collect(),
            game: if game.is_invalid() || self.nodes == 0 { None } else { (0..self.nodes).try_fold((0, 0), own) },
        }
    }

    fn heat(&self) -> Option<f32> {
        let mut d = D3DKMT_ADAPTER_PERFDATA::default();
        let mut q = D3DKMT_QUERYADAPTERINFO {
            hAdapter: self.handle,
            Type: KMTQAITYPE_ADAPTERPERFDATA,
            pPrivateDriverData: (&raw mut d).cast(),
            PrivateDriverDataSize: size_of_val(&d) as u32,
        };
        let ok = unsafe { D3DKMTQueryAdapterInfo(&mut q) }.is_ok();
        // Desatiny stupňa, integrovaná grafika hlási nulu.
        (ok && d.Temperature > 0).then_some(d.Temperature as f32 / 10.0)
    }
}

fn stats(luid: LUID, h: HANDLE, kind: D3DKMT_QUERYSTATISTICS_TYPE, n: u32) -> Option<D3DKMT_QUERYSTATISTICS_RESULT> {
    let mut s = D3DKMT_QUERYSTATISTICS { Type: kind, AdapterLuid: luid, hProcess: h, ..Default::default() };
    s.Anonymous.QueryNode.NodeId = n;
    // Windows do štruktúry aj zapisuje, hoci má parameter označený ako iba na čítanie.
    unsafe { D3DKMTQueryStatistics(&raw mut s) }.is_ok().then_some(s.QueryResult)
}

/// Podiel hry na grafike a hodnoty do pásu.
fn rates(old: &Counters, new: &Counters, dt: f32) -> (f32, Rates) {
    let share = |ticks: i64| (ticks as f32 / 1e7 / dt).clamp(0.0, 1.0);
    // Ako v Správcovi úloh: rozhoduje najvyťaženejšia jednotka.
    let gpu = old.busy.iter().zip(&new.busy).map(|(a, b)| share(b - a)).reduce(f32::max);
    let own = old.game.zip(new.game);
    // Keď hra zahodí celé grafické zariadenie, počítadlo klesne a jedno meranie sa vynechá.
    let fps = own.and_then(|(a, b)| b.1.checked_sub(a.1)).map(|n| n as f32 / dt);
    (own.map_or(0.0, |(a, b)| share(b.0 - a.0)), Rates { fps, gpu, heat: None })
}

// --- Pás ---

pub struct Strip {
    pub pid: u32,
    hwnd: HWND,
    surf: Surface,
    k: f32,
    sys: Sys,
    meter: Meter,
}

const H: f32 = 26.0;
/// Oblúky, ktorými pás prechádza do okraja obrazovky.
const SIDE: f32 = 7.0;
/// Pevné šírky, aby sa pás so zmenou čísel nehýbal: FPS, CPU, GPU, RAM, teplota.
const CELLS: [f32; 5] = [70.0, 84.0, 84.0, 84.0, 48.0];
/// Okraje spolu, vpravo pomáha voľné miesto v poslednej bunke.
const PAD: f32 = 18.0;

impl Strip {
    pub fn new(g: &Gfx, pid: u32, mon: &RECT, k: f32) -> Result<Self> {
        let mut meter = Meter::new(pid);
        let mut sys = Sys::default();
        // Podiely potrebujú dve merania, toto je prvé.
        meter.read();
        sys.read();
        let heat = meter.cards.iter().any(|c| c.heat().is_some());
        let cells = &CELLS[..if heat { 5 } else { 4 }];
        let (w, h) = (((cells.iter().sum::<f32>() + PAD + 2.0 * SIDE) * k) as i32, (H * k).ceil() as i32);
        unsafe {
            let ex = WS_EX_TOPMOST
                | WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE
                | WS_EX_LAYERED
                | WS_EX_TRANSPARENT
                | WS_EX_NOREDIRECTIONBITMAP;
            let (x, inst) = (mon.left + (mon.right - mon.left - w) / 2, GetModuleHandleW(None)?);
            let class = w!("OstroWidget");
            let hwnd = CreateWindowExW(
                ex,
                class,
                w!("Ostro"),
                WS_POPUP,
                x,
                mon.top,
                w,
                h,
                None,
                None,
                Some(inst.into()),
                None,
            )?;
            let surf = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)
                .and_then(|_| Surface::new(g, hwnd, w as u32, h as u32))
                .inspect_err(|_| _ = DestroyWindow(hwnd))?;
            Ok(Self { pid, hwnd, surf, k, sys, meter })
        }
    }

    pub fn owns(&self, hwnd: HWND) -> bool {
        self.hwnd == hwnd
    }

    /// Zmeria a prekreslí, volá sa raz za sekundu.
    pub fn tick(&mut self, g: &Gfx, th: &Theme) -> Result<()> {
        self.sys.read();
        let r = self.meter.read();
        let p = self.surf.begin(g);
        draw(&p, th, self.k, &self.sys, &r);
        self.surf.end(0)?;
        unsafe { _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE) };
        Ok(())
    }
}

impl Drop for Strip {
    fn drop(&mut self) {
        unsafe { _ = DestroyWindow(self.hwnd) };
    }
}

fn draw(p: &Painter, th: &Theme, k: f32, sys: &Sys, r: &Rates) {
    let part = |v: Option<f32>| v.map_or("–".into(), |v| format!("{:.0} %", v * 100.0));
    let mut cells = vec![
        ("FPS", r.fps.map_or("–".into(), |v| format!("{v:.0}"))),
        ("CPU", part(sys.cpu)),
        ("GPU", part(r.gpu)),
        ("RAM", part(Some(sys.ram))),
    ];
    if let Some(t) = r.heat {
        cells.push(("", format!("{t:.0} °C")));
    }
    let w = CELLS[..cells.len()].iter().sum::<f32>() + PAD;
    p.place(0.0, 0.0, k);
    if let Ok(geo) = p.g.path(&shape(rect(SIDE, 0.0, w, H), ROUND_M * th.round, SIDE, Some(Edge::Top)), true) {
        p.clip(&geo, || p.fill(rect(0.0, 0.0, w + 2.0 * SIDE, H), 0.0, fade(th.bg, 0.82 * th.alpha)));
    }
    p.wear(Some(th));
    let mut x = SIDE + 14.0;
    for ((name, value), cw) in cells.iter().zip(CELLS) {
        p.text(name, rect(x, 0.0, 34.0, H - 1.0), Font::Regular, 12.0, Align::Left, fade(WHITE, 0.6));
        let from = if name.is_empty() { 0.0 } else { 31.0 };
        p.text(value, rect(x + from, 0.0, cw - from, H - 1.0), Font::Semibold, 13.0, Align::Left, WHITE);
        x += cw;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_from_counters() {
        let c = |a, b, game| Counters { busy: vec![a, b], game };
        let (own, r) = rates(&c(0, 100, Some((0, 10))), &c(5_000_000, 10_000_100, Some((4_000_000, 130))), 2.0);
        assert_eq!((own, r), (0.2, Rates { fps: Some(60.0), gpu: Some(0.5), heat: None }));
        // Počítadlo kleslo a proces sa nedal otvoriť.
        assert_eq!(rates(&c(0, 0, Some((9, 10))), &c(0, 0, Some((0, 2))), 1.0).1.fps, None);
        assert_eq!(rates(&c(0, 0, None), &c(0, 0, None), 1.0).1.fps, None);
        assert_eq!(rates(&Counters::default(), &Counters::default(), 1.0).1, Rates::default());
    }

    #[test]
    fn games_by_folder() {
        assert!(in_library("C:\\Program Files (x86)\\Steam\\steamapps\\common\\Hra\\hra.exe"));
        assert!(!in_library("C:\\Program Files\\VideoLAN\\VLC\\vlc.exe"));
    }

    /// Iba číta: počítadlá tohto procesu a zoznam hier.
    #[test]
    #[ignore]
    fn pc_game_meter() {
        let mut m = Meter::new(std::process::id());
        m.read();
        std::thread::sleep(std::time::Duration::from_secs(1));
        let t = Instant::now();
        println!("{:?} za {:?}", m.read(), t.elapsed());
        let t = Instant::now();
        println!("hra: {} za {:?}", is_game(std::process::id()), t.elapsed());
    }
}
