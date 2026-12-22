//! Domáca sieť: adresa počítača, či je sieť súkromná a pravidlo brány Windows.
//! Typ siete Ostro nemení. Pravidlo platí iba pre súkromnú sieť a pridá sa až po kliknutí.
use crate::lang::tr;
use crate::server::PORT;
use std::net::Ipv4Addr;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::NetworkManagement::WindowsFirewall::*;
use windows::Win32::Networking::NetworkListManager::*;
use windows::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::core::{BSTR, GUID, HSTRING, PCWSTR, Result, w};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Net {
    /// Ešte sa zisťuje.
    Wait,
    Off,
    Public,
    Firewall,
    /// Port má iná appka.
    Taken,
    /// Pomocný proces sa nepodarilo spustiť.
    Broken,
    Ready(Ipv4Addr),
}

const NAMES: [(&str, Net); 5] = [
    ("caka", Net::Wait),
    ("ziadna", Net::Off),
    ("verejna", Net::Public),
    ("brana", Net::Firewall),
    ("obsadene", Net::Taken),
];

impl Net {
    pub fn parse(s: &str) -> Self {
        let known = NAMES.iter().find(|n| n.0 == s).map(|n| n.1);
        known.or_else(|| s.parse().ok().map(Net::Ready)).unwrap_or(Net::Broken)
    }

    pub fn to_text(self) -> String {
        match self {
            Net::Ready(ip) => ip.to_string(),
            n => NAMES.iter().find(|x| x.1 == n).map_or("chyba", |x| x.0).into(),
        }
    }
}

/// `rule`: pozrieť aj pravidlo brány, trvá dlhšie než sieť samotná.
pub fn check(rule: bool) -> Net {
    // Iba ladiaca verzia: skúša sa na adrese, ktorú z iného zariadenia nevidno.
    if cfg!(debug_assertions)
        && let Ok(s) = std::env::var("OSTRO_SIET_TEST")
    {
        return Net::parse(&s);
    }
    let Some((ip, adapter)) = address() else { return Net::Off };
    match () {
        _ if !private(adapter).unwrap_or(false) => Net::Public,
        _ if rule && !allowed().unwrap_or(false) => Net::Firewall,
        _ => Net::Ready(ip),
    }
}

/// Adresa na káblovej alebo bezdrôtovej karte, ktorá vedie k routeru. VPN a virtuálne siete sa preskočia.
fn address() -> Option<(Ipv4Addr, GUID)> {
    const ETHERNET: u32 = 6;
    const WIFI: u32 = 71;
    let family = AF_INET.0 as u32;
    unsafe {
        let mut size = 32 << 10;
        // u64 kvôli zarovnaniu.
        let mut buf: Vec<u64> = Vec::new();
        for _ in 0..3 {
            buf.resize(size as usize / 8 + 1, 0);
            let list = buf.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
            // 111 = zoznam sa nezmestil, `size` je už potrebná veľkosť.
            match GetAdaptersAddresses(family, GAA_FLAG_INCLUDE_GATEWAYS, None, Some(list), &mut size) {
                0 => break,
                111 => continue,
                _ => return None,
            }
        }
        let mut best: Option<(u32, Ipv4Addr, GUID)> = None;
        let mut a = buf.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        while let Some(x) = a.as_ref() {
            a = x.Next;
            let real = matches!(x.IfType, ETHERNET | WIFI) && x.OperStatus == IfOperStatusUp;
            let Some(u) = x.FirstUnicastAddress.as_ref().filter(|_| real && !x.FirstGatewayAddress.is_null()) else {
                continue;
            };
            let Some(s) = u.Address.lpSockaddr.cast::<SOCKADDR_IN>().as_ref() else { continue };
            let ip = Ipv4Addr::from(s.sin_addr.S_un.S_addr.to_ne_bytes());
            let name = x.AdapterName.to_string().unwrap_or_default();
            if let Ok(id) = GUID::try_from(name.trim_matches(['{', '}']))
                && best.is_none_or(|(metric, ..)| x.Ipv4Metric < metric)
            {
                best = Some((x.Ipv4Metric, ip, id));
            }
        }
        best.map(|b| (b.1, b.2))
    }
}

fn private(adapter: GUID) -> Result<bool> {
    unsafe {
        let m: INetworkListManager = CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL)?;
        let all = m.GetNetworkConnections()?;
        loop {
            let mut one = [None];
            let _ = all.Next(&mut one, None);
            let [Some(c)] = one else { return Ok(false) };
            if c.GetAdapterId()? == adapter {
                return Ok(c.GetNetwork()?.GetCategory()? == NLM_NETWORK_CATEGORY_PRIVATE);
            }
        }
    }
}

const RULE: &str = "Ostro (mobil v súkromnej sieti)";

fn rules() -> Result<INetFwRules> {
    unsafe { CoCreateInstance::<_, INetFwPolicy2>(&NetFwPolicy2, None, CLSCTX_ALL)?.Rules() }
}

fn exe() -> String {
    std::env::current_exe().unwrap_or_default().to_string_lossy().into_owned()
}

/// Či pravidlo existuje a patrí práve tomuto súboru, po presunutí appky už neplatí.
fn allowed() -> Result<bool> {
    unsafe {
        let r = rules()?.Item(&BSTR::from(RULE))?;
        let ours = String::from_utf16_lossy(&r.ApplicationName()?).eq_ignore_ascii_case(&exe());
        Ok(ours && r.Enabled()?.as_bool() && String::from_utf16_lossy(&r.LocalPorts()?) == PORT.to_string())
    }
}

/// Telo `ostro.exe --brana`, beží s právami správcu iba na zápis jedného pravidla.
pub fn allow() -> Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let all = rules()?;
        let name = BSTR::from(RULE);
        // Staré pravidlo pre iné umiestnenie appky.
        let _ = all.Remove(&name);
        let r: INetFwRule = CoCreateInstance(&NetFwRule, None, CLSCTX_ALL)?;
        r.SetName(&name)?;
        r.SetDescription(&BSTR::from(tr("Súbory do mobilu a PC Deck. Iba zariadenia v tej istej súkromnej sieti.")))?;
        r.SetApplicationName(&BSTR::from(exe()))?;
        r.SetProtocol(NET_FW_IP_PROTOCOL_TCP.0)?;
        r.SetLocalPorts(&BSTR::from(PORT.to_string()))?;
        r.SetRemoteAddresses(&BSTR::from("LocalSubnet"))?;
        r.SetDirection(NET_FW_RULE_DIR_IN)?;
        r.SetProfiles(NET_FW_PROFILE2_PRIVATE.0)?;
        r.SetAction(NET_FW_ACTION_ALLOW)?;
        r.SetEnabled(true.into())?;
        all.Add(&r)
    }
}

/// Pri odinštalovaní. Potvrdenie správcu si pýta, iba ak pravidlo existuje.
pub fn forget() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if !allowed().unwrap_or(false) {
            return;
        }
        let (exe, arg) = (HSTRING::from(exe()), w!("--brana-prec"));
        let mut i = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS,
            lpVerb: w!("runas"),
            lpFile: PCWSTR(exe.as_ptr()),
            lpParameters: arg,
            nShow: SW_HIDE.0,
            ..Default::default()
        };
        if ShellExecuteExW(&mut i).is_ok() {
            // Súbor sa o chvíľu presunie, treba počkať.
            WaitForSingleObject(i.hProcess, 10_000);
            let _ = CloseHandle(i.hProcess);
        }
    }
}

/// Telo `ostro.exe --brana-prec`, beží s právami správcu.
pub fn remove() -> Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        rules()?.Remove(&BSTR::from(RULE))
    }
}

/// Windows si vypýta potvrdenie správcu. Ostro samo ostáva bez jeho práv.
pub fn ask() {
    std::thread::spawn(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        ShellExecuteW(None, w!("runas"), &HSTRING::from(exe()), w!("--brana"), None, SW_HIDE);
        CoUninitialize();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_roundtrip() {
        for n in NAMES.map(|n| n.1).into_iter().chain([Net::Broken, Net::Ready([192, 168, 1, 10].into())]) {
            assert_eq!(Net::parse(&n.to_text()), n);
        }
    }

    /// Iba číta stav, nič nemení.
    #[test]
    #[ignore]
    fn pc_network() {
        unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
        let t = std::time::Instant::now();
        let a = address();
        println!("adresa {:?} súkromná {:?} {:?}", a, a.map(|a| private(a.1)), t.elapsed());
        let t = std::time::Instant::now();
        println!("pravidlo {:?} {:?}", allowed(), t.elapsed());
    }
}
