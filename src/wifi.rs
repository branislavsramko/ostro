//! Zoznam sietí Wi‑Fi, pripojenie, odpojenie a zabudnutie. Heslo dostane iba Windows, Ostro si ho neukladá.
use crate::icons;
use crate::lang::tr;
use crate::quick::{Act, Item, Tail, Tell};
use std::cmp::Reverse;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::NetworkManagement::WiFi::*;
use windows::core::{GUID, HSTRING, PCWSTR, Result};

#[derive(Clone, Debug)]
struct Net {
    ssid: Vec<u8>,
    /// Uložená sieť má vo Windowse profil.
    profile: Option<String>,
    signal: u32,
    secure: bool,
    auth: DOT11_AUTH_ALGORITHM,
    on: bool,
}

impl Net {
    /// Otvorená sieť s rovnakým názvom má iný kľúč, aby nenahradila tú, na ktorú sa zadáva heslo.
    fn key(&self) -> String {
        format!("{}{}", hex(&self.ssid), if self.locked() { "*" } else { "" })
    }

    fn locked(&self) -> bool {
        self.secure && self.auth != DOT11_AUTH_ALGO_OWE
    }

    fn name(&self) -> String {
        String::from_utf8_lossy(&self.ssid).into_owned()
    }

    /// WEP sa hlási ako otvorená sieť so zapnutým zabezpečením.
    fn wep(&self) -> bool {
        self.secure && self.auth == DOT11_AUTH_ALGO_80211_OPEN
    }

    /// Vie ju Ostro pripojiť samo? Firemné siete chcú aj meno alebo certifikát.
    fn known(&self) -> bool {
        self.profile.is_some() || (method(self.auth).is_some() && !self.wep())
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

/// Zabezpečenie a šifra tak, ako ich píše profil Windows.
fn method(a: DOT11_AUTH_ALGORITHM) -> Option<(&'static str, &'static str)> {
    Some(match a {
        DOT11_AUTH_ALGO_80211_OPEN => ("open", "none"),
        DOT11_AUTH_ALGO_OWE => ("OWE", "AES"),
        DOT11_AUTH_ALGO_WPA_PSK => ("WPAPSK", "TKIP"),
        DOT11_AUTH_ALGO_RSNA_PSK => ("WPA2PSK", "AES"),
        DOT11_AUTH_ALGO_WPA3_SAE => ("WPA3SAE", "AES"),
        _ => return None,
    })
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

fn profile(n: &Net, pass: Option<&str>) -> Option<String> {
    if n.wep() || pass.is_some() != n.locked() {
        return None;
    }
    let (auth, cipher) = method(n.auth)?;
    // 64 šestnástkových znakov je priamo kľúč, nie heslo.
    let raw = |p: &str| p.len() == 64 && p.bytes().all(|b| b.is_ascii_hexdigit());
    let key = pass.map_or(String::new(), |p| {
        let kind = if raw(p) { "networkKey" } else { "passPhrase" };
        let p = escape(p);
        format!("<sharedKey><keyType>{kind}</keyType><protected>false</protected><keyMaterial>{p}</keyMaterial></sharedKey>")
    });
    // Na otvorenú sieť sa počítač nemá pripájať sám.
    let mode = if n.locked() { "auto" } else { "manual" };
    let (name, id) = (escape(&n.name()), hex(&n.ssid));
    Some(format!(
        "<?xml version=\"1.0\"?><WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\">\
         <name>{name}</name><SSIDConfig><SSID><hex>{id}</hex></SSID></SSIDConfig>\
         <connectionType>ESS</connectionType><connectionMode>{mode}</connectionMode><MSM><security>\
         <authEncryption><authentication>{auth}</authentication><encryption>{cipher}</encryption><useOneX>false</useOneX>\
         </authEncryption>{key}</security></MSM></WLANProfile>"
    ))
}

fn ok(code: u32) -> Result<()> {
    WIN32_ERROR(code).ok()
}

fn text(s: &[u16]) -> String {
    String::from_utf16_lossy(&s[..s.iter().position(|c| *c == 0).unwrap_or(s.len())])
}

struct Wlan {
    h: HANDLE,
    id: GUID,
}

impl Wlan {
    fn open() -> Option<Self> {
        let (mut version, mut h) = (0, HANDLE::default());
        ok(unsafe { WlanOpenHandle(2, None, &mut version, &mut h) }).ok()?;
        let mut w = Self { h, id: GUID::zeroed() };
        w.id = w.adapter()?.0;
        Some(w)
    }

    /// Prvý adaptér a jeho stav.
    // shortcut: počíta sa s jedným adaptérom Wi‑Fi; pri druhom (USB) pridať výber.
    fn adapter(&self) -> Option<(GUID, WLAN_INTERFACE_STATE)> {
        unsafe {
            let mut all = std::ptr::null_mut();
            ok(WlanEnumInterfaces(self.h, None, &mut all)).ok()?;
            let first = ((*all).dwNumberOfItems > 0).then(|| ((*all).InterfaceInfo[0].InterfaceGuid, (*all).InterfaceInfo[0].isState));
            WlanFreeMemory(all.cast());
            first
        }
    }

    fn list(&self) -> Result<Vec<Net>> {
        unsafe {
            let mut all = std::ptr::null_mut();
            ok(WlanGetAvailableNetworkList(self.h, &self.id, 0, None, &mut all))?;
            let first = (&raw const (*all).Network).cast::<WLAN_AVAILABLE_NETWORK>();
            let found = std::slice::from_raw_parts(first, (*all).dwNumberOfItems as usize)
                .iter()
                .map(|n| Net {
                    ssid: n.dot11Ssid.ucSSID[..(n.dot11Ssid.uSSIDLength as usize).min(32)].to_vec(),
                    profile: (n.dwFlags & WLAN_AVAILABLE_NETWORK_HAS_PROFILE != 0).then(|| text(&n.strProfileName)),
                    signal: n.wlanSignalQuality,
                    secure: n.bSecurityEnabled.as_bool(),
                    auth: n.dot11DefaultAuthAlgorithm,
                    on: n.dwFlags & WLAN_AVAILABLE_NETWORK_CONNECTED != 0,
                })
                .collect();
            WlanFreeMemory(all.cast());
            Ok(tidy(found))
        }
    }

    fn connect(&self, profile: &str) -> Result<()> {
        let name = HSTRING::from(profile);
        let c = WLAN_CONNECTION_PARAMETERS {
            wlanConnectionMode: wlan_connection_mode_profile,
            strProfile: PCWSTR(name.as_ptr()),
            dot11BssType: dot11_BSS_type_infrastructure,
            ..Default::default()
        };
        ok(unsafe { WlanConnect(self.h, &self.id, &c, None) })
    }

    /// Uloží novú sieť, existujúci profil neprepíše.
    fn save(&self, xml: &str) -> Result<()> {
        let (xml, mut why) = (HSTRING::from(xml), 0);
        let mut set = |flags| ok(unsafe { WlanSetProfile(self.h, &self.id, flags, &xml, PCWSTR::null(), false, None, &mut why) });
        // Kde profil pre všetkých používateľov zakázal správca, uloží sa iba pre tohto.
        set(0).or_else(|e| if e == ERROR_ACCESS_DENIED.into() { set(WLAN_PROFILE_USER) } else { Err(e) })
    }

    fn forget(&self, profile: &str) -> Result<()> {
        ok(unsafe { WlanDeleteProfile(self.h, &self.id, &HSTRING::from(profile), None) })
    }
}

impl Drop for Wlan {
    fn drop(&mut self) {
        unsafe { _ = WlanCloseHandle(self.h, None) };
    }
}

/// Každá sieť raz: pripojená, uložené, ostatné. V skupine podľa názvu, aby riadky so signálom neskákali.
fn tidy(mut all: Vec<Net>) -> Vec<Net> {
    all.retain(|n| !n.ssid.is_empty());
    let group = |n: &Net| (!n.on, n.profile.is_none());
    // Vyššie číslo je silnejšie zabezpečenie (WPA < WPA2 < WPA3). Silnejší signál ho nesmie nahradiť slabším.
    let best = |n: &Net| (group(n), Reverse(n.auth.0), Reverse(n.signal));
    all.sort_by_cached_key(|n| (n.key(), best(n)));
    all.dedup_by(|b, a| a.key() == b.key());
    all.sort_by_key(|n| (group(n), n.name().to_lowercase()));
    all
}

/// Prebiehajúce pripájanie. `fresh` je práve vytvorený profil, pri neúspechu sa zmaže.
struct Try {
    key: String,
    profile: String,
    fresh: bool,
    since: Instant,
}

/// Dopadlo pripájanie? Prvé sekundy môže byť stav ešte z predošlej siete.
fn verdict(on: bool, state: WLAN_INTERFACE_STATE, waited: Duration) -> Option<bool> {
    let still = state == wlan_interface_state_disconnected || state == wlan_interface_state_connected;
    match waited.as_secs() {
        _ if on => Some(true),
        20.. => Some(false),
        4.. if still => Some(false),
        _ => None,
    }
}

fn items(nets: &[Net], busy: Option<&str>, failed: Option<&(String, &'static str)>) -> Vec<Item> {
    let one = |n: &Net| {
        let key = n.key();
        let state = match failed {
            _ if busy == Some(&key) => tr("Pripája sa…"),
            Some((k, why)) if *k == key => tr(why),
            _ if n.on => tr("Pripojené"),
            _ if n.profile.is_some() => tr("Uložená"),
            _ if !n.known() => tr("Firemná sieť, pripoj ju v nastaveniach Windows"),
            _ if n.secure => tr("Zabezpečená"),
            _ => tr("Otvorená, bez hesla"),
        };
        let tail = match () {
            _ if busy.is_some() || !n.known() => Tail::None,
            _ if n.on => Tail::Button("Odpojiť"),
            _ => Tail::Button("Pripojiť"),
        };
        Item {
            key,
            icon: icons::WIFI,
            name: n.name(),
            sub: format!("{state} · {} %", n.signal.div_ceil(10) * 10),
            on: n.on,
            tail,
            secret: n.profile.is_none() && n.locked(),
            forget: n.profile.is_some() && busy.is_none(),
        }
    };
    nets.iter().map(one).collect()
}

const LOCATION: &str = "poloha";

pub fn work(rx: Receiver<Act>, tell: Tell) {
    let Some(w) = Wlan::open() else {
        return tell.send(vec![Item::info("Wi\u{2011}Fi v tomto počítači nie je")]);
    };
    let mut scan: Option<Instant> = None;
    let mut trying: Option<Try> = None;
    let mut failed = None;
    loop {
        if trying.is_none() && scan.is_none_or(|t| t.elapsed() > Duration::from_secs(10)) {
            unsafe { _ = WlanScan(w.h, &w.id, None, None, None) };
            scan = Some(Instant::now());
        }
        let found = w.list();
        let nets = found.as_deref().unwrap_or_default();
        if let Some(t) = &trying {
            let on = nets.iter().any(|n| n.on && n.key() == t.key);
            let state = w.adapter().map_or(wlan_interface_state_not_ready, |a| a.1);
            if let Some(good) = verdict(on, state, t.since.elapsed()) {
                if !good {
                    if t.fresh {
                        _ = w.forget(&t.profile);
                    }
                    failed = Some((t.key.clone(), if t.fresh { "Nepripojilo sa, skontroluj heslo" } else { "Nepripojilo sa" }));
                }
                trying = None;
                continue;
            }
        }
        tell.send(match &found {
            Err(e) if *e == ERROR_ACCESS_DENIED.into() => vec![Item {
                key: LOCATION.into(),
                sub: tr("Windows bez nej siete neukáže").into(),
                tail: Tail::Button("Otvoriť"),
                ..Item::info("Povoľ appkám polohu")
            }],
            Ok(n) if !n.is_empty() => items(n, trying.as_ref().map(|t| t.key.as_str()), failed.as_ref()),
            _ => vec![Item::info("Žiadna sieť v dosahu alebo je Wi\u{2011}Fi vypnutá")],
        });
        let (key, pass) = match rx.recv_timeout(Duration::from_millis(if trying.is_some() { 400 } else { 2000 })) {
            Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => continue,
            Ok(Act::Press(key)) if key == LOCATION => {
                crate::apps::launch("ms-settings:privacy-location".into());
                continue;
            }
            Ok(Act::Forget(key)) => {
                if let Some(p) = nets.iter().find(|n| n.key() == key).and_then(|n| n.profile.as_ref())
                    && let Err(e) = w.forget(p)
                {
                    eprintln!("zabudnutie siete: {e:?}");
                }
                continue;
            }
            Ok(Act::Press(key)) => (key, None),
            Ok(Act::Password(key, pass)) => (key, Some(pass)),
        };
        let Some(n) = nets.iter().find(|n| n.key() == key).filter(|_| trying.is_none()) else { continue };
        failed = None;
        if n.on {
            unsafe { _ = WlanDisconnect(w.h, &w.id, None) };
            std::thread::sleep(Duration::from_millis(600));
            continue;
        }
        let fresh = n.profile.is_none();
        let name = n.profile.clone().unwrap_or_else(|| n.name());
        let saved = if fresh { profile(n, pass.as_deref()).ok_or(E_NOTIMPL.into()).and_then(|x| w.save(&x)) } else { Ok(()) };
        match saved.and_then(|_| w.connect(&name)) {
            Ok(()) => trying = Some(Try { key, profile: name, fresh, since: Instant::now() }),
            Err(e) => {
                eprintln!("pripojenie Wi-Fi: {e:?}");
                failed = Some((key, "Nepripojilo sa"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn net(name: &str, profile: bool, on: bool, signal: u32) -> Net {
        let auth = DOT11_AUTH_ALGO_RSNA_PSK;
        Net { ssid: name.into(), profile: profile.then(|| name.into()), signal, secure: true, auth, on }
    }

    #[test]
    fn networks_are_listed_once_and_stay_in_place() {
        let all = vec![net("b", false, false, 90), net("dom", false, false, 99), net("", false, false, 50)];
        let all = [all, vec![net("dom", true, true, 80), net("A", false, false, 10), net("praca", true, false, 20)]].concat();
        let t = tidy(all);
        assert_eq!(t.iter().map(Net::name).collect::<Vec<_>>(), ["dom", "praca", "A", "b"]);
        assert!(t[0].on && t[0].profile.is_some());
        let i = items(&t, None, None);
        assert_eq!(i.iter().map(|i| (i.secret, i.forget)).collect::<Vec<_>>(), [(false, true), (false, true), (true, false), (true, false)]);
    }

    #[test]
    fn profile_keeps_odd_names_and_passwords() {
        let x = profile(&net("Káva & <b>", false, false, 1), Some("a<b>&\"c'd")).unwrap();
        assert!(x.contains("<name>Káva &amp; &lt;b&gt;</name>") && x.contains(&format!("<hex>{}</hex>", hex("Káva & <b>".as_bytes()))));
        assert!(x.contains("<keyMaterial>a&lt;b&gt;&amp;&quot;c&apos;d</keyMaterial>") && x.contains("passPhrase"));
        assert!(profile(&net("x", false, false, 1), Some(&"a1".repeat(32))).unwrap().contains("networkKey"));
        let firm = Net { auth: DOT11_AUTH_ALGO_RSNA, ..net("firma", false, false, 1) };
        assert!(profile(&firm, None).is_none() && !firm.known());
    }

    #[test]
    fn open_twin_never_gets_the_password() {
        let open = Net { secure: false, auth: DOT11_AUTH_ALGO_80211_OPEN, ..net("dom", false, false, 99) };
        let t = tidy(vec![open.clone(), net("dom", false, false, 20)]);
        assert_eq!(t.len(), 2);
        assert_ne!(t[0].key(), t[1].key());
        assert!(profile(&open, Some("tajne-heslo")).is_none());
        assert!(profile(&open, None).unwrap().contains("<connectionMode>manual<"));
        assert!(profile(&net("dom", false, false, 1), None).is_none());
        let wpa3 = Net { auth: DOT11_AUTH_ALGO_WPA3_SAE, ..net("dom", false, false, 20) };
        let t = tidy(vec![net("dom", false, false, 99), wpa3]);
        assert!(t.len() == 1 && t[0].auth == DOT11_AUTH_ALGO_WPA3_SAE);
        let wep = Net { secure: true, ..open };
        assert!(!wep.known() && profile(&wep, Some("tajne-heslo")).is_none());
    }

    #[test]
    fn connecting_ends() {
        let s = Duration::from_secs;
        let (busy, off, on) = (wlan_interface_state_authenticating, wlan_interface_state_disconnected, wlan_interface_state_connected);
        assert_eq!(verdict(true, on, s(1)), Some(true));
        assert_eq!((verdict(false, on, s(1)), verdict(false, busy, s(10))), (None, None));
        // Vrátil sa na starú sieť, odpojil sa, alebo to trvá príliš dlho.
        assert_eq!([verdict(false, on, s(5)), verdict(false, off, s(5)), verdict(false, busy, s(21))], [Some(false); 3]);
    }

    /// Vypíše počet sietí, uloží vymyslenú sieť a hneď ju zabudne. Pripojenia sa nedotkne.
    #[test]
    #[ignore]
    fn pc_wifi_profile_there_and_back() {
        let w = Wlan::open().unwrap();
        let all = w.list().unwrap();
        println!("sietí {}, pripojená {}, stav {:?}", all.len(), all.iter().filter(|n| n.on).count(), w.adapter().unwrap().1);
        for auth in [DOT11_AUTH_ALGO_RSNA_PSK, DOT11_AUTH_ALGO_WPA3_SAE, DOT11_AUTH_ALGO_80211_OPEN, DOT11_AUTH_ALGO_OWE] {
            let n = Net { auth, secure: auth != DOT11_AUTH_ALGO_80211_OPEN, ..net("Ostro skúška & <x>", false, false, 1) };
            let pass = (auth != DOT11_AUTH_ALGO_80211_OPEN && auth != DOT11_AUTH_ALGO_OWE).then_some("skuska-<&>-hesla");
            println!("{auth:?}: uložiť {:?}, zabudnúť {:?}", w.save(&profile(&n, pass).unwrap()), w.forget(&n.name()));
        }
    }
}
