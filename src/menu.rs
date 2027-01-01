//! Jednotná ponuka po pravom kliknutí. Štýl zdieľa aj správca súborov, okno pod kurzorom je pre ostatné miesta.
use crate::gfx::*;
use crate::theme::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

pub const ROW: f32 = 30.0;
pub const LINE: f32 = 9.0;
pub const HEAD_H: f32 = 24.0;
const WIDE: (f32, f32) = (220.0, 340.0);

#[derive(Default)]
pub struct Row {
    /// 0 = čiara.
    pub id: usize,
    pub text: String,
    pub icon: Option<&'static str>,
    pub key: &'static str,
    pub danger: bool,
    /// Nadpis, nedá sa naň kliknúť.
    pub head: bool,
}

impl Row {
    pub fn new(id: usize, icon: &'static str, text: impl Into<String>) -> Self {
        Self { id, icon: Some(icon), text: text.into(), ..Default::default() }
    }

    fn height(&self) -> f32 {
        match () {
            _ if self.head => HEAD_H,
            _ if self.id == 0 => LINE,
            _ => ROW,
        }
    }
}

/// Plocha ponuky.
pub fn frame(p: &Painter, r: Rect, th: &Theme) {
    let round = ROUND_M * th.round;
    p.wear(Some(th));
    p.fill(r, round, Color { a: 1.0, ..th.bg });
    p.fill(r, round, fade(WHITE, 0.05));
    p.stroke(r, round, 1.0, fade(WHITE, 0.16));
}

pub fn line(p: &Painter, r: Rect) {
    p.fill(rect(r.left + 14.0, r.top + 4.0, r.right - r.left - 28.0, 1.0), 0.0, fade(WHITE, 0.13));
}

/// Riadok v obdĺžniku `r`: ikona, názov a skratka.
#[allow(clippy::too_many_arguments)]
pub fn item(p: &Painter, r: Rect, icon: Option<&'static str>, text: &str, key: &str, on: bool, danger: bool, th: &Theme) {
    let c = rect(r.left + 5.0, r.top, r.right - r.left - 10.0, r.bottom - r.top);
    let red = crate::panels::RED;
    if on {
        p.fill(c, ROUND_S * th.round, fade(if danger { red } else { th.accent }, 0.32));
    }
    let ink = if danger && !on { red } else { fade(WHITE, 0.95) };
    let cy = (c.top + c.bottom) / 2.0;
    if let Some(i) = icon {
        p.icon(i, c.left + 17.0, cy, 15.0, 1.7, ink);
    }
    let used = if key.is_empty() { 0.0 } else { p.width(key, Font::Regular, 11.5) + 12.0 };
    let t = Rect { left: c.left + 34.0, right: c.right - 10.0, ..c };
    p.text(text, Rect { right: t.right - used, ..t }, Font::Regular, 13.0, Align::Left, ink);
    p.text(key, t, Font::Regular, 11.5, Align::Right, fade(WHITE, 0.5));
}

fn size(p: &Painter, rows: &[Row]) -> (f32, f32) {
    let wide = rows.iter().filter(|r| r.id != 0).map(|r| {
        let key = if r.key.is_empty() { 0.0 } else { p.width(r.key, Font::Regular, 11.5) + 20.0 };
        p.width(&r.text, Font::Regular, 13.0) + key + 64.0
    });
    let w = wide.fold(WIDE.0, f32::max).min(WIDE.1);
    (w.ceil(), rows.iter().map(Row::height).sum::<f32>() + 10.0)
}

fn paint(p: &Painter, rows: &[Row], (w, h): (f32, f32), sel: Option<usize>, th: &Theme) {
    frame(p, rect(0.5, 0.5, w - 1.0, h - 1.0), th);
    let mut y = 5.0;
    for (i, m) in rows.iter().enumerate() {
        let r = rect(0.0, y, w, m.height());
        if m.head {
            let t = Rect { left: 15.0, right: w - 12.0, ..r };
            p.text(&m.text, t, Font::Semibold, 11.5, Align::Left, fade(WHITE, 0.55));
        } else if m.id == 0 {
            line(p, r);
        } else {
            item(p, r, m.icon, &m.text, m.key, sel == Some(i), m.danger, th);
        }
        y += m.height();
    }
}

/// Riadok na výške `y`, na ktorý sa dá kliknúť.
fn at(rows: &[Row], y: f32) -> Option<usize> {
    let mut top = 5.0;
    rows.iter().position(|r| {
        let hit = y >= top && y < top + r.height();
        top += r.height();
        hit
    })
    .filter(|&i| rows[i].id != 0 && !rows[i].head)
}

/// Ďalší použiteľný riadok smerom `step`, dokola.
fn next(rows: &[Row], sel: Option<usize>, step: isize) -> Option<usize> {
    let n = rows.len() as isize;
    let from = sel.map_or(if step > 0 { -1 } else { n }, |s| s as isize);
    (1..=n).map(|d| (from + d * step).rem_euclid(n) as usize).find(|&i| rows[i].id != 0 && !rows[i].head)
}

/// Kto kreslí, požičia grafiku a tému. Ponuka beží mimo appky, aby tá medzitým dostávala správy.
pub type Lend<'a> = &'a dyn Fn(&mut dyn FnMut(&Gfx, &Theme));

extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(h, m, w, l) }
}

/// Ponuka pri kurzore. Vráti `id` vybraného riadku, 0 = nič.
pub fn popup(owner: HWND, rows: &[Row], lend: Lend) -> usize {
    if rows.is_empty() {
        return 0;
    }
    unsafe {
        let Ok(inst) = GetModuleHandleW(None) else { return 0 };
        let class = w!("OstroPonuka");
        let c = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: inst.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        // Druhá registrácia iba zlyhá.
        RegisterClassW(&c);
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP;
        let Ok(hwnd) = CreateWindowExW(
            ex,
            class,
            None,
            WS_POPUP,
            p.x,
            p.y,
            8,
            8,
            Some(owner),
            None,
            Some(inst.into()),
            None,
        ) else {
            return 0;
        };
        let k = GetDpiForWindow(hwnd) as f32 / 96.0;
        let mut surf = None;
        let mut dim = (0.0, 0.0);
        lend(&mut |g, _| {
            surf = Surface::new(g, hwnd, 8, 8).ok();
            if let Some(s) = &surf {
                dim = size(&s.painter(g), rows);
            }
        });
        let picked = surf.map_or(0, |mut surf| {
            let (w, h) = ((dim.0 * k).ceil() as i32, (dim.1 * k).ceil() as i32);
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            _ = GetMonitorInfoW(MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST), &mut mi);
            let m = mi.rcMonitor;
            let x = if p.x + w > m.right { p.x - w } else { p.x }.max(m.left);
            let y = if p.y + h > m.bottom { p.y - h } else { p.y }.max(m.top);
            if surf.resize(w as u32, h as u32).is_err() {
                return 0;
            }
            let draw = |sel| {
                lend(&mut |g, th| {
                    {
                        let painter = surf.begin(g);
                        painter.place(0.0, 0.0, k);
                        paint(&painter, rows, dim, sel, th);
                    }
                    if let Err(e) = surf.end(0) {
                        eprintln!("ponuka: {e:?}");
                    }
                })
            };
            draw(None);
            _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_SHOWWINDOW);
            _ = SetForegroundWindow(hwnd);
            SetCapture(hwnd);
            SetTimer(Some(hwnd), 1, 100, None);
            run(hwnd, rows, k, draw)
        });
        _ = ReleaseCapture();
        _ = DestroyWindow(hwnd);
        picked
    }
}

unsafe fn run(hwnd: HWND, rows: &[Row], k: f32, mut draw: impl FnMut(Option<usize>)) -> usize {
    let mut sel = None;
    // Bez popredia (Windows ho niekedy nedá) sa ponuka zavrie až klikom vedľa.
    let mut focused = false;
    let mut m = MSG::default();
    unsafe {
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            if m.hwnd == hwnd {
                let (x, y) = ((m.lParam.0 & 0xffff) as i16 as f32, (m.lParam.0 >> 16) as i16 as f32);
                let mut r = RECT::default();
                _ = GetClientRect(hwnd, &mut r);
                let inside = x >= 0.0 && y >= 0.0 && x < r.right as f32 && y < r.bottom as f32;
                let was = sel;
                match m.message {
                    WM_MOUSEMOVE => sel = if inside { at(rows, y / k) } else { None },
                    WM_LBUTTONUP | WM_RBUTTONUP if inside => {
                        if let Some(i) = at(rows, y / k) {
                            return rows[i].id;
                        }
                    }
                    WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN if !inside => return 0,
                    WM_KEYDOWN => match VIRTUAL_KEY(m.wParam.0 as u16) {
                        VK_ESCAPE => return 0,
                        VK_UP => sel = next(rows, sel, -1),
                        VK_DOWN => sel = next(rows, sel, 1),
                        VK_RETURN => return sel.map_or(0, |i| rows[i].id),
                        _ => {}
                    },
                    WM_TIMER => {
                        let front = GetForegroundWindow() == hwnd;
                        let down = [VK_LBUTTON, VK_RBUTTON].iter().any(|b| GetAsyncKeyState(b.0 as i32) < 0);
                        let mut at_now = POINT::default();
                        _ = GetCursorPos(&mut at_now);
                        if (focused && !front) || (!front && down && WindowFromPoint(at_now) != hwnd) {
                            return 0;
                        }
                        focused |= front;
                    }
                    _ => {}
                }
                if sel != was {
                    draw(sel);
                }
                continue;
            }
            _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        // Koniec appky patrí hlavnej slučke.
        PostQuitMessage(m.wParam.0 as i32);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_and_heads_are_skipped() {
        let row = |id, head| Row { id, head, ..Default::default() };
        let rows = [row(9, true), row(1, false), row(0, false), row(2, false)];
        assert_eq!(next(&rows, None, 1), Some(1));
        assert_eq!(next(&rows, Some(1), 1), Some(3));
        assert_eq!(next(&rows, Some(1), -1), Some(3));
        assert_eq!(at(&rows, 10.0), None);
        assert_eq!(at(&rows, 5.0 + HEAD_H + 1.0), Some(1));
        assert_eq!(at(&rows, 5.0 + HEAD_H + ROW + 2.0), None);
    }

    /// Na chvíľu ukáže ponuku pri kurzore, odfotí ju do dočasného priečinka a zavrie.
    #[test]
    #[ignore]
    fn pc_menu_preview() {
        use crate::icons;
        use windows::core::w;
        unsafe {
            let g = Gfx::new(false).unwrap();
            let owner = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), None, WS_POPUP, 0, 0, 1, 1, None, None, None, None);
            let rows = [
                Row { head: true, id: 9, text: "Nedávne".into(), ..Default::default() },
                Row::new(1, icons::PAGE, "obhajoba.md"),
                Row::default(),
                Row { key: "Ctrl+C", ..Row::new(2, icons::CLIPBOARD, "Kopírovať") },
                Row::new(3, icons::PIN, "Odobrať z docku"),
                Row { danger: true, ..Row::new(4, icons::CLOSE, "Zavrieť okno") },
            ];
            let light = std::env::var("MENU_LIGHT").is_ok();
            let mut s = crate::settings::Settings::default();
            s.skin.light = light;
            let th = s.theme();
            let shot = std::thread::spawn(move || {
                let found = (0..300).find_map(|_| {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                    FindWindowW(w!("OstroPonuka"), None).ok().filter(|h| IsWindowVisible(*h).as_bool())
                });
                let Some(h) = found else { return println!("ponuka sa neukázala") };
                std::thread::sleep(std::time::Duration::from_millis(60));
                let mut r = RECT::default();
                GetWindowRect(h, &mut r).unwrap();
                use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
                _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                let wic = crate::picture::factory().unwrap();
                crate::taskbar::shoot(&wic, "menu", r);
                _ = PostMessageW(Some(h), WM_KEYDOWN, WPARAM(VK_ESCAPE.0 as usize), LPARAM(0));
            });
            assert_eq!(popup(owner.unwrap(), &rows, &|f| f(&g, &th)), 0);
            shot.join().unwrap();
        }
    }
}
