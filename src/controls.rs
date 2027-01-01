//! Rýchle ovládanie. Monitor aj rádiá odpovedajú pomaly, preto beží na vlastnom vlákne,
//! ktoré existuje iba kým je otvorená stránka Ovládanie.
use std::mem::discriminant;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows::Devices::Radios::{Radio, RadioKind, RadioState};
use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::core::{GUID, HRESULT, HSTRING, IUnknown, PCWSTR, PWSTR, Result, interface, w};

/// `None` = toto zariadenie danú vec nemá alebo ju Windows nedovolí zmeniť.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct State {
    pub wifi: Option<bool>,
    pub bluetooth: Option<bool>,
    pub night: Option<bool>,
    /// Sila nočného svetla, 1 je najteplejšia.
    pub warm: Option<f32>,
    pub airplane: Option<bool>,
    /// Šetrič energie.
    pub saver: Option<bool>,
    pub hotspot: Option<bool>,
    /// Režim Nerušiť.
    pub quiet: Option<bool>,
    /// 0 úspora, 1 vyvážený, 2 výkon.
    pub power: Option<usize>,
    pub bright: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cmd {
    Refresh,
    Wifi(bool),
    Bluetooth(bool),
    Night(bool),
    Warm(f32),
    Airplane(bool),
    Saver(bool),
    Hotspot(bool),
    Quiet(bool),
    Power(usize),
    Bright(f32),
}

impl State {
    /// Ukáže zmenu hneď, skutočný stav príde z vlákna o chvíľu.
    pub fn expect(&mut self, c: Cmd) {
        match c {
            Cmd::Refresh => {}
            Cmd::Wifi(on) => self.wifi = Some(on),
            Cmd::Bluetooth(on) => self.bluetooth = Some(on),
            Cmd::Night(on) => self.night = Some(on),
            Cmd::Warm(x) => self.warm = Some(x),
            Cmd::Airplane(on) => self.airplane = Some(on),
            Cmd::Saver(on) => self.saver = Some(on),
            Cmd::Hotspot(on) => self.hotspot = Some(on),
            Cmd::Quiet(on) => self.quiet = Some(on),
            Cmd::Power(i) => self.power = Some(i),
            Cmd::Bright(x) => self.bright = Some(x),
        }
    }
}

pub struct Controls {
    tx: Sender<Cmd>,
    out: Arc<Mutex<Option<State>>>,
}

impl Controls {
    pub fn start(mon: HMONITOR, notify: HWND, message: u32) -> Self {
        let (tx, rx) = channel();
        let out = Arc::new(Mutex::new(None));
        let (to, mon, hwnd) = (out.clone(), mon.0 as isize, notify.0 as isize);
        std::thread::spawn(move || {
            unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
            work(rx, HMONITOR(mon as _), |s| {
                *to.lock().unwrap() = Some(s);
                unsafe { _ = PostMessageW(Some(HWND(hwnd as _)), message, WPARAM(0), LPARAM(0)) };
            });
        });
        let _ = tx.send(Cmd::Refresh);
        Self { tx, out }
    }

    pub fn send(&self, c: Cmd) {
        let _ = self.tx.send(c);
    }

    pub fn take(&self) -> Option<State> {
        self.out.lock().unwrap().take()
    }
}

fn is_slider(c: &Cmd) -> bool {
    matches!(c, Cmd::Bright(_) | Cmd::Warm(_))
}

/// Pri ťahaní posuvníka príde viac hodnôt, než monitor stihne. Platí posledná.
fn squash(mut list: Vec<Cmd>) -> Vec<Cmd> {
    let last = [Cmd::Bright(0.0), Cmd::Warm(0.0)].map(|s| list.iter().rposition(|c| discriminant(c) == discriminant(&s)));
    let mut i = 0;
    list.retain(|c| {
        i += 1;
        !is_slider(c) || last.contains(&Some(i - 1))
    });
    list
}

fn work(rx: Receiver<Cmd>, mon: HMONITOR, tell: impl Fn(State)) {
    while let Ok(first) = rx.recv() {
        let list = squash(std::iter::once(first).chain(rx.try_iter()).collect());
        for &c in &list {
            let r = match c {
                Cmd::Refresh => Ok(()),
                Cmd::Wifi(on) => radio_set(RadioKind::WiFi, on),
                Cmd::Bluetooth(on) => radio_set(RadioKind::Bluetooth, on),
                Cmd::Night(on) => night::set(on),
                Cmd::Warm(x) => night::set_warm(x),
                Cmd::Airplane(on) => airplane::set(on),
                Cmd::Saver(on) => saver::set(on),
                Cmd::Hotspot(on) => crate::quick::hotspot::set(on),
                Cmd::Quiet(on) => quiet::set(on),
                Cmd::Power(i) => power::set(i),
                Cmd::Bright(x) => bright::set(mon, x),
            };
            if let Err(e) = r {
                eprintln!("ovládanie {c:?}: {e:?}");
            }
        }
        // Počas ťahania posuvníka netreba zakaždým zisťovať všetko ostatné.
        if !list.iter().all(is_slider) {
            tell(read(mon));
        }
    }
}

fn read(mon: HMONITOR) -> State {
    State {
        wifi: radio(RadioKind::WiFi).ok().and_then(|r| is_on(&r)),
        bluetooth: radio(RadioKind::Bluetooth).ok().and_then(|r| is_on(&r)),
        night: night::get(),
        warm: night::warm(),
        airplane: airplane::get(),
        saver: saver::get(),
        hotspot: crate::quick::hotspot::get(),
        quiet: quiet::get().ok(),
        power: power::get(),
        bright: bright::get(mon),
    }
}

fn radio(kind: RadioKind) -> Result<Radio> {
    for r in Radio::GetRadiosAsync()?.join()? {
        if r.Kind()? == kind {
            return Ok(r);
        }
    }
    Err(E_NOTIMPL.into())
}

fn is_on(r: &Radio) -> Option<bool> {
    match r.State().ok()? {
        RadioState::On => Some(true),
        RadioState::Off => Some(false),
        // Vypnuté spínačom na notebooku alebo zakázané správcom.
        _ => None,
    }
}

fn radio_set(kind: RadioKind, on: bool) -> Result<()> {
    radio(kind)?.SetStateAsync(if on { RadioState::On } else { RadioState::Off })?.join()?;
    Ok(())
}

/// Režim v lietadle nemá verejné rozhranie, toto používa samotný panel Windows.
mod airplane {
    use super::*;

    #[interface("db3afbfb-08e6-46c6-aa70-bf9a34c30ab7")]
    unsafe trait IRadioManager: IUnknown {
        fn is_supported(&self, out: *mut u32) -> HRESULT;
        fn instances(&self, out: *mut *mut std::ffi::c_void) -> HRESULT;
        fn state(&self, radios: *mut i32, other: *mut i32, reason: *mut i32) -> HRESULT;
        fn set_state(&self, radios: i32) -> HRESULT;
    }

    const CLASS: GUID = GUID::from_u128(0x581333f6_28db_41be_bc7a_ff201f12f3f6);

    fn manager() -> Result<IRadioManager> {
        unsafe { CoCreateInstance(&CLASS, None, CLSCTX_ALL) }
    }

    pub fn get() -> Option<bool> {
        let (mut radios, mut other, mut reason) = (0, 0, 0);
        unsafe { manager().ok()?.state(&mut radios, &mut other, &mut reason).ok().ok()? };
        Some(radios == 0)
    }

    pub fn set(on: bool) -> Result<()> {
        unsafe { manager()?.set_state(!on as i32).ok()? };
        // Rádiá sa prepínajú postupne, stav sa číta až potom.
        std::thread::sleep(Duration::from_millis(700));
        Ok(())
    }
}

/// Šetrič energie. Zapínajú ho tak aj Nastavenia Windows, verejné rozhranie naň nie je.
mod saver {
    use super::*;
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

    #[link(name = "ntdll", kind = "raw-dylib")]
    unsafe extern "system" {
        fn NtQueryWnfStateData(name: *const u64, kind: usize, scope: usize, stamp: *mut u32, data: *mut u32, size: *mut u32) -> i32;
        fn NtUpdateWnfStateData(name: *const u64, data: *const u32, size: u32, kind: usize, scope: usize, stamp: u32, check: u32) -> i32;
    }

    /// 1 zapnuté, 2 vypnuté.
    const CHOICE: u64 = 0x41c6013da3bc3075;

    pub fn get() -> Option<bool> {
        let (mut stamp, mut v, mut size) = (0, 0, 4);
        let r = unsafe { NtQueryWnfStateData(&CHOICE, 0, 0, &mut stamp, &mut v, &mut size) };
        let mut s = SYSTEM_POWER_STATUS::default();
        // Pri slabej batérii sa zapne aj sám.
        let auto = unsafe { GetSystemPowerStatus(&mut s) }.is_ok() && s.SystemStatusFlag == 1;
        (r == 0 && size == 4).then_some(v == 1 || auto)
    }

    pub fn set(on: bool) -> Result<()> {
        let v = if on { 1 } else { 2 };
        NTSTATUS(unsafe { NtUpdateWnfStateData(&CHOICE, &v, 4, 0, 0, 0, 0) }).ok()
    }
}

mod power {
    use super::*;

    #[link(name = "powrprof", kind = "raw-dylib")]
    unsafe extern "system" {
        fn PowerGetEffectiveOverlayScheme(out: *mut GUID) -> u32;
        fn PowerSetActiveOverlayScheme(scheme: GUID) -> u32;
    }

    const MODES: [GUID; 3] = [
        GUID::from_u128(0x961cc777_2547_4f9d_8174_7d86181b8a7a),
        GUID::zeroed(),
        GUID::from_u128(0xded574b5_45a0_4f42_8737_46345c09c238),
    ];

    pub fn get() -> Option<usize> {
        let mut g = GUID::zeroed();
        let ok = unsafe { PowerGetEffectiveOverlayScheme(&mut g) } == 0;
        MODES.iter().position(|m| ok && *m == g)
    }

    pub fn set(i: usize) -> Result<()> {
        WIN32_ERROR(unsafe { PowerSetActiveOverlayScheme(MODES[i]) }).ok()
    }
}

mod bright {
    use super::*;

    /// Externý monitor sa ovláda cez kábel (DDC/CI), displej notebooku cez ovládač.
    fn monitor<T>(mon: HMONITOR, f: impl FnOnce(HANDLE) -> Option<T>) -> Option<T> {
        unsafe {
            let mut m = [PHYSICAL_MONITOR::default()];
            GetPhysicalMonitorsFromHMONITOR(mon, &mut m).ok()?;
            let r = f(m[0].hPhysicalMonitor);
            let _ = DestroyPhysicalMonitors(&m);
            r
        }
    }

    fn range(h: HANDLE) -> Option<(u32, u32, u32)> {
        let (mut min, mut now, mut max) = (0, 0, 0);
        let ok = unsafe { GetMonitorBrightness(h, &mut min, &mut now, &mut max) } != 0;
        (ok && max > min).then_some((min, now, max))
    }

    fn lcd<T>(f: impl FnOnce(HANDLE) -> Result<T>) -> Result<T> {
        unsafe {
            let share = FILE_SHARE_READ | FILE_SHARE_WRITE;
            let h = CreateFileW(w!("\\\\.\\LCD"), 0, share, None, OPEN_EXISTING, Default::default(), None)?;
            let r = f(h);
            let _ = CloseHandle(h);
            r
        }
    }

    pub fn get(mon: HMONITOR) -> Option<f32> {
        if let Some((min, now, max)) = monitor(mon, range) {
            return Some(now.saturating_sub(min) as f32 / (max - min) as f32);
        }
        // Režim napájania, jas zo siete, jas z batérie.
        let mut b = [0u8; 3];
        let out = Some(b.as_mut_ptr().cast());
        lcd(|h| unsafe {
            DeviceIoControl(h, IOCTL_VIDEO_QUERY_DISPLAY_BRIGHTNESS, None, 0, out, 3, Some(&mut 0), None)
        })
        .ok()?;
        Some(b[if b[0] == 2 { 1 } else { 2 }] as f32 / 100.0)
    }

    pub fn set(mon: HMONITOR, x: f32) -> Result<()> {
        let x = x.clamp(0.0, 1.0);
        let done = monitor(mon, |h| {
            let (min, _, max) = range(h)?;
            let v = min + ((max - min) as f32 * x).round() as u32;
            (unsafe { SetMonitorBrightness(h, v) } != 0).then_some(())
        });
        if done.is_some() {
            return Ok(());
        }
        let v = (x * 100.0).round() as u8;
        let b = [3u8, v, v];
        lcd(|h| unsafe {
            DeviceIoControl(
                h,
                IOCTL_VIDEO_SET_DISPLAY_BRIGHTNESS,
                Some(b.as_ptr().cast()),
                3,
                None,
                0,
                Some(&mut 0),
                None,
            )
        })
    }
}

pub fn do_not_disturb() -> bool {
    quiet::get().unwrap_or(false)
}

/// Nerušiť nemá verejné rozhranie, toto používa samotný panel Windows.
mod quiet {
    use super::*;

    #[interface("6bff4732-81ec-4ffb-ae67-b6c1bc29631f")]
    unsafe trait IQuietHoursSettings: IUnknown {
        fn profile(&self, out: *mut PWSTR) -> HRESULT;
        fn set_profile(&self, id: PCWSTR) -> HRESULT;
    }

    const CLASS: GUID = GUID::from_u128(0xf53321fa_34f8_4b7f_b9a3_361877cb94cf);

    fn settings() -> Result<IQuietHoursSettings> {
        unsafe { CoCreateInstance(&CLASS, None, CLSCTX_LOCAL_SERVER | CLSCTX_INPROC_SERVER) }
    }

    pub fn get() -> Result<bool> {
        unsafe {
            let mut p = PWSTR::null();
            settings()?.profile(&mut p).ok()?;
            if p.is_null() {
                return Err(E_POINTER.into());
            }
            let id = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0.cast()));
            Ok(!id.ends_with(".Unrestricted"))
        }
    }

    pub fn set(on: bool) -> Result<()> {
        let id = if on {
            w!("Microsoft.QuietHoursProfile.PriorityOnly")
        } else {
            w!("Microsoft.QuietHoursProfile.Unrestricted")
        };
        unsafe { settings()?.set_profile(id).ok() }
    }
}

/// Nočné svetlo nemá žiadne rozhranie, stav je zapísaný v registri. Zmení sa iba zápis, ktorému rozumieme celému.
mod night {
    use super::*;

    const STORE: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\CloudStore\\Store\\DefaultAccount\\Current";
    const NAME: &str = "windows.data.bluelightreduction.bluelightreductionstate";
    const SETTINGS: &str = "windows.data.bluelightreduction.settings";
    /// Teplota farieb na koncoch posuvníka v Nastaveniach Windows.
    const KELVIN: (f32, f32) = (6500.0, 1200.0);

    /// Spoločný záznam a pri novšom Windows aj záznamy pre jednotlivé zariadenia. Ktorý z nich Windows číta,
    /// závisí od zostavy, preto sa zapisuje do všetkých a platí naposledy zmenený.
    fn keys(name: &str) -> Vec<HSTRING> {
        let mut found = vec![HSTRING::from(format!("{STORE}\\default${name}\\{name}"))];
        super::subkeys(HKEY_CURRENT_USER, &HSTRING::from(STORE), |k| {
            if k.ends_with(&format!("${name}perdevice")) {
                found.push(HSTRING::from(format!("{STORE}\\{k}\\{name}perdevice")));
            }
        });
        found
    }

    fn load(key: &HSTRING) -> Option<Vec<u8>> {
        let mut n = 0;
        unsafe {
            let q =
                |p, n: &mut u32| RegGetValueW(HKEY_CURRENT_USER, key, w!("Data"), RRF_RT_REG_BINARY, None, p, Some(n));
            q(None, &mut n).ok().ok()?;
            let mut b = vec![0u8; n as usize];
            q(Some(b.as_mut_ptr().cast()), &mut n).ok().ok()?;
            b.truncate(n as usize);
            Some(b)
        }
    }

    const HEAD: [u8; 10] = [0x43, 0x42, 1, 0, 0x0a, 2, 1, 0, 0x2a, 6];
    /// Časová značka má 5 bajtov, za ňou je dĺžka vnútorného záznamu.
    const TIME: std::ops::Range<usize> = 10..15;
    const MID: [u8; 3] = [0x2a, 0x2b, 0x0e];
    const BODY: [u8; 4] = [0x43, 0x42, 1, 0];
    const ON: [u8; 2] = [0x10, 0];

    /// Vráti, či je zapnuté. `None`, ak zápis nemá presne známy tvar.
    pub(super) fn parse(b: &[u8]) -> Option<bool> {
        let len = *b.get(18)? as usize;
        let known = b.starts_with(&HEAD)
            && b[TIME][..4].iter().all(|x| x & 0x80 != 0)
            && b[14] & 0x80 == 0
            && b[15..18] == MID
            && len < 0x7e
            && b.get(19..)?.starts_with(&BODY)
            && b.len() == 19 + len + 3
            && b.ends_with(&[0; 3]);
        let rest = b.get(23..)?;
        let on = rest.starts_with(&ON);
        (known && rest[if on { 2 } else { 0 }..].starts_with(&[0xd0, 0x0a, 2])).then_some(on)
    }

    fn time(b: &[u8]) -> u64 {
        b[TIME].iter().rev().fold(0, |a, x| a << 7 | (x & 0x7f) as u64)
    }

    /// Stav z naposledy zmeneného záznamu, neznáme sa preskočia.
    pub(super) fn newest(all: &[Vec<u8>]) -> Option<bool> {
        all.iter().filter_map(|b| parse(b).map(|on| (time(b), on))).max_by_key(|x| x.0).map(|x| x.1)
    }

    pub(super) fn change(b: &[u8], on: bool, now: u64) -> Option<Vec<u8>> {
        if parse(b)? == on {
            return Some(b.to_vec());
        }
        let mut out = b.to_vec();
        if on {
            out.splice(23..23, ON);
            out[18] += 2;
        } else {
            out.drain(23..25);
            out[18] -= 2;
        }
        stamp(&mut out, now);
        Some(out)
    }

    /// Windows prijme iba zápis s novšou značkou.
    fn stamp(b: &mut [u8], now: u64) {
        let t = now.max(time(b) + 1);
        for (i, x) in b[TIME].iter_mut().enumerate() {
            *x = (t >> (7 * i)) as u8 & 0x7f | if i < 4 { 0x80 } else { 0 };
        }
    }

    /// Kde je v nastaveniach teplota: dva bajty medzi značkami susedných položiek. Inak `None`.
    fn heat(b: &[u8]) -> Option<usize> {
        let known = b.starts_with(&HEAD) && b.get(15..18)? == MID && b.get(19..)?.starts_with(&BODY);
        let mut at = b.windows(6).enumerate().filter(|(_, w)| {
            w[..2] == [0xcf, 0x28] && w[2] & 0x80 != 0 && w[3] & 0x80 == 0 && w[4..] == [0xca, 0x32]
        });
        let first = at.next()?.0;
        (known && b.len() == 19 + b[18] as usize + 3 && at.next().is_none()).then_some(first + 2)
    }

    pub(super) fn read_warm(b: &[u8]) -> Option<f32> {
        let i = heat(b)?;
        // Číslo so znamienkom v tvare zigzag, kladné je dvojnásobok.
        let k = ((b[i] & 0x7f) as u32 | (b[i + 1] as u32) << 7) / 2;
        Some(((KELVIN.0 - k as f32) / (KELVIN.0 - KELVIN.1)).clamp(0.0, 1.0))
    }

    pub(super) fn change_warm(b: &[u8], x: f32, now: u64) -> Option<Vec<u8>> {
        let (i, mut out) = (heat(b)?, b.to_vec());
        let k = 2 * (KELVIN.0 + (KELVIN.1 - KELVIN.0) * x.clamp(0.0, 1.0)).round() as u32;
        (out[i], out[i + 1]) = (k as u8 & 0x7f | 0x80, (k >> 7) as u8);
        stamp(&mut out, now);
        Some(out)
    }

    pub fn warm() -> Option<f32> {
        let all: Vec<_> = keys(SETTINGS).iter().filter_map(load).collect();
        all.iter().filter_map(|b| read_warm(b).map(|x| (time(b), x))).max_by_key(|x| x.0).map(|x| x.1)
    }

    pub fn set_warm(x: f32) -> Result<()> {
        save(SETTINGS, |b, now| change_warm(b, x, now))
    }

    pub fn get() -> Option<bool> {
        newest(&keys(NAME).iter().filter_map(load).collect::<Vec<_>>())
    }

    pub fn set(on: bool) -> Result<()> {
        save(NAME, |b, now| change(b, on, now))
    }

    fn save(name: &str, change: impl Fn(&[u8], u64) -> Option<Vec<u8>>) -> Result<()> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let mut done = Err(E_NOTIMPL.into());
        for key in keys(name) {
            let Some(new) = load(&key).and_then(|b| change(&b, now)) else { continue };
            let data = Some(new.as_ptr().cast());
            unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &key, w!("Data"), REG_BINARY.0, data, new.len() as u32).ok()? };
            done = Ok(());
        }
        std::thread::sleep(Duration::from_millis(150));
        done
    }
}

fn subkeys(root: HKEY, path: &HSTRING, mut f: impl FnMut(&str)) {
    unsafe {
        let mut k = HKEY::default();
        if RegOpenKeyExW(root, path, None, KEY_READ, &mut k).is_err() {
            return;
        }
        let mut name = [0u16; 256];
        for i in 0.. {
            if RegEnumKeyW(k, i, Some(&mut name)).is_err() {
                break;
            }
            let n = name.iter().position(|c| *c == 0).unwrap_or(name.len());
            f(&String::from_utf16_lossy(&name[..n]));
        }
        let _ = RegCloseKey(k);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        s.split(' ').map(|x| u8::from_str_radix(x, 16).unwrap()).collect()
    }

    #[test]
    fn night_light_record() {
        let old = "43 42 01 00 0A 02 01 00 2A 06 A8 E1 88 CF 06 2A 2B 0E 13 43 42 01 00 D0 0A 02 C6 14 B9 CE 82 99 B3 CD B3 EE 01 00 00 00 00";
        let dev = "43 42 01 00 0A 02 01 00 2A 06 E4 A9 9C CF 06 2A 2B 0E 14 43 42 01 00 D0 0A 02 C6 14 B9 CE 82 99 B3 CD B3 EE 01 01 00 00 00 00";
        for s in [old, dev] {
            let b = hex(s);
            assert_eq!(night::parse(&b), Some(false));
            let on = night::change(&b, true, 1_800_000_000).unwrap();
            assert_eq!((night::parse(&on), on.len(), on[18]), (Some(true), b.len() + 2, b[18] + 2));
            let off = night::change(&on, false, 0).unwrap();
            assert_eq!((off[..10].to_vec(), off[15..].to_vec()), (b[..10].to_vec(), b[15..].to_vec()));
            let t = |b: &[u8]| b[10..15].iter().rev().fold(0u64, |a, x| a << 7 | (x & 0x7f) as u64);
            assert_eq!((t(&on), t(&off)), (1_800_000_000, 1_800_000_001), "značka vždy rastie");
            // Windows zmenil iba jeden záznam, druhý je starý.
            assert_eq!(night::newest(&[on.clone(), b.clone(), vec![]]), Some(true));
            assert_eq!(night::newest(&[on.clone(), off.clone()]), Some(false));
            // Neznámy tvar sa nikdy neprepíše.
            for i in [0, 9, 15, 18, 19, 23, b.len() - 1] {
                let mut bad = b.clone();
                bad[i] ^= 0x55;
                assert_eq!(night::change(&bad, true, 1), None, "bajt {i}");
            }
            assert!((0..b.len()).all(|n| night::parse(&b[..n]).is_none()));
        }
    }

    #[test]
    fn night_light_strength() {
        let b = hex("43 42 01 00 0A 02 01 00 2A 06 F0 BC DB D9 06 2A 2B 0E 21 43 42 01 00 CA 14 0E 15 00 CA 1E 0E 07 00 CF 28 C4 35 CA 32 0E 13 2E 11 00 CA 3C 0E 06 2E 26 00 00 00 00 00");
        assert!((night::read_warm(&b).unwrap() - 0.58).abs() < 0.001, "3426 K");
        for x in [0.0, 0.25, 1.0] {
            let n = night::change_warm(&b, x, 0).unwrap();
            assert!((night::read_warm(&n).unwrap() - x).abs() < 0.001);
            assert_eq!((n.len(), &n[15..35], &n[37..]), (b.len(), &b[15..35], &b[37..]), "mení sa iba značka a teplota");
        }
        for i in [0, 15, 18, 33, 37] {
            let mut bad = b.clone();
            bad[i] ^= 0x55;
            assert_eq!(night::change_warm(&bad, 0.5, 0), None, "bajt {i}");
        }
    }

    #[test]
    fn only_the_last_brightness_counts() {
        use Cmd::*;
        assert_eq!(squash(vec![Bright(0.1), Wifi(true), Bright(0.2), Bright(0.3)]), [Wifi(true), Bright(0.3)]);
        assert_eq!(squash(vec![Warm(0.1), Bright(0.2), Warm(0.3)]), [Bright(0.2), Warm(0.3)]);
    }

    /// Mení skutočné nastavenia PC a vracia ich späť. Rádiám iba potvrdí súčasný stav.
    /// Spustiť ručne: `cargo test -- --ignored --nocapture pc_`
    #[test]
    #[ignore]
    fn pc_controls_change_and_return() {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
        unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
        let mon = unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) };
        let wait = || std::thread::sleep(Duration::from_millis(700));
        let old = read(mon);
        println!("pred: {old:?}");
        if let Some(on) = old.wifi {
            println!("wifi rovnaký stav: {:?}", radio_set(RadioKind::WiFi, on));
        }
        if let Some(on) = old.bluetooth {
            println!("bluetooth rovnaký stav: {:?}", radio_set(RadioKind::Bluetooth, on));
        }
        if let Some(i) = old.power {
            let to = if i == 1 { 0 } else { 1 };
            println!("napájanie {i} -> {to}: {:?} {:?}", power::set(to), power::get());
            println!("späť: {:?} {:?}", power::set(i), power::get());
        }
        if let Some(b) = old.bright {
            let to = if b > 0.5 { b - 0.1 } else { b + 0.1 };
            println!("jas {b} -> {to}: {:?}", bright::set(mon, to));
            wait();
            println!("  číta {:?}, späť {:?}", bright::get(mon), bright::set(mon, b));
            wait();
        }
        if let Some(q) = old.quiet {
            println!("nerušiť {q} -> {}: {:?}", !q, quiet::set(!q));
            wait();
            println!("  číta {:?}, späť {:?}", quiet::get(), quiet::set(q));
            wait();
        }
        if let Some(n) = old.night {
            println!("nočné svetlo {n} -> {}: {:?}", !n, night::set(!n));
            wait();
            println!("  číta {:?}, späť {:?}", night::get(), night::set(n));
            wait();
        }
        if let Some(x) = old.warm {
            println!("sila {x} -> 0.9: {:?}", night::set_warm(0.9));
            println!("  číta {:?}, späť {:?}", night::warm(), night::set_warm(x));
        }
        if let Some(on) = old.airplane {
            println!("lietadlo rovnaký stav: {:?}", airplane::set(on));
        }
        if let Some(on) = old.saver {
            println!("šetrič {on} -> {}: {:?}", !on, saver::set(!on));
            wait();
            println!("  číta {:?}, späť {:?}", saver::get(), saver::set(on));
        }
        let new = read(mon);
        println!("po:   {new:?}");
        assert_eq!(old, new);
    }
}
