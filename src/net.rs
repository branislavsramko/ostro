//! Sťahovanie malých odpovedí cez HTTPS, použije sa proxy nastavená vo Windows.
use std::ffi::c_void;
use windows::Win32::Networking::WinHttp::*;
use windows::core::{Error, HSTRING, Result, w};

pub fn encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

struct Handle(*mut c_void);

impl Handle {
    fn new(h: *mut c_void) -> Result<Self> {
        if h.is_null() { Err(Error::from_thread()) } else { Ok(Self(h)) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { _ = WinHttpCloseHandle(self.0) };
    }
}

pub fn get(host: &str, path: &str) -> Result<String> {
    unsafe {
        let agent = w!("desktop-client/1.0");
        let s = Handle::new(WinHttpOpen(agent, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, None, None, 0))?;
        WinHttpSetTimeouts(s.0, 5000, 5000, 5000, 10000)?;
        let c = Handle::new(WinHttpConnect(s.0, &HSTRING::from(host), 443, 0))?;
        let path = HSTRING::from(path);
        let r =
            Handle::new(WinHttpOpenRequest(c.0, w!("GET"), &path, None, None, std::ptr::null(), WINHTTP_FLAG_SECURE))?;
        WinHttpSendRequest(r.0, None, None, 0, 0, 0)?;
        WinHttpReceiveResponse(r.0, std::ptr::null_mut())?;
        let mut body = Vec::new();
        let mut buf = [0u8; 8192];
        while body.len() < 2 << 20 {
            let mut n = 0;
            WinHttpReadData(r.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut n)?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&buf[..n as usize]);
        }
        Ok(String::from_utf8_lossy(&body).into_owned())
    }
}
