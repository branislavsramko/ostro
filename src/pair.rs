//! Stránka Bluetooth: spárované zariadenia, pripojenie slúchadiel, párovanie nových a odobratie.
use crate::bluetooth::{Entry, Kind, Msg, NEARBY, PAIRED, battery, watch};
use crate::icons;
use crate::lang::{tf, tr};
use crate::quick::{Act, Item, Tail, Tell};
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Devices::Enumeration::*;
use windows::Foundation::TypedEventHandler;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_ContainerId;
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::KernelStreaming::*;
use windows::Win32::System::Com::StructuredStorage::PropVariantToGUID;
use windows::Win32::System::Com::*;
use windows::core::{GUID, HSTRING, PWSTR, Ref, Result};

impl Kind {
    pub fn icon(self) -> &'static str {
        match self {
            Kind::Headphones => icons::HEADSET,
            Kind::Speaker => icons::SPEAKER,
            Kind::Mouse => icons::MOUSE,
            Kind::Keyboard => icons::KEYBOARD,
            Kind::Gamepad => icons::GAMEPAD,
            Kind::Phone => icons::PHONE,
            Kind::Other => icons::BLUETOOTH,
        }
    }
}

type Seen = HashMap<String, Entry>;

fn take(all: &mut Seen, m: Msg) {
    match m {
        Msg::Seen(id, e) => _ = all.insert(id, e),
        Msg::Change(id, on) => {
            if let Some(e) = all.get_mut(&id) {
                e.on = on;
            }
        }
        Msg::Gone(id) => _ = all.remove(&id),
        Msg::Ready | Msg::End => {}
    }
}

/// Zariadenie poskladané zo svojich častí, telefón má dve.
struct Whole {
    container: GUID,
    name: String,
    kind: Kind,
    on: bool,
}

fn whole(all: &Seen) -> Vec<Whole> {
    let mut out: Vec<Whole> = Vec::new();
    for e in all.values() {
        match out.iter_mut().find(|w| w.container == e.container) {
            Some(w) => {
                w.on |= e.on;
                if w.kind == Kind::Other {
                    w.kind = e.kind;
                }
                if w.name.is_empty() {
                    w.name = e.name.clone();
                }
            }
            None => out.push(Whole { container: e.container, name: e.name.clone(), kind: e.kind, on: e.on }),
        }
    }
    out.retain(|w| !w.name.is_empty());
    out.sort_by_key(|w| (!w.on, w.name.to_lowercase(), format!("{:?}", w.container)));
    out
}

fn key(c: GUID) -> String {
    format!("{c:?}")
}

const SCAN: &str = "hladaj";

struct View<'a> {
    paired: &'a Seen,
    near: &'a Seen,
    charge: &'a HashMap<GUID, Option<u8>>,
    scanning: bool,
    /// Pripája alebo odpája sa.
    busy: Option<(GUID, bool)>,
    failed: Option<&'a str>,
}

fn items(v: &View) -> Vec<Item> {
    let known = whole(v.paired);
    let mut out: Vec<Item> = known
        .iter()
        .map(|w| {
            let key = key(w.container);
            let mut sub = match v.busy {
                Some((c, on)) if c == w.container => tr(if on { "Pripája sa…" } else { "Odpája sa…" }),
                _ if v.failed == Some(&key) => tr("Nepodarilo sa, je zapnuté a blízko?"),
                _ if w.on => tr("Pripojené"),
                _ => tr("Spárované"),
            }
            .to_string();
            if let Some(Some(b)) = v.charge.get(&w.container).filter(|_| w.on) {
                sub += &format!(" · {b} %");
            }
            // Myš, klávesnica a telefón sa pripájajú samy, Windows na ne pokyn nemá.
            let audio = matches!(w.kind, Kind::Headphones | Kind::Speaker) && v.busy.is_none();
            let tail = if audio { Tail::Button(if w.on { "Odpojiť" } else { "Pripojiť" }) } else { Tail::None };
            Item { key, icon: w.kind.icon(), name: w.name.clone(), sub, on: w.on, tail, secret: false, forget: true }
        })
        .collect();
    out.push(Item {
        key: SCAN.into(),
        icon: icons::SEARCH,
        name: tr("Nové zariadenie").into(),
        sub: tr(if v.scanning { "Hľadám…" } else { "Najprv na ňom zapni párovanie" }).into(),
        tail: if v.scanning { Tail::None } else { Tail::Button("Hľadať") },
        ..Item::default()
    });
    let mut near: Vec<_> = v.near.iter().filter(|(_, e)| !e.name.is_empty() && known.iter().all(|k| k.container != e.container)).collect();
    near.sort_by_key(|(id, e)| (e.name.to_lowercase(), id.to_string()));
    out.extend(near.into_iter().map(|(id, e)| Item {
        key: id.clone(),
        icon: e.kind.icon(),
        name: e.name.clone(),
        sub: tr(if v.failed == Some(id) { "Nepodarilo sa, je zapnuté a blízko?" } else { "V okolí" }).into(),
        tail: Tail::Button("Spárovať"),
        ..Item::default()
    }));
    out
}

fn container_of(d: &IMMDevice) -> Result<GUID> {
    unsafe { PropVariantToGUID(&d.OpenPropertyStore(STGM_READ)?.GetValue(&PKEY_Device_ContainerId)?) }
}

/// Pripojí alebo odpojí slúchadlá a reproduktory. Robí to ovládač zvuku, rovnako ako tlačidlo vo Windowse.
fn connect(container: GUID, on: bool) -> Result<bool> {
    let mut done = false;
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let found = all.EnumAudioEndpoints(eAll, DEVICE_STATE(DEVICE_STATEMASK_ALL))?;
        for i in 0..found.GetCount()? {
            let d = found.Item(i)?;
            if !container_of(&d).is_ok_and(|c| c == container) {
                continue;
            }
            let ask = || -> Result<()> {
                let id: PWSTR = d.Activate::<IDeviceTopology>(CLSCTX_ALL, None)?.GetConnector(0)?.GetDeviceIdConnectedTo()?;
                let filter = all.GetDevice(id);
                CoTaskMemFree(Some(id.0 as _));
                let control: IKsControl = filter?.Activate(CLSCTX_ALL, None)?;
                let mut p = KSIDENTIFIER::default();
                let what = if on { KSPROPERTY_ONESHOT_RECONNECT } else { KSPROPERTY_ONESHOT_DISCONNECT };
                p.Anonymous.Anonymous = KSIDENTIFIER_0_0 { Set: KSPROPSETID_BtAudio, Id: what.0 as u32, Flags: KSPROPERTY_TYPE_GET };
                control.KsProperty(&p, size_of::<KSIDENTIFIER>() as u32, std::ptr::null_mut(), 0, &mut 0)
            };
            // Jedno zariadenie má viac zvukových častí, stačí, keď poslúchne jedna.
            done |= ask().is_ok();
        }
    }
    Ok(done)
}

fn device(id: &str) -> Result<DeviceInformation> {
    DeviceInformation::CreateFromIdAsyncWithKindAndAdditionalProperties(&id.into(), None, DeviceInformationKind::AssociationEndpoint)?.join()
}

/// Kód, ktorý ukazuje aj druhé zariadenie, musí potvrdiť používateľ. Bez odpovede sa nespáruje.
fn pair(id: &str, said: &Arc<Mutex<Receiver<bool>>>, show: impl Fn(String, bool) + Send + Sync + 'static) -> Result<bool> {
    let c = device(id)?.Pairing()?.Custom()?;
    let said = said.clone();
    c.PairingRequested(&TypedEventHandler::new(move |_, e: Ref<DevicePairingRequestedEventArgs>| {
        let e = e.ok()?;
        let pin = || e.Pin().map(|p: HSTRING| p.to_string_lossy());
        match e.PairingKind()? {
            DevicePairingKinds::ConfirmPinMatch => {
                let said = said.lock().unwrap();
                // Klik z predošlého párovania neplatí.
                while said.try_recv().is_ok() {}
                show(pin()?, true);
                if said.recv_timeout(Duration::from_secs(25)) == Ok(true) { e.Accept() } else { Ok(()) }
            }
            DevicePairingKinds::DisplayPin => {
                show(pin()?, false);
                e.Accept()
            }
            _ => e.Accept(),
        }
    }))?;
    let kinds = DevicePairingKinds::ConfirmOnly | DevicePairingKinds::DisplayPin | DevicePairingKinds::ConfirmPinMatch;
    let r = c.PairAsync(kinds)?.join()?.Status()?;
    Ok(r == DevicePairingResultStatus::Paired || r == DevicePairingResultStatus::AlreadyPaired)
}

fn unpair(all: &Seen, container: &str) {
    for (id, _) in all.iter().filter(|(_, e)| key(e.container) == container) {
        if let Err(e) = device(id).and_then(|d| d.Pairing()?.UnpairAsync()?.join()) {
            eprintln!("odobratie Bluetooth: {e:?}");
        }
    }
}

/// Hľadanie ruší zvuk v slúchadlách, preto beží iba na požiadanie a skončí.
const LOOK: Duration = Duration::from_secs(30);

pub fn work(rx: Receiver<Act>, said: Receiver<bool>, tell: Tell) {
    let said = Arc::new(Mutex::new(said));
    let (to_paired, from_paired) = channel();
    let (to_near, from_near) = channel();
    let _watch = match watch(&to_paired, PAIRED) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("bluetooth: {e:?}");
            return tell.send(vec![Item::info("Bluetooth nie je dostupný")]);
        }
    };
    let (mut paired, mut near) = (Seen::new(), Seen::new());
    let mut charge: HashMap<GUID, Option<u8>> = HashMap::new();
    let mut look: Option<(DeviceWatcher, Instant)> = None;
    let mut busy: Option<(GUID, bool, Instant)> = None;
    let mut failed: Option<String> = None;
    let mut ready = false;
    loop {
        for m in from_paired.try_iter() {
            ready |= matches!(m, Msg::Ready);
            take(&mut paired, m);
        }
        for m in from_near.try_iter() {
            // Po skončení hľadania ostanú nájdené v zozname.
            if look.is_some() || !matches!(m, Msg::Gone(_)) {
                take(&mut near, m);
            }
        }
        if look.as_ref().is_some_and(|l| l.1.elapsed() > LOOK) {
            _ = look.take().unwrap().0.Stop();
        }
        let now = whole(&paired);
        charge.retain(|c, _| now.iter().any(|w| w.on && w.container == *c));
        for w in now.iter().filter(|w| w.on) {
            charge.entry(w.container).or_insert_with(|| battery(w.container));
        }
        if let Some((c, on, since)) = busy {
            let done = now.iter().any(|w| w.container == c && w.on == on);
            if done || since.elapsed() > Duration::from_secs(10) {
                failed = (!done).then(|| key(c));
                busy = None;
            }
        }
        let view = View {
            paired: &paired,
            near: &near,
            charge: &charge,
            scanning: look.is_some(),
            busy: busy.map(|b| (b.0, b.1)),
            failed: failed.as_deref(),
        };
        let list = items(&view);
        if ready {
            tell.send(list.clone());
        }
        match rx.recv_timeout(Duration::from_millis(400)) {
            Err(RecvTimeoutError::Disconnected) => break,
            Ok(Act::Press(k)) if k == SCAN => {
                failed = None;
                near.clear();
                look = watch(&to_near, NEARBY).ok().map(|w| (w, Instant::now()));
            }
            Ok(Act::Press(k)) if near.contains_key(&k) => {
                // Počas hľadania sa páruje nespoľahlivo.
                if let Some(l) = look.take() {
                    _ = l.0.Stop();
                }
                let (tell, list, id) = (tell.clone(), list, k.clone());
                let show = move |sub: String, tail: Tail| {
                    let mut list = list.clone();
                    for i in &mut list {
                        i.forget = false;
                        i.tail = Tail::None;
                        if i.key == id {
                            (i.sub, i.tail) = (sub.clone(), tail.clone());
                        }
                    }
                    tell.send(list);
                };
                show(tr("Páruje sa…").into(), Tail::None);
                let code = move |pin: String, ask: bool| {
                    let text = if ask { "Je na zariadení kód {}?" } else { "Napíš na zariadení {}" };
                    show(tf(text, &[&pin]), if ask { Tail::Confirm } else { Tail::None });
                };
                let good = pair(&k, &said, code).unwrap_or_else(|e| {
                    eprintln!("párovanie: {e:?}");
                    false
                });
                failed = (!good).then(|| k.clone());
                if good {
                    near.remove(&k);
                }
            }
            Ok(Act::Press(k)) => {
                failed = None;
                if let Some(w) = now.iter().find(|w| key(w.container) == k).filter(|_| busy.is_none()) {
                    match connect(w.container, !w.on) {
                        Ok(true) => busy = Some((w.container, !w.on, Instant::now())),
                        _ => failed = Some(k),
                    }
                }
            }
            Ok(Act::Forget(k)) => unpair(&paired, &k),
            _ => {}
        }
    }
    if let Some(l) = look {
        _ = l.0.Stop();
    }
    _ = _watch.Stop();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(container: u128, name: &str, kind: Kind, on: bool) -> Entry {
        Entry { container: GUID::from_u128(container), name: name.into(), kind, on }
    }

    #[test]
    fn parts_make_one_row() {
        let (mut paired, mut near) = (Seen::new(), Seen::new());
        for (id, e) in [
            ("1", entry(1, "iPhone", Kind::Other, false)),
            ("2", entry(1, "iPhone", Kind::Phone, true)),
            ("3", entry(2, "AirPods", Kind::Headphones, false)),
        ] {
            take(&mut paired, Msg::Seen(id.into(), e));
        }
        take(&mut near, Msg::Seen("4".into(), entry(2, "AirPods", Kind::Headphones, false)));
        take(&mut near, Msg::Seen("5".into(), entry(5, "", Kind::Other, false)));
        take(&mut near, Msg::Seen("6".into(), entry(6, "JBL", Kind::Speaker, false)));
        let charge = HashMap::from([(GUID::from_u128(1), Some(40))]);
        let v = View { paired: &paired, near: &near, charge: &charge, scanning: false, busy: None, failed: None };
        let all = items(&v);
        // Už spárované a bezmenné sa medzi novými neukážu.
        assert_eq!(all.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["iPhone", "AirPods", "Nové zariadenie", "JBL"]);
        assert_eq!((all[0].sub.as_str(), &all[0].tail, all[0].on), ("Pripojené · 40 %", &Tail::None, true));
        assert_eq!(all[1].tail, Tail::Button("Pripojiť"));
        take(&mut paired, Msg::Change("2".into(), false));
        assert!(whole(&paired).iter().all(|w| !w.on));
    }

    /// Ktoré spárované zariadenia majú zvukovú časť, cez ktorú sa dajú pripojiť. Nič nemení.
    #[test]
    #[ignore]
    fn pc_audio_containers() {
        unsafe {
            _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap();
            let found = all.EnumAudioEndpoints(eAll, DEVICE_STATE(DEVICE_STATEMASK_ALL)).unwrap();
            for i in 0..found.GetCount().unwrap() {
                let d = found.Item(i).unwrap();
                let c = container_of(&d);
                let ks: Result<IKsControl> = (|| {
                    let id = d.Activate::<IDeviceTopology>(CLSCTX_ALL, None)?.GetConnector(0)?.GetDeviceIdConnectedTo()?;
                    all.GetDevice(id)?.Activate(CLSCTX_ALL, None)
                })();
                println!("{c:?} ovládač {:?}", ks.is_ok());
            }
        }
        let (tx, rx) = channel();
        let w = watch(&tx, PAIRED).unwrap();
        while let Ok(m) = rx.recv_timeout(Duration::from_secs(10)) {
            match m {
                Msg::Seen(_, e) => println!("{:?} {} {:?}", e.container, e.name, e.kind),
                Msg::Ready => break,
                _ => {}
            }
        }
        w.Stop().unwrap();
    }
}
