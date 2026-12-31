//! Liquid glass: živý výrez obrazovky za ostrovom, rozmazaný a na okrajoch ohnutý.
use crate::gfx::*;
use crate::settings::Edge;
use std::mem::ManuallyDrop;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::core::{Interface, Result};

struct Shared {
    stop: AtomicBool,
    /// Správa oknu už čaká, ďalšiu netreba posielať.
    pending: AtomicBool,
}

pub struct Glass {
    shared: Arc<Shared>,
    behind: ID2D1Bitmap1,
    blur: ID2D1Effect,
    bend: ID2D1Effect,
    size: (u32, u32),
    /// Tvar, pre ktorý platí aktuálna mapa ohybu.
    map_for: (i32, i32, i32, i32),
    /// Matné sklo bez ohnutých okrajov, pre Apple dock.
    pub matte: bool,
}

struct Capture {
    d3d: ID3D11Device,
    ctx: ID3D11DeviceContext,
    lock: ID2D1Multithread,
    output: IDXGIOutput1,
    tex: ID3D11Texture2D,
    area: RECT,
    notify: isize,
    message: u32,
}

impl Glass {
    /// `area` je výrez v súradniciach monitora.
    pub fn new(
        g: &Gfx,
        dc: &ID2D1DeviceContext,
        mon: HMONITOR,
        area: RECT,
        notify: HWND,
        message: u32,
    ) -> Result<Self> {
        let size = ((area.right - area.left) as u32, (area.bottom - area.top) as u32);
        unsafe {
            let adapter = g.d3d.cast::<IDXGIDevice>()?.GetAdapter()?;
            let mut i = 0;
            let output: IDXGIOutput1 = loop {
                let o = adapter.EnumOutputs(i)?;
                if o.GetDesc()?.Monitor == mon {
                    break o.cast()?;
                }
                i += 1;
            };
            let mut tex = None;
            g.d3d.CreateTexture2D(
                &D3D11_TEXTURE2D_DESC {
                    Width: size.0,
                    Height: size.1,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut tex),
            )?;
            let tex = tex.unwrap();
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                colorContext: ManuallyDrop::new(None),
            };
            let behind = dc.CreateBitmapFromDxgiSurface(&tex.cast::<IDXGISurface>()?, Some(&props))?;

            let blur = dc.CreateEffect(&CLSID_D2D1GaussianBlur)?;
            blur.SetInput(0, &behind, true);
            set(&blur, D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0, D2D1_PROPERTY_TYPE_ENUM, D2D1_BORDER_MODE_HARD.0 as u32)?;
            // Rozmazanie farby zošedne, sýtosť ich vráti. Skutočné sklo ich tiež zvýrazní.
            let vivid = dc.CreateEffect(&CLSID_D2D1Saturation)?;
            vivid.SetInput(0, &blur.GetOutput()?, true);
            set(&vivid, D2D1_SATURATION_PROP_SATURATION.0, D2D1_PROPERTY_TYPE_FLOAT, 1.6f32.to_bits())?;
            let bend = dc.CreateEffect(&CLSID_D2D1DisplacementMap)?;
            bend.SetInput(0, &vivid.GetOutput()?, true);
            let (r, gr) = (D2D1_CHANNEL_SELECTOR_R.0 as u32, D2D1_CHANNEL_SELECTOR_G.0 as u32);
            set(&bend, D2D1_DISPLACEMENTMAP_PROP_X_CHANNEL_SELECT.0, D2D1_PROPERTY_TYPE_ENUM, r)?;
            set(&bend, D2D1_DISPLACEMENTMAP_PROP_Y_CHANNEL_SELECT.0, D2D1_PROPERTY_TYPE_ENUM, gr)?;

            let shared = Arc::new(Shared { stop: AtomicBool::new(false), pending: AtomicBool::new(false) });
            let cap = Capture {
                d3d: g.d3d.clone(),
                ctx: g.d3d_ctx.clone(),
                lock: g.factory.cast()?,
                output,
                tex,
                area,
                notify: notify.0 as isize,
                message,
            };
            let s = shared.clone();
            std::thread::Builder::new().stack_size(128 << 10).spawn(move || cap.run(&s)).expect("vlákno skla");
            Ok(Self { shared, behind, blur, bend, size, map_for: (0, 0, 0, 0), matte: false })
        }
    }

    pub fn seen(&self) {
        self.shared.pending.store(false, Relaxed);
    }

    /// Nakreslí sklo v pixeloch okna. Volajúci už orezal kreslenie na tvar ostrova.
    pub fn draw(&mut self, p: &Painter, shape: Rect, radius: f32, hanging: Option<Edge>, k: f32) -> Result<()> {
        let key = (shape.left as i32, (shape.right - shape.left) as i32, (shape.bottom - shape.top) as i32, radius as i32);
        // Matné sklo okraje neohýba, stačí mu jedna mapa pre všetky tvary.
        if key != self.map_for && !(self.matte && self.map_for != (0, 0, 0, 0)) {
            let map = bend_map(self.size, shape, radius, hanging, 26.0 * k);
            unsafe { self.bend.SetInput(1, &p.bitmap(self.size.0, self.size.1, &map)?, true) };
            self.map_for = key;
        }
        unsafe {
            let float = D2D1_PROPERTY_TYPE_FLOAT;
            set(&self.blur, D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0, float, (if self.matte { 22.0 } else { 5.0 } * k).to_bits())?;
            set(&self.bend, D2D1_DISPLACEMENTMAP_PROP_SCALE.0, float, (if self.matte { 0.0 } else { 56.0 } * k).to_bits())?;
            p.dc.DrawImage(
                &self.bend.GetOutput()?,
                None,
                None,
                D2D1_INTERPOLATION_MODE_LINEAR,
                D2D1_COMPOSITE_MODE_SOURCE_OVER,
            );
        }
        Ok(())
    }
}

impl Drop for Glass {
    fn drop(&mut self) {
        self.shared.stop.store(true, Relaxed);
        let _ = &self.behind;
    }
}

unsafe fn set(e: &ID2D1Effect, i: i32, t: D2D1_PROPERTY_TYPE, v: u32) -> Result<()> {
    unsafe { e.SetValue(i as u32, t, &v.to_ne_bytes()) }
}

/// Mapa ohybu: červená a zelená hovoria, o koľko ďalej sa má pixel pozrieť. 128 = neohýbať.
// shortcut: počíta sa na CPU pri každej zmene veľkosti, pri 4K a 200 % ju nahradiť shaderom.
fn bend_map((w, h): (u32, u32), s: Rect, radius: f32, hanging: Option<Edge>, band: f32) -> Vec<u8> {
    // Hrana pri okraji obrazovky sa neohýba, preto sa tvar na tú stranu predĺži.
    let (mut s, far) = (s, 4.0 * band + radius);
    match hanging {
        Some(Edge::Top) => s.top -= far,
        Some(Edge::Left) => s.left -= far,
        Some(Edge::Right) => s.right += far,
        None => {}
    }
    let (cx, cy) = ((s.left + s.right) / 2.0, (s.top + s.bottom) / 2.0);
    let (hx, hy) = ((s.right - s.left) / 2.0 - radius, (s.bottom - s.top) / 2.0 - radius);
    let mut out = vec![128u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
            let (qx, qy) = (dx.abs() - hx, dy.abs() - hy);
            let len = qx.max(0.0).hypot(qy.max(0.0));
            let dist = len + qx.max(qy).min(0.0) - radius;
            let px = &mut out[((y * w + x) * 4) as usize..][..4];
            px[3] = 255;
            if (-band..0.0).contains(&dist) {
                let (nx, ny) = if len > 0.0 {
                    (qx.max(0.0) / len, qy.max(0.0) / len)
                } else if qx > qy {
                    (1.0, 0.0)
                } else {
                    (0.0, 1.0)
                };
                let m = (1.0 + dist / band).powi(2);
                px[2] = (127.5 + 127.5 * nx * dx.signum() * m) as u8;
                px[1] = (127.5 + 127.5 * ny * dy.signum() * m) as u8;
            }
        }
    }
    out
}

impl Capture {
    fn run(&self, s: &Shared) {
        while !s.stop.load(Relaxed) {
            // Chyba je bežná pri zmene rozlíšenia, uzamknutí alebo výzve správcu: skúsiť znova.
            let _ = self.session(s);
            std::thread::sleep(Duration::from_millis(400));
        }
    }

    fn session(&self, s: &Shared) -> Result<()> {
        unsafe {
            let dup = self.output.DuplicateOutput(&self.d3d)?;
            let mut rects = Vec::new();
            let mut first = true;
            let mut quiet = 0u32;
            while !s.stop.load(Relaxed) {
                let (mut info, mut res) = (DXGI_OUTDUPL_FRAME_INFO::default(), None);
                // Bez čakania: AcquireNextFrame počas neho drží zámok grafiky a ostrov by sa zasekol.
                // Keď sa za sklom dlhšie nič nedeje, stačí sa pozrieť 20× za sekundu.
                std::thread::sleep(Duration::from_millis(if quiet > 60 { 50 } else { 15 }));
                quiet = quiet.saturating_add(1);
                match dup.AcquireNextFrame(0, &mut info, &mut res) {
                    Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => continue,
                    r => r?,
                }
                let changed = first || (info.LastPresentTime != 0 && self.touched(&dup, &info, &mut rects));
                if changed && let Some(res) = res {
                    let a = &self.area;
                    let area = D3D11_BOX {
                        left: a.left as u32,
                        top: a.top as u32,
                        front: 0,
                        right: a.right as u32,
                        bottom: a.bottom as u32,
                        back: 1,
                    };
                    let frame: ID3D11Texture2D = res.cast()?;
                    self.lock.Enter();
                    self.ctx.CopySubresourceRegion(&self.tex, 0, 0, 0, 0, &frame, 0, Some(&area));
                    self.ctx.Flush();
                    self.lock.Leave();
                    first = false;
                    quiet = 0;
                    if !s.pending.swap(true, Relaxed) {
                        let _ = PostMessageW(Some(HWND(self.notify as _)), self.message, WPARAM(0), LPARAM(0));
                    }
                }
                dup.ReleaseFrame()?;
            }
            Ok(())
        }
    }

    /// Zmenilo sa niečo práve za ostrovom?
    unsafe fn touched(
        &self,
        dup: &IDXGIOutputDuplication,
        info: &DXGI_OUTDUPL_FRAME_INFO,
        buf: &mut Vec<RECT>,
    ) -> bool {
        const R: usize = size_of::<RECT>();
        const M: usize = size_of::<DXGI_OUTDUPL_MOVE_RECT>();
        let n = info.TotalMetadataBufferSize as usize;
        if n == 0 {
            return false;
        }
        buf.resize(n / R + 1, RECT::default());
        let hit = |r: &RECT| {
            let a = &self.area;
            // Presne táto plocha = prekreslil sa sám ostrov. Bez výnimky by sa sklo točilo dokola.
            r != a && r.left < a.right && r.right > a.left && r.top < a.bottom && r.bottom > a.top
        };
        let cap = (buf.len() * R) as u32;
        let mut used = 0;
        unsafe {
            if dup.GetFrameMoveRects(cap, buf.as_mut_ptr().cast(), &mut used).is_err() {
                return true;
            }
            let moves = std::slice::from_raw_parts(buf.as_ptr().cast::<DXGI_OUTDUPL_MOVE_RECT>(), used as usize / M);
            if moves.iter().any(|m| hit(&m.DestinationRect)) {
                return true;
            }
            if dup.GetFrameDirtyRects(cap, buf.as_mut_ptr(), &mut used).is_err() {
                return true;
            }
        }
        buf[..used as usize / R].iter().any(hit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_is_neutral_in_middle_and_bends_out_at_edges() {
        let m = bend_map((200, 100), rect(20.0, 0.0, 160.0, 80.0), 20.0, Some(Edge::Top), 15.0);
        let at = |x: usize, y: usize| (m[(y * 200 + x) * 4 + 2], m[(y * 200 + x) * 4 + 1]);
        assert_eq!(at(100, 30), (128, 128));
        assert!(at(21, 30).0 < 60 && at(178, 30).0 > 190);
        assert!(at(100, 78).1 > 190);
        assert_eq!(at(100, 0), (128, 128), "horná hrana notchu sa neohýba");
        assert_eq!(at(5, 5), (128, 128));
    }
}
