//! Tenká vrstva nad Direct3D 11, Direct2D, DirectWrite a DirectComposition.
use crate::icons::{self, Seg};
use crate::theme::{Theme, WHITE, fade, tone};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::mem::ManuallyDrop;
use windows::Win32::Foundation::{HMODULE, HWND};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Memory::{HeapOptimizeResources, HeapSetInformation};
use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
use windows::core::{BOOL, Interface, PCWSTR, Result, w};
use windows_numerics::{Matrix3x2, Vector2};

pub type Color = D2D1_COLOR_F;
pub type Rect = D2D_RECT_F;

pub fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { left: x, top: y, right: x + w, bottom: y + h }
}

pub fn v2(x: f32, y: f32) -> Vector2 {
    Vector2 { x, y }
}

pub const PIXEL: D2D1_PIXEL_FORMAT =
    D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED };

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Font {
    Regular,
    Semibold,
    Mono,
    Code,
}

#[derive(Clone, Copy)]
pub enum Align {
    Left,
    Center,
    Right,
}

pub fn device(kind: D3D_DRIVER_TYPE) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let (mut d, mut c) = (None, None);
    unsafe {
        D3D11CreateDevice(
            None,
            kind,
            HMODULE::default(),
            // Bez vlákien ovládača: menej pamäte, kreslí iba jedno vlákno.
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS,
            None,
            D3D11_SDK_VERSION,
            Some(&mut d),
            None,
            Some(&mut c),
        )?;
    }
    Ok((d.unwrap(), c.unwrap()))
}

pub struct Gfx {
    pub d3d: ID3D11Device,
    pub d3d_ctx: ID3D11DeviceContext,
    pub factory: ID2D1Factory1,
    d2d: ID2D1Device,
    dcomp: IDCompositionDevice,
    dxgi: IDXGIFactory2,
    dwrite: IDWriteFactory,
    round: ID2D1StrokeStyle,
    formats: RefCell<HashMap<(Font, u32), IDWriteTextFormat>>,
    icons: RefCell<HashMap<&'static str, ID2D1PathGeometry>>,
    /// Vytvorené pre sklenú tému, teda na grafickej karte.
    pub glass: bool,
}

impl Gfx {
    /// Vráti Windowsu pamäť, ktorú si grafika a knižnice nechali do zásoby.
    pub fn trim(&self) {
        unsafe {
            self.d2d.ClearResources(0);
            self.d3d_ctx.Flush();
            if let Ok(d) = self.d3d.cast::<IDXGIDevice3>() {
                d.Trim();
            }
            let info = [1u32, 0]; // HEAP_OPTIMIZE_RESOURCES_INFORMATION, verzia 1
            let _ = HeapSetInformation(None, HeapOptimizeResources, Some(info.as_ptr().cast()), 8);
            // Čo appka v pokoji nepotrebuje, nech z RAM odíde. Pri ďalšom použití si to Windows načíta späť.
            let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
        }
    }

    pub fn new(glass: bool) -> Result<Self> {
        unsafe {
            // Kreslí procesor (WARP): ostrov potom berie asi 18 MB namiesto 76 MB, ovládač grafiky sa nenačíta.
            // Sklo sníma obrazovku a to bez grafickej karty nejde. Druhý typ je náhrada, keď prvý nie je dostupný.
            let mut kinds = [D3D_DRIVER_TYPE_WARP, D3D_DRIVER_TYPE_HARDWARE];
            if glass {
                kinds.reverse();
            }
            let (d3d, d3d_ctx) = device(kinds[0]).or_else(|_| device(kinds[1]))?;
            let _ = d3d_ctx.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);

            let dev: IDXGIDevice1 = d3d.cast()?;
            dev.SetMaximumFrameLatency(1)?;
            let dxgi: IDXGIFactory2 = dev.GetAdapter()?.GetParent()?;
            let factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_MULTI_THREADED, None)?;
            let d2d = factory.CreateDevice(&dev)?;
            d2d.SetMaximumTextureMemory(8 << 20);
            let round = factory.cast::<ID2D1Factory>()?.CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    dashCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    miterLimit: 10.0,
                    ..Default::default()
                },
                None,
            )?;
            Ok(Self {
                glass,
                dcomp: DCompositionCreateDevice(&dev)?,
                dwrite: DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?,
                formats: Default::default(),
                icons: Default::default(),
                d3d,
                d3d_ctx,
                factory,
                d2d,
                dxgi,
                round,
            })
        }
    }

    fn format(&self, font: Font, size: f32) -> Result<IDWriteTextFormat> {
        let key = (font, (size * 10.0) as u32);
        if let Some(f) = self.formats.borrow().get(&key) {
            return Ok(f.clone());
        }
        let (new, old, weight) = match font {
            Font::Regular => (w!("Segoe UI Variable Text"), w!("Segoe UI"), DWRITE_FONT_WEIGHT_NORMAL),
            Font::Semibold => (w!("Segoe UI Variable Display"), w!("Segoe UI"), DWRITE_FONT_WEIGHT_SEMI_BOLD),
            Font::Mono => (w!("Cascadia Mono"), w!("Consolas"), DWRITE_FONT_WEIGHT_SEMI_BOLD),
            Font::Code => (w!("Cascadia Mono"), w!("Consolas"), DWRITE_FONT_WEIGHT_NORMAL),
        };
        unsafe {
            let family = installed(&self.dwrite, new, old)?;
            let f = self.dwrite.CreateTextFormat(
                family,
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("sk-SK"),
            )?;
            let dots = self.dwrite.CreateEllipsisTrimmingSign(&f)?;
            f.SetTrimming(
                &DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() },
                &dots,
            )?;
            self.formats.borrow_mut().insert(key, f.clone());
            Ok(f)
        }
    }

    pub fn path(&self, segs: &[Seg], filled: bool) -> Result<ID2D1PathGeometry> {
        unsafe {
            let g: ID2D1PathGeometry = self.factory.cast::<ID2D1Factory>()?.CreatePathGeometry()?;
            let sink = g.Open()?;
            sink.SetFillMode(D2D1_FILL_MODE_WINDING);
            let begin = if filled { D2D1_FIGURE_BEGIN_FILLED } else { D2D1_FIGURE_BEGIN_HOLLOW };
            let mut open = false;
            for s in segs {
                match *s {
                    Seg::Move(x, y) => {
                        if open {
                            sink.EndFigure(D2D1_FIGURE_END_OPEN);
                        }
                        sink.BeginFigure(v2(x, y), begin);
                        open = true;
                    }
                    Seg::Line(x, y) => sink.AddLine(v2(x, y)),
                    Seg::Curve([a, b, c, d, e, f]) => {
                        sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: v2(a, b), point2: v2(c, d), point3: v2(e, f) })
                    }
                    Seg::Close => {
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        open = false;
                    }
                }
            }
            if open {
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
            }
            sink.Close()?;
            Ok(g)
        }
    }
}

/// Windows 10 nové písma nemá a DirectWrite by si náhradu vybral sám.
fn installed(d: &IDWriteFactory, new: PCWSTR, old: PCWSTR) -> Result<PCWSTR> {
    let (mut all, mut at, mut found) = (None, 0, BOOL(0));
    unsafe {
        d.GetSystemFontCollection(&mut all, false)?;
        if let Some(all) = all {
            all.FindFamilyName(new, &mut at, &mut found)?;
        }
    }
    Ok(if found.as_bool() { new } else { old })
}

/// Swapchain pripnutý na okno cez DirectComposition, s priehľadnosťou.
pub struct Surface {
    swap: IDXGISwapChain1,
    pub dc: ID2D1DeviceContext,
    brush: ID2D1SolidColorBrush,
    target: Option<IDCompositionTarget>,
    _visual: IDCompositionVisual,
    size: (u32, u32),
}

impl Surface {
    pub fn new(g: &Gfx, hwnd: HWND, w: u32, h: u32) -> Result<Self> {
        unsafe {
            let swap = g.dxgi.CreateSwapChainForComposition(
                &g.d3d,
                &DXGI_SWAP_CHAIN_DESC1 {
                    Width: w,
                    Height: h,
                    Format: PIXEL.format,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    BufferCount: 2,
                    Scaling: DXGI_SCALING_STRETCH,
                    SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                    AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                    ..Default::default()
                },
                None,
            )?;
            let dc = g.d2d.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = dc.CreateSolidColorBrush(&Color::default(), None)?;
            let target = g.dcomp.CreateTargetForHwnd(hwnd, true)?;
            let visual = g.dcomp.CreateVisual()?;
            visual.SetContent(&swap)?;
            target.SetRoot(&visual)?;
            g.dcomp.Commit()?;
            let s = Self { swap, dc, brush, target: Some(target), _visual: visual, size: (w, h) };
            s.bind()?;
            Ok(s)
        }
    }

    /// Okno môže mať iba jeden cieľ. Pred novým `Surface` pre to isté okno treba starý pustiť.
    pub fn detach(&mut self) {
        self.target = None;
    }

    fn bind(&self) -> Result<()> {
        unsafe {
            let buf: IDXGISurface = self.swap.GetBuffer(0)?;
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: PIXEL,
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                colorContext: ManuallyDrop::new(None),
            };
            let bmp = self.dc.CreateBitmapFromDxgiSurface(&buf, Some(&props))?;
            self.dc.SetTarget(&bmp);
            Ok(())
        }
    }

    pub fn resize(&mut self, w: u32, h: u32) -> Result<()> {
        if self.size == (w, h) || w == 0 || h == 0 {
            return Ok(());
        }
        unsafe {
            self.dc.SetTarget(None);
            self.swap.ResizeBuffers(0, w, h, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))?;
        }
        self.size = (w, h);
        self.bind()
    }

    pub fn begin<'a>(&'a self, g: &'a Gfx) -> Painter<'a> {
        unsafe {
            self.dc.BeginDraw();
            self.dc.SetTransform(&Matrix3x2::identity());
            self.dc.Clear(None);
        }
        self.painter(g)
    }

    /// Bez začatia kreslenia stačí na vytváranie bitmáp.
    pub fn painter<'a>(&'a self, g: &'a Gfx) -> Painter<'a> {
        Painter { g, dc: &self.dc, brush: &self.brush, alpha: Cell::new(1.0), look: Cell::new(None) }
    }

    pub fn end(&self, sync: u32) -> Result<()> {
        unsafe {
            self.dc.EndDraw(None, None)?;
            self.swap.Present(sync, DXGI_PRESENT(0)).ok()
        }
    }
}

/// Pás dlhého zoznamu v pamäti grafiky, pri posune sa dokreslí iba to, čo pribudlo.
/// Text celého veľkého okna trvá okolo 37 ms, takto sa posúvanie zmestí do jednej snímky.
/// Pixel zoznamu `y` je v páse na `y % výška`, hotový obraz sa preto nikdy nekopíruje.
#[derive(Default)]
pub struct Strip {
    page: Option<ID2D1Bitmap1>,
    size: (u32, u32),
    /// Ktorý pixel zoznamu je hore.
    at: i64,
    ok: bool,
}

/// Rozdelí pixely zoznamu od `from` po `to` na hraniciach pásu: začiatok, koniec a pixel, ktorý je v páse na nule.
fn wrapped(from: i64, to: i64, h: i64) -> impl Iterator<Item = (i64, i64, i64)> {
    (from.div_euclid(h)..=(to - 1).div_euclid(h)).map(move |n| (from.max(n * h), to.min(n * h + h), n * h))
}

impl Strip {
    /// Obsah sa zmenil, nabudúce sa nakreslí celý.
    pub fn stale(&mut self) {
        self.ok = false;
    }

    /// Pripraví výrez od pixelu `at`. `rows` kreslí zoznam od prvého po druhý pixel tak, aby bol tretí na nule.
    /// Volať mimo kreslenia.
    pub fn update(&mut self, p: &Painter, size: (u32, u32), at: i64, rows: impl Fn(i64, i64, i64)) -> Result<()> {
        if self.size != size || self.page.is_none() {
            // Najprv uvoľniť starý, pri zväčšovaní okna by boli v pamäti oba.
            self.page = None;
            self.page = Some(p.canvas(size.0, size.1)?);
            (self.size, self.ok) = (size, false);
        }
        let (d, h) = (at - self.at, size.1 as i64);
        let Some(page) = self.page.as_ref().filter(|_| !self.ok || d != 0) else { return Ok(()) };
        let (from, to) = match self.ok && d.abs() < h {
            true if d > 0 => (at + h - d, at + h),
            true => (at, at - d),
            false => (at, at + h),
        };
        unsafe {
            let old = p.dc.GetTarget()?;
            p.dc.SetTarget(page);
            p.dc.BeginDraw();
            for (a, b, zero) in wrapped(from, to, h) {
                p.place(0.0, 0.0, 1.0);
                p.crop(rect(0.0, (a - zero) as f32, size.0 as f32, (b - a) as f32), || {
                    p.dc.Clear(None);
                    rows(a, b, zero);
                });
            }
            let done = p.dc.EndDraw(None, None);
            p.dc.SetTarget(&old);
            done?;
        }
        (self.at, self.ok) = (at, true);
        Ok(())
    }

    /// Nakreslí pripravený výrez na pixel (`x`, `y`).
    pub fn draw(&self, p: &Painter, x: f32, y: f32) {
        let Some(page) = &self.page else { return };
        let (w, h) = (self.size.0 as f32, self.size.1 as i64);
        p.place(0.0, 0.0, 1.0);
        for (a, b, zero) in wrapped(self.at, self.at + h, h) {
            let to = rect(x, y + (a - self.at) as f32, w, (b - a) as f32);
            let from = rect(0.0, (a - zero) as f32, w, (b - a) as f32);
            let how = D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR;
            unsafe { p.dc.DrawBitmap(page, Some(&to), 1.0, how, Some(&from), None) };
        }
    }
}

pub struct Painter<'a> {
    pub g: &'a Gfx,
    pub dc: &'a ID2D1DeviceContext,
    brush: &'a ID2D1SolidColorBrush,
    /// Násobí každú farbu, na prelínanie celého obsahu.
    pub alpha: Cell<f32>,
    /// Vlastné pozadie a text, podľa nich sa prefarbia neutrálne farby.
    look: Cell<Option<(Color, Color)>>,
}

impl Painter<'_> {
    /// Ďalej kreslí vo vzhľade `th`, vstavané témy nič nemenia.
    pub fn wear(&self, th: Option<&Theme>) {
        self.look.set(th.filter(|t| t.edge.is_some()).map(|t| (t.bg, t.text)));
    }

    pub fn tone(&self, c: Color) -> Color {
        self.look.get().map_or(c, |(bg, text)| tone(c, bg, text))
    }

    pub fn ink(&self, c: Color) -> &ID2D1SolidColorBrush {
        unsafe { self.brush.SetColor(&fade(self.tone(c), self.alpha.get())) };
        self.brush
    }

    /// Súradnice ďalej v jednotkách s mierkou `k` a počiatkom v (`x`, `y`) pixeloch.
    pub fn place(&self, x: f32, y: f32, k: f32) {
        unsafe { self.dc.SetTransform(&Matrix3x2 { m11: k, m12: 0.0, m21: 0.0, m22: k, m31: x, m32: y }) }
    }

    pub fn fill(&self, r: Rect, radius: f32, c: Color) {
        unsafe {
            self.dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius }, self.ink(c))
        }
    }

    /// Lesklá hrana skla: svetlo dopadá zľava hore a odráža sa vpravo dole.
    pub fn rim(&self, geo: &ID2D1PathGeometry, r: Rect, width: f32) -> Result<()> {
        let stop = |position, a| D2D1_GRADIENT_STOP { position, color: fade(WHITE, a) };
        let stops = [stop(0.0, 0.6), stop(0.35, 0.14), stop(0.65, 0.1), stop(1.0, 0.45)];
        let line =
            D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: v2(r.left, r.top), endPoint: v2(r.right, r.bottom) };
        unsafe {
            let dc: &ID2D1RenderTarget = self.dc;
            let stops = dc.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
            dc.DrawGeometry(geo, &dc.CreateLinearGradientBrush(&line, None, &stops)?, width, None);
        }
        Ok(())
    }

    pub fn stroke(&self, r: Rect, radius: f32, width: f32, c: Color) {
        unsafe {
            self.dc.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius },
                self.ink(c),
                width,
                None,
            )
        }
    }

    /// Okraj plochy `r`, celý vnútri. Vstavané témy majú jemnú hranu s priehľadnosťou `soft`.
    pub fn border(&self, r: Rect, radius: f32, th: &Theme, soft: f32) {
        let (c, w) = th.edge.unwrap_or((fade(WHITE, soft), 1.0));
        let i = w / 2.0;
        let r = Rect { left: r.left + i, top: r.top + i, right: r.right - i, bottom: r.bottom - i };
        if w > 0.0 {
            self.stroke(r, (radius - i).max(0.0), w, c);
        }
    }

    pub fn circle(&self, x: f32, y: f32, r: f32, c: Color) {
        self.fill(rect(x - r, y - r, 2.0 * r, 2.0 * r), r, c);
    }

    pub fn text(&self, s: &str, r: Rect, font: Font, size: f32, align: Align, c: Color) {
        let Ok(f) = self.g.format(font, size) else { return };
        let utf16: Vec<u16> = s.encode_utf16().collect();
        let wrap = r.bottom - r.top > size * 3.0;
        // Direct2D si pre každú novú priehľadnosť textu odloží dáta, ktoré už nevráti. Pri plynulom prelínaní
        // by to boli desiatky MB, preto má iba 32 krokov.
        let a = (c.a * self.alpha.get() * 32.0).round() / 32.0;
        unsafe {
            let _ = f.SetTextAlignment(match align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            let _ = f.SetParagraphAlignment(if wrap {
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR
            } else {
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER
            });
            let _ = f.SetWordWrapping(if wrap { DWRITE_WORD_WRAPPING_WRAP } else { DWRITE_WORD_WRAPPING_NO_WRAP });
            self.brush.SetColor(&Color { a, ..self.tone(c) });
            self.dc.DrawText(
                &utf16,
                &f,
                &r,
                self.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    pub fn width(&self, s: &str, font: Font, size: f32) -> f32 {
        let utf16: Vec<u16> = s.encode_utf16().collect();
        let measure = || unsafe {
            let l = self.g.dwrite.CreateTextLayout(&utf16, &self.g.format(font, size)?, 1e4, 1e4)?;
            let mut m = DWRITE_TEXT_METRICS::default();
            l.GetMetrics(&mut m)?;
            Ok::<_, windows::core::Error>(m.widthIncludingTrailingWhitespace)
        };
        measure().unwrap_or(0.0)
    }

    pub fn line(&self, pts: &[(f32, f32)], width: f32, c: Color) {
        let Some((first, rest)) = pts.split_first() else { return };
        let mut segs = vec![Seg::Move(first.0, first.1)];
        segs.extend(rest.iter().map(|p| Seg::Line(p.0, p.1)));
        if let Ok(g) = self.g.path(&segs, false) {
            unsafe { self.dc.DrawGeometry(&g, self.ink(c), width, &self.g.round) };
        }
    }

    /// Ikona s mriežkou 24×24 zväčšená na `size`, stred v (`cx`, `cy`). `stroke` 0 = plná.
    pub fn icon(&self, path: &'static str, cx: f32, cy: f32, size: f32, stroke: f32, c: Color) {
        let geo = self.g.icons.borrow().get(path).cloned();
        let geo = match geo {
            Some(g) => g,
            None => {
                let Ok(g) = self.g.path(&icons::parse(path), true) else { return };
                self.g.icons.borrow_mut().insert(path, g.clone());
                g
            }
        };
        unsafe {
            let mut old = Matrix3x2::identity();
            self.dc.GetTransform(&mut old);
            let k = size / 24.0;
            let local = Matrix3x2 { m11: k, m12: 0.0, m21: 0.0, m22: k, m31: cx - size / 2.0, m32: cy - size / 2.0 };
            self.dc.SetTransform(&(local * old));
            if stroke > 0.0 {
                self.dc.DrawGeometry(&geo, self.ink(c), stroke, &self.g.round);
            } else {
                self.dc.FillGeometry(&geo, self.ink(c), None);
                // Tenký obrys zaoblí ostré rohy trojuholníkov.
                self.dc.DrawGeometry(&geo, self.ink(c), 1.2, &self.g.round);
            }
            self.dc.SetTransform(&old);
        }
    }

    /// Kreslenie iba vnútri obdĺžnika, na rozdiel od `clip` nič nestojí.
    pub fn crop(&self, r: Rect, f: impl FnOnce()) {
        unsafe {
            self.dc.PushAxisAlignedClip(&r, D2D1_ANTIALIAS_MODE_ALIASED);
            f();
            self.dc.PopAxisAlignedClip();
        }
    }

    pub fn clip(&self, geo: &ID2D1PathGeometry, f: impl FnOnce()) {
        unsafe {
            let mut lp = D2D1_LAYER_PARAMETERS1 {
                // Bez hraníc by procesor skladal vrstvu cez celé okno.
                contentBounds: geo.GetBounds(None).unwrap_or(rect(-1e6, -1e6, 2e6, 2e6)),
                geometricMask: ManuallyDrop::new(geo.cast().ok()),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: 1.0,
                opacityBrush: ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            self.dc.PushLayer(&lp, None);
            f();
            self.dc.PopLayer();
            ManuallyDrop::drop(&mut lp.geometricMask);
        }
    }

    /// Bitmapa z pixelov BGRA (premultiplied).
    pub fn bitmap(&self, w: u32, h: u32, px: &[u8]) -> Result<ID2D1Bitmap1> {
        assert_eq!(px.len(), (w * h * 4) as usize);
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: PIXEL,
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
            colorContext: ManuallyDrop::new(None),
        };
        unsafe { self.dc.CreateBitmap(D2D_SIZE_U { width: w, height: h }, Some(px.as_ptr().cast()), w * 4, &props) }
    }

    /// Najlepšiu kvalitu treba pri zväčšení a veľkom zmenšení. Pri miernom ju nevidno, ale 12 ikon v nej
    /// trvalo vyše 11 ms, teda dlhšie ako snímka, a posúvanie sa sekalo.
    pub fn image(&self, bmp: &ID2D1Bitmap1, r: Rect, opacity: f32) {
        let mut at = Matrix3x2::identity();
        let size = unsafe {
            self.dc.GetTransform(&mut at);
            bmp.GetSize()
        };
        let shrink = size.width / ((r.right - r.left) * at.m11);
        let mode = if (1.0..=2.5).contains(&shrink) {
            D2D1_INTERPOLATION_MODE_MULTI_SAMPLE_LINEAR
        } else {
            D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC
        };
        self.scaled(bmp, r, opacity, mode);
    }

    /// Malá ikona, ktorú vidno stále. Najlepšia kvalita by v pokoji držala 6 MB navyše a rozdiel nevidno.
    pub fn small_image(&self, bmp: &ID2D1Bitmap1, r: Rect) {
        self.scaled(bmp, r, 1.0, D2D1_INTERPOLATION_MODE_MULTI_SAMPLE_LINEAR);
    }

    /// Rozmazané pozadie, ktoré sa iba zväčšuje. Procesor ho v najlepšej kvalite kreslil 44 ms, takto do 2 ms.
    pub fn backdrop(&self, bmp: &ID2D1Bitmap1, r: Rect, opacity: f32) {
        self.scaled(bmp, r, opacity, D2D1_INTERPOLATION_MODE_LINEAR);
    }

    /// Obrázok so zaoblenými rohmi. Veľké zmenšenie potrebuje najlepšiu kvalitu a orezanie, inak stačí rýchla výplň.
    pub fn rounded_image(&self, bmp: &ID2D1Bitmap1, r: Rect, radius: f32) {
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        unsafe {
            let (size, mut at) = (bmp.GetSize(), Matrix3x2::identity());
            self.dc.GetTransform(&mut at);
            if w * at.m11 * 2.5 < size.width {
                let path = format!("R {} {} {w} {h} {radius}", r.left, r.top);
                if let Ok(g) = self.g.path(&icons::parse(&path), true) {
                    self.clip(&g, || self.image(bmp, r, 1.0));
                }
                return;
            }
            let look = D2D1_BITMAP_BRUSH_PROPERTIES1 {
                interpolationMode: D2D1_INTERPOLATION_MODE_MULTI_SAMPLE_LINEAR,
                ..Default::default()
            };
            let fit =
                Matrix3x2 { m11: w / size.width, m12: 0.0, m21: 0.0, m22: h / size.height, m31: r.left, m32: r.top };
            let place = D2D1_BRUSH_PROPERTIES { opacity: self.alpha.get(), transform: fit };
            if let Ok(b) = self.dc.CreateBitmapBrush(bmp, Some(&look), Some(&place)) {
                self.dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius }, &b);
            }
        }
    }

    /// Prázdna bitmapa, do ktorej sa dá kresliť.
    fn canvas(&self, w: u32, h: u32) -> Result<ID2D1Bitmap1> {
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: PIXEL,
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
            colorContext: ManuallyDrop::new(None),
        };
        unsafe { self.dc.CreateBitmap(D2D_SIZE_U { width: w, height: h }, None, 0, &props) }
    }

    /// Plocha, do ktorej kreslí prehrávač videa, a tá istá ako bitmapa.
    pub fn screen(&self, w: u32, h: u32) -> Result<(ID3D11Texture2D, ID2D1Bitmap1)> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: PIXEL.format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
            ..Default::default()
        };
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { alphaMode: D2D1_ALPHA_MODE_IGNORE, ..PIXEL },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
            colorContext: ManuallyDrop::new(None),
        };
        unsafe {
            let mut t = None;
            self.g.d3d.CreateTexture2D(&desc, None, Some(&mut t))?;
            let t = t.unwrap();
            let b = self.dc.CreateBitmapFromDxgiSurface(&t.cast::<IDXGISurface>()?, Some(&props))?;
            Ok((t, b))
        }
    }

    /// Bitmapa raz zväčšená v najlepšej kvalite, aby sa to nerobilo v každej snímke. Volať mimo kreslenia.
    pub fn enlarged(&self, bmp: &ID2D1Bitmap1, w: u32, h: u32) -> Result<ID2D1Bitmap1> {
        unsafe {
            let out = self.canvas(w, h)?;
            let old = self.dc.GetTarget()?;
            self.dc.SetTarget(&out);
            self.dc.BeginDraw();
            self.place(0.0, 0.0, 1.0);
            self.image(bmp, rect(0.0, 0.0, w as f32, h as f32), 1.0);
            let done = self.dc.EndDraw(None, None);
            self.dc.SetTarget(&old);
            done.map(|_| out)
        }
    }

    /// Nakreslí `f` mimo obrazovky a vráti pixely BGRA. Volať mimo kreslenia.
    pub fn pixels(&self, w: u32, h: u32, f: impl FnOnce()) -> Result<Vec<u8>> {
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: PIXEL,
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            colorContext: ManuallyDrop::new(None),
        };
        unsafe {
            let (page, old) = (self.canvas(w, h)?, self.dc.GetTarget()?);
            self.dc.SetTarget(&page);
            self.dc.BeginDraw();
            self.dc.Clear(None);
            f();
            let done = self.dc.EndDraw(None, None);
            self.dc.SetTarget(&old);
            done?;
            let copy = self.dc.CreateBitmap(D2D_SIZE_U { width: w, height: h }, None, 0, &props)?;
            copy.CopyFromBitmap(None, &page, None)?;
            let m = copy.Map(D2D1_MAP_OPTIONS_READ)?;
            let row = |y| std::slice::from_raw_parts(m.bits.add(y * m.pitch as usize), w as usize * 4);
            let px = (0..h as usize).flat_map(row).copied().collect();
            copy.Unmap()?;
            Ok(px)
        }
    }

    fn scaled(&self, bmp: &ID2D1Bitmap1, r: Rect, opacity: f32, mode: D2D1_INTERPOLATION_MODE) {
        unsafe { self.dc.DrawBitmap(bmp, Some(&r), opacity * self.alpha.get(), mode, None, None) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_font_has_substitute() {
        let d: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }.unwrap();
        let pick = |new| unsafe { installed(&d, new, w!("Consolas")).unwrap().to_string().unwrap() };
        assert_eq!(pick(w!("Segoe UI")), "Segoe UI");
        assert_eq!(pick(w!("Toto pismo neexistuje")), "Consolas");
    }

    #[test]
    fn strip_wraps_without_gaps() {
        let all = |from, to| wrapped(from, to, 100).collect::<Vec<_>>();
        assert_eq!(all(0, 100), [(0, 100, 0)]);
        assert_eq!(all(250, 350), [(250, 300, 200), (300, 350, 300)]);
        assert_eq!(all(199, 200), [(199, 200, 100)]);
    }
}
