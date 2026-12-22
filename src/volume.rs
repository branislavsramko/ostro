//! Hlavná hlasitosť predvoleného výstupu.
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::core::Result;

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
