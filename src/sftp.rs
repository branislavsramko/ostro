//! SFTP: šifrovanie, kľúče a známe servery rieši `ssh.exe` z Windows, tu je iba samotný protokol (verzia 3)
//! v jeho vstupe a výstupe. Na heslo sa `ssh` pýta cez pomocný program, ktorým je tiež Ostro (`remote::helper`).
use crate::apps::system_dir;
use crate::browse::Entry;
use crate::lang::tr;
use crate::remote::{self, Keys, Server, Site, agrees, broken, cancelled, entry, filetime, garbled, refused};
use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, ErrorKind, Read, Write};
use std::os::windows::io::FromRawHandle;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::*;
use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
use windows::Win32::Security::SECURITY_ATTRIBUTES;
use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
use windows::Win32::System::Pipes::*;
use windows::Win32::System::Threading::*;
use windows::core::{HSTRING, Owned, PCWSTR, PWSTR};

// --- Program ssh ---

struct Process(Owned<HANDLE>);

// Handle nepatrí vláknu, ktoré ho vytvorilo.
unsafe impl Send for Process {}
unsafe impl Sync for Process {}

impl Process {
    fn kill(&self) {
        unsafe { _ = TerminateProcess(*self.0, 1) };
    }
}

fn from_windows(e: windows::core::Error) -> io::Error {
    io::Error::other(e.message())
}

/// Rúra, z ktorej jeden koniec (`child`: 0 = čítací) zdedí spustený program.
fn pipe(child: usize) -> io::Result<[Owned<HANDLE>; 2]> {
    let (mut r, mut w) = Default::default();
    let a = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        bInheritHandle: true.into(),
        ..Default::default()
    };
    unsafe {
        CreatePipe(&mut r, &mut w, Some(&a), 256 << 10).map_err(from_windows)?;
        let both = [Owned::new(r), Owned::new(w)];
        SetHandleInformation(*both[1 - child], HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0)).map_err(from_windows)?;
        Ok(both)
    }
}

fn file(h: Owned<HANDLE>) -> File {
    let raw = h.0;
    std::mem::forget(h);
    unsafe { File::from_raw_handle(raw) }
}

/// Spustí program tak, že zdedí iba tieto tri rúry. `Command` by mu dal všetko, čo sa dediť dá, aj otvorený archív.
fn spawn(line: &str, dir: &Path, env: &[(&str, String)]) -> io::Result<(Process, File, File, File)> {
    let [in_r, in_w] = pipe(0)?;
    let [out_r, out_w] = pipe(1)?;
    let [err_r, err_w] = pipe(1)?;
    let mut block: Vec<u16> = Vec::new();
    let ours = |k: &str| env.iter().any(|e| e.0.eq_ignore_ascii_case(k));
    for (k, v) in std::env::vars_os().filter(|(k, _)| !ours(&k.to_string_lossy())) {
        use std::os::windows::ffi::OsStrExt;
        block.extend(k.encode_wide().chain([b'=' as u16]).chain(v.encode_wide()).chain([0]));
    }
    env.iter().for_each(|(k, v)| block.extend(format!("{k}={v}\0").encode_utf16()));
    block.push(0);
    let mut line: Vec<u16> = line.encode_utf16().chain([0]).collect();
    let dir = HSTRING::from(dir);
    let give = [*in_r, *out_w, *err_w];
    unsafe {
        let mut size = 0;
        _ = InitializeProcThreadAttributeList(None, 1, None, &mut size);
        let mut room = vec![0usize; size.div_ceil(size_of::<usize>())];
        let list = LPPROC_THREAD_ATTRIBUTE_LIST(room.as_mut_ptr().cast());
        InitializeProcThreadAttributeList(Some(list), 1, None, &mut size).map_err(from_windows)?;
        let what = PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize;
        let mut s = STARTUPINFOEXW::default();
        s.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        s.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        (s.StartupInfo.hStdInput, s.StartupInfo.hStdOutput, s.StartupInfo.hStdError) = (give[0], give[1], give[2]);
        s.lpAttributeList = list;
        let mut p = PROCESS_INFORMATION::default();
        let r = UpdateProcThreadAttribute(list, 0, what, Some(give.as_ptr().cast()), size_of_val(&give), None, None)
            .and_then(|_| {
                CreateProcessW(
                    PCWSTR::null(),
                    Some(PWSTR(line.as_mut_ptr())),
                    None,
                    None,
                    true,
                    CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
                    Some(block.as_ptr().cast()),
                    &dir,
                    &s.StartupInfo,
                    &mut p,
                )
            });
        DeleteProcThreadAttributeList(list);
        r.map_err(from_windows)?;
        drop(Owned::new(p.hThread));
        Ok((Process(Owned::new(p.hProcess)), file(in_w), file(out_r), file(err_r)))
    }
}

/// Odpovedá na otázky, ktoré `ssh` kladie cez pomocný program, kým sa nepripojí.
struct Answers {
    name: String,
    done: Arc<AtomicBool>,
    /// Človek odmietol, chyba od `ssh` by ho iba zmiatla.
    refused: Arc<AtomicBool>,
}

impl Answers {
    fn new(site: Site, ssh: Arc<Process>, name: String) -> Self {
        let (done, refused) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let me = Self { name: name.clone(), done: done.clone(), refused: refused.clone() };
        std::thread::spawn(move || {
            let mut keys = Keys::default();
            let mut fails = 0;
            while !done.load(SeqCst) && fails < 100 {
                let Some(mut f) = wait(&name) else {
                    // Predošlá rúra sa ešte zatvára.
                    fails += 1;
                    std::thread::sleep(std::time::Duration::from_millis(10));
                    continue;
                };
                fails = 0;
                if done.load(SeqCst) {
                    return;
                }
                let Some(question) = question(&mut f) else { continue };
                let answer = answer(&mut keys, &site, &question);
                // Kým človek odpovedal, mohlo sa spojenie skončiť.
                if done.load(SeqCst) {
                    return;
                }
                match answer {
                    Some(a) => _ = f.write_all(format!("{a}\n").as_bytes()).and_then(|_| f.sync_all()),
                    None => {
                        refused.store(true, SeqCst);
                        return ssh.kill();
                    }
                }
            }
        });
        me
    }
}

impl Drop for Answers {
    fn drop(&mut self) {
        self.done.store(true, SeqCst);
        // Vlákno, ktoré čaká na otázku, sa takto zobudí.
        let _ = OpenOptions::new().read(true).write(true).open(&self.name);
    }
}

/// Počká na jedno spojenie. Iný počítač sa pripojiť nemôže a názov s náhodným kľúčom pozná iba `ssh`.
fn wait(name: &str) -> Option<File> {
    unsafe {
        let h = CreateNamedPipeW(
            &HSTRING::from(name),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            8 << 10,
            8 << 10,
            0,
            None,
        );
        if h.is_invalid() {
            return None;
        }
        let f = File::from_raw_handle(h.0);
        match ConnectNamedPipe(h, None) {
            Err(e) if e.code() != ERROR_PIPE_CONNECTED.to_hresult() => None,
            _ => Some(f),
        }
    }
}

fn question(f: &mut File) -> Option<String> {
    let mut n = [0; 4];
    f.read_exact(&mut n).ok()?;
    let mut b = vec![0; (u32::from_le_bytes(n) as usize).min(8 << 10)];
    f.read_exact(&mut b).ok()?;
    Some(String::from_utf8_lossy(&b).into())
}

fn answer(keys: &mut Keys, site: &Site, question: &str) -> Option<String> {
    if !question.contains("(yes/no") {
        return keys.get(site, question);
    }
    // `ssh` píše po anglicky, dôležitý je odtlačok kľúča.
    let print = question.split_whitespace().find(|w| w.starts_with("SHA256:")).unwrap_or_default();
    // Môže to byť aj server po ceste, preto platí názov z otázky: `The authenticity of host 'server (adresa)' can't…`.
    let host = question.split_once("host '").and_then(|x| x.1.split_once("' can't")).map(|x| x.0);
    let text = vec![
        host.map_or_else(|| site.label(), Into::into),
        print.trim_end_matches('.').into(),
        tr("Na tento server sa pripájaš prvý raz. Odtlačok jeho kľúča porovnaj s tým, ktorý ti dal správca servera.")
            .into(),
    ];
    agrees(tr("Neznámy server"), text).then(|| "yes".into())
}

/// Prečo sa `ssh` nepripojil.
fn reason(err: &str) -> String {
    if err.contains("IDENTIFICATION HAS CHANGED") {
        return tr("Kľúč servera je iný ako naposledy. Môže sa zaň niekto vydávať. Ak server naozaj preinštalovali, zmaž jeho riadok v súbore .ssh\\known_hosts.").into();
    }
    if err.contains("Permission denied") {
        return tr("Server prihlásenie odmietol").into();
    }
    let last = err.lines().map(str::trim).rfind(|l| !l.is_empty() && !l.starts_with("Warning:"));
    last.map_or_else(|| tr("Spojenie so serverom sa prerušilo").into(), Into::into)
}

// --- Protokol ---

const BLOCK: usize = 32 << 10;
/// Koľko blokov môže byť naraz na ceste, inak by rýchlosť určovala vzdialenosť servera.
const FLIGHT: usize = 64;

const OPEN: u8 = 3;
const CLOSE: u8 = 4;
const READ: u8 = 5;
const WRITE: u8 = 6;
const LSTAT: u8 = 7;
const FSETSTAT: u8 = 10;
const OPENDIR: u8 = 11;
const READDIR: u8 = 12;
const REMOVE: u8 = 13;
const MKDIR: u8 = 14;
const RMDIR: u8 = 15;
const REALPATH: u8 = 16;
const STAT: u8 = 17;
const RENAME: u8 = 18;
const EXTENDED: u8 = 200;

const STATUS: u8 = 101;
const HANDLE_: u8 = 102;
const DATA: u8 = 103;
const NAME: u8 = 104;
const ATTRS: u8 = 105;

const EOF: u32 = 1;

fn text(to: &mut Vec<u8>, s: &[u8]) {
    to.extend((s.len() as u32).to_be_bytes());
    to.extend(s);
}

fn body(all: &[&[u8]]) -> Vec<u8> {
    let mut b = Vec::new();
    all.iter().for_each(|s| text(&mut b, s));
    b
}

/// Odpoveď servera, z ktorej sa odkrajuje. Kratšia, ako má byť, je chyba, nie pád.
struct Cut<'a>(&'a [u8]);

impl<'a> Cut<'a> {
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n).ok_or_else(garbled)?;
        self.0 = b;
        Ok(a)
    }

    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().expect("štyri bajty")))
    }

    fn u64(&mut self) -> io::Result<u64> {
        Ok((self.u32()? as u64) << 32 | self.u32()? as u64)
    }

    fn text(&mut self) -> io::Result<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }

    /// Veľkosť, práva s druhom súboru a čas zmeny.
    fn attrs(&mut self) -> io::Result<(u64, u32, i64)> {
        let has = self.u32()?;
        let size = if has & 1 != 0 { self.u64()? } else { 0 };
        if has & 2 != 0 {
            self.u64()?;
        }
        let mode = if has & 4 != 0 { self.u32()? } else { 0 };
        let time = if has & 8 != 0 {
            self.u32()?;
            self.u32()? as i64
        } else {
            0
        };
        if has & 1 << 31 != 0 {
            for _ in 0..self.u32()? {
                self.text()?;
                self.text()?;
            }
        }
        Ok((size, mode, time))
    }
}

fn kind(mode: u32) -> (bool, bool) {
    (mode & 0o170000 == 0o040000, mode & 0o170000 == 0o120000)
}

fn status(b: &[u8]) -> io::Result<(u32, String)> {
    let mut c = Cut(b);
    let code = c.u32()?;
    Ok((code, String::from_utf8_lossy(c.text().unwrap_or_default()).into()))
}

fn refusal(b: &[u8]) -> io::Error {
    match status(b) {
        Ok((2, _)) => refused(ErrorKind::NotFound, ""),
        Ok((3, _)) => refused(ErrorKind::PermissionDenied, ""),
        Ok((_, text)) => refused(ErrorKind::Other, &text),
        Err(e) => e,
    }
}

pub struct Sftp {
    /// Po zatvorení vstupu by skončil sám, zaseknutý server by ho však držal.
    ssh: Option<Arc<Process>>,
    to: File,
    from: BufReader<File>,
    id: u32,
    /// Server vie premenovať aj cez existujúci súbor naraz.
    over: bool,
    sound: bool,
}

impl Drop for Sftp {
    fn drop(&mut self) {
        if let Some(p) = &self.ssh {
            p.kill();
        }
    }
}

impl Sftp {
    pub fn connect(site: &Site) -> io::Result<Self> {
        let exe = system_dir().join("OpenSSH\\ssh.exe");
        if !exe.is_file() {
            return Err(io::Error::other(tr(
                "Na SFTP treba súčasť Windows „Klient OpenSSH“. Pridáš ju v Nastavenia > Systém > Voliteľné funkcie.",
            )));
        }
        let mut line = format!("\"{}\" -T", exe.display());
        for o in [
            "BatchMode=no",
            "StrictHostKeyChecking=ask",
            "NumberOfPasswordPrompts=3",
            "ConnectTimeout=15",
            "ServerAliveInterval=10",
            "ServerAliveCountMax=3",
            "ClearAllForwardings=yes",
            "ForwardAgent=no",
            "ForwardX11=no",
            "PermitLocalCommand=no",
        ] {
            line += &format!(" -o{o}");
        }
        // Skúšky nesmú zapisovať do známych serverov používateľa.
        #[cfg(debug_assertions)]
        if let Ok(o) = std::env::var("OSTRO_SSH_TEST") {
            line += &format!(" {o}");
        }
        if site.port != 0 {
            line += &format!(" -p {}", site.port);
        }
        if !site.user.is_empty() {
            line += &format!(" -l {}", site.user);
        }
        line += &format!(" -s -- {} sftp", site.address());
        let pipe = format!("\\\\.\\pipe\\ostro-{}", new_key().ok_or_else(broken)?);
        let me = std::env::current_exe()?;
        #[cfg(debug_assertions)]
        let me = std::env::var_os("OSTRO_ASKPASS_TEST").map_or(me, Into::into);
        // Celú cestu s diakritikou `ssh` spustiť nevie, preto beží v priečinku Ostra a stačí mu názov.
        let (Some(dir), Some(name)) = (me.parent(), me.file_name()) else { return Err(broken()) };
        let me = format!(".\\{}", name.to_string_lossy());
        let env = [("SSH_ASKPASS", me), ("SSH_ASKPASS_REQUIRE", "force".into()), (remote::ASKPASS, pipe.clone())];
        let (ssh, to, from, mut err) = spawn(&line, dir, &env)?;
        let ssh = Arc::new(ssh);
        let said = Arc::new(Mutex::new(Vec::new()));
        let hear = {
            let said = said.clone();
            std::thread::spawn(move || {
                let mut b = [0; 1024];
                while let Ok(n @ 1..) = err.read(&mut b) {
                    let mut s = said.lock().unwrap();
                    // Uvítanie servera môže byť dlhé, dôvod je na konci.
                    let extra = (s.len() + n).saturating_sub(16 << 10).min(s.len());
                    s.drain(..extra);
                    s.extend(&b[..n]);
                }
            })
        };
        let answers = Answers::new(site.clone(), ssh.clone(), pipe);
        let refused = answers.refused.clone();
        let mut me = Self {
            ssh: Some(ssh),
            to,
            from: BufReader::with_capacity(64 << 10, from),
            id: 0,
            over: false,
            sound: true,
        };
        let hello = me.hello();
        drop(answers);
        match hello {
            Ok(()) => Ok(me),
            Err(_) if refused.load(SeqCst) => Err(cancelled()),
            // Ak `ssh` skončil, dôvod je v tom, čo napísal.
            Err(e) if matches!(e.kind(), ErrorKind::ConnectionAborted) => {
                let _ = hear.join();
                Err(io::Error::other(reason(&String::from_utf8_lossy(&said.lock().unwrap()))))
            }
            Err(e) => Err(e),
        }
    }

    fn hello(&mut self) -> io::Result<()> {
        // Ak ssh už skončil, zápis zlyhá skôr. Dôvod je potom ten istý.
        self.to.write_all(&[0, 0, 0, 5, 1, 0, 0, 0, 3]).map_err(|_| broken())?;
        let b = self.packet()?;
        if b[0] != 2 {
            return Err(garbled());
        }
        let mut c = Cut(&b[1..]);
        if c.u32()? < 3 {
            return Err(garbled());
        }
        while !c.0.is_empty() {
            let name = c.text()?;
            self.over |= name == b"posix-rename@openssh.com";
            c.text()?;
        }
        Ok(())
    }

    fn packet(&mut self) -> io::Result<Vec<u8>> {
        let mut n = [0; 4];
        self.from.read_exact(&mut n).map_err(|_| broken())?;
        let n = u32::from_be_bytes(n) as usize;
        if !(1..=1 << 20).contains(&n) {
            return Err(garbled());
        }
        let mut b = vec![0; n];
        self.from.read_exact(&mut b).map_err(|_| broken())?;
        Ok(b)
    }

    fn send(&mut self, kind: u8, body: &[u8]) -> io::Result<u32> {
        self.id = self.id.wrapping_add(1);
        let mut b = Vec::with_capacity(body.len() + 9);
        b.extend((body.len() as u32 + 5).to_be_bytes());
        b.push(kind);
        b.extend(self.id.to_be_bytes());
        b.extend(body);
        self.to.write_all(&b).map_err(|_| broken())?;
        Ok(self.id)
    }

    /// Druh odpovede, na čo odpovedá a jej obsah.
    fn answer(&mut self) -> io::Result<(u8, u32, Vec<u8>)> {
        let mut b = self.packet()?;
        let id = Cut(&b[1..]).u32()?;
        let kind = b[0];
        b.drain(..5);
        Ok((kind, id, b))
    }

    /// Otázka a hneď aj odpoveď. Iný druh ako `want` je odmietnutie.
    fn call(&mut self, kind: u8, body: &[u8], want: u8) -> io::Result<Vec<u8>> {
        self.sound = false;
        let id = self.send(kind, body)?;
        let (got, of, b) = self.answer()?;
        if of != id || got != want && got != STATUS {
            return Err(garbled());
        }
        self.sound = true;
        if got == want { Ok(b) } else { Err(refusal(&b)) }
    }

    /// Príkaz, na ktorý stačí áno.
    fn order(&mut self, kind: u8, body: &[u8]) -> io::Result<()> {
        let b = self.call(kind, body, STATUS)?;
        if status(&b)?.0 == 0 { Ok(()) } else { Err(refusal(&b)) }
    }

    fn open(&mut self, path: &[u8], how: u32) -> io::Result<Vec<u8>> {
        let mut b = body(&[path]);
        b.extend(how.to_be_bytes());
        b.extend([0; 4]);
        let h = self.call(OPEN, &b, HANDLE_)?;
        Ok(Cut(&h).text()?.into())
    }

    fn look(&mut self, how: u8, path: &[u8]) -> io::Result<Option<(u64, u32, i64)>> {
        match self.call(how, &body(&[path]), ATTRS) {
            Ok(b) => Cut(&b).attrs().map(Some),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn download(&mut self, h: &[u8], to: &mut dyn FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
        // Číslo otázky, miesto v súbore, dĺžka a čo prišlo. Zapisuje sa vždy od začiatku.
        let mut flight: VecDeque<(u32, u64, usize, Option<Vec<u8>>)> = VecDeque::new();
        // Malý súbor si nepýta zbytočne veľa, okno sa otvára postupne.
        let (mut at, mut room, mut end) = (0u64, 2, false);
        let ask = |me: &mut Self, at: u64, n: usize| {
            let mut b = body(&[h]);
            b.extend(at.to_be_bytes());
            b.extend((n as u32).to_be_bytes());
            me.send(READ, &b)
        };
        loop {
            while !end && flight.len() < room {
                flight.push_back((ask(self, at, BLOCK)?, at, BLOCK, None));
                at += BLOCK as u64;
            }
            if flight.is_empty() {
                return Ok(());
            }
            let (kind, id, b) = self.answer()?;
            let i = flight.iter().position(|f| f.0 == id).ok_or_else(garbled)?;
            match kind {
                DATA => {
                    let data = Cut(&b).text()?;
                    let (_, from, n, _) = flight[i];
                    if data.is_empty() || data.len() > n {
                        return Err(garbled());
                    }
                    // Server môže poslať menej, ako sa pýtalo. Zvyšok si treba vypýtať.
                    if data.len() < n {
                        let (from, n) = (from + data.len() as u64, n - data.len());
                        let id = ask(self, from, n)?;
                        flight.insert(i + 1, (id, from, n, None));
                    }
                    flight[i].3 = Some(data.into());
                    room = (room * 2).min(FLIGHT);
                }
                STATUS if status(&b)?.0 == EOF => {
                    end = true;
                    flight[i].3 = Some(Vec::new());
                }
                STATUS => return Err(refusal(&b)),
                _ => return Err(garbled()),
            }
            while let Some((_, _, _, Some(_))) = flight.front() {
                let data = flight.pop_front().and_then(|f| f.3).unwrap_or_default();
                if !data.is_empty() {
                    to(&data)?;
                }
            }
        }
    }

    fn upload(&mut self, h: &[u8], from: &mut dyn FnMut(&mut [u8]) -> io::Result<usize>) -> io::Result<()> {
        let (mut at, mut flight, mut end) = (0u64, 0, false);
        let mut buf = vec![0; BLOCK];
        loop {
            while !end && flight < FLIGHT {
                let n = from(&mut buf)?;
                if n == 0 {
                    end = true;
                    break;
                }
                let mut b = body(&[h]);
                b.extend(at.to_be_bytes());
                text(&mut b, &buf[..n]);
                self.send(WRITE, &b)?;
                at += n as u64;
                flight += 1;
            }
            if flight == 0 {
                return Ok(());
            }
            let (kind, _, b) = self.answer()?;
            if kind != STATUS {
                return Err(garbled());
            }
            if status(&b)?.0 != 0 {
                return Err(refusal(&b));
            }
            flight -= 1;
        }
    }
}

impl Server for Sftp {
    fn list(&mut self, dir: &[u8]) -> io::Result<Vec<Entry>> {
        let h = self.call(OPENDIR, &body(&[dir]), HANDLE_)?;
        let h = Cut(&h).text()?.to_vec();
        let mut rows = Vec::new();
        // Kam vedú odkazy, sa zisťuje naraz, každý zvlášť by stál cestu na server a späť.
        let mut links = Vec::new();
        loop {
            self.sound = false;
            let id = self.send(READDIR, &body(&[&h]))?;
            let (kind, of, b) = self.answer()?;
            if of != id {
                return Err(garbled());
            }
            match kind {
                NAME => {
                    let mut c = Cut(&b);
                    for _ in 0..c.u32()? {
                        let raw = c.text()?;
                        c.text()?;
                        let (size, mode, time) = c.attrs()?;
                        let (is_dir, link) = self::kind(mode);
                        let Some(e) = entry(raw, is_dir, link, size, filetime(time)) else { continue };
                        if link {
                            links.push((rows.len(), [dir, b"/", raw].concat()));
                        }
                        rows.push(e);
                    }
                }
                STATUS if status(&b)?.0 == EOF => break,
                STATUS => return Err(refusal(&b)),
                _ => return Err(garbled()),
            }
        }
        for some in links.chunks(FLIGHT) {
            let first = self.id.wrapping_add(1);
            for (_, path) in some {
                self.send(STAT, &body(&[path]))?;
            }
            for _ in some {
                let (kind, id, b) = self.answer()?;
                let (row, _) = some.get(id.wrapping_sub(first) as usize).ok_or_else(garbled)?;
                // Odkaz, ktorý nikam nevedie, ostane súborom.
                if kind == ATTRS && self::kind(Cut(&b).attrs()?.1).0 {
                    rows[*row].attr |= windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY.0;
                }
            }
        }
        self.order(CLOSE, &body(&[&h]))?;
        Ok(rows)
    }

    fn stat(&mut self, path: &[u8]) -> io::Result<Option<Entry>> {
        let Some((size, mode, time)) = self.look(LSTAT, path)? else { return Ok(None) };
        let (dir, link) = kind(mode);
        let raw = path.rsplit(|b| *b == b'/').next().filter(|n| !n.is_empty() && *n != b".").unwrap_or(b"x");
        Ok(entry(raw, dir, link, size, filetime(time)))
    }

    fn get(&mut self, path: &[u8], to: &mut dyn FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
        let h = self.open(path, 1)?;
        self.sound = false;
        self.download(&h, to)?;
        self.order(CLOSE, &body(&[&h]))
    }

    fn put(&mut self, path: &[u8], time: u64, from: &mut dyn FnMut(&mut [u8]) -> io::Result<usize>) -> io::Result<()> {
        // Zapisovať, vytvoriť a iba nový.
        let h = self.open(path, 0x02 | 0x08 | 0x20)?;
        self.sound = false;
        self.upload(&h, from)?;
        if time > 0 {
            let t = remote::unix(time).to_be_bytes();
            let mut b = body(&[&h]);
            b.extend([&8u32.to_be_bytes()[..], &t, &t].concat());
            // Bez času je súbor aj tak celý.
            if let Err(e) = self.order(FSETSTAT, &b)
                && !self.sound
            {
                return Err(e);
            }
        }
        self.order(CLOSE, &body(&[&h]))
    }

    fn mkdir(&mut self, path: &[u8]) -> io::Result<()> {
        let mut b = body(&[path]);
        b.extend([0; 4]);
        match self.order(MKDIR, &b) {
            // Verzia 3 na existujúci názov nemá vlastný kód.
            Err(e) if e.kind() == ErrorKind::Other && self.sound && self.look(LSTAT, path)?.is_some() => {
                Err(refused(ErrorKind::AlreadyExists, ""))
            }
            r => r,
        }
    }

    fn remove(&mut self, path: &[u8]) -> io::Result<()> {
        self.order(REMOVE, &body(&[path]))
    }

    fn rmdir(&mut self, path: &[u8]) -> io::Result<()> {
        self.order(RMDIR, &body(&[path]))
    }

    fn rename(&mut self, from: &[u8], to: &[u8], over: bool) -> io::Result<()> {
        if over && self.over {
            return self.order(EXTENDED, &body(&[b"posix-rename@openssh.com", from, to]));
        }
        if over && let Some((_, mode, _)) = self.look(LSTAT, to)? {
            if kind(mode).0 {
                return Err(refused(ErrorKind::AlreadyExists, ""));
            }
            self.order(REMOVE, &body(&[to]))?;
        }
        match self.order(RENAME, &body(&[from, to])) {
            Err(e) if e.kind() == ErrorKind::Other && self.sound && self.look(LSTAT, to)?.is_some() => {
                Err(refused(ErrorKind::AlreadyExists, ""))
            }
            r => r,
        }
    }

    fn alive(&mut self) -> bool {
        self.call(REALPATH, &body(&[b"."]), NAME).is_ok()
    }

    fn sound(&self) -> bool {
        self.sound
    }
}

/// Náhodný názov rúry, 128 bitov. Bez náhody radšej žiadny.
fn new_key() -> Option<String> {
    let mut b = [0u8; 16];
    let r = unsafe { BCryptGenRandom(None, &mut b, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    r.is_ok().then(|| b.iter().map(|b| format!("{b:02x}")).collect())
}
