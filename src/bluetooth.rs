//! Pripojené Bluetooth zariadenia: druh, názov a batéria, ak ju hlásia.
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Devices::Enumeration::*;
use windows::Foundation::Collections::{IIterable, IMapView};
use windows::Foundation::{IPropertyValue, TypedEventHandler};
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Devices::Properties::*;
use windows::Win32::Foundation::{DEVPROPKEY, HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::core::{Array, GUID, HSTRING, IInspectable, Interface, Ref, Result};

/// Nie je v dokumentácii, no berú ju odtiaľ aj nastavenia Windows.
const BATTERY: DEVPROPKEY = DEVPROPKEY { fmtid: GUID::from_u128(0x104ea319_6ee2_4701_bd47_8ddbf425bbe5), pid: 2 };
/// Iba spárované, rovnako sa pýta aj Windows. Bez `IssueInquiry` by po štarte 30 s prehľadával okolie. Protokoly sú klasický Bluetooth a LE.
pub const PAIRED: &str = "(System.Devices.Aep.IsPaired:=System.StructuredQueryType.Boolean#True OR \
    System.Devices.Aep.Bluetooth.IssueInquiry:=System.StructuredQueryType.Boolean#False) AND \
    (System.Devices.Aep.ProtocolId:=\"{e0cbf06c-cd8b-4647-bb8a-263b43f0f974}\" OR \
    System.Devices.Aep.ProtocolId:=\"{bb7bb05e-5972-42b5-94fc-76eaa7084d49}\")";
/// Nespárované v okolí, Windows kvôli nim začne hľadať.
pub const NEARBY: &str = "System.Devices.Aep.IsPaired:=System.StructuredQueryType.Boolean#False AND \
    (System.Devices.Aep.ProtocolId:=\"{e0cbf06c-cd8b-4647-bb8a-263b43f0f974}\" OR \
    System.Devices.Aep.ProtocolId:=\"{bb7bb05e-5972-42b5-94fc-76eaa7084d49}\")";
const CONNECTED: &str = "System.Devices.Aep.IsConnected";
const CATEGORY: &str = "System.Devices.Aep.Category";
const CONTAINER: &str = "System.Devices.Aep.ContainerId";

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Headphones,
    Speaker,
    Mouse,
    Keyboard,
    Gamepad,
    Phone,
    Other,
}

impl Kind {
    fn of(category: &str) -> Self {
        match category {
            c if c.starts_with("Audio.Headphone") || c.starts_with("Communication.Headset") => Self::Headphones,
            c if c.starts_with("Audio") => Self::Speaker,
            c if c.starts_with("Input.Mouse") => Self::Mouse,
            c if c.starts_with("Input.Keyboard") => Self::Keyboard,
            c if c.starts_with("Input.Gam") => Self::Gamepad,
            c if c.starts_with("Communication.Phone") => Self::Phone,
            _ => Self::Other,
        }
    }

    /// Myš zaspí a prebudí sa aj desaťkrát za deň, telefón sa pripája sám. Ostrov by s nimi otravoval.
    fn quiet(self) -> Duration {
        Duration::from_secs(if matches!(self, Self::Mouse | Self::Keyboard | Self::Phone) { 3600 } else { 5 })
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Device {
    pub kind: Kind,
    pub name: String,
    pub battery: Option<u8>,
}

/// Telefón je v zozname dvakrát, klasický aj LE, so spoločným `container`.
pub struct Entry {
    pub container: GUID,
    pub name: String,
    pub kind: Kind,
    pub on: bool,
}

pub enum Msg {
    Seen(String, Entry),
    Change(String, bool),
    Gone(String),
    /// Koniec prvého zoznamu. Čo bolo pripojené už predtým, sa neohlasuje.
    Ready,
    End,
}

#[derive(Default)]
struct List {
    all: HashMap<String, Entry>,
    shown: HashMap<GUID, Instant>,
    ready: bool,
}

impl List {
    /// Vráti zariadenie, ktoré sa práve pripojilo a má sa ukázať.
    fn take(&mut self, m: Msg, now: Instant) -> Option<(GUID, Device)> {
        let (id, on) = match m {
            Msg::Seen(id, mut e) => {
                let on = std::mem::take(&mut e.on);
                self.all.insert(id.clone(), e);
                (id, on)
            }
            Msg::Change(id, on) => (id, on),
            Msg::Gone(id) => {
                self.all.remove(&id);
                return None;
            }
            Msg::Ready => {
                self.ready = true;
                return None;
            }
            Msg::End => return None,
        };
        let c = self.all.get(&id)?.container;
        let before = self.all.values().any(|e| e.container == c && e.on);
        self.all.get_mut(&id)?.on = on;
        if !on || before {
            return None;
        }
        let same = || self.all.values().filter(|e| e.container == c);
        let kind = same().map(|e| e.kind).find(|k| *k != Kind::Other).unwrap_or(Kind::Other);
        let name = same().map(|e| &e.name).find(|n| !n.is_empty()).cloned();
        let soon = self.shown.get(&c).is_some_and(|t| now.duration_since(*t) < kind.quiet());
        if soon {
            return None;
        }
        self.shown.insert(c, now);
        name.filter(|_| self.ready).map(|name| (c, Device { kind, name, battery: None }))
    }
}

fn property(id: &str, key: &DEVPROPKEY, kind: DEVPROPTYPE) -> Option<[u8; 16]> {
    let (mut node, mut got, mut buf, mut n) = (0, DEVPROPTYPE(0), [0u8; 16], 16);
    unsafe {
        let ok = CM_Locate_DevNodeW(&mut node, &HSTRING::from(id), CM_LOCATE_DEVNODE_NORMAL) == CR_SUCCESS
            && CM_Get_DevNode_PropertyW(node, key, &mut got, Some(buf.as_mut_ptr()), &mut n, 0) == CR_SUCCESS;
        (ok && got == kind).then_some(buf)
    }
}

/// Zariadenie má vo Windowse viac položiek a batéria môže byť pri ktorejkoľvek.
pub fn battery(container: GUID) -> Option<u8> {
    ["BTHENUM", "BTHLE"].into_iter().find_map(|bus| {
        let (bus, mut n) = (HSTRING::from(bus), 0);
        let mut ids = Vec::new();
        unsafe {
            if CM_Get_Device_ID_List_SizeW(&mut n, &bus, CM_GETIDLIST_FILTER_ENUMERATOR) == CR_SUCCESS {
                ids = vec![0u16; n as usize];
                if CM_Get_Device_ID_ListW(&bus, &mut ids, CM_GETIDLIST_FILTER_ENUMERATOR) != CR_SUCCESS {
                    return None;
                }
            }
        }
        ids.split(|c| *c == 0).filter(|i| !i.is_empty()).map(String::from_utf16_lossy).find_map(|id| {
            let charge = property(&id, &BATTERY, DEVPROP_TYPE_BYTE)?[0];
            let c = property(&id, &DEVPKEY_Device_ContainerId, DEVPROP_TYPE_GUID)?;
            let c: GUID = unsafe { std::ptr::read_unaligned(c.as_ptr().cast()) };
            (c == container && charge <= 100).then_some(charge)
        })
    })
}

type Values = IMapView<HSTRING, IInspectable>;

fn value(all: &Values, key: &str) -> Option<IPropertyValue> {
    all.Lookup(&HSTRING::from(key)).ok()?.cast().ok()
}

fn connected(all: &Values) -> Option<bool> {
    value(all, CONNECTED)?.GetBoolean().ok()
}

fn entry(d: &DeviceInformation) -> Result<Entry> {
    let all = d.Properties()?;
    let mut category = Array::<HSTRING>::new();
    if let Some(v) = value(&all, CATEGORY) {
        _ = v.GetStringArray(&mut category);
    }
    Ok(Entry {
        container: value(&all, CONTAINER).and_then(|v| v.GetGuid().ok()).unwrap_or_default(),
        name: d.Name()?.to_string_lossy(),
        kind: category.first().map_or(Kind::Other, |c| Kind::of(&c.to_string_lossy())),
        on: connected(&all).unwrap_or(false),
    })
}

pub fn watch(tx: &Sender<Msg>, filter: &str) -> Result<DeviceWatcher> {
    let keys: IIterable<HSTRING> = [CONNECTED, CATEGORY, CONTAINER].map(HSTRING::from).to_vec().into();
    let w = DeviceInformation::CreateWatcherWithKindAqsFilterAndAdditionalProperties(
        &filter.into(),
        &keys,
        DeviceInformationKind::AssociationEndpoint,
    )?;
    let to = tx.clone();
    w.Added(&TypedEventHandler::new(move |_, d: Ref<DeviceInformation>| {
        let d = d.ok()?;
        _ = to.send(Msg::Seen(d.Id()?.to_string_lossy(), entry(d)?));
        Ok(())
    }))?;
    let to = tx.clone();
    w.Updated(&TypedEventHandler::new(move |_, d: Ref<DeviceInformationUpdate>| {
        let d = d.ok()?;
        // Hlási aj zmeny, ktoré sa pripojenia netýkajú.
        if let Some(on) = connected(&d.Properties()?) {
            _ = to.send(Msg::Change(d.Id()?.to_string_lossy(), on));
        }
        Ok(())
    }))?;
    let to = tx.clone();
    w.Removed(&TypedEventHandler::new(move |_, d: Ref<DeviceInformationUpdate>| {
        _ = to.send(Msg::Gone(d.ok()?.Id()?.to_string_lossy()));
        Ok(())
    }))?;
    let to = tx.clone();
    w.EnumerationCompleted(&TypedEventHandler::new(move |_, _| {
        _ = to.send(Msg::Ready);
        Ok(())
    }))?;
    w.Start()?;
    Ok(w)
}

fn work(rx: Receiver<Msg>, tell: impl Fn(Device)) {
    let mut list = List::default();
    while let Ok(m) = rx.recv() {
        if matches!(m, Msg::End) {
            return;
        }
        let Some((c, d)) = list.take(m, Instant::now()) else { continue };
        tell(d.clone());
        // Windows si pamätá batériu aj z minula, novú dostane až chvíľu po pripojení. Skúsi sa iba dvakrát.
        for _ in 0..2 {
            std::thread::sleep(Duration::from_millis(1500));
            if let Some(b) = battery(c) {
                tell(Device { battery: Some(b), ..d });
                break;
            }
        }
    }
}

/// Zmeny hlási Windows, vlákno medzitým spí.
pub struct Bluetooth {
    tx: Sender<Msg>,
    out: Arc<Mutex<Option<Device>>>,
}

impl Bluetooth {
    /// `message` príde po pripojení, a keď je známa batéria, ešte raz. Potom treba zavolať `take`.
    pub fn start(hwnd: HWND, message: u32) -> Self {
        let (tx, rx) = channel();
        let out = Arc::new(Mutex::new(None));
        let (to, from, hwnd) = (out.clone(), tx.clone(), hwnd.0 as isize);
        std::thread::spawn(move || {
            unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
            match watch(&from, PAIRED) {
                Ok(w) => {
                    work(rx, |d| {
                        *to.lock().unwrap() = Some(d);
                        unsafe { _ = PostMessageW(Some(HWND(hwnd as _)), message, WPARAM(0), LPARAM(0)) };
                    });
                    _ = w.Stop();
                }
                Err(e) => eprintln!("bluetooth: {e:?}"),
            }
        });
        Self { tx, out }
    }

    pub fn take(&self) -> Option<Device> {
        self.out.lock().unwrap().take()
    }
}

impl Drop for Bluetooth {
    fn drop(&mut self) {
        _ = self.tx.send(Msg::End);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(id: &str, container: u128, kind: Kind, on: bool) -> Msg {
        Msg::Seen(id.into(), Entry { container: GUID::from_u128(container), name: id.into(), kind, on })
    }

    #[test]
    fn only_new_connections_are_shown() {
        let (mut l, t) = (List::default(), Instant::now());
        let at = |s| t + Duration::from_secs(s);
        let mut go = |m, s| l.take(m, at(s)).map(|(_, d)| d.kind);
        let change = |id: &str, on| Msg::Change(id.into(), on);
        assert_eq!(go(seen("slúchadlá", 1, Kind::Headphones, true), 0), None);
        assert_eq!(go(seen("myš", 2, Kind::Mouse, false), 0), None);
        assert_eq!(go(seen("telefón", 3, Kind::Other, false), 0), None);
        assert_eq!(go(seen("telefón LE", 3, Kind::Phone, false), 0), None);
        go(Msg::Ready, 1);
        // Odpojenie mlčí, nové pripojenie nie.
        assert_eq!(go(change("slúchadlá", false), 10), None);
        assert_eq!(go(change("slúchadlá", true), 20), Some(Kind::Headphones));
        assert_eq!(go(change("slúchadlá", true), 40), None);
        // Telefón sa ukáže raz, hoci sa pripoja obe jeho časti.
        assert_eq!(go(change("telefón", true), 50), Some(Kind::Phone));
        assert_eq!(go(change("telefón LE", true), 51), None);
        // Prebudená myš je ticho, po hodine sa ukáže.
        assert_eq!(go(change("myš", true), 60), Some(Kind::Mouse));
        go(change("myš", false), 600);
        assert_eq!(go(change("myš", true), 700), None);
        go(change("myš", false), 800);
        assert_eq!(go(change("myš", true), 3700), Some(Kind::Mouse));
        // Práve spárované.
        assert_eq!(go(seen("repro", 4, Kind::Speaker, true), 3800), Some(Kind::Speaker));
        go(Msg::Gone("repro".into()), 3801);
        assert_eq!(go(change("repro", true), 3900), None);
    }

    #[test]
    fn kinds_follow_windows_categories() {
        let all = ["Communication.Headset.Bluetooth", "Audio.Headphone", "Audio.Speaker", "Input.Mouse", "Unknown"];
        let want = [Kind::Headphones, Kind::Headphones, Kind::Speaker, Kind::Mouse, Kind::Other];
        assert_eq!(all.map(Kind::of), want);
    }

    /// Vypíše spárované zariadenia tohto PC. Nič nemení.
    #[test]
    #[ignore]
    fn pc_bluetooth() {
        unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
        let (tx, rx) = channel();
        let (t, w) = (Instant::now(), watch(&tx, PAIRED).unwrap());
        while let Ok(m) = rx.recv_timeout(Duration::from_secs(20)) {
            match m {
                Msg::Seen(_, e) => {
                    println!("{} {:?} pripojené {} batéria {:?}", e.name, e.kind, e.on, battery(e.container))
                }
                Msg::Ready => break,
                _ => {}
            }
        }
        println!("{:?}", t.elapsed());
        w.Stop().unwrap();
    }
}
