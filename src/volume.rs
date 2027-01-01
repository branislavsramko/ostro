//! Hlavná hlasitosť predvoleného výstupu.
use windows::Win32::Foundation::{HWND, LPARAM, PROPERTYKEY, WPARAM};
use windows::Win32::Media::Audio::Endpoints::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::core::{PCWSTR, Result, implement};

/// Výstup sa hľadá vždy nanovo, používateľ ho mohol medzitým prepnúť (slúchadlá).
fn output() -> Result<IAudioEndpointVolume> {
    unsafe {
        let e: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        e.GetDefaultAudioEndpoint(eRender, eMultimedia)?.Activate(CLSCTX_ALL, None)
    }
}

pub fn get() -> Option<f32> {
    let v = output().ok()?;
    unsafe { if v.GetMute().ok()?.as_bool() { Some(0.0) } else { v.GetMasterVolumeLevelScalar().ok() } }
}

pub fn set(x: f32) {
    let Ok(v) = output() else { return };
    unsafe {
        let _ = v.SetMasterVolumeLevelScalar(x.clamp(0.0, 1.0), std::ptr::null());
        if x > 0.0 {
            let _ = v.SetMute(false, std::ptr::null());
        }
    }
}

/// Hlási zmenu hlasitosti, aj keď ju spraví klávesnica alebo iná appka. Bez časovača, volá ho Windows.
#[implement(IMMNotificationClient, IAudioEndpointVolumeCallback)]
struct Watch {
    hwnd: isize,
    message: u32,
}

impl Watch_Impl {
    fn tell(&self, other: bool) -> Result<()> {
        unsafe { PostMessageW(Some(HWND(self.hwnd as _)), self.message, WPARAM(other as usize), LPARAM(0)) }
    }
}

impl IMMNotificationClient_Impl for Watch_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> Result<()> {
        Ok(())
    }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _: &PCWSTR) -> Result<()> {
        if flow == eRender && role == eMultimedia { self.tell(true) } else { Ok(()) }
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

pub struct Levels {
    all: IMMDeviceEnumerator,
    devices: IMMNotificationClient,
    volumes: IAudioEndpointVolumeCallback,
    /// Sledovaný výstup.
    now: Option<IAudioEndpointVolume>,
}

impl Levels {
    /// `message` príde s 0 pri zmene hlasitosti a s 1 pri inom výstupe, vtedy treba zavolať `follow`.
    pub fn start(hwnd: HWND, message: u32) -> Result<Self> {
        let watch = || Watch { hwnd: hwnd.0 as isize, message };
        let (devices, volumes) = (watch().into(), watch().into());
        unsafe {
            let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            all.RegisterEndpointNotificationCallback(&devices)?;
            let mut l = Self { all, devices, volumes, now: None };
            l.follow();
            Ok(l)
        }
    }

    /// Bez výstupu (odpojené slúchadlá) sa počká na ďalší.
    pub fn follow(&mut self) {
        self.forget();
        self.now = output().ok().filter(|v| unsafe { v.RegisterControlChangeNotify(&self.volumes) }.is_ok());
    }

    fn forget(&mut self) {
        if let Some(v) = self.now.take() {
            unsafe { _ = v.UnregisterControlChangeNotify(&self.volumes) };
        }
    }
}

impl Drop for Levels {
    fn drop(&mut self) {
        self.forget();
        unsafe { _ = self.all.UnregisterEndpointNotificationCallback(&self.devices) };
    }
}
