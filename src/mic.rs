//! Stlmenie všetkých mikrofónov naraz a zistenie, či práve prebieha hovor.
use crate::lang::tr;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Media::Audio::Endpoints::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::core::{BOOL, GUID, Interface, PCWSTR, PWSTR, Ref, Result, implement};

/// Windows takto oznámi zmenu, aj keď mikrofón stlmí iná appka alebo sa pripoja slúchadlá.
#[implement(IMMNotificationClient, IAudioEndpointVolumeCallback)]
struct Watch {
    hwnd: isize,
    message: u32,
}

impl Watch_Impl {
    fn tell(&self, devices: bool) -> Result<()> {
        unsafe { PostMessageW(Some(HWND(self.hwnd as _)), self.message, WPARAM(devices as usize), LPARAM(0)) }
    }
}

impl IMMNotificationClient_Impl for Watch_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> Result<()> {
        self.tell(true)
    }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> Result<()> {
        self.tell(true)
    }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> Result<()> {
        self.tell(true)
    }
    fn OnDefaultDeviceChanged(&self, _: EDataFlow, _: ERole, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> Result<()> {
        Ok(())
    }
}

impl IAudioEndpointVolumeCallback_Impl for Watch_Impl {
    fn OnNotify(&self, _: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> Result<()> {
        self.tell(false)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mute {
    Off,
    /// Stlmené je všetko, čo Ostro ovláda, no niektorý mikrofón neovláda a môže ťa byť počuť.
    Partial,
    On,
}

fn verdict(mut muted: impl Iterator<Item = bool>, missed: usize) -> Mute {
    match muted.next() {
        Some(first) if first && muted.all(|m| m) => {
            if missed == 0 {
                Mute::On
            } else {
                Mute::Partial
            }
        }
        _ => Mute::Off,
    }
}

pub struct Mic {
    all: IMMDeviceEnumerator,
    devices: IMMNotificationClient,
    volumes: IAudioEndpointVolumeCallback,
    mics: Vec<(String, IAudioEndpointVolume)>,
    /// Koľko zapnutých mikrofónov sa nedá ovládať.
    missed: usize,
    /// Mikrofóny, ktoré stlmilo Ostro. Zapnú sa iba tie, ostatné si používateľ stlmil sám.
    ours: Vec<String>,
}

fn is_muted(v: &IAudioEndpointVolume) -> bool {
    unsafe { v.GetMute() }.is_ok_and(|b| b.as_bool())
}

impl Mic {
    pub fn start(hwnd: HWND, message: u32) -> Result<Self> {
        unsafe {
            let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let watch = || Watch { hwnd: hwnd.0 as isize, message };
            let (devices, volumes) = (watch().into(), watch().into());
            all.RegisterEndpointNotificationCallback(&devices)?;
            let mut m = Self { all, devices, volumes, mics: Vec::new(), missed: 0, ours: Vec::new() };
            m.find()?;
            Ok(m)
        }
    }

    fn find(&mut self) -> Result<()> {
        self.forget();
        // Kým sa zoznam nepodarí prečítať, nie je isté, že sú stlmené všetky.
        self.missed = 1;
        let list = microphones(&self.all)?;
        self.missed = 0;
        for d in list {
            unsafe {
                // Jeden pokazený ovládač nesmie zabrániť stlmeniu ostatných.
                let (Ok(id), Ok(v)) = (d.GetId(), d.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)) else {
                    self.missed += 1;
                    continue;
                };
                let name = id.to_string().unwrap_or_default();
                CoTaskMemFree(Some(id.0.cast()));
                let _ = v.RegisterControlChangeNotify(&self.volumes);
                self.mics.push((name, v));
            }
        }
        Ok(())
    }

    fn forget(&mut self) {
        for (_, v) in self.mics.drain(..) {
            unsafe { _ = v.UnregisterControlChangeNotify(&self.volumes) };
        }
    }

    /// Pribudol alebo zmizol mikrofón. Ak sú stlmené, stlmí sa aj nový.
    pub fn refresh(&mut self) {
        let muted = !self.ours.is_empty();
        if let Err(e) = self.find() {
            eprintln!("mikrofóny: {e:?}");
        }
        if muted {
            self.set(true);
        }
    }

    pub fn available(&self) -> bool {
        !self.mics.is_empty()
    }

    /// `On` iba ak sú stlmené naozaj všetky: jediný zapnutý znamená, že ťa môže byť počuť.
    pub fn muted(&self) -> Mute {
        verdict(self.mics.iter().map(|(_, v)| is_muted(v)), self.missed)
    }

    pub fn set(&mut self, mute: bool) {
        let mut failed = Vec::new();
        for (id, v) in &self.mics {
            if mute && !is_muted(v) {
                if unsafe { v.SetMute(true, std::ptr::null()) }.is_err() {
                    failed.push(id.clone());
                } else if !self.ours.contains(id) {
                    self.ours.push(id.clone());
                }
            } else if !mute && (self.ours.is_empty() || self.ours.contains(id)) {
                let _ = unsafe { v.SetMute(false, std::ptr::null()) };
            }
        }
        // Mikrofón, ktorý sa nedá stlmiť, sa ráta medzi neovládané. Ostatné sa tak dajú znova zapnúť.
        self.missed += failed.len();
        for (_, v) in self.mics.extract_if(.., |(id, _)| failed.contains(id)) {
            unsafe { _ = v.UnregisterControlChangeNotify(&self.volumes) };
        }
        if !mute {
            self.ours.clear();
        }
    }

    /// Niekto iný mikrofón zapol, napríklad nastavenia Windows. Ostro ho už nebude stláčať späť.
    pub fn changed(&mut self) {
        if self.muted() == Mute::Off {
            self.ours.clear();
        }
    }
}

impl Drop for Mic {
    fn drop(&mut self) {
        self.forget();
        unsafe { _ = self.all.UnregisterEndpointNotificationCallback(&self.devices) };
    }
}

fn microphones(all: &IMMDeviceEnumerator) -> Result<Vec<IMMDevice>> {
    unsafe {
        let list = all.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
        (0..list.GetCount()?).map(|i| list.Item(i)).collect()
    }
}

// --- Hovor ---

#[derive(Clone, PartialEq, Debug)]
pub struct Call {
    pub app: String,
    start: Instant,
}

impl Call {
    pub fn seconds(&self) -> f32 {
        self.start.elapsed().as_secs_f32()
    }
}

/// Zobudí vlákno, keď nejaká appka začne alebo prestane nahrávať, alebo pribudne mikrofón.
#[implement(IAudioSessionNotification, IAudioSessionEvents, IMMNotificationClient)]
struct Bell(Sender<()>);

impl Bell_Impl {
    fn ring(&self) -> Result<()> {
        let _ = self.0.send(());
        Ok(())
    }
}

impl IAudioSessionNotification_Impl for Bell_Impl {
    fn OnSessionCreated(&self, _: Ref<IAudioSessionControl>) -> Result<()> {
        self.ring()
    }
}

impl IAudioSessionEvents_Impl for Bell_Impl {
    fn OnStateChanged(&self, _: AudioSessionState) -> Result<()> {
        self.ring()
    }
    fn OnSessionDisconnected(&self, _: AudioSessionDisconnectReason) -> Result<()> {
        self.ring()
    }
    fn OnDisplayNameChanged(&self, _: &PCWSTR, _: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnIconPathChanged(&self, _: &PCWSTR, _: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnSimpleVolumeChanged(&self, _: f32, _: BOOL, _: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnChannelVolumeChanged(&self, _: u32, _: *const f32, _: u32, _: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnGroupingParamChanged(&self, _: *const GUID, _: *const GUID) -> Result<()> {
        Ok(())
    }
}

impl IMMNotificationClient_Impl for Bell_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> Result<()> {
        self.ring()
    }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn OnDefaultDeviceChanged(&self, _: EDataFlow, _: ERole, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> Result<()> {
        Ok(())
    }
}

/// `C:\\…\\Discord.exe` -> `Discord`
pub fn app_name(path: &str) -> String {
    let file = path.rsplit('\\').next().unwrap_or(path);
    let mut c = file.rsplit_once('.').map_or(file, |x| x.0).chars();
    c.next().map_or(tr("Mikrofón").into(), |f| f.to_uppercase().chain(c).collect())
}

pub fn process_path(pid: u32) -> Result<String> {
    unsafe {
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)?;
        let (mut buf, mut n) = ([0u16; 1024], 1024);
        let r = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n);
        let _ = CloseHandle(p);
        r.map(|_| String::from_utf16_lossy(&buf[..n as usize]))
    }
}

/// Všetky nahrávania na jednom mikrofóne. Kým existuje, Windows hlási ich zmeny.
struct Source {
    manager: IAudioSessionManager2,
    sessions: Vec<IAudioSessionControl2>,
    created: IAudioSessionNotification,
    changed: IAudioSessionEvents,
}

impl Source {
    fn new(d: &IMMDevice, bell: &Sender<()>) -> Result<Self> {
        unsafe {
            let manager: IAudioSessionManager2 = d.Activate(CLSCTX_ALL, None)?;
            let (created, changed) = (Bell(bell.clone()).into(), Bell(bell.clone()).into());
            manager.RegisterSessionNotification(&created)?;
            let mut s = Self { manager, sessions: Vec::new(), created, changed };
            // Bez prečítania zoznamu Windows nové nahrávania nehlási.
            let list = s.manager.GetSessionEnumerator()?;
            for i in 0..list.GetCount()? {
                let one: IAudioSessionControl2 = list.GetSession(i)?.cast()?;
                one.RegisterAudioSessionNotification(&s.changed)?;
                s.sessions.push(one);
            }
            Ok(s)
        }
    }

    fn recording(&self) -> impl Iterator<Item = String> {
        self.sessions.iter().filter(|s| unsafe { s.GetState() } == Ok(AudioSessionStateActive)).map(|s| {
            // Pri viacerých procesoch vráti upozornenie namiesto chyby, číslo je aj tak platné.
            let pid = unsafe { s.GetProcessId() }.unwrap_or(0);
            app_name(&process_path(pid).unwrap_or_default())
        })
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        unsafe {
            for s in &self.sessions {
                let _ = s.UnregisterAudioSessionNotification(&self.changed);
            }
            let _ = self.manager.UnregisterSessionNotification(&self.created);
        }
    }
}

/// Ten istý hovor pokračuje, kým jeho appka nahráva, aj keď sa pridá ďalšia.
fn next_call(old: Option<Call>, apps: &[String]) -> Option<Call> {
    match old {
        Some(c) if apps.contains(&c.app) => Some(c),
        _ => apps.first().map(|a| Call { app: a.clone(), start: Instant::now() }),
    }
}

pub type Line = Arc<Mutex<Option<Call>>>;

/// Vlákno spí, kým Windows neohlási zmenu.
// shortcut: hovor, ktorý prebiehal už pred spustením Ostra, sa počíta od jeho spustenia.
pub fn watch_calls(notify: HWND, message: u32) -> Line {
    let line = Line::default();
    let (out, hwnd) = (line.clone(), notify.0 as isize);
    let run = move || -> Result<()> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let (tx, rx) = channel();
            let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let devices: IMMNotificationClient = Bell(tx.clone()).into();
            all.RegisterEndpointNotificationCallback(&devices)?;
            loop {
                let mics = microphones(&all).unwrap_or_default();
                let sources: Vec<_> = mics.iter().filter_map(|d| Source::new(d, &tx).ok()).collect();
                let apps: Vec<_> = sources.iter().flat_map(|s| s.recording()).collect();
                let old = out.lock().unwrap().clone();
                let new = next_call(old.clone(), &apps);
                if new != old {
                    *out.lock().unwrap() = new;
                    let _ = PostMessageW(Some(HWND(hwnd as _)), message, WPARAM(0), LPARAM(0));
                }
                if rx.recv().is_err() {
                    return Ok(());
                }
                // Appky mikrofón pri štarte hovoru zapnú a vypnú aj viackrát.
                std::thread::sleep(Duration::from_millis(600));
                while rx.try_recv().is_ok() {}
            }
        }
    };
    let _ = std::thread::Builder::new().stack_size(256 << 10).spawn(move || {
        if let Err(e) = run() {
            eprintln!("sledovanie hovoru: {e:?}");
        }
    });
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_names() {
        assert_eq!(app_name("C:\\Program Files\\Mozilla Firefox\\firefox.exe"), "Firefox");
        assert_eq!(app_name(""), "Mikrofón");
    }

    #[test]
    fn muted_only_when_every_microphone_is() {
        let v = |m: &[bool], missed| verdict(m.iter().copied(), missed);
        assert_eq!((v(&[true, true], 0), v(&[true], 1)), (Mute::On, Mute::Partial));
        assert_eq!((v(&[true, false], 0), v(&[false], 1)), (Mute::Off, Mute::Off));
        assert_eq!((v(&[], 0), v(&[], 1)), (Mute::Off, Mute::Off));
    }

    #[test]
    fn call_keeps_its_timer() {
        let list = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let first = next_call(None, &list(&["Discord"]));
        assert_eq!(next_call(first.clone(), &list(&["Firefox", "Discord"])), first);
        assert_eq!(next_call(first.clone(), &list(&["Firefox"])).unwrap().app, "Firefox");
        assert_eq!(next_call(first, &[]), None);
    }

    /// Otvorí mikrofón ako pri hovore, zvuk však vôbec nečíta. Dĺžku v sekundách určí `OSTRO_HOVOR`.
    #[test]
    #[ignore]
    fn pc_call_is_detected() {
        let hold = std::env::var("OSTRO_HOVOR").ok().and_then(|s| s.parse().ok()).unwrap_or(2);
        unsafe {
            _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let line = watch_calls(HWND::default(), 0);
            let now = || line.lock().unwrap().clone();
            std::thread::sleep(Duration::from_secs(1));
            assert_eq!(now(), None, "mikrofón sa práve používa");
            let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap();
            let mic = all.GetDefaultAudioEndpoint(eCapture, eCommunications).unwrap();
            for round in 0..2 {
                let client: IAudioClient = mic.Activate(CLSCTX_ALL, None).unwrap();
                let format = client.GetMixFormat().unwrap();
                client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 10_000_000, 0, format, None).unwrap();
                CoTaskMemFree(Some(format.cast()));
                client.Start().unwrap();
                std::thread::sleep(Duration::from_secs(hold));
                let during = now();
                client.Stop().unwrap();
                drop(client);
                std::thread::sleep(Duration::from_secs(2));
                println!("{round}: počas {during:?} {:?}, po {:?}", during.as_ref().map(|c| c.seconds()), now());
                assert!(during.is_some_and(|c| c.app.starts_with("Ostro")));
                assert_eq!(now(), None);
            }
        }
    }

    /// Na chvíľu stlmí skutočné mikrofóny a vráti ich späť. Spustiť ručne s `--ignored`.
    #[test]
    #[ignore]
    fn pc_microphones_mute_and_return() {
        unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
        let mut m = Mic::start(HWND::default(), 0).unwrap();
        let list = |m: &Mic| m.mics.iter().map(|(_, v)| is_muted(v)).collect::<Vec<_>>();
        let old = list(&m);
        m.set(true);
        let muted = (m.muted(), list(&m));
        m.set(false);
        println!("mikrofóny pred {old:?}, stlmené {muted:?}, po {:?}", list(&m));
        assert_eq!(muted.0, Mute::On);
        // Ak boli stlmené všetky už predtým, `set(false)` ich zapne, preto sa vrátia ručne.
        for ((_, v), o) in m.mics.iter().zip(&old) {
            unsafe { v.SetMute(*o, std::ptr::null()).unwrap() };
        }
        assert_eq!(list(&m), old);
    }
}
