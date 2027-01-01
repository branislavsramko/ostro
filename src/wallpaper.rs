//! Živé tapety. Kreslí ich druhé Ostro (`--tapeta`), aby ostrov nedržal v pamäti video ani shadery
//! a aby prípadná chyba prehrávača nezhodila ostrov.
use crate::lang::{tf, tr};
use std::ffi::{OsStr, OsString, c_void};
use std::io::{self, Read};
use std::mem::transmute_copy;
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::Fxc::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::System::Power::*;
use windows::Win32::System::StationsAndDesktops::*;
use windows::Win32::System::SystemServices::GUID_CONSOLE_DISPLAY_STATE;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, BSTR, Error, HRESULT, HSTRING, Interface, PCSTR, PCWSTR, Result, implement, s, w};
use windows_numerics::Matrix3x2;

/// Kľúč v nastaveniach a názov. Prvá je vypnutá, posledná je vlastné video.
pub const KINDS: [(&str, &str); 5] =
    [("off", "Vypnutá"), ("aurora", "Žiara"), ("snow", "Sneh"), ("waves", "Vlny"), ("video", "Vlastné video")];
pub const VIDEO: usize = 4;

/// Ukážky pre nastavenia, vyrobil ich test `pc_wallpaper_previews`.
pub const PREVIEWS: [&[u8]; 3] = [
    include_bytes!("../assets/tapeta-aurora.png"),
    include_bytes!("../assets/tapeta-snow.png"),
    include_bytes!("../assets/tapeta-waves.png"),
];

pub struct Wallpaper(Child);

impl Wallpaper {
    pub fn start(kind: usize, video: &str, on_battery: bool) -> io::Result<Self> {
        let mut c = Command::new(std::env::current_exe()?);
        c.arg("--tapeta").arg(if kind == VIDEO { video } else { KINDS[kind].0 });
        if on_battery {
            c.arg("--bateria");
        }
        c.stdin(Stdio::piped()).stdout(Stdio::null()).creation_flags(CREATE_NO_WINDOW.0).spawn().map(Self)
    }
}

impl Drop for Wallpaper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

// --- Výber videa ---

/// Okno na výber videa alebo priečinka (`what`) otvára tiež druhé Ostro, Prieskumník by v ostrove nechal svoje knižnice.
pub fn ask(what: &'static str, owner: HWND, out: Arc<Mutex<Option<String>>>, notify: HWND, message: u32) {
    let (owner, to) = (owner.0 as isize, notify.0 as isize);
    std::thread::spawn(move || {
        let ask = || {
            let mut c = Command::new(std::env::current_exe()?);
            c.args([what, &owner.to_string()]).creation_flags(CREATE_NO_WINDOW.0).output()
        };
        match ask().map(|o| String::from_utf8(o.stdout)) {
            Ok(Ok(path)) if !path.is_empty() => *out.lock().unwrap() = Some(path),
            Ok(_) => return,
            Err(e) => return eprintln!("výber súboru: {e}"),
        }
        unsafe { _ = PostMessageW(Some(HWND(to as _)), message, WPARAM(0), LPARAM(0)) };
    });
}

/// Telo procesu na výber videa alebo priečinka. Cestu vypíše, po zrušení nevypíše nič.
pub fn pick(owner: isize, folder: bool) {
    let ask = || unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        if folder {
            d.SetOptions(d.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
            d.SetTitle(&HSTRING::from(tr("Priečinok na snímky")))?;
        } else {
            d.SetFileTypes(&[COMDLG_FILTERSPEC {
                pszName: w!("Video"),
                pszSpec: w!("*.mp4;*.m4v;*.mov;*.wmv;*.mkv;*.webm"),
            }])?;
            d.SetTitle(&HSTRING::from(tr("Video na živú tapetu")))?;
        }
        // Nastavenia sú vlastníkom okna, takže dovtedy čakajú a okno sa nedá otvoriť dvakrát.
        d.Show((owner != 0).then_some(HWND(owner as _)))?;
        let name = d.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = name.to_string();
        CoTaskMemFree(Some(name.0.cast()));
        Ok::<_, Error>(path?)
    };
    if let Ok(path) = ask() {
        print!("{path}");
    }
}

// --- Pomocný proces ---

static DISPLAY_OFF: AtomicBool = AtomicBool::new(false);

/// Skončí, keď Ostro zavrie rúru, aj keby spadlo.
pub fn serve(what: OsString, on_battery: bool) {
    std::thread::spawn(|| {
        let _ = io::stdin().read_to_end(&mut Vec::new());
        std::process::exit(0);
    });
    if let Err(e) = run(what, on_battery) {
        let t = HSTRING::from(tf("Živá tapeta sa nedá spustiť. {}", &[&e.message()]));
        unsafe { MessageBoxW(None, &t, w!("Ostro"), MB_ICONWARNING | MB_SETFOREGROUND) };
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_POWERBROADCAST if wp.0 as u32 == PBT_POWERSETTINGCHANGE => {
                let s = &*(lp.0 as *const POWERBROADCAST_SETTING);
                if s.PowerSetting == GUID_CONSOLE_DISPLAY_STATE {
                    DISPLAY_OFF.store(s.Data[0] == 0, Relaxed);
                }
            }
            // Prieskumník sa reštartoval, nové okno pracovnej plochy si vyžiada nový proces.
            WM_DESTROY => PostQuitMessage(0),
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
    LRESULT(1)
}

/// Okno je súčasťou pracovnej plochy Prieskumníka a čaká naň aj on. Toto vlákno preto iba vybavuje správy,
/// kreslí sa na druhom.
fn run(what: OsString, on_battery: bool) -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = w!("OstroTapeta");
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            lpszClassName: class,
            ..Default::default()
        });
        // shortcut: iba hlavný monitor, ako celý ostrov. Pri viacerých monitoroch pridať okno na každý.
        let mon = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        GetMonitorInfoW(mon, &mut mi).ok()?;
        let ex = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_NOREDIRECTIONBITMAP;
        let hwnd = CreateWindowExW(ex, class, w!("Ostro"), WS_POPUP, 0, 0, 1, 1, None, None, Some(inst), None)?;
        SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)?;
        let _ =
            RegisterPowerSettingNotification(HANDLE(hwnd.0), &GUID_CONSOLE_DISPLAY_STATE, DEVICE_NOTIFY_WINDOW_HANDLE);
        attach(hwnd, mi.rcMonitor)?;

        let (h, m, failed) = (hwnd.0 as isize, mon.0 as isize, Arc::new(Mutex::new(None)));
        let out = failed.clone();
        std::thread::spawn(move || {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let (hwnd, mon) = (HWND(h as _), HMONITOR(m as _));
            if let Err(e) = show(hwnd, mon, mi.rcMonitor, &what, on_battery) {
                *out.lock().unwrap() = Some(e);
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        });
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            DispatchMessageW(&msg);
        }
        failed.lock().unwrap().take().map_or(Ok(()), Err)
    }
}

/// Vloží okno medzi tapetu Windows a ikony. Nemá to verejné rozhranie, takto to robia všetky živé tapety.
unsafe fn attach(hwnd: HWND, r: RECT) -> Result<()> {
    unsafe {
        let icons = w!("SHELLDLL_DefView");
        let mut place = None;
        // Hneď po prihlásení plocha ešte nemusí existovať.
        for _ in 0..60 {
            if let Ok(progman) = FindWindowW(w!("Progman"), None) {
                // Požiada Prieskumníka, aby ikony oddelil od tapety.
                SendMessageTimeoutW(progman, 0x052C, WPARAM(0xD), LPARAM(1), SMTO_NORMAL, 1000, None);
                let layered = GetWindowLongPtrW(progman, GWL_EXSTYLE) as u32 & WS_EX_NOREDIRECTIONBITMAP.0 != 0;
                if layered {
                    // Windows 11 24H2 a novší: ikony aj tapeta sú vnútri jedného okna.
                    place = FindWindowExW(Some(progman), None, icons, None).ok().map(|i| (progman, i));
                } else {
                    // Staršie Windows: samostatné okno hneď za tým, v ktorom sú ikony.
                    let mut top = FindWindowExW(None, None, None, None);
                    while let Ok(w) = top {
                        if FindWindowExW(Some(w), None, icons, None).is_ok() {
                            place = FindWindowExW(None, Some(w), w!("WorkerW"), None).ok().map(|w| (w, HWND_TOP));
                        }
                        top = FindWindowExW(None, Some(w), None, None);
                    }
                }
            }
            if place.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        let (parent, after) = place.ok_or_else(|| Error::new(E_FAIL, tr("Pracovná plocha Windows sa nenašla.")))?;
        SetWindowLongPtrW(hwnd, GWL_STYLE, (WS_CHILD | WS_VISIBLE).0 as isize);
        SetParent(hwnd, Some(parent))?;
        let mut at = [POINT { x: r.left, y: r.top }];
        MapWindowPoints(None, Some(parent), &mut at);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        SetWindowPos(hwnd, Some(after), at[0].x, at[0].y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW)
    }
}

// --- Kedy stáť ---

fn paused(mon: HMONITOR, on_battery: bool) -> bool {
    let mut p = SYSTEM_POWER_STATUS::default();
    let battery = unsafe { GetSystemPowerStatus(&mut p) }.is_ok() && p.ACLineStatus == 0;
    (battery && !on_battery) || DISPLAY_OFF.load(Relaxed) || locked() || covered(mon)
}

fn locked() -> bool {
    unsafe {
        match OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) {
            Ok(d) => {
                let _ = CloseDesktop(d);
                false
            }
            Err(_) => true,
        }
    }
}

/// Zakrýva niektoré okno celú plochu monitora?
fn covered(mon: HMONITOR) -> bool {
    struct Look {
        mon: HMONITOR,
        found: bool,
    }
    unsafe extern "system" fn one(hwnd: HWND, l: LPARAM) -> BOOL {
        unsafe {
            let l = &mut *(l.0 as *mut Look);
            let ex = WINDOW_EX_STYLE(GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32);
            let ghost = ex.0 & (WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE).0 != 0;
            if ghost || !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
                return true.into();
            }
            // Okná na inej virtuálnej ploche a uspané appky sú „viditeľné“, ale nevidno ich.
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4);
            if cloaked != 0 || MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL) != l.mon {
                return true.into();
            }
            let mut name = [0u16; 32];
            let n = GetClassNameW(hwnd, &mut name) as usize;
            let name = String::from_utf16_lossy(&name[..n]);
            let (mut r, mut mi) = (RECT::default(), MONITORINFO { cbSize: 40, ..Default::default() });
            let _ = GetWindowRect(hwnd, &mut r);
            let _ = GetMonitorInfoW(l.mon, &mut mi);
            let m = mi.rcWork;
            let full = r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom;
            l.found = full && name != "Progman" && name != "WorkerW";
            (!l.found).into()
        }
    }
    let mut l = Look { mon, found: false };
    unsafe { _ = EnumWindows(Some(one), LPARAM((&raw mut l) as isize)) };
    l.found
}

// --- Kreslenie ---

/// Funkcia z knižnice načítanej až tu. Pri bežnom prepojení by knižnice na video načítal aj samotný ostrov
/// a vo Windows N, kde chýbajú, by sa vôbec nespustil.
unsafe fn load<T>(dll: PCWSTR, name: PCSTR) -> Result<T> {
    unsafe {
        let m = LoadLibraryExW(dll, None, LOAD_LIBRARY_SEARCH_SYSTEM32)?;
        let f = GetProcAddress(m, name).ok_or_else(Error::from_thread)?;
        Ok(transmute_copy(&f))
    }
}

fn device() -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let (mut d, mut c) = (None, None);
    let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            flags,
            None,
            D3D11_SDK_VERSION,
            Some(&mut d),
            None,
            Some(&mut c),
        )?;
        let (d, c) = (d.unwrap(), c.unwrap());
        // Prehrávač kreslí z vlastných vlákien.
        let _ = c.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
        Ok((d, c))
    }
}

fn show(hwnd: HWND, mon: HMONITOR, r: RECT, what: &OsStr, on_battery: bool) -> Result<()> {
    let (d3d, ctx) = device()?;
    let screen = ((r.right - r.left) as u32, (r.bottom - r.top) as u32);
    let scene = KINDS[1..VIDEO].iter().find(|k| what == k.0).map(|k| Scene::new(&d3d, k.0)).transpose()?;
    let video = if scene.is_none() { Some(Video::open(&d3d, what, None)?) } else { None };
    let (size, crop) = match &video {
        // Mäkkým scénam stačí polovičné rozlíšenie, grafika tak má štvrtinu práce.
        None => ((screen.0.div_ceil(2), screen.1.div_ceil(2)), MFVideoNormalizedRect::default()),
        Some(v) => fit(v.size, screen),
    };
    unsafe {
        let dev: IDXGIDevice = d3d.cast()?;
        let factory: IDXGIFactory2 = dev.GetAdapter()?.GetParent()?;
        let swap = factory.CreateSwapChainForComposition(
            &d3d,
            &DXGI_SWAP_CHAIN_DESC1 {
                Width: size.0,
                Height: size.1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                ..Default::default()
            },
            None,
        )?;
        let comp: IDCompositionDevice = DCompositionCreateDevice(&dev)?;
        let target = comp.CreateTargetForHwnd(hwnd, true)?;
        let visual = comp.CreateVisual()?;
        visual.SetContent(&swap)?;
        visual.SetBitmapInterpolationMode(DCOMPOSITION_BITMAP_INTERPOLATION_MODE_LINEAR)?;
        let (kx, ky) = (screen.0 as f32 / size.0 as f32, screen.1 as f32 / size.1 as f32);
        visual.SetTransform2(&Matrix3x2 { m11: kx, m12: 0.0, m21: 0.0, m22: ky, m31: 0.0, m32: 0.0 })?;
        target.SetRoot(&visual)?;
        comp.Commit()?;

        let back: ID3D11Texture2D = swap.GetBuffer(0)?;
        let (mut time, mut stop, mut checked) = (0.0f32, false, None::<Instant>);
        const STEP: Duration = Duration::from_millis(41);
        loop {
            let began = Instant::now();
            if checked.is_none_or(|c| c.elapsed().as_millis() >= 500) {
                let was = std::mem::replace(&mut stop, checked.is_some() && paused(mon, on_battery));
                checked = Some(Instant::now());
                if let Some(v) = &video
                    && was != stop
                {
                    if stop { v.engine.Pause()? } else { v.engine.Play()? }
                }
            }
            if stop {
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
            match (&scene, &video) {
                (Some(s), _) => {
                    s.draw(&d3d, &ctx, &back, size, time)?;
                    swap.Present(1, DXGI_PRESENT(0)).ok()?;
                    // Po dni behu by malý krok času už nebol presný, preto začne odznova.
                    time = (time + began.elapsed().max(STEP).as_secs_f32()) % 100_000.0;
                    std::thread::sleep(STEP.saturating_sub(began.elapsed()));
                }
                (_, Some(v)) => {
                    if v.next_frame()? {
                        let to = RECT { right: size.0 as i32, bottom: size.1 as i32, ..Default::default() };
                        v.engine.TransferVideoFrame(&back, Some(&crop), &to, None)?;
                        swap.Present(1, DXGI_PRESENT(0)).ok()?;
                    }
                    std::thread::sleep(Duration::from_millis(8));
                }
                _ => unreachable!(),
            }
        }
    }
}

/// Video vyplní obrazovku a prebytok sa oreže. Vráti rozmer plochy na kreslenie a použitý výrez videa.
fn fit((vw, vh): (u32, u32), (sw, sh): (u32, u32)) -> ((u32, u32), MFVideoNormalizedRect) {
    let (vw, vh, sw, sh) = (vw.max(1) as f32, vh.max(1) as f32, sw as f32, sh as f32);
    let k = (sw / vw).max(sh / vh);
    let (w, h) = ((sw / k / vw).min(1.0), (sh / k / vh).min(1.0));
    let crop = MFVideoNormalizedRect {
        left: (1.0 - w) / 2.0,
        top: (1.0 - h) / 2.0,
        right: (1.0 + w) / 2.0,
        bottom: (1.0 + h) / 2.0,
    };
    // Zväčšovanie malého videa nechá na Windows, plocha tak nezaberá viac, než video potrebuje.
    let k = k.min(1.0);
    (((vw * w * k).round().max(1.0) as u32, (vh * h * k).round().max(1.0) as u32), crop)
}

struct Scene {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    data: ID3D11Buffer,
}

fn compile(entry: &str, target: PCSTR) -> Result<ID3DBlob> {
    let src = include_bytes!("wallpaper.hlsl");
    let name: Vec<u8> = entry.bytes().chain([0]).collect();
    let (mut code, mut log) = (None, None);
    unsafe {
        type Compile = unsafe extern "system" fn(
            *const c_void,
            usize,
            PCSTR,
            *const D3D_SHADER_MACRO,
            *mut c_void,
            PCSTR,
            PCSTR,
            u32,
            u32,
            *mut Option<ID3DBlob>,
            *mut Option<ID3DBlob>,
        ) -> HRESULT;
        let f: Compile = load(w!("d3dcompiler_47.dll"), s!("D3DCompile"))?;
        let r = f(
            src.as_ptr().cast(),
            src.len(),
            PCSTR::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
            PCSTR(name.as_ptr()),
            target,
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            &mut log,
        );
        if let (Err(_), Some(l)) = (r.ok(), log) {
            let t = std::slice::from_raw_parts(l.GetBufferPointer().cast::<u8>(), l.GetBufferSize());
            eprintln!("{}", String::from_utf8_lossy(t));
        }
        r.ok()?;
    }
    code.ok_or_else(|| E_FAIL.into())
}

impl Scene {
    fn new(d: &ID3D11Device, entry: &str) -> Result<Self> {
        let (v, p) = (compile("vs", s!("vs_4_0"))?, compile(entry, s!("ps_4_0"))?);
        let bytes =
            |b: &ID3DBlob| unsafe { std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize()) };
        let (mut vs, mut ps, mut data) = (None, None, None);
        unsafe {
            d.CreateVertexShader(bytes(&v), None, Some(&mut vs))?;
            d.CreatePixelShader(bytes(&p), None, Some(&mut ps))?;
            d.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: 16,
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut data),
            )?;
        }
        Ok(Self { vs: vs.unwrap(), ps: ps.unwrap(), data: data.unwrap() })
    }

    fn draw(
        &self,
        d: &ID3D11Device,
        c: &ID3D11DeviceContext,
        to: &ID3D11Texture2D,
        (w, h): (u32, u32),
        time: f32,
    ) -> Result<()> {
        let data = [w as f32, h as f32, time, 0.0];
        let mut view = None;
        unsafe {
            d.CreateRenderTargetView(to, None, Some(&mut view))?;
            c.UpdateSubresource(&self.data, 0, None, data.as_ptr().cast(), 0, 0);
            c.OMSetRenderTargets(Some(&[view]), None);
            let port = D3D11_VIEWPORT { Width: w as f32, Height: h as f32, MaxDepth: 1.0, ..Default::default() };
            c.RSSetViewports(Some(&[port]));
            c.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            c.VSSetShader(&self.vs, None);
            c.PSSetShader(&self.ps, None);
            c.PSSetConstantBuffers(0, Some(&[Some(self.data.clone())]));
            c.Draw(3, 0);
        }
        Ok(())
    }
}

#[implement(IMFMediaEngineNotify)]
struct Events(Sender<MF_MEDIA_ENGINE_EVENT>, Option<(isize, u32)>);

impl IMFMediaEngineNotify_Impl for Events_Impl {
    fn EventNotify(&self, event: u32, _: usize, _: u32) -> Result<()> {
        let _ = self.0.send(MF_MEDIA_ENGINE_EVENT(event as i32));
        if let Some((hwnd, message)) = self.1 {
            unsafe { _ = PostMessageW(Some(HWND(hwnd as _)), message, WPARAM(0), LPARAM(0)) };
        }
        Ok(())
    }
}

pub struct Video {
    pub engine: IMFMediaEngine,
    events: Receiver<MF_MEDIA_ENGINE_EVENT>,
    pub size: (u32, u32),
}

impl Drop for Video {
    fn drop(&mut self) {
        unsafe { _ = self.engine.Shutdown() };
    }
}

impl Video {
    /// Tapeta je bez zvuku a opakuje sa. S `wake` je to náhľad: hrá raz, aj so zvukom, a okno dostane správu o každej zmene.
    pub fn open(d: &ID3D11Device, path: &OsStr, wake: Option<(isize, u32)>) -> Result<Self> {
        unsafe {
            let dll = w!("mfplat.dll");
            let start: unsafe extern "system" fn(u32, u32) -> HRESULT = load(dll, s!("MFStartup"))?;
            let attributes: unsafe extern "system" fn(*mut Option<IMFAttributes>, u32) -> HRESULT =
                load(dll, s!("MFCreateAttributes"))?;
            let manager: unsafe extern "system" fn(*mut u32, *mut Option<IMFDXGIDeviceManager>) -> HRESULT =
                load(dll, s!("MFCreateDXGIDeviceManager"))?;
            start(MF_VERSION, MFSTARTUP_LITE).ok()?;
            let (mut token, mut m, mut a) = (0, None, None);
            manager(&mut token, &mut m).ok()?;
            attributes(&mut a, 3).ok()?;
            let (m, a) = (m.unwrap(), a.unwrap());
            m.ResetDevice(d, token)?;
            let (tx, events) = channel();
            let notify: IMFMediaEngineNotify = Events(tx, wake).into();
            a.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &notify)?;
            a.SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, &m)?;
            a.SetUINT32(&MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32)?;
            let make: IMFMediaEngineClassFactory =
                CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)?;
            let engine =
                make.CreateInstance(if wake.is_none() { MF_MEDIA_ENGINE_FORCEMUTE.0 as u32 } else { 0 }, &a)?;
            engine.SetLoop(wake.is_none())?;
            engine.SetSource(&BSTR::from(path.to_string_lossy().as_ref()))?;
            if wake.is_none() {
                engine.Play()?;
            }
            let mut v = Self { engine, events, size: (0, 0) };
            let bad = || Error::new(E_FAIL, tr("Video sa nedá prehrať, súbor chýba alebo má nepodporovaný formát."));
            loop {
                match v.events.recv_timeout(Duration::from_secs(20)) {
                    Ok(MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA) => break,
                    Ok(MF_MEDIA_ENGINE_EVENT_ERROR) | Err(_) => return Err(bad()),
                    _ => {}
                }
            }
            let (mut w, mut h) = (0, 0);
            v.engine.GetNativeVideoSize(Some(&mut w), Some(&mut h)).map_err(|_| bad())?;
            v.size = (w, h);
            Ok(v)
        }
    }

    /// Je pripravená nová snímka?
    pub fn next_frame(&self) -> Result<bool> {
        if self.events.try_iter().any(|e| e == MF_MEDIA_ENGINE_EVENT_ERROR) {
            return Err(Error::new(E_FAIL, tr("Prehrávanie videa zlyhalo.")));
        }
        let mut at = 0;
        // Priamo cez tabuľku funkcií: „žiadna nová snímka“ je S_FALSE, ktoré bežné volanie nerozlíši.
        let r = unsafe { (Interface::vtable(&self.engine).OnVideoStreamTick)(self.engine.as_raw(), &mut at) };
        Ok(r == S_OK)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_fills_screen() {
        let close = |a: MFVideoNormalizedRect, b: [f32; 4]| {
            [a.left, a.top, a.right, a.bottom].iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3)
        };
        let (size, crop) = fit((1920, 1080), (3840, 2160));
        assert!(size == (1920, 1080) && close(crop, [0.0, 0.0, 1.0, 1.0]));
        let (size, crop) = fit((3840, 2160), (1920, 1080));
        assert!(size == (1920, 1080) && close(crop, [0.0, 0.0, 1.0, 1.0]));
        // Video na výšku na širokej obrazovke sa oreže hore a dole.
        let (size, crop) = fit((1080, 1920), (1920, 1080));
        assert!(size == (1080, 608) && close(crop, [0.0, 0.3418, 1.0, 0.6582]), "{size:?} {crop:?}");
    }

    #[test]
    fn scenes_compile() {
        for k in &KINDS[1..VIDEO] {
            compile(k.0, s!("ps_4_0")).unwrap();
        }
        compile("vs", s!("vs_4_0")).unwrap();
    }

    /// Nakreslí scény do obrázkov: `cargo test pc_wallpaper -- --ignored`, výsledok je v `assets`.
    #[test]
    #[ignore]
    fn pc_wallpaper_previews() {
        const SIZE: (u32, u32) = (320, 180);
        let (d, c) = device().unwrap();
        for k in &KINDS[1..VIDEO] {
            let px = unsafe {
                let mut desc = D3D11_TEXTURE2D_DESC {
                    Width: SIZE.0,
                    Height: SIZE.1,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                    ..Default::default()
                };
                let (mut to, mut read) = (None, None);
                d.CreateTexture2D(&desc, None, Some(&mut to)).unwrap();
                (desc.Usage, desc.BindFlags, desc.CPUAccessFlags) =
                    (D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32);
                d.CreateTexture2D(&desc, None, Some(&mut read)).unwrap();
                let (to, read) = (to.unwrap(), read.unwrap());
                Scene::new(&d, k.0).unwrap().draw(&d, &c, &to, SIZE, 40.0).unwrap();
                c.CopyResource(&read, &to);
                let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                c.Map(&read, 0, D3D11_MAP_READ, 0, Some(&mut m)).unwrap();
                let row = |y: u32| {
                    std::slice::from_raw_parts(m.pData.cast::<u8>().add((y * m.RowPitch) as usize), SIZE.0 as usize * 4)
                };
                // BMP bez hlavičky súboru, riadky zdola nahor.
                let mut dib = Vec::new();
                for v in [40, SIZE.0, SIZE.1, 1 | 32 << 16, 0, SIZE.0 * SIZE.1 * 4, 0, 0, 0, 0] {
                    dib.extend(v.to_le_bytes());
                }
                (0..SIZE.1).rev().for_each(|y| dib.extend(row(y)));
                dib
            };
            unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
            let wic = crate::picture::factory().unwrap();
            let bmp = crate::picture::dib_to_bmp(&px).unwrap();
            let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("assets/tapeta-{}.png", k.0));
            crate::picture::from_bytes(&wic, &bmp, |f| crate::picture::save_png(&wic, f, &file)).unwrap();
        }
    }
}
