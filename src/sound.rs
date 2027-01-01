//! Zvuk v karte: výber výstupu a mikrofónu, hlasitosť a zmiešavač appiek.
//! Zoznam existuje, iba kým je otvorený, a raz za sekundu sa číta nanovo.
use crate::card::{Action, Ui, W, focus_ring};
use crate::day::list;
use crate::files::{ICON_OF, Seen, Thumbs};
use crate::gfx::*;
use crate::icons;
use crate::lang::tr;
use crate::mic::{app_name, process_path};
use crate::theme::*;
use std::path::PathBuf;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::core::{GUID, HRESULT, HSTRING, IUnknown, Interface, PCWSTR, PWSTR, Result, interface};

/// Prepnutie predvoleného zariadenia nemá verejné rozhranie. Toto používa aj ovládací panel Windows.
#[interface("f8679f50-850a-41cf-9c72-430f290290c8")]
unsafe trait IPolicyConfig: IUnknown {
    // Desať metód, ktoré nevoláme, drží miesto tej správnej v tabuľke.
    fn m0(&self) -> HRESULT;
    fn m1(&self) -> HRESULT;
    fn m2(&self) -> HRESULT;
    fn m3(&self) -> HRESULT;
    fn m4(&self) -> HRESULT;
    fn m5(&self) -> HRESULT;
    fn m6(&self) -> HRESULT;
    fn m7(&self) -> HRESULT;
    fn m8(&self) -> HRESULT;
    fn m9(&self) -> HRESULT;
    fn set_default(&self, id: PCWSTR, role: ERole) -> HRESULT;
}

const POLICY: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

pub struct Device {
    id: String,
    name: String,
    on: bool,
}

pub struct App {
    name: String,
    /// Kľúč ikony pre `Thumbs`, pri zvukoch systému prázdny.
    path: PathBuf,
    level: f32,
    muted: bool,
    /// Appka môže mať viac relácií, ovládajú sa naraz.
    sessions: Vec<ISimpleAudioVolume>,
}

#[derive(Default)]
pub struct Sound {
    outputs: Vec<Device>,
    inputs: Vec<Device>,
    /// Hlasitosť predvoleného mikrofónu.
    mic: Option<f32>,
    apps: Vec<App>,
}

#[derive(Clone, Copy)]
enum Row {
    Title(&'static str),
    Output(usize),
    Input(usize),
    Master,
    Mic(f32),
    App(usize),
}

fn enumerator() -> Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

fn take(s: PWSTR) -> String {
    unsafe {
        let text = s.to_string().unwrap_or_default();
        CoTaskMemFree(Some(s.0 as _));
        text
    }
}

fn devices(all: &IMMDeviceEnumerator, flow: EDataFlow) -> Result<Vec<Device>> {
    unsafe {
        let current = all.GetDefaultAudioEndpoint(flow, eMultimedia).and_then(|d| d.GetId()).map(take);
        let found = all.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
        let mut out = Vec::new();
        for i in 0..found.GetCount()? {
            let d = found.Item(i)?;
            let id = take(d.GetId()?);
            let store = d.OpenPropertyStore(STGM_READ)?;
            let name = store.GetValue(&PKEY_Device_FriendlyName).map(|v| v.to_string()).unwrap_or_default();
            let on = current.as_ref().is_ok_and(|c| *c == id);
            out.push(Device { id, name, on });
        }
        Ok(out)
    }
}

fn endpoint(flow: EDataFlow) -> Result<IAudioEndpointVolume> {
    unsafe { enumerator()?.GetDefaultAudioEndpoint(flow, eMultimedia)?.Activate(CLSCTX_ALL, None) }
}

/// Appky, ktoré hrajú na predvolenom výstupe.
// shortcut: appka poslaná vo Windows na iný výstup v zozname nie je; prejsť všetky výstupy, ak to bude chýbať.
fn apps(all: &IMMDeviceEnumerator) -> Result<Vec<App>> {
    unsafe {
        let manager: IAudioSessionManager2 =
            all.GetDefaultAudioEndpoint(eRender, eMultimedia)?.Activate(CLSCTX_ALL, None)?;
        let sessions = manager.GetSessionEnumerator()?;
        let mut out: Vec<App> = Vec::new();
        for i in 0..sessions.GetCount()? {
            let s: IAudioSessionControl2 = sessions.GetSession(i)?.cast()?;
            if s.GetState() == Ok(AudioSessionStateExpired) {
                continue;
            }
            let (name, path) = if s.IsSystemSoundsSession() == windows::Win32::Foundation::S_OK {
                (tr("Zvuky systému").to_string(), PathBuf::new())
            } else {
                // Pri viacerých procesoch vráti upozornenie namiesto chyby, číslo je aj tak platné.
                let Ok(path) = process_path(s.GetProcessId().unwrap_or(0)) else { continue };
                (app_name(&path), PathBuf::from(format!("{ICON_OF}{path}")))
            };
            let v: ISimpleAudioVolume = s.cast()?;
            match out.iter_mut().find(|a| a.name == name) {
                Some(a) => a.sessions.push(v),
                None => {
                    let (level, muted) = (v.GetMasterVolume()?, v.GetMute()?.as_bool());
                    out.push(App { name, path, level, muted, sessions: vec![v] });
                }
            }
        }
        // Poradie relácií sa mení, riadky nesmú pod myšou preskakovať.
        out.sort_by_key(|a| (a.path.as_os_str().is_empty(), a.name.to_lowercase()));
        Ok(out)
    }
}

impl Sound {
    pub fn read() -> Self {
        let Ok(all) = enumerator() else { return Self::default() };
        Self {
            outputs: devices(&all, eRender).unwrap_or_default(),
            inputs: devices(&all, eCapture).unwrap_or_default(),
            mic: endpoint(eCapture).and_then(|v| unsafe { v.GetMasterVolumeLevelScalar() }).ok(),
            apps: apps(&all).unwrap_or_default(),
        }
    }

    /// Predvoleným sa stane pre zvuky aj hovory, ako po kliknutí vo Windows.
    pub fn select(&self, input: bool, i: usize) {
        let Some(d) = (if input { &self.inputs } else { &self.outputs }).get(i) else { return };
        let id = HSTRING::from(&d.id);
        let r = unsafe {
            CoCreateInstance::<_, IPolicyConfig>(&POLICY, None, CLSCTX_ALL).and_then(|c| {
                [eConsole, eMultimedia, eCommunications]
                    .into_iter()
                    .try_for_each(|role| c.set_default(PCWSTR(id.as_ptr()), role).ok())
            })
        };
        if let Err(e) = r {
            eprintln!("prepnutie zvuku: {e:?}");
        }
    }

    pub fn set_mic(&mut self, x: f32) {
        let Ok(v) = endpoint(eCapture) else { return };
        unsafe { _ = v.SetMasterVolumeLevelScalar(x, std::ptr::null()) };
        self.mic = Some(x);
    }

    pub fn set_app(&mut self, i: usize, x: f32) {
        let Some(a) = self.apps.get_mut(i) else { return };
        for s in &a.sessions {
            unsafe {
                _ = s.SetMasterVolume(x, std::ptr::null());
                if x > 0.0 {
                    _ = s.SetMute(false, std::ptr::null());
                }
            }
        }
        (a.level, a.muted) = (x, a.muted && x == 0.0);
    }

    pub fn mute_app(&mut self, i: usize) {
        let Some(a) = self.apps.get_mut(i) else { return };
        a.muted = !a.muted;
        for s in &a.sessions {
            unsafe { _ = s.SetMute(a.muted, std::ptr::null()) };
        }
    }

    fn rows(&self) -> Vec<Row> {
        let mut r = vec![Row::Title("Hlasitosť"), Row::Master];
        r.extend((0..self.apps.len()).map(Row::App));
        r.push(Row::Title("Výstupné zariadenie"));
        r.extend((0..self.outputs.len()).map(Row::Output));
        if !self.inputs.is_empty() {
            r.push(Row::Title("Mikrofón"));
            r.extend((0..self.inputs.len()).map(Row::Input));
            r.extend(self.mic.map(Row::Mic));
        }
        r
    }

    pub fn height(&self) -> f32 {
        (TOP + ROW * self.rows().len() as f32 + 12.0).min(MAX_H)
    }

    pub fn scroll_max(&self) -> f32 {
        (ROW * self.rows().len() as f32 - (self.height() - TOP - 12.0)).max(0.0)
    }
}

const X: f32 = 33.0;
const CW: f32 = W - 2.0 * X;
pub const TOP: f32 = 86.0;
const ROW: f32 = 36.0;
pub const MAX_H: f32 = 406.0;
pub const WHEEL: f32 = 2.0 * ROW;

/// Šípka späť a názov podstránky.
pub fn head(p: &Painter, ui: &mut Ui, title: &str, a: Action) {
    let back = rect(X, 48.0, 30.0, 30.0);
    let hot = ui.hot(back, a);
    p.fill(back, 10.0, fade(WHITE, if hot { 0.17 } else { 0.1 }));
    p.icon(icons::LEFT, X + 15.0, 63.0, 16.0, 2.0, WHITE);
    focus_ring(p, ui, back, 10.0, a);
    p.text(title, rect(X + 42.0, 48.0, 300.0, 30.0), Font::Semibold, 16.0, Align::Left, WHITE);
}

pub fn page(p: &Painter, ui: &mut Ui, s: &Sound, level: f32, thumbs: &Thumbs, scroll: f32) {
    head(p, ui, tr("Zvuk"), Action::Sound);
    let rows = s.rows();
    let bottom = s.height() - 12.0;
    list(p, ui, rows.len(), (TOP, bottom, ROW), scroll, |ui, i, r| match rows[i] {
        Row::Title(t) => {
            let line = rect(X, r.top + 10.0, CW, 20.0);
            p.text(tr(t), line, Font::Semibold, 12.0, Align::Left, fade(WHITE, 0.55));
        }
        Row::Output(n) => device(p, ui, r, &s.outputs[n], Action::Output(n)),
        Row::Input(n) => device(p, ui, r, &s.inputs[n], Action::Input(n)),
        Row::Master => {
            p.icon(icons::SPEAKER, r.left + 18.0, r.top + 16.0, 20.0, 1.7, WHITE);
            level_row(p, ui, r, tr("Celková"), level, false, Action::Volume);
        }
        Row::Mic(v) => {
            p.icon(icons::MIC, r.left + 18.0, r.top + 16.0, 18.0, 1.7, WHITE);
            level_row(p, ui, r, tr("Citlivosť"), v, false, Action::MicLevel);
        }
        Row::App(n) => {
            let a = &s.apps[n];
            let b = rect(r.left + 4.0, r.top + 2.0, 28.0, 28.0);
            let act = Action::AppMute(n);
            if ui.hot(b, act) {
                p.fill(b, ROUND_S, fade(WHITE, 0.14));
            }
            let pic = (!a.path.as_os_str().is_empty()).then(|| thumbs.get(&a.path));
            match pic {
                Some(Seen::Picture(img)) if !a.muted => p.image(&img, rect(b.left + 3.0, b.top + 3.0, 22.0, 22.0), 1.0),
                _ => {
                    p.icon(icons::SPEAKER, b.left + 14.0, b.top + 14.0, 18.0, 1.7, fade(WHITE, if a.muted { 0.35 } else { 0.85 }));
                    if a.muted {
                        p.icon(icons::CLOSE, b.left + 22.0, b.top + 20.0, 11.0, 2.4, WHITE);
                    }
                }
            }
            focus_ring(p, ui, b, ROUND_S, act);
            level_row(p, ui, r, &a.name, a.level, a.muted, Action::AppLevel(n));
        }
    });
}

fn device(p: &Painter, ui: &mut Ui, r: Rect, d: &Device, a: Action) {
    let hot = ui.hot(r, a);
    p.fill(r, ROUND_M, fade(WHITE, if hot { 0.14 } else if d.on { 0.09 } else { 0.0 }));
    if d.on {
        p.icon(icons::CHECK, r.left + 18.0, r.top + 16.0, 16.0, 2.2, WHITE);
    }
    let line = rect(r.left + 38.0, r.top, r.right - r.left - 46.0, ROW - 4.0);
    p.text(&d.name, line, Font::Regular, 13.0, Align::Left, fade(WHITE, if d.on { 1.0 } else { 0.75 }));
    focus_ring(p, ui, r, ROUND_M, a);
}

pub fn level_row(p: &Painter, ui: &mut Ui, r: Rect, name: &str, v: f32, muted: bool, a: Action) {
    let ink = fade(WHITE, if muted { 0.4 } else { 0.9 });
    p.text(name, rect(r.left + 38.0, r.top, 150.0, ROW - 4.0), Font::Regular, 13.0, Align::Left, ink);
    // Klikateľná plocha je vyššia než čiara; jej ľavý a pravý okraj sú 0 a 100 %.
    let hit = rect(r.left + 200.0, r.top + 4.0, r.right - r.left - 256.0, 24.0);
    ui.hot(hit, a);
    let (w, y) = (hit.right - hit.left, r.top + 13.0);
    p.fill(rect(hit.left, y, w, 6.0), 3.0, fade(WHITE, 0.16));
    p.fill(rect(hit.left, y, w * v, 6.0), 3.0, ink);
    p.circle(hit.left + w * v, y + 3.0, 6.5, ink);
    focus_ring(p, ui, hit, ROUND_S, a);
    let t = rect(r.right - 50.0, r.top, 44.0, ROW - 4.0);
    p.text(&format!("{:.0} %", v * 100.0), t, Font::Semibold, 12.5, Align::Right, ink);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_grows_then_scrolls() {
        let mut s = Sound::default();
        assert_eq!(s.scroll_max(), 0.0);
        s.outputs = (0..20).map(|_| Device { id: String::new(), name: String::new(), on: false }).collect();
        assert_eq!(s.height(), MAX_H);
        assert_eq!(s.scroll_max(), 23.0 * ROW - (MAX_H - TOP - 12.0));
    }

    /// Iba číta skutočné zariadenia tohto PC, nič nemení.
    #[test]
    #[ignore]
    fn pc_sound_is_listed() {
        unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let s = Sound::read();
        for d in s.outputs.iter().chain(&s.inputs) {
            println!("{} {}", if d.on { "*" } else { " " }, d.name);
        }
        for a in &s.apps {
            println!("{} {:.0} % {}", a.name, a.level * 100.0, if a.muted { "stlmené" } else { "" });
        }
        println!("mikrofón {:?}", s.mic);
        assert!(!s.outputs.is_empty() && s.outputs.iter().all(|d| !d.name.is_empty()));
    }

    /// Na chvíľu prepne výstup na druhé zariadenie a vráti pôvodný.
    #[test]
    #[ignore]
    fn pc_output_switches_and_returns() {
        unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let s = Sound::read();
        let was = s.outputs.iter().position(|d| d.on).unwrap();
        let Some(other) = s.outputs.iter().position(|d| !d.on) else { return };
        s.select(false, other);
        let now = Sound::read().outputs.iter().position(|d| d.on);
        s.select(false, was);
        assert_eq!((now, Sound::read().outputs.iter().position(|d| d.on)), (Some(other), Some(was)));
    }
}
