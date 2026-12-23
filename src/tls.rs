//! Šifrované spojenie pre FTP cez Schannel, súčasť Windows.
// shortcut: iba TLS 1.2, server, ktorý dovolí len 1.3, sa odmietne. Potom SCH_CREDENTIALS a správy po nadviazaní spojenia.
use crate::jobs::why;
use crate::remote::{broken, garbled};
use crate::sums::{SHA256, Sum};
use std::ffi::c_void;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::Arc;
use windows::Win32::Foundation::*;
use windows::Win32::Security::Authentication::Identity::*;
use windows::Win32::Security::Credentials::SecHandle;
use windows::Win32::Security::Cryptography::*;
use windows::core::{HRESULT, HSTRING, PCWSTR, PWSTR};

fn failed(r: HRESULT) -> io::Error {
    io::Error::other(windows::core::Error::from(r).message())
}

/// Spoločné pre riadiace aj dátové spojenia. Veľa serverov chce, aby dáta nadviazali na to isté šifrovanie.
pub struct Cred(SecHandle);

// Schannel dovolí používať ho z viacerých vlákien.
unsafe impl Send for Cred {}
unsafe impl Sync for Cred {}

impl Cred {
    pub fn new() -> io::Result<Arc<Self>> {
        let c = SCHANNEL_CRED {
            dwVersion: SCHANNEL_CRED_VERSION,
            grbitEnabledProtocols: SP_PROT_TLS1_2_CLIENT,
            // Certifikát overuje `Tls::trouble`, aby sa dalo opýtať človeka.
            dwFlags: SCH_CRED_MANUAL_CRED_VALIDATION | SCH_CRED_NO_DEFAULT_CREDS | SCH_USE_STRONG_CRYPTO,
            ..Default::default()
        };
        let mut h = SecHandle::default();
        let auth = Some((&raw const c).cast());
        unsafe {
            AcquireCredentialsHandleW(
                PCWSTR::null(),
                UNISP_NAME_W,
                SECPKG_CRED_OUTBOUND,
                None,
                auth,
                None,
                None,
                &mut h,
                None,
            )
        }
        .map_err(|e| failed(e.code()))?;
        Ok(Arc::new(Self(h)))
    }
}

impl Drop for Cred {
    fn drop(&mut self) {
        unsafe { _ = FreeCredentialsHandle(&self.0) };
    }
}

struct Context(SecHandle);

impl Drop for Context {
    fn drop(&mut self) {
        unsafe { _ = DeleteSecurityContext(&self.0) };
    }
}

pub struct Tls {
    s: TcpStream,
    ctx: Context,
    cred: Arc<Cred>,
    host: HSTRING,
    sizes: SecPkgContext_StreamSizes,
    /// Prijaté a ešte zašifrované.
    raw: Vec<u8>,
    plain: Vec<u8>,
    at: usize,
    end: bool,
    /// SHA-256 certifikátu servera.
    pub print: Vec<u8>,
}

// Patrí vždy iba jednému vláknu naraz.
unsafe impl Send for Tls {}

fn buf(kind: u32, b: &mut [u8]) -> SecBuffer {
    SecBuffer { cbBuffer: b.len() as u32, BufferType: kind, pvBuffer: b.as_mut_ptr().cast() }
}

fn desc(b: &mut [SecBuffer]) -> SecBufferDesc {
    SecBufferDesc { ulVersion: SECBUFFER_VERSION, cBuffers: b.len() as u32, pBuffers: b.as_mut_ptr() }
}

/// Pridá, čo prišlo. `false` = druhá strana skončila.
fn more(s: &mut TcpStream, to: &mut Vec<u8>) -> io::Result<bool> {
    let from = to.len();
    to.resize(from + (32 << 10), 0);
    let r = s.read(&mut to[from..]);
    to.truncate(from + *r.as_ref().unwrap_or(&0));
    Ok(r? > 0)
}

/// Jeden krok nadväzovania alebo ukončenia. Čo Windows pripraví, sa hneď pošle.
fn step(
    s: &mut TcpStream,
    cred: &Cred,
    ctx: &mut Option<Context>,
    host: &HSTRING,
    input: Option<&mut [SecBuffer]>,
) -> io::Result<HRESULT> {
    let flags = ISC_REQ_STREAM
        | ISC_REQ_CONFIDENTIALITY
        | ISC_REQ_REPLAY_DETECT
        | ISC_REQ_SEQUENCE_DETECT
        | ISC_REQ_ALLOCATE_MEMORY;
    let mut out = [buf(SECBUFFER_TOKEN, &mut [])];
    out[0].pvBuffer = std::ptr::null_mut();
    let (mut od, id) = (desc(&mut out), input.map(desc));
    let (mut new, mut attr) = (SecHandle::default(), 0);
    let r = unsafe {
        InitializeSecurityContextW(
            Some(&cred.0),
            ctx.as_ref().map(|c| &raw const c.0),
            Some(host.as_ptr()),
            flags,
            0,
            0,
            id.as_ref().map(|d| &raw const *d),
            0,
            Some(&mut new),
            Some(&mut od),
            &mut attr,
            None,
        )
    };
    if ctx.is_none() && r.is_ok() {
        *ctx = Some(Context(new));
    }
    let o = &out[0];
    if !o.pvBuffer.is_null() {
        let b = unsafe { std::slice::from_raw_parts(o.pvBuffer.cast::<u8>(), o.cbBuffer as usize) };
        let sent = s.write_all(b);
        unsafe { _ = FreeContextBuffer(o.pvBuffer) };
        sent?;
    }
    Ok(r)
}

impl Tls {
    pub fn new(mut s: TcpStream, cred: Arc<Cred>, host: &str) -> io::Result<Self> {
        let (host, mut ctx, mut raw) = (HSTRING::from(host), None, Vec::new());
        let mut r = step(&mut s, &cred, &mut ctx, &host, None)?;
        let mut asked = false;
        while r != SEC_E_OK {
            match r {
                // Server by chcel certifikát človeka. Pokračuje sa bez neho, čítať netreba.
                SEC_I_INCOMPLETE_CREDENTIALS if !std::mem::replace(&mut asked, true) => {}
                SEC_I_CONTINUE_NEEDED if !raw.is_empty() => {}
                SEC_I_CONTINUE_NEEDED | SEC_E_INCOMPLETE_MESSAGE => {
                    if raw.len() > 256 << 10 {
                        return Err(garbled());
                    }
                    if !more(&mut s, &mut raw)? {
                        return Err(broken());
                    }
                }
                r => return Err(failed(r)),
            }
            let all = raw.len();
            let mut input = [buf(SECBUFFER_TOKEN, &mut raw), buf(SECBUFFER_EMPTY, &mut [])];
            r = step(&mut s, &cred, &mut ctx, &host, Some(&mut input))?;
            let extra = input.iter().find(|b| b.BufferType == SECBUFFER_EXTRA).map_or(0, |b| b.cbBuffer as usize);
            if r == SEC_E_OK || r == SEC_I_CONTINUE_NEEDED {
                raw.drain(..all - extra);
            }
        }
        let ctx = ctx.ok_or_else(garbled)?;
        let mut sizes = SecPkgContext_StreamSizes::default();
        unsafe { QueryContextAttributesW(&ctx.0, SECPKG_ATTR_STREAM_SIZES, (&raw mut sizes).cast()) }
            .map_err(|e| failed(e.code()))?;
        let mut t = Self { s, ctx, cred, host, sizes, raw, plain: vec![], at: 0, end: false, print: vec![] };
        t.print = t.cert(|c| {
            let der = unsafe { std::slice::from_raw_parts((*c).pbCertEncoded, (*c).cbCertEncoded as usize) };
            let mut s = Sum::new(SHA256)?;
            s.add(der)?;
            s.end()
        })??;
        Ok(t)
    }

    fn cert<T>(&self, f: impl FnOnce(*const CERT_CONTEXT) -> T) -> io::Result<T> {
        let mut c: *const CERT_CONTEXT = std::ptr::null();
        unsafe {
            QueryContextAttributesW(&self.ctx.0, SECPKG_ATTR_REMOTE_CERT_CONTEXT, (&raw mut c).cast())
                .map_err(|e| failed(e.code()))?;
            let r = f(c);
            _ = CertFreeCertificateContext(Some(c));
            Ok(r)
        }
    }

    /// Prečo Windows certifikátu pre túto adresu neverí. `None` = verí.
    // shortcut: odvolané certifikáty sa nekontrolujú, bez siete by to hlásilo chybu aj pri dobrom. Potom CERT_CHAIN_REVOCATION_CHECK_CHAIN.
    pub fn trouble(&self) -> Option<String> {
        let check = |c: *const CERT_CONTEXT| unsafe {
            let mut usage = [windows::core::PSTR(szOID_PKIX_KP_SERVER_AUTH.0.cast_mut())];
            let mut para = CERT_CHAIN_PARA { cbSize: size_of::<CERT_CHAIN_PARA>() as u32, ..Default::default() };
            para.RequestedUsage.Usage = CTL_USAGE { cUsageIdentifier: 1, rgpszUsageIdentifier: usage.as_mut_ptr() };
            let mut chain = std::ptr::null_mut();
            CertGetCertificateChain(None, c, None, Some((*c).hCertStore), &para, 0, None, &mut chain)?;
            let mut https = HTTPSPolicyCallbackData {
                dwAuthType: AUTHTYPE_SERVER,
                pwszServerName: PWSTR(self.host.as_ptr().cast_mut()),
                ..Default::default()
            };
            https.Anonymous.cbStruct = size_of::<HTTPSPolicyCallbackData>() as u32;
            let policy = CERT_CHAIN_POLICY_PARA {
                cbSize: size_of::<CERT_CHAIN_POLICY_PARA>() as u32,
                pvExtraPolicyPara: (&raw mut https).cast::<c_void>(),
                ..Default::default()
            };
            let mut status =
                CERT_CHAIN_POLICY_STATUS { cbSize: size_of::<CERT_CHAIN_POLICY_STATUS>() as u32, ..Default::default() };
            let ran = CertVerifyCertificateChainPolicy(CERT_CHAIN_POLICY_SSL, chain, &policy, &mut status);
            CertFreeCertificateChain(chain);
            ran.ok()?;
            HRESULT(status.dwError as i32).ok()
        };
        match self.cert(check) {
            Ok(Ok(())) => None,
            Ok(Err(e)) => Some(e.message()),
            Err(e) => Some(why(&e)),
        }
    }

    /// Povie druhej strane, že je to celé. Bez toho by server mohol súbor považovať za prerušený.
    pub fn finish(&mut self) -> io::Result<()> {
        let mut kind = SCHANNEL_SHUTDOWN.to_le_bytes();
        let mut b = [buf(SECBUFFER_TOKEN, &mut kind)];
        unsafe { ApplyControlToken(&self.ctx.0, &desc(&mut b)) }.map_err(|e| failed(e.code()))?;
        let mut ctx = Some(Context(self.ctx.0));
        let r = step(&mut self.s, &self.cred, &mut ctx, &self.host, None);
        // Spojenie patrí `self`, tu bolo iba požičané.
        std::mem::forget(ctx);
        _ = r?;
        self.s.shutdown(Shutdown::Write)
    }
}

impl Read for Tls {
    fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.at < self.plain.len() {
                let n = to.len().min(self.plain.len() - self.at);
                to[..n].copy_from_slice(&self.plain[self.at..self.at + n]);
                self.at += n;
                return Ok(n);
            }
            if self.end {
                return Ok(0);
            }
            if !self.raw.is_empty() {
                let empty = || buf(SECBUFFER_EMPTY, &mut []);
                let all = self.raw.len();
                let mut b = [buf(SECBUFFER_DATA, &mut self.raw), empty(), empty(), empty()];
                let r = unsafe { DecryptMessage(&self.ctx.0, &desc(&mut b), 0, None) };
                match r {
                    SEC_E_OK => {
                        let data = b.iter().find(|b| b.BufferType == SECBUFFER_DATA);
                        let extra = b.iter().find(|b| b.BufferType == SECBUFFER_EXTRA).map_or(0, |b| b.cbBuffer);
                        // Rozšifrované leží v tej istej pamäti.
                        self.plain.clear();
                        if let Some(d) = data.filter(|d| d.cbBuffer > 0) {
                            let d = unsafe { std::slice::from_raw_parts(d.pvBuffer.cast(), d.cbBuffer as usize) };
                            self.plain.extend_from_slice(d);
                        }
                        self.at = 0;
                        self.raw.drain(..all - extra as usize);
                        continue;
                    }
                    SEC_I_CONTEXT_EXPIRED => {
                        self.end = true;
                        continue;
                    }
                    SEC_E_INCOMPLETE_MESSAGE => {}
                    SEC_I_RENEGOTIATE => return Err(garbled()),
                    r => return Err(failed(r)),
                }
            }
            // Koniec musí ohlásiť server. Bez toho mohol spojenie odrezať ktokoľvek po ceste a súbor by nebol celý.
            if !more(&mut self.s, &mut self.raw)? {
                return Err(broken());
            }
        }
    }
}

impl Write for Tls {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let z = &self.sizes;
        let n = b.len().min(z.cbMaximumMessage as usize);
        let (head, tail) = (z.cbHeader as usize, z.cbTrailer as usize);
        let mut all = vec![0; head + n + tail];
        all[head..head + n].copy_from_slice(&b[..n]);
        let (h, rest) = all.split_at_mut(head);
        let (d, t) = rest.split_at_mut(n);
        let mut bufs = [
            buf(SECBUFFER_STREAM_HEADER, h),
            buf(SECBUFFER_DATA, d),
            buf(SECBUFFER_STREAM_TRAILER, t),
            buf(SECBUFFER_EMPTY, &mut []),
        ];
        let r = unsafe { EncryptMessage(&self.ctx.0, 0, &desc(&mut bufs), 0) };
        if r != SEC_E_OK {
            return Err(failed(r));
        }
        let size = bufs[..3].iter().map(|b| b.cbBuffer as usize).sum();
        self.s.write_all(&all[..size])?;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
