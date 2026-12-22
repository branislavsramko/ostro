//! Notifikácie Windows. Čítajú sa z centra oznámení, ostávajú iba v pamäti a nikam sa neposielajú.
use crate::{apps, controls};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use windows::UI::Notifications::Management::*;
use windows::UI::Notifications::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::core::Result;

#[derive(Clone, PartialEq, Debug)]
pub struct Note {
    pub id: u32,
    pub app: String,
    /// Appka v ponuke Štart, z nej je ikona a kliknutie ju otvorí.
    pub path: PathBuf,
    pub title: String,
    pub body: String,
    /// Milisekundy od 1. 1. 1970 UTC.
    pub at: u64,
}

#[derive(Clone, Default)]
pub struct Inbox {
    /// Najnovšie sú prvé.
    pub list: Vec<Note>,
    pub denied: bool,
    pub ready: bool,
    /// Práve prišla a Windows nemá zapnuté Nerušiť.
    pub fresh: Option<Note>,
}

pub enum Cmd {
    Remove(u32),
    Clear,
}

pub struct Notes {
    tx: Sender<Cmd>,
    out: Arc<Mutex<Option<Inbox>>>,
}

impl Notes {
    pub fn start(notify: HWND, message: u32) -> Self {
        let (tx, rx) = channel();
        let out = Arc::new(Mutex::new(None));
        let (to, hwnd) = (out.clone(), notify.0 as isize);
        std::thread::spawn(move || {
            unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
            let tell = |b| {
                *to.lock().unwrap() = Some(b);
                unsafe { _ = PostMessageW(Some(HWND(hwnd as _)), message, WPARAM(0), LPARAM(0)) };
            };
            if let Err(e) = work(rx, tell) {
                eprintln!("notifikácie: {e:?}");
                tell(Inbox { denied: true, ..Default::default() });
            }
        });
        Self { tx, out }
    }

    pub fn send(&self, c: Cmd) {
        let _ = self.tx.send(c);
    }

    pub fn take(&self) -> Option<Inbox> {
        self.out.lock().unwrap().take()
    }
}

/// Appke bez inštalačného balíka Windows nové notifikácie nehlási a prečítať celý zoznam trvá stotinu sekundy.
/// Preto sa raz za sekundu pozrie iba na čas zmeny ich databázy (mikrosekundy) a zoznam číta až po zmene.
fn stamp() -> Option<(u64, SystemTime)> {
    let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Microsoft\\Windows\\Notifications");
    let m = std::fs::metadata(dir.join("wpndatabase.db-wal")).ok()?;
    Some((m.len(), m.modified().ok()?))
}

fn work(rx: Receiver<Cmd>, tell: impl Fn(Inbox)) -> Result<()> {
    let l = UserNotificationListener::Current()?;
    if l.GetAccessStatus()? != UserNotificationListenerAccessStatus::Allowed
        && l.RequestAccessAsync()?.join()? != UserNotificationListenerAccessStatus::Allowed
    {
        return Err(E_ACCESSDENIED.into());
    }
    let mut known: Option<HashMap<u32, Note>> = None;
    let (mut seen, mut last) = (None, Instant::now());
    loop {
        // Čas sa číta pred zoznamom, zmena počas čítania sa tak nestratí.
        let s = stamp();
        // Bez databázy ostáva pomalšia istota raz za pol minúty.
        if known.is_none() || s != seen || (s.is_none() && last.elapsed().as_secs() >= 30) {
            (seen, last) = (s, Instant::now());
            match read(&l, known.as_ref()) {
                Ok((all, fresh)) => {
                    if known.as_ref() != Some(&all) {
                        let mut list: Vec<_> = all.values().cloned().collect();
                        list.sort_by_key(|n| std::cmp::Reverse((n.at, n.id)));
                        let fresh = fresh.filter(|_| !controls::do_not_disturb());
                        tell(Inbox { list, fresh, ready: true, denied: false });
                    }
                    known = Some(all);
                }
                Err(e) => eprintln!("zoznam notifikácií: {e:?}"),
            }
        }
        let r = match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(Cmd::Remove(id)) => l.RemoveNotification(id),
            // ClearNotifications centrum oznámení nevyprázdnilo, odstránenie po jednej funguje.
            Ok(Cmd::Clear) => {
                known.iter().flat_map(|k| k.keys()).map(|id| l.RemoveNotification(*id)).fold(Ok(()), Result::and)
            }
            Err(RecvTimeoutError::Timeout) => Ok(()),
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        };
        if let Err(e) = r {
            eprintln!("odstránenie notifikácie: {e:?}");
        }
    }
}

type Found = (HashMap<u32, Note>, Option<Note>);

/// Pri prvom čítaní nie je nič nové, sú to staré notifikácie.
fn read(l: &UserNotificationListener, known: Option<&HashMap<u32, Note>>) -> Result<Found> {
    let mut all = HashMap::new();
    let mut fresh: Option<Note> = None;
    for n in l.GetNotificationsAsync(NotificationKinds::Toast)?.join()? {
        let id = n.Id()?;
        let old = known.and_then(|k| k.get(&id));
        // Jedna čudná notifikácia nesmie skryť ostatné.
        let Some(note) = old.cloned().or_else(|| one(&n, id).ok()) else { continue };
        if known.is_some() && old.is_none() && fresh.as_ref().is_none_or(|f| note.at >= f.at) {
            fresh = Some(note.clone());
        }
        all.insert(id, note);
    }
    Ok((all, fresh))
}

fn one(n: &UserNotification, id: u32) -> Result<Note> {
    let mut texts = Vec::new();
    for b in n.Notification()?.Visual()?.Bindings()? {
        for t in b.GetTextElements()? {
            texts.push(tidy(&t.Text()?.to_string_lossy()));
        }
        if !texts.is_empty() {
            break;
        }
    }
    texts.retain(|t| !t.is_empty());
    let info = n.AppInfo();
    let name = info.as_ref().ok().and_then(|i| i.DisplayInfo().ok()?.DisplayName().ok());
    let app = name.map(|n| tidy(&n.to_string_lossy())).filter(|n| !n.is_empty()).unwrap_or("Windows".into());
    let id_app = info.and_then(|i| i.AppUserModelId()).unwrap_or_default();
    let title = if texts.is_empty() { app.clone() } else { texts.remove(0) };
    let path = apps::by_id(&id_app.to_string_lossy());
    Ok(Note { id, app, path, title, body: tidy(&texts.join(" ")), at: unix_ms(n.CreationTime()?.universal_time) })
}

/// Jeden riadok rozumnej dĺžky, viac sa na kartu aj tak nezmestí.
fn tidy(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(300).collect()
}

/// Windows ráta stovky nanosekúnd od roku 1601.
fn unix_ms(t: i64) -> u64 {
    (t / 10_000 - 11_644_473_600_000).max(0) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_and_time() {
        assert_eq!(tidy(" Ahoj\r\n\tsvet  "), "Ahoj svet");
        assert_eq!(tidy(&"á".repeat(999)).chars().count(), 300);
        assert_eq!((unix_ms(116_444_736_000_000_000), unix_ms(0)), (0, 0));
        assert_eq!(unix_ms(116_444_736_010_000_000), 1000);
    }

    /// Číta skutočné centrum oznámení, vypíše iba počty.
    #[test]
    #[ignore]
    fn pc_notifications_are_read() {
        unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
        assert!(stamp().is_some());
        let l = UserNotificationListener::Current().unwrap();
        let (all, fresh) = read(&l, None).unwrap();
        let with_text = all.values().filter(|n| !n.body.is_empty()).count();
        println!("notifikácií {}, s textom {with_text}, nerušiť {}", all.len(), controls::do_not_disturb());
        assert!(fresh.is_none());
        assert_eq!(read(&l, Some(&all)).unwrap().0, all);
    }
}
