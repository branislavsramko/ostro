//! Dock ako ostrovčeky: disk, pamäť, procesor, appky, kód zo schránky, mikrofón, počasie a hodiny. Po kliknutí na
//! prvé tri sa nad nimi otvorí panel s podrobnosťami.
use super::*;
use crate::gfx::Font;
use std::collections::HashMap;
use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Isle {
    Disk,
    Mem,
    Cpu,
    Code,
    Mic,
    Status,
    Clock,
    /// Tlačidlo v paneli diskov.
    Clean,
}

/// Čo ostrovčeky ukazujú, dodá appka.
#[derive(Default)]
pub struct Info {
    pub cpu: Option<f32>,
    /// Posledné merania procesora na čiaru.
    pub trail: Vec<f32>,
    pub ram: f32,
    /// Teplota, ikona a farba počasia.
    pub sky: Option<(f32, &'static str, Color)>,
    /// `Some(true)` = stlmený, `None` = mikrofón nie je.
    pub muted: Option<bool>,
    /// Overovací kód, ktorý je práve v schránke.
    pub code: Option<String>,
    /// Minúty miestneho času.
    pub now: i64,
}

/// Overovací kód: 4 až 8 číslic, smie ich deliť jedna medzera alebo pomlčka.
pub fn code_in(s: &str) -> Option<String> {
    let s = s.trim();
    let digits: String = s.chars().filter(char::is_ascii_digit).collect();
    let splits = s.len() - digits.len();
    let inner = !s.starts_with([' ', '-']) && s.chars().all(|c| c.is_ascii_digit() || c == ' ' || c == '-');
    (inner && splits <= 1 && (4..=8).contains(&digits.len())).then_some(digits)
}

pub(super) struct Panel {
    kind: Isle,
    pub(super) pane: Pane,
    /// Ľavý horný roh voči docku v pixeloch.
    pub(super) at: (f32, f32),
    /// Programy a koľko berú.
    rows: Vec<(String, String, PathBuf)>,
    /// Ikony programov v riadkoch.
    pics: HashMap<PathBuf, Option<ID2D1Bitmap1>>,
    /// Čas procesora z minulého merania podľa programu.
    seen: Option<(Instant, ByProgram)>,
}

/// Koľko pamäte a času procesora zatiaľ zobral proces.
fn usage(pid: u32) -> (u64, u64) {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return (0, 0) };
        let mut m = PROCESS_MEMORY_COUNTERS::default();
        let ok = K32GetProcessMemoryInfo(h, &mut m, size_of_val(&m) as u32).as_bool();
        let (mut a, mut b, mut kernel, mut user) = Default::default();
        let times = GetProcessTimes(h, &mut a, &mut b, &mut kernel, &mut user).is_ok();
        _ = CloseHandle(h);
        let n = |t: FILETIME| (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64;
        (if ok { m.WorkingSetSize as u64 } else { 0 }, if times { n(kernel) + n(user) } else { 0 })
    }
}

/// Súčet po názve programu, lebo prehliadač má procesov desiatky. Cesta je kvôli ikone.
type ByProgram = HashMap<String, (u64, PathBuf)>;

fn by_program() -> (ByProgram, ByProgram) {
    let (mut mem, mut time) = (ByProgram::new(), ByProgram::new());
    for (pid, path) in crate::sources::processes() {
        let (m, t) = usage(pid);
        let name = mic::app_name(&path.to_string_lossy());
        mem.entry(name.clone()).or_insert_with(|| (0, path.clone())).0 += m;
        time.entry(name).or_insert_with(|| (0, path)).0 += t;
    }
    (mem, time)
}

/// Päť najväčších.
fn top<T: PartialOrd + Copy>(
    all: impl Iterator<Item = (String, T, PathBuf)>,
    show: impl Fn(T) -> String,
) -> Vec<(String, String, PathBuf)> {
    let mut all: Vec<_> = all.collect();
    all.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    all.into_iter().take(5).map(|(name, v, path)| (name, show(v), path)).collect()
}

/// Obsadená a celá pamäť v bajtoch.
pub fn memory() -> (u64, u64) {
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    _ = unsafe { GlobalMemoryStatusEx(&mut m) };
    (m.ullTotalPhys - m.ullAvailPhys, m.ullTotalPhys)
}

fn gigabytes(b: u64) -> String {
    let g = b as f64 / (1u64 << 30) as f64;
    if g >= 10.0 { format!("{g:.0} GB") } else { crate::lang::decimal(format!("{g:.1} GB")) }
}

/// Pevné disky: písmeno, voľné a celkové miesto.
fn disks() -> Vec<(char, u64, u64)> {
    let mask = unsafe { GetLogicalDrives() };
    (0..26)
        .filter(|i| mask & (1 << i) != 0)
        .filter_map(|i| {
            let letter = (b'A' + i) as char;
            let root = HSTRING::from(format!("{letter}:\\"));
            // 3 = pevný disk. Sieťový by pri výpadku kreslenie zasekol.
            if unsafe { GetDriveTypeW(&root) } != 3 {
                return None;
            }
            let (mut free, mut all) = (0, 0);
            let ok = unsafe { GetDiskFreeSpaceExW(&root, None, Some(&mut all), Some(&mut free)) }.is_ok();
            (ok && all > 0).then_some((letter, free, all))
        })
        .collect()
}

/// Krúžok zaplnený na `v`.
fn ring(p: &Painter, (cx, cy): (f32, f32), r: f32, width: f32, v: f32, c: Color) {
    let arc = |to: f32| {
        let n = (to * 48.0).ceil().max(1.0) as usize;
        (0..=n)
            .map(|i| {
                let a = (i as f32 / n as f32 * to - 0.25) * TAU;
                (cx + r * a.cos(), cy + r * a.sin())
            })
            .collect::<Vec<_>>()
    };
    p.line(&arc(1.0), width, fade(WHITE, 0.16));
    p.line(&arc(v.clamp(0.0, 1.0)), width, c);
}

fn spark(p: &Painter, trail: &[f32], r: Rect, c: Color) {
    let step = (r.right - r.left) / (TRAIL - 1) as f32;
    let from = r.right - step * trail.len().saturating_sub(1) as f32;
    let pts: Vec<_> = trail
        .iter()
        .enumerate()
        .map(|(i, v)| (from + step * i as f32, r.bottom - v.clamp(0.0, 1.0) * (r.bottom - r.top)))
        .collect();
    if pts.len() > 1 {
        p.line(&pts, 1.5, c);
    }
}

pub const TRAIL: usize = 30;
const AMBER: Color = rgb(0xf0b429);
/// Medzera medzi ostrovčekmi a od okraja obrazovky po bokoch.
const BETWEEN: f32 = 8.0;

impl Bar {
    pub(super) fn in_panel(&self, hwnd: HWND) -> bool {
        self.panel.as_ref().is_some_and(|p| p.pane.hwnd == hwnd)
    }

    /// Klik na ostrovček.
    pub(super) fn isle(&mut self, i: Isle) {
        match i {
            Isle::Disk | Isle::Mem | Isle::Cpu => {
                let same = self.panel.as_ref().is_some_and(|p| p.kind == i);
                self.panel = None;
                if !same {
                    self.open_panel(i);
                }
            }
            Isle::Code => {
                if let Some(c) = &self.info.code {
                    match crate::clips::copy_text(self.view, c) {
                        Ok(()) => self.copied = Some(c.clone()),
                        Err(e) => eprintln!("kód: {e:?}"),
                    }
                }
            }
            // To isté, čo skratka Ctrl+Alt+M.
            Isle::Mic => unsafe { _ = PostMessageW(Some(self.view), WM_HOTKEY, WPARAM(1), LPARAM(0)) },
            Isle::Status => press(&[VK_LWIN, VK_A]),
            Isle::Clock => press(calendar_keys(windows_build())),
            Isle::Clean => {
                self.panel = None;
                apps::launch("ms-settings:storagesense".into());
            }
        }
        self.dirty = true;
    }

    fn open_panel(&mut self, kind: Isle) {
        self.end_peek();
        // Grafiku má iba appka, okno preto vznikne až pri kreslení.
        self.wanted = Some(kind);
    }

    /// Nové meranie, kým je panel otvorený.
    pub fn measure(&mut self) {
        let Some(panel) = &mut self.panel else { return };
        match panel.kind {
            Isle::Mem => panel.rows = top(by_program().0.into_iter().map(|(n, (v, path))| (n, v, path)), gigabytes),
            Isle::Cpu => {
                let (now, times) = (Instant::now(), by_program().1);
                if let Some((then, old)) = &panel.seen {
                    let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
                    let span = now.duration_since(*then).as_secs_f64() * 1e7 * cores;
                    let used = times.iter().map(|(name, (t, path))| {
                        let before = old.get(name).map_or(*t, |o| o.0);
                        (name.clone(), t.saturating_sub(before) as f64 / span.max(1.0), path.clone())
                    });
                    panel.rows = top(used, |v| format!("{:.0} %", v * 100.0));
                }
                panel.seen = Some((now, times));
            }
            _ => {}
        }
        self.dirty = true;
    }

    pub(super) fn render_islands(&mut self, g: &Gfx, th: &Theme) -> Result<()> {
        let (k, mon) = (self.k, self.mon);
        let w = (mon.right - mon.left) as f32 / k;
        let t = self.depth();
        let (pw, ph) = (mon.right - mon.left, (t * k).round() as i32);
        self.at = (mon.left, mon.bottom - ph);
        self.main.surf.resize(pw as u32, ph as u32)?;
        self.start_glass(g, RECT { left: mon.left, top: mon.bottom - ph, right: mon.right, bottom: mon.bottom });
        unsafe {
            _ = SetWindowPos(self.main.hwnd, Some(HWND_TOPMOST), self.at.0, self.at.1, pw, ph, SWP_NOACTIVATE);
        }
        let disk = disks();
        let sys = std::env::var("SystemDrive").unwrap_or("C:".into());
        let home = disk.iter().find(|d| sys.starts_with(d.0)).copied();
        let info = &self.info;
        let off = (ISLE + LIFT + 16.0) * (1.0 - self.out.x);
        self.ui.hits.clear();
        self.ui.at = (0.0, 0.0, k);
        let ui = &mut self.ui;
        let p = self.main.surf.begin(g);
        p.place(0.0, 0.0, k);

        // Texty ako v návrhu: hodnota tučným, popis pri nej stlmený.
        let big = |s: &str| p.width(s, Font::Semibold, 14.0);
        let little = |s: &str| p.width(s, Font::Regular, 12.0);
        let free = home.map_or(String::new(), |d| gigabytes(d.1));
        let ram = format!("{:.0} %", info.ram * 100.0);
        let used = gigabytes(memory().0);
        let cpu = info.cpu.map_or("– %".into(), |c| format!("{:.0} %", c * 100.0));
        let time = format!("{}:{:02}", info.now.rem_euclid(crate::plan::DAY) / 60, info.now.rem_euclid(60));
        let day = info.now.div_euclid(crate::plan::DAY);
        let date = crate::lang::date("{0} {1}.", crate::plan::date(day), crate::plan::weekday(day));
        let code = info.code.as_ref().map(|c| {
            let (a, b) = c.split_at(c.len() / 2);
            format!("{a} {b}")
        });
        let temp = info.sky.map(|s| format!("{}°", s.0.round() as i32));

        // Šírky ostrovčekov: 14 z každej strany, medzi prvkami 8.
        let mut left = Vec::new();
        if home.is_some() {
            left.push((Isle::Disk, 66.0 + big(&free) + little(tr("voľné"))));
        }
        left.push((Isle::Mem, 66.0 + big(&ram) + little(&used)));
        left.push((Isle::Cpu, 106.0 + big("100 %")));
        let mut right = Vec::new();
        if let Some(c) = &code {
            right.push((Isle::Code, 60.0 + big(c) + little(tr("kopírovať"))));
        }
        if info.muted.is_some() {
            right.push((Isle::Mic, 48.0 + little(tr("mikrofón"))));
        }
        // Počasie, sieť a hlasitosť sú s hodinami v jednom ostrovčeku.
        let weather = temp.as_ref().map_or(0.0, |t| big(t) + 32.0);
        let clock = little(&date) + big(&time) + 8.0 + 14.0;
        right.push((Isle::Status, 14.0 + weather + 38.0 + 8.0 + clock));

        let join = self.look.join;
        let gap = if join { 0.0 } else { BETWEEN };
        let wide = |l: &[(Isle, f32)]| l.iter().map(|x| x.1 + gap).sum::<f32>();
        let n = self.items.len();
        let cell = cell(w - wide(&left) - wide(&right) - 2.0 * (BETWEEN + 10.0) - 2.0 * BETWEEN, n, 50.0);
        let apps = if n == 0 { 0.0 } else { cell * n as f32 - 6.0 + 20.0 };
        let total = wide(&left) + wide(&right) + apps;
        // Appky sú v strede obrazovky, kým tam na ne ostatné nenarazia.
        let mid = ((w - apps) / 2.0).min(w - BETWEEN - wide(&right) - apps).max(BETWEEN + wide(&left));
        let (mut x, apps_at, mut after) = match join {
            true => ((w - total) / 2.0, (w - total) / 2.0 + wide(&left), (w - total) / 2.0 + wide(&left) + apps),
            false => (BETWEEN, mid, w - BETWEEN - wide(&right) + gap),
        };

        let top = t - LIFT - ISLE + off;
        let bottom = top + ISLE;
        let cy = (top + bottom) / 2.0;
        let light = self.look.light;
        let color = accent(th, light);
        let mut lens = self.glass.as_mut().map(|x| &mut x.1);
        let mut drawn = Ok(());
        let mut parts = Vec::new();
        let mut pill = |p: &Painter, from: f32, to: f32, radius: f32| {
            let r = Rect { left: from, top, right: to, bottom };
            let px = Rect { left: from * k, top: top * k, right: to * k, bottom: bottom * k };
            let one = frosted(p, r, px, radius * th.round, k, th, light, false, lens.as_deref_mut());
            drawn = std::mem::replace(&mut drawn, Ok(())).and(one);
            // S miestom na tieň.
            parts.push([((from - 12.0) * k) as i32, ((top - 12.0).max(0.0) * k) as i32, ((to + 12.0) * k) as i32, ph]);
        };
        if join {
            pill(&p, (w - total) / 2.0, (w + total) / 2.0, 26.0);
        }
        let line = |at: f32| p.fill(rect(at, top + 1.0, 1.0, ISLE - 2.0), 0.0, fade(WHITE, 0.14));

        let shown = self.copied.as_ref() == info.code.as_ref();
        let open = self.panel.as_ref().map(|x| x.kind);
        let mut draw = |ui: &mut Ui, i: Isle, x: f32, wide: f32| {
            if !join {
                pill(&p, x, x + wide, ISLE / 2.0);
            } else if x > (w - total) / 2.0 + 1.0 {
                line(x);
            }
            let r = Rect { left: x, top, right: x + wide, bottom };
            let hot = ui.hot(r, Action::Bar(Slot::Isle(i)));
            if !join && open == Some(i) {
                p.stroke(r, ISLE / 2.0 * th.round, 1.0, color);
            } else if hot && i != Isle::Status {
                let inner = Rect { left: x + 3.0, top: top + 3.0, right: x + wide - 3.0, bottom: bottom - 3.0 };
                p.fill(inner, (ISLE / 2.0 - 3.0) * th.round, fade(WHITE, 0.07));
            }
            // Obdĺžnik vyšší než trojnásobok písma by text prilepil hore.
            let row = |from: f32| Rect { left: from, top: cy - 10.0, right: x + wide + 20.0, bottom: cy + 10.0 };
            let strong = |s: &str, at: f32| p.text(s, row(at), Font::Semibold, 14.0, Align::Left, WHITE);
            let weak = |s: &str, at: f32| p.text(s, row(at), Font::Regular, 12.0, Align::Left, fade(WHITE, 0.6));
            match i {
                Isle::Disk => {
                    if let Some((_, free_b, all)) = home {
                        ring(&p, (x + 25.0, cy), 8.25, 2.75, 1.0 - free_b as f32 / all as f32, color);
                    }
                    strong(&free, x + 44.0);
                    weak(tr("voľné"), x + 52.0 + big(&free));
                }
                Isle::Mem => {
                    ring(&p, (x + 25.0, cy), 8.25, 2.75, info.ram, AMBER);
                    strong(&ram, x + 44.0);
                    weak(&used, x + 52.0 + big(&ram));
                }
                Isle::Cpu => {
                    strong(&cpu, x + 14.0);
                    spark(&p, &info.trail, rect(x + wide - 84.0, cy - 8.0, 70.0, 16.0), color);
                }
                Isle::Code => {
                    let icon = if shown { icons::CHECK } else { icons::CLIPBOARD };
                    p.icon(icon, x + 22.0, cy, 16.0, 1.7, color);
                    let code = code.as_deref().unwrap_or_default();
                    strong(code, x + 38.0);
                    weak(tr("kopírovať"), x + 46.0 + big(code));
                }
                Isle::Mic => {
                    let muted = info.muted == Some(true);
                    let c = if muted { crate::panels::RED } else { rgb(0x3fcf6b) };
                    ring(&p, (x + 20.0, cy), 4.75, 2.5, 1.0, c);
                    weak(tr("mikrofón"), x + 34.0);
                }
                Isle::Status => {
                    let mut at = x + 14.0;
                    if let (Some((_, icon, c)), Some(temp)) = (info.sky, &temp) {
                        p.icon(icon, at + 9.0, cy, 18.0, 1.6, c);
                        strong(temp, at + 24.0);
                        at += weather;
                    }
                    p.icon(icons::WIFI, at + 8.0, cy, 16.0, 1.7, WHITE);
                    p.icon(icons::SPEAKER, at + 30.0, cy, 16.0, 1.7, WHITE);
                    let from = x + wide - clock;
                    weak(&date, from);
                    strong(&time, from + little(&date) + 8.0);
                    // Dátum a čas otvárajú kalendár, zvyšok rýchle nastavenia.
                    ui.hot(Rect { left: from - 4.0, ..r }, Action::Bar(Slot::Isle(Isle::Clock)));
                }
                Isle::Clock | Isle::Clean => {}
            }
        };
        for &(i, wide) in &left {
            draw(ui, i, x, wide);
            x += wide + gap;
        }
        for &(i, wide) in &right {
            draw(ui, i, after, wide);
            after += wide + gap;
        }

        if n > 0 {
            if !join {
                pill(&p, apps_at, apps_at + apps, ISLE / 2.0);
            } else {
                line(apps_at);
                line(apps_at + apps);
            }
            for (i, item) in self.items.iter().enumerate() {
                let from = apps_at + 10.0 + cell * i as f32;
                let size = (cell - 10.0).min(ICON);
                let r = rect(from + (cell - 6.0 - size) / 2.0, cy - size / 2.0, size, size);
                ui.hot(Rect { left: from - 3.0, top, right: from + cell - 3.0, bottom }, Action::Bar(Slot::App(i)));
                app_icon(&p, self.pics.get(&item.path), &item.name, r);
                let calls = item.wins.iter().any(|h| self.flash.contains(h));
                let front = item.wins.contains(&self.front);
                if calls || (self.look.dots && !item.wins.is_empty()) {
                    let c = match () {
                        _ if calls => crate::day::ORANGE,
                        _ if front => color,
                        _ => fade(WHITE, 0.6),
                    };
                    p.fill(rect(from + (cell - 6.0) / 2.0 - 7.0, bottom - 4.0, 14.0, 3.0), 1.5, c);
                }
            }
        }
        if self.out.x <= 0.0 && self.out.target <= 0.0 {
            parts.iter_mut().for_each(|r| r[1] = ph - STRIP);
        }
        drawn?;
        self.main.surf.end(self.out.moving() as u32)?;
        self.set_region(parts);
        Ok(())
    }

    pub(super) fn render_panel(&mut self, g: &Gfx, th: &Theme) -> Result<()> {
        if let Some(kind) = self.wanted.take() {
            let pane = Pane::new(g)?;
            let (rows, pics) = (Vec::new(), HashMap::new());
            self.panel = Some(Panel { kind, pane, at: (0.0, 0.0), rows, pics, seen: None });
            self.measure();
        }
        let (k, light) = (self.k, self.look.light);
        let Some(panel) = &mut self.panel else { return Ok(()) };
        let kind = panel.kind;
        let drives = if kind == Isle::Disk { disks() } else { Vec::new() };
        let w = 280.0;
        let h = match kind {
            Isle::Disk => 93.0 + 52.0 * drives.len() as f32,
            Isle::Mem => 280.0,
            _ => 268.0,
        };
        let (pw, ph) = ((w * k).ceil() as i32, (h * k).ceil() as i32);
        let mid = self.ui.hits.iter().find(|x| x.a == Action::Bar(Slot::Isle(kind)));
        let mid = mid.map_or(0.0, |x| (x.r.left + x.r.right) / 2.0 * k);
        let x = (self.at.0 + mid as i32 - pw / 2).min(self.mon.right - pw - 8).max(self.mon.left + 8);
        let y = self.mon.bottom - ((LIFT + ISLE + 12.0) * k) as i32 - ph;
        panel.at = ((x - self.at.0) as f32, (y - self.at.1) as f32);
        panel.pane.surf.resize(pw as u32, ph as u32)?;
        let info = &self.info;
        let ui = &mut self.ui;
        ui.at = (panel.at.0, panel.at.1, k);
        let p = panel.pane.surf.begin(g);
        p.place(0.0, 0.0, k);
        let all = rect(0.0, 0.0, w, h);
        p.wear(None);
        let tint = match () {
            _ if light && default_look(th, light) => rgb(0xf4f2f8),
            _ if default_look(th, light) => rgb(0x1d1b26),
            _ => th.bg,
        };
        p.fill(all, ROUND_L * th.round, fade(tint, 0.97));
        p.wear(Some(th));
        p.stroke(rect(0.5, 0.5, w - 1.0, h - 1.0), ROUND_L * th.round, 1.0, fade(WHITE, 0.14));
        let color = accent(th, light);
        let dim = fade(WHITE, 0.6);
        let title = |name: &str, side: &str| {
            let r = rect(14.0, 14.0, w - 28.0, 20.0);
            p.text(name, r, Font::Semibold, 14.0, Align::Left, WHITE);
            p.text(side, r, Font::Regular, 12.0, Align::Right, dim);
        };
        match kind {
            Isle::Disk => {
                title(tr("Disky"), "");
                for (i, (letter, free, all)) in drives.iter().enumerate() {
                    let y = 44.0 + 52.0 * i as f32;
                    let used = 1.0 - *free as f32 / *all as f32;
                    let r = rect(14.0, y + 5.0, w - 28.0, 20.0);
                    p.text(&format!("{} {letter}:", tr("Disk")), r, Font::Regular, 13.0, Align::Left, WHITE);
                    let left = crate::lang::tf("{} voľných", &[&gigabytes(*free)]);
                    p.text(&left, r, Font::Regular, 13.0, Align::Right, WHITE);
                    p.fill(rect(14.0, y + 32.0, w - 28.0, 6.0), 3.0, fade(WHITE, 0.14));
                    let c = if used > 0.9 { rgb(0xf0575c) } else { color };
                    p.fill(rect(14.0, y + 32.0, (w - 28.0) * used, 6.0), 3.0, c);
                }
                let b = rect(14.0, h - 49.0, w - 28.0, 35.0);
                let hot = ui.hot(b, Action::Bar(Slot::Isle(Isle::Clean)));
                p.fill(b, ROUND_M * th.round, fade(WHITE, if hot { 0.16 } else { 0.09 }));
                p.text(tr("Uvoľniť miesto"), b, Font::Regular, 13.0, Align::Center, WHITE);
            }
            _ => {
                let mem = kind == Isle::Mem;
                let (used, total) = memory();
                let side = if mem { format!("{} / {}", gigabytes(used), gigabytes(total)) } else { String::new() };
                title(if mem { tr("Pamäť") } else { tr("Procesor") }, &side);
                let v = if mem { info.ram } else { info.cpu.unwrap_or(0.0) };
                let big = format!("{:.0} %", v * 100.0);
                let list = if mem { 116.0 } else { 104.0 };
                if mem {
                    ring(&p, (41.0, 77.0), 20.25, 6.75, v, AMBER);
                    p.text(&big, rect(82.0, 57.0, 150.0, 40.0), Font::Semibold, 30.0, Align::Left, WHITE);
                } else {
                    p.text(&big, rect(14.0, 51.0, 96.0, 40.0), Font::Semibold, 30.0, Align::Left, WHITE);
                    spark(&p, &info.trail, rect(116.0, 56.0, 150.0, 30.0), color);
                }
                if panel.rows.is_empty() {
                    p.text(tr("Meriam…"), rect(14.0, list, w - 28.0, 30.0), Font::Regular, 13.0, Align::Left, dim);
                }
                for (i, (name, value, path)) in panel.rows.iter().enumerate() {
                    let r = rect(14.0, list + 30.0 * i as f32, w - 28.0, 30.0);
                    let pic = panel.pics.entry(path.clone()).or_insert_with(|| {
                        apps::icon(path).ok().and_then(|px| p.bitmap(apps::ICON, apps::ICON, &px).ok())
                    });
                    app_icon(&p, Some(pic), name, rect(14.0, r.top + 5.0, 20.0, 20.0));
                    let label = Rect { left: 44.0, right: r.right - 70.0, ..r };
                    p.text(name, label, Font::Regular, 13.0, Align::Left, WHITE);
                    p.text(value, r, Font::Regular, 13.0, Align::Right, WHITE);
                }
            }
        }
        panel.pane.surf.end(0)?;
        let show = SWP_NOACTIVATE | SWP_SHOWWINDOW;
        unsafe { SetWindowPos(panel.pane.hwnd, Some(HWND_TOPMOST), x, y, pw, ph, show) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_codes_are_offered() {
        for (s, want) in [("482913", Some("482913")), (" 482 913\n", Some("482913")), ("12-34", Some("1234"))] {
            assert_eq!(code_in(s).as_deref(), want, "{s}");
        }
        for s in ["123", "123456789", "+421 900 123", "1 2 3 4", "-12345", "a12345", "31.12.2026"] {
            assert_eq!(code_in(s), None, "{s}");
        }
    }
}
