//! Stránka „Tento počítač“: disky, priečinky používateľa a súhrn o počítači. Prekryje panely, pod ňou sa nič nemení.
use super::{Act, Manager};
use crate::browse::size;
use crate::card::Ui;
use crate::gfx::*;
use crate::icons;
use crate::lang::{tf, tr};
use crate::manager_ui::hot;
use crate::theme::*;
use std::cell::Cell;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::System::SystemInformation::{GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::core::HSTRING;

const CARD: f32 = 76.0;
const TILE: f32 = 40.0;
const GAP: f32 = 8.0;

pub struct Pc {
    /// Vybraná dlaždica klávesnicou: najprv disky, potom priečinky.
    sel: usize,
    scroll: f32,
    /// Koľko sa dá posunúť, zistí kreslenie.
    most: Cell<f32>,
    name: String,
    /// Štítok a hodnota.
    about: Vec<(&'static str, String)>,
}

fn registry(key: &str, value: &str) -> Option<String> {
    let mut buf = [0u16; 128];
    let mut n = size_of_val(&buf) as u32;
    let r = unsafe {
        let (key, value) = (HSTRING::from(key), HSTRING::from(value));
        let to = Some(buf.as_mut_ptr().cast());
        RegGetValueW(HKEY_LOCAL_MACHINE, &key, &value, RRF_RT_REG_SZ, None, to, Some(&mut n))
    };
    let text = String::from_utf16_lossy(&buf[..buf.iter().position(|c| *c == 0).unwrap_or(0)]);
    (r.is_ok() && !text.trim().is_empty()).then(|| text.trim().to_string())
}

fn about() -> Vec<(&'static str, String)> {
    let mut all = Vec::new();
    let build = registry(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", "CurrentBuild").unwrap_or_default();
    if let Ok(n) = build.parse::<u32>() {
        all.push(("Windows", format!("{} (build {n})", if n >= 22000 { 11 } else { 10 })));
    }
    if let Some(cpu) = registry(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", "ProcessorNameString") {
        all.push((tr("Procesor"), cpu));
    }
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    if unsafe { GlobalMemoryStatusEx(&mut m) }.is_ok() {
        let used = m.ullTotalPhys - m.ullAvailPhys;
        all.push((tr("Pamäť"), tf("Obsadené {} z {}", &[&size(used), &size(m.ullTotalPhys)])));
    }
    let mut p = SYSTEM_POWER_STATUS::default();
    // 128 = bez batérie, 255 = nevie sa.
    if unsafe { GetSystemPowerStatus(&mut p) }.is_ok() && p.BatteryFlag & 128 == 0 && p.BatteryLifePercent <= 100 {
        all.push((tr("Batéria"), format!("{} %", p.BatteryLifePercent)));
    }
    let min = unsafe { GetTickCount64() } / 60_000;
    all.push((tr("Beží od zapnutia"), tf("{} d {} h {} min", &[&(min / 1440), &(min / 60 % 24), &(min % 60)])));
    all
}

impl Manager {
    pub fn show_pc(&mut self) {
        (self.popup, self.edit) = (None, None);
        let name = std::env::var("COMPUTERNAME").unwrap_or_default();
        self.pc = Some(Pc { sel: 0, scroll: 0.0, most: Cell::new(0.0), name, about: about() });
        self.read_drives();
        self.dirty = true;
    }

    fn pc_tiles(&self) -> Vec<Act> {
        let drives = (0..self.drives.len()).map(Act::Drive);
        drives.chain((0..self.known.len()).map(Act::Known)).collect()
    }

    /// Kým je stránka otvorená, klávesy neprejdú na zoznam pod ňou.
    pub(super) fn pc_key(&mut self, key: VIRTUAL_KEY, ctrl: bool) -> bool {
        let tiles = self.pc_tiles();
        let Some(pc) = &mut self.pc else { return false };
        let n = tiles.len().max(1);
        match key {
            VK_ESCAPE | VK_BACK => self.pc = None,
            VK_RIGHT | VK_DOWN | VK_TAB => pc.sel = (pc.sel + 1) % n,
            VK_LEFT | VK_UP => pc.sel = (pc.sel + n - 1) % n,
            VK_RETURN => {
                if let Some(a) = tiles.get(pc.sel) {
                    self.act(*a);
                }
            }
            VK_P if ctrl => return false,
            VK_F4 => return false,
            _ => {}
        }
        true
    }

    pub(super) fn pc_wheel(&mut self, delta: f32) {
        if let Some(pc) = &mut self.pc {
            pc.scroll = (pc.scroll - delta / 120.0 * 60.0).clamp(0.0, pc.most.get());
            self.dirty = true;
        }
    }

    pub fn draw_pc(&self, p: &Painter, ui: &mut Ui, area: Rect) {
        let Some(pc) = &self.pc else { return };
        let round = ROUND_M * self.th.round;
        p.fill(area, ROUND_M * self.th.round, fade(WHITE, 0.05));
        let (left, w) = (area.left + 20.0, area.right - area.left - 40.0);
        let chosen = self.pc_tiles().get(pc.sel).copied();
        p.crop(area, || {
            let mut y = area.top + 16.0 - pc.scroll;
            // Čo je mimo stránky, sa nedá ani stlačiť.
            let mut card = |r: Rect, a: Act| {
                let seen = Rect { top: r.top.max(area.top), bottom: r.bottom.min(area.bottom), ..r };
                let over = seen.bottom > seen.top && hot(ui, seen, a);
                p.fill(r, round, fade(WHITE, if over { 0.13 } else { 0.07 }));
                if chosen == Some(a) {
                    p.stroke(r, round, 1.5, self.th.accent);
                }
            };
            let text = |s: &str, x: f32, y: f32, w: f32, font, px, alpha| {
                p.text(s, rect(x, y, w, px + 8.0), font, px, Align::Left, fade(WHITE, alpha));
            };
            text(tr("Tento počítač"), left, y, w, Font::Semibold, 22.0, 1.0);
            y += 32.0;
            text(&pc.name, left, y, w, Font::Regular, 13.0, 0.6);
            y += 32.0;

            text(tr("Disky"), left, y, w, Font::Semibold, 14.0, 0.8);
            let (free, total) = self.drives.iter().fold((0, 0), |s, d| (s.0 + d.free, s.1 + d.total));
            let sum = tf("Spolu voľných {} z {}", &[&size(free), &size(total)]);
            p.text(&sum, rect(left, y, w, 22.0), Font::Regular, 12.5, Align::Right, fade(WHITE, 0.6));
            y += 28.0;
            let across = ((w + GAP) / 268.0).floor().max(1.0) as usize;
            let cw = (w + GAP) / across as f32 - GAP;
            for (i, d) in self.drives.iter().enumerate() {
                let (x, top) = (left + (cw + GAP) * (i % across) as f32, y + (CARD + GAP) * (i / across) as f32);
                card(rect(x, top, cw, CARD), Act::Drive(i));
                p.icon(icons::DRIVE, x + 26.0, top + CARD / 2.0, 26.0, 1.6, self.th.accent);
                text(&d.name, x + 50.0, top + 9.0, cw - 62.0, Font::Semibold, 13.5, 0.95);
                let bar = rect(x + 50.0, top + 36.0, cw - 64.0, 6.0);
                p.fill(bar, 3.0, fade(WHITE, 0.14));
                let used = 1.0 - d.free as f32 / d.total.max(1) as f32;
                let c = if used > 0.9 { rgb(0xe5484d) } else { self.th.accent };
                p.fill(Rect { right: bar.left + (bar.right - bar.left) * used, ..bar }, 3.0, c);
                let left_free = tf("Voľných {} z {}", &[&size(d.free), &size(d.total)]);
                text(&left_free, x + 50.0, top + 49.0, cw - 62.0, Font::Regular, 12.0, 0.6);
            }
            y += (CARD + GAP) * self.drives.len().div_ceil(across) as f32 + 14.0;

            text(tr("Priečinky"), left, y, w, Font::Semibold, 14.0, 0.8);
            y += 28.0;
            let across = ((w + GAP) / 168.0).floor().max(1.0) as usize;
            let tw = (w + GAP) / across as f32 - GAP;
            for (i, k) in self.known.iter().enumerate() {
                let (x, top) = (left + (tw + GAP) * (i % across) as f32, y + (TILE + GAP) * (i / across) as f32);
                card(rect(x, top, tw, TILE), Act::Known(i));
                p.icon(k.2, x + 20.0, top + TILE / 2.0, 18.0, 1.7, fade(WHITE, 0.8));
                text(tr(k.1), x + 38.0, top + 10.0, tw - 46.0, Font::Regular, 13.0, 0.92);
            }
            y += (TILE + GAP) * self.known.len().div_ceil(across) as f32 + 14.0;

            text(tr("Počítač"), left, y, w, Font::Semibold, 14.0, 0.8);
            y += 28.0;
            for (label, value) in &pc.about {
                text(label, left, y, 150.0, Font::Regular, 13.0, 0.55);
                text(value, left + 160.0, y, w - 160.0, Font::Regular, 13.0, 0.92);
                y += 24.0;
            }
            pc.most.set((y + pc.scroll + 12.0 - area.bottom).max(0.0));
        });
    }
}
