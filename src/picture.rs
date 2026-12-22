//! Obrázky cez WIC, ktorý je súčasťou Windows: náhľady, PNG a formát schránky (DIB).
use std::path::Path;
use windows::Win32::Foundation::{E_INVALIDARG, GENERIC_READ, GENERIC_WRITE};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::WindowsAndMessaging::HICON;
use windows::core::{GUID, HSTRING, Result};

pub fn factory() -> Result<IWICImagingFactory> {
    unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
}

/// Zavolá `f` s prvou snímkou obrázka. WIC si bajty nekopíruje, preto musia prežiť celé volanie.
pub fn from_bytes<T>(
    wic: &IWICImagingFactory,
    bytes: &[u8],
    f: impl FnOnce(&IWICBitmapFrameDecode) -> Result<T>,
) -> Result<T> {
    unsafe {
        let mem = wic.CreateStream()?;
        mem.InitializeFromMemory(bytes)?;
        f(&wic.CreateDecoderFromStream(&mem, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?.GetFrame(0)?)
    }
}

pub fn from_file(wic: &IWICImagingFactory, path: &Path) -> Result<IWICBitmapFrameDecode> {
    let name = HSTRING::from(path);
    unsafe { wic.CreateDecoderFromFilename(&name, None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)?.GetFrame(0) }
}

/// Rozmery. Malý súbor môže mať rozmery, ktoré by zahltili pamäť aj procesor, preto strop.
pub fn size(src: &IWICBitmapFrameDecode, max_side: u32) -> Result<(u32, u32)> {
    let (mut w, mut h) = (0, 0);
    unsafe { src.GetSize(&mut w, &mut h)? };
    if w == 0 || h == 0 || w.max(h) > max_side || w as u64 * h as u64 > MAX_PIXELS {
        Err(E_INVALIDARG.into())
    } else {
        Ok((w, h))
    }
}

/// Ikona cudzej appky ako vlastná kópia pixelov BGRA.
pub fn from_icon(wic: &IWICImagingFactory, icon: HICON) -> Result<(u32, u32, Vec<u8>)> {
    unsafe {
        let b = wic.CreateBitmapFromHICON(icon)?;
        let (mut w, mut h) = (0, 0);
        b.GetSize(&mut w, &mut h)?;
        if w == 0 || h == 0 || w.max(h) > 256 {
            return Err(E_INVALIDARG.into());
        }
        Ok((w, h, pixels(wic, &b.into(), &GUID_WICPixelFormat32bppPBGRA, w as usize * 4, h as usize)?))
    }
}

fn pixels(wic: &IWICImagingFactory, src: &IWICBitmapSource, format: &GUID, stride: usize, h: usize) -> Result<Vec<u8>> {
    unsafe {
        let conv = wic.CreateFormatConverter()?;
        conv.Initialize(src, format, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
        let mut px = vec![0; stride * h];
        conv.CopyPixels(std::ptr::null(), stride as u32, &mut px)?;
        Ok(px)
    }
}

/// Zmenší obrázok tak, aby vyplnil `w`×`h`, a prebytok oreže zo stredu. Výsledok je BGRA.
// shortcut: neotáča fotky podľa EXIF, doplniť, ak budú náhľady z mobilu ležať na boku.
pub fn cover(wic: &IWICImagingFactory, src: &IWICBitmapFrameDecode, w: u32, h: u32, max_side: u32) -> Result<Vec<u8>> {
    let (sw, sh) = size(src, max_side)?;
    let k = (w as f64 / sw as f64).max(h as f64 / sh as f64);
    let big = |v: u32, min: u32| ((v as f64 * k).round() as u32).max(min);
    let (bw, bh) = (big(sw, w), big(sh, h));
    if bw.max(bh) > 1 << 15 {
        // Extrémne úzky pás by sa pri vyplnení nafúkol na stovky megabajtov.
        return Err(E_INVALIDARG.into());
    }
    unsafe {
        let scaled = wic.CreateBitmapScaler()?;
        scaled.Initialize(src, bw, bh, WICBitmapInterpolationModeFant)?;
        let clip = wic.CreateBitmapClipper()?;
        let (x, y) = ((bw - w) as i32 / 2, (bh - h) as i32 / 2);
        clip.Initialize(&scaled, &WICRect { X: x, Y: y, Width: w as i32, Height: h as i32 })?;
        pixels(wic, &clip.into(), &GUID_WICPixelFormat32bppPBGRA, w as usize * 4, h as usize)
    }
}

pub fn save_png(wic: &IWICImagingFactory, src: &IWICBitmapFrameDecode, path: &Path) -> Result<()> {
    unsafe {
        let out = wic.CreateStream()?;
        out.InitializeFromFilename(&HSTRING::from(path), GENERIC_WRITE.0)?;
        let enc = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        enc.Initialize(&out, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        enc.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
        let frame = frame.unwrap();
        frame.Initialize(None)?;
        frame.WriteSource(src, std::ptr::null())?;
        frame.Commit()?;
        enc.Commit()
    }
}

/// DIB zo schránky je BMP bez hlavičky súboru. Hodnoty dodala cudzia appka, preto sa overujú.
pub fn dib_to_bmp(dib: &[u8]) -> Option<Vec<u8>> {
    let at = |o: usize| Some(u32::from_le_bytes(dib.get(o..o + 4)?.try_into().ok()?));
    let header = at(0)?;
    if !(40..=124).contains(&header) {
        return None;
    }
    let (bits, compression, used) = (at(12)? >> 16, at(16)?, at(32)?);
    let colors = match used {
        0 if bits <= 8 => 1 << bits,
        n => n.min(256),
    };
    let masks = if header == 40 && compression == 3 { 12 } else { 0 };
    let offset = 14 + header + masks + colors * 4;
    let total = 14 + dib.len();
    if offset as usize >= total {
        return None;
    }
    let mut out = Vec::with_capacity(total);
    out.extend(b"BM");
    out.extend((total as u32).to_le_bytes());
    out.extend([0; 4]);
    out.extend(offset.to_le_bytes());
    out.extend(dib);
    Some(out)
}

/// Obrázok ako 24-bitový DIB, ktorý prijme aj Skicár a staršie appky.
pub fn to_dib(wic: &IWICImagingFactory, src: &IWICBitmapFrameDecode) -> Result<Vec<u8>> {
    let (w, h) = size(src, MAX_SIDE)?;
    let stride = (w as usize * 3).next_multiple_of(4);
    let px = pixels(wic, &src.clone().into(), &GUID_WICPixelFormat24bppBGR, stride, h as usize)?;
    let mut out = Vec::with_capacity(40 + px.len());
    for v in [40, w, h, 1 | 24 << 16, 0, px.len() as u32, 0, 0, 0, 0] {
        out.extend(v.to_le_bytes());
    }
    // DIB má riadky zdola nahor.
    px.chunks(stride).rev().for_each(|row| out.extend(row));
    Ok(out)
}

pub const MAX_SIDE: u32 = 20_000;
/// Aj malé PNG sa dá rozbaliť na gigabajty. Toto je 300 MB pri kopírovaní späť.
const MAX_PIXELS: u64 = 100_000_000;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dib_png_dib_keeps_pixels() {
        unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
        let wic = factory().unwrap();
        // 2×2, 32 bitov, zdola nahor: červená zelená / modrá biela
        let mut dib = Vec::new();
        for v in [40u32, 2, 2, 1 | 32 << 16, 0, 16, 0, 0, 0, 0] {
            dib.extend(v.to_le_bytes());
        }
        dib.extend([0, 0, 255, 0, 0, 255, 0, 0, 255, 0, 0, 0, 255, 255, 255, 0]);
        let file = std::env::temp_dir().join(format!("ostro-test-{}.png", std::process::id()));
        from_bytes(&wic, &dib_to_bmp(&dib).unwrap(), |f| save_png(&wic, f, &file)).unwrap();
        let back = to_dib(&wic, &from_file(&wic, &file).unwrap()).unwrap();
        std::fs::remove_file(file).unwrap();
        assert_eq!(back[40..], [0, 0, 255, 0, 255, 0, 0, 0, 255, 0, 0, 255, 255, 255, 0, 0]);
    }

    #[test]
    fn broken_dib_is_refused() {
        assert!(dib_to_bmp(&[]).is_none());
        assert!(dib_to_bmp(&[255; 60]).is_none());
        let mut d = vec![0; 40];
        d[0] = 40;
        assert!(dib_to_bmp(&d).is_none(), "hlavička bez pixelov");
    }
}
