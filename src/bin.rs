//! Kôš: čo v ňom leží a odkiaľ to prišlo. Číta sa rovno zo záznamov `$I`, bez shellu, preto hneď.
use crate::browse::Entry;
use crate::lang::tr;
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::Mutex;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_HIDDEN, GetDriveTypeW, GetLogicalDrives};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{HSTRING, PWSTR};

#[link(name = "shell32", kind = "raw-dylib")]
unsafe extern "system" {
    /// Vo `windows` chýba.
    fn SHUpdateRecycleBinIcon() -> i32;
}

/// Priečinok, ktorý na disku nie je. Rovnako ho volá aj Windows.
pub const PATH: &str = "shell:RecycleBinFolder";

pub fn is(p: &Path) -> bool {
    p.as_os_str() == PATH
}

pub fn label() -> &'static str {
    tr("Kôš")
}

/// Pôvodné miesto podľa súboru `$R`, z posledného čítania.
static FROM: Mutex<Option<HashMap<PathBuf, PathBuf>>> = Mutex::new(None);

pub fn origin(file: &Path) -> Option<PathBuf> {
    FROM.lock().unwrap().as_ref()?.get(file).cloned()
}

/// Riadok má názov `$R…\pôvodný názov`: zobrazí a zoradí sa podľa pôvodného a každý je jedinečný.
/// Skutočný súbor je o úroveň vyššie.
pub fn file(row: &Path) -> PathBuf {
    row.parent().unwrap_or(row).into()
}

/// Záznam `$I`: veľkosť, čas zmazania ako FILETIME a pôvodná cesta.
fn parse(b: &[u8]) -> Option<(u64, u64, PathBuf)> {
    let number = |at: usize| Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?));
    let name = match number(0)? {
        // Windows 10 a novší píšu dĺžku, staršie mali pevných 260 znakov.
        2 => b.get(28..28 + 2 * u32::from_le_bytes(b.get(24..28)?.try_into().ok()?) as usize)?,
        1 => b.get(24..)?,
        _ => return None,
    };
    let name: Vec<u16> =
        name.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).take_while(|&c| c != 0).collect();
    (!name.is_empty()).then(|| (number(8).unwrap_or(0), number(16).unwrap_or(0), OsString::from_wide(&name).into()))
}

fn sid() -> Option<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let mut buf = [0u64; 32];
        let mut n = 0;
        let got =
            GetTokenInformation(token, TokenUser, Some(buf.as_mut_ptr().cast()), size_of_val(&buf) as u32, &mut n);
        let _ = CloseHandle(token);
        got.ok()?;
        let mut text = PWSTR::null();
        ConvertSidToStringSidW((*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut text).ok()?;
        let s = text.to_string().ok();
        LocalFree(Some(HLOCAL(text.0.cast())));
        s
    }
}

/// Priečinky Koša tohto používateľa na miestnych diskoch.
fn folders() -> Vec<PathBuf> {
    let Some(sid) = sid() else { return Vec::new() };
    let bits = unsafe { GetLogicalDrives() };
    // Iba pevné disky (3): na vymeniteľnom môžu byť cudzie záznamy a Windows tam Kôš aj tak nerobí.
    let local = |c: char| unsafe { GetDriveTypeW(&HSTRING::from(format!("{c}:\\"))) } == 3;
    (0..26u8)
        .filter(|i| bits & 1 << i != 0)
        .map(|i| char::from(b'A' + i))
        .filter(|&c| local(c))
        .map(|c| PathBuf::from(format!("{c}:\\$Recycle.Bin\\{sid}")))
        .collect()
}

/// Ktorý priečinok sledovať, aby sa zoznam sám obnovil.
// shortcut: iba systémový disk, zmazané z iných sa ukáže po Ctrl+R.
pub fn watched() -> Option<PathBuf> {
    folders().into_iter().find(|f| f.is_dir())
}

/// Obsahu záznamu sa neverí: platí iba obyčajná cesta na tom istom disku, na akom Kôš leží, bez `..` a `:` v názvoch.
/// Inak by vrátenie zapisovalo, kam si záznam vymyslí, a názov riadku by mohol ukázať mimo Koša.
fn honest(from: &Path, info: &Path) -> bool {
    let disk = |p: &Path| match p.components().next() {
        Some(Component::Prefix(x)) => match x.kind() {
            Prefix::Disk(d) => Some(d.to_ascii_uppercase()),
            _ => None,
        },
        _ => None,
    };
    let mut rest = from.components().skip(1);
    disk(from).is_some()
        && disk(from) == disk(info)
        && rest.next() == Some(Component::RootDir)
        && rest.all(|c| matches!(c, Component::Normal(n) if !n.as_encoded_bytes().contains(&b':')))
        && from.file_name().is_some()
}

fn one(info: &Path) -> Option<(Entry, PathBuf, PathBuf)> {
    let rest = info.file_name()?.to_str()?.strip_prefix("$I")?;
    let file = info.with_file_name(format!("$R{rest}"));
    // Záznam bez súboru ostáva po vrátení inou appkou.
    let m = fs::symlink_metadata(&file).ok()?;
    let (size, time, from) = parse(&fs::read(info).ok()?)?;
    if !honest(&from, info) {
        return None;
    }
    let name = file.join(from.file_name()?);
    let mut e = Entry::new(name.into_os_string(), &m);
    (e.size, e.time) = (if m.is_dir() { 0 } else { size }, time);
    // Aj zmazaný skrytý súbor v Koši vidno.
    e.attr = m.file_attributes() & !FILE_ATTRIBUTE_HIDDEN.0;
    Some((e, file, from))
}

pub fn list() -> Vec<Entry> {
    let infos: Vec<PathBuf> = folders()
        .iter()
        .filter_map(|d| fs::read_dir(d).ok())
        .flat_map(|d| d.flatten())
        .filter(|e| e.file_name().as_encoded_bytes().starts_with(b"$I"))
        .map(|e| e.path())
        .collect();
    // Tisíce malých súborov naraz, na viacerých vláknach.
    let part = infos.len().div_ceil(8).max(64);
    let found: Vec<_> = std::thread::scope(|s| {
        let jobs: Vec<_> =
            infos.chunks(part).map(|c| s.spawn(move || c.iter().filter_map(|i| one(i)).collect::<Vec<_>>())).collect();
        jobs.into_iter().flat_map(|j| j.join().expect("Kôš")).collect()
    });
    let mut from = HashMap::with_capacity(found.len());
    let rows = found
        .into_iter()
        .map(|(e, file, was)| {
            from.insert(file, was);
            e
        })
        .collect();
    *FROM.lock().unwrap() = Some(from);
    rows
}

/// Ikona Koša na ploche sa sama nedozvie, že sa v ňom mazalo priamo.
pub fn changed() {
    unsafe { _ = SHUpdateRecycleBinIcon() };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_says_where_it_was() {
        let name: Vec<u8> = "C:\\a\\b.txt\0".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut b: Vec<u8> = [2u64, 7, 9].into_iter().flat_map(u64::to_le_bytes).collect();
        b.extend(11u32.to_le_bytes());
        b.extend(&name);
        assert_eq!(parse(&b), Some((7, 9, PathBuf::from("C:\\a\\b.txt"))));
        assert_eq!(parse(&b[..30]), None);
        assert_eq!(parse(b"nic"), None);
    }

    #[test]
    fn a_forged_record_is_ignored() {
        let info = Path::new("C:\\$Recycle.Bin\\S-1\\$Iab");
        let ok = |p: &str| honest(Path::new(p), info);
        assert!(ok("C:\\a\\b.txt") && ok("c:\\b"));
        for bad in [
            "D:\\b",
            "C:b",
            "C:\\",
            "b",
            "\\\\server\\x\\b",
            "\\\\?\\C:\\a/../../Windows",
            "C:\\a\\..\\b",
            "C:\\a\\b:stream",
        ] {
            assert!(!ok(bad), "{bad}");
        }
    }

    /// Skutočný Kôš: vlastný súbor doň, nájde sa a hneď sa odstráni.
    #[test]
    fn a_deleted_file_is_listed() {
        let at = std::env::temp_dir().join(format!("ostro-kos-zoznam-{}.txt", std::process::id()));
        fs::write(&at, "obsah").unwrap();
        let at = crate::shell::plain(&fs::canonicalize(&at).unwrap());
        unsafe {
            use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let fates = crate::shell::recycle(Default::default(), std::slice::from_ref(&at), std::sync::Arc::new(|| true));
        assert!(matches!(fates[0], crate::shell::Fate::Done(_)));
        let row = list().into_iter().find(|e| e.file() == at.file_name().unwrap()).expect("v Koši");
        let real = file(Path::new(&row.name));
        assert_eq!(row.size, 5);
        assert!(origin(&real).is_some_and(|f| f.file_name() == at.file_name()));
        fs::remove_file(&real).unwrap();
        fs::remove_file(real.with_file_name(real.file_name().unwrap().to_str().unwrap().replacen("$R", "$I", 1)))
            .unwrap();
    }
}
