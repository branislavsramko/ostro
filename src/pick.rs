//! Okná Windows „Uložiť ako“, „Otvoriť“ a výber priečinka: súbor sa vyberie v Ostre a cesta sa vloží späť do nich.
//! Do cudzej appky sa nič nevkladá, iba sa vyplní pole a stlačí tlačidlo, ako keby to spravil človek.
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{CreateRectRgn, DeleteObject, SetWindowRgn};
use windows::Win32::System::Memory::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PCWSTR, w};

/// Pole s názvom a potvrdzovacie tlačidlo dialógu.
#[derive(Clone, Copy)]
pub struct Target {
    pub dialog: HWND,
    edit: HWND,
    ok: HWND,
    /// Rozbaľovací zoznam s typmi súborov, nemusí tam byť.
    kinds: Option<HWND>,
    pub save: bool,
    pub folder: bool,
}

/// Typ súboru, ktorý ponúka dialóg.
#[derive(Clone, PartialEq, Debug)]
pub struct Kind {
    pub name: String,
    /// Masky ako `*.jpg;*.png`, prázdne = všetko.
    pub mask: String,
}

impl Kind {
    /// shortcut: masky sú iba v texte zoznamu. Kto má v Prieskumníkovi skryté prípony, tomu ich Windows
    /// nenapíše a nefiltruje sa; ak to bude vadiť, treba ich čítať z dialógu cez COM.
    fn new(name: &str) -> Self {
        let mask = name.trim_end().strip_suffix(')').and_then(|s| s.rsplit_once('(')).map_or("", |s| s.1);
        let all: Vec<&str> = mask.split([';', ',']).map(str::trim).filter(|m| !m.is_empty()).collect();
        let open = all.iter().any(|m| matches!(*m, "*" | "*.*") || !m.contains(['*', '?']));
        Self { name: name.trim().into(), mask: if open { String::new() } else { all.join(";") } }
    }

    fn ends(&self) -> impl Iterator<Item = &str> {
        self.mask.split(';').filter_map(|m| m.strip_prefix('*')).filter(|e| e.len() > 1 && !e.contains(['*', '?']))
    }
}

/// Názov po zmene typu: známu príponu vymení, inú (`v1.2`) nechá a pridá novú.
pub fn retype(name: &str, all: &[Kind], to: &Kind) -> String {
    let stem = |e: &str| {
        let at = name.len().checked_sub(e.len()).filter(|&i| i > 0)?;
        name.get(at..).filter(|s| s.eq_ignore_ascii_case(e)).map(|_| &name[..at])
    };
    let Some(end) = to.ends().next() else { return name.into() };
    if name.is_empty() || to.ends().any(|e| stem(e).is_some()) {
        return name.into();
    }
    let short = all.iter().flat_map(Kind::ends).filter_map(stem).min_by_key(|s| s.len());
    format!("{}{end}", short.unwrap_or(name))
}

fn class(h: HWND) -> String {
    let mut name = [0u16; 32];
    let n = unsafe { GetClassNameW(h, &mut name) } as usize;
    String::from_utf16_lossy(&name[..n])
}

fn children(dialog: HWND) -> Vec<HWND> {
    let mut kids: Vec<HWND> = Vec::new();
    unsafe extern "system" fn add(h: HWND, into: LPARAM) -> BOOL {
        unsafe { (*(into.0 as *mut Vec<HWND>)).push(h) };
        true.into()
    }
    unsafe { _ = EnumChildWindows(Some(dialog), Some(add), LPARAM(&raw mut kids as isize)) };
    kids
}

/// Má výpis súborov ako okná Windows na výber, hlášky ho nemajú.
fn lists_files(kids: &[HWND]) -> bool {
    kids.iter().any(|&h| class(h) == "DUIViewWndClassName")
}

/// `None`, ak to nie je okno na výber. Staré dialógy sa nechávajú tak.
pub fn find(dialog: HWND) -> Option<Target> {
    if class(dialog) != "#32770" || !unsafe { IsWindowVisible(dialog) }.as_bool() {
        return None;
    }
    let kids = children(dialog);
    if !lists_files(&kids) {
        return None;
    }
    let id = |h| unsafe { GetDlgCtrlID(h) };
    let parent = |h| unsafe { GetParent(h) }.unwrap_or_default();
    // 1001 v „Uložiť ako“, 1148 v „Otvoriť“, 1152 pri výbere priečinka.
    let edit = kids.iter().copied().find(|&h| {
        class(h) == "Edit" && (matches!(id(h), 1148 | 1152) || id(h) == 1001 && class(parent(h)) == "ComboBox")
    })?;
    let ok = kids.iter().copied().find(|&h| id(h) == IDOK.0 && parent(h) == dialog)?;
    let save = id(edit) == 1001;
    // Pri ukladaní nemá číslo, no iba on je zoznam bez písania; vlastné prvky appky sú v inom type okna.
    let list = |h| unsafe { GetWindowLongPtrW(h, GWL_STYLE) } & 3 == CBS_DROPDOWNLIST as isize;
    let kinds = kids.iter().copied().find(|&h| {
        let ours = if save { class(parent(h)) == "FloatNotifySink" } else { id(h) == 1136 && parent(h) == dialog };
        ours && class(h) == "ComboBox" && list(h)
    });
    Some(Target { dialog, edit, ok, kinds, save, folder: id(edit) == 1152 })
}

impl Target {
    pub fn alive(&self) -> bool {
        unsafe { IsWindow(Some(self.dialog)) }.as_bool()
    }

    /// Čo je práve v poli s názvom, v „Uložiť ako“ je to navrhnutý názov.
    pub fn name(&self) -> String {
        let mut buf = [0u16; 1024];
        let n = send(self.edit, WM_GETTEXT, buf.len(), buf.as_mut_ptr() as isize).unwrap_or(0);
        String::from_utf16_lossy(&buf[..n.min(buf.len())])
    }

    /// Typy súborov z dialógu a ktorý je vybraný.
    pub fn kinds(&self) -> (Vec<Kind>, usize) {
        let Some(h) = self.kinds else { return Default::default() };
        let Some(page) = Page::new() else { return Default::default() };
        let one = |i: usize| {
            send(h, CB_GETLBTEXTLEN, i, 0).filter(|&n| n < Page::LEN)?;
            let n = send(h, CB_GETLBTEXT, i, page.0 as isize).filter(|&n| n < Page::LEN)?;
            // Pamäť je celá pridelená a do `LEN` siaha vždy.
            Some(Kind::new(&String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(page.0, n) })))
        };
        let n = send(h, CB_GETCOUNT, 0, 0).unwrap_or(0).min(200);
        // Appka, ktorá prestala odpovedať, sa nečaká pri každom riadku znova.
        let all: Vec<Kind> = (0..n).map_while(one).collect();
        let now = send(h, CB_GETCURSEL, 0, 0).unwrap_or(0).min(all.len().saturating_sub(1));
        (all, now)
    }

    /// Vyberie typ v dialógu, akoby ho človek zvolil zo zoznamu.
    pub fn set_kind(&self, i: usize) -> bool {
        let Some(h) = self.kinds.filter(|_| self.alive()) else { return false };
        let (id, up) = unsafe { (GetDlgCtrlID(h) as usize & 0xffff, GetParent(h).unwrap_or_default()) };
        // Dialóg typ prevezme až pri potvrdení zo zoznamu, na samotnú zmenu výberu nereaguje.
        send(h, CB_SETCURSEL, i, 0) == Some(i)
            && send(up, WM_COMMAND, id | (CBN_SELENDOK as usize) << 16, h.0 as isize).is_some()
            && send(h, CB_GETCURSEL, 0, 0) == Some(i)
    }

    pub fn show(&self) {
        ghost(self.dialog, false);
    }

    /// Zruší dialóg, akoby ho človek zavrel.
    pub fn cancel(&self) {
        unsafe { _ = PostMessageW(Some(self.dialog), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    }

    /// Vloží text a potvrdí. `false`, keď to Windows nepustí (appka beží ako správca) alebo dialóg zmizol.
    pub fn choose(&self, text: &str, asks: bool) -> bool {
        let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
        if !self.alive() || send(self.edit, WM_SETTEXT, 0, wide.as_ptr() as isize).is_none() || self.name() != text {
            return false;
        }
        // Po zmene typu si dialóg drží vlastný názov a text v poli berie, až keď sa dozvie, že ho niekto písal.
        if self.save {
            let combo = unsafe { GetParent(self.edit) }.unwrap_or_default();
            let (id, up) = unsafe { (GetDlgCtrlID(combo) as usize & 0xffff, GetParent(combo).unwrap_or_default()) };
            if send(up, WM_COMMAND, id | (CBN_EDITCHANGE as usize) << 16, combo.0 as isize).is_none()
                || self.name() != text
            {
                return false;
            }
        }
        // Otázka na prepísanie sa ukáže pri dialógu, musí byť vidno. Inak by dialóg iba bliklo.
        if asks {
            self.show();
        }
        unsafe {
            // Na neaktívnom okne by stlačenie tlačidla nemuselo zabrať.
            let _ = SetForegroundWindow(self.dialog);
            PostMessageW(Some(self.ok), BM_CLICK, WPARAM(0), LPARAM(0)).is_ok()
        }
    }
}

/// Ako často strážiť skryté okná a koľkokrát sa pozrieť na zobrazené, ktoré ešte nemá všetky prvky.
const AGAIN: u32 = 15;
const TRIES: u8 = 80;
/// Značka na dialógu, že ho Ostro skrylo. Vidí ju ostrov aj správca, každý je iný proces.
const MARK: PCWSTR = w!("OstroSkryte");

#[derive(Default)]
struct Seen {
    /// Skryté okná, kým majú značku.
    hidden: Vec<HWND>,
    /// Zobrazené, ešte sa nevie, čo sú zač, a koľko pokusov ostáva.
    waits: Vec<(HWND, u8)>,
    /// Ostro sa pre ne už otvorilo, po zrušení sa nevnucuje znova.
    handled: Vec<HWND>,
    timer: usize,
}

thread_local! {
    /// Počas `ghost` môže prísť ďalšia udalosť, preto sa nikdy nedrží požičané.
    static SEEN: RefCell<Seen> = RefCell::default();
}

fn seen<T>(f: impl FnOnce(&mut Seen) -> T) -> T {
    SEEN.with_borrow_mut(f)
}

/// Sleduje nové dialógy na vlastnom vlákne: kreslenie ostrova by ho zdržalo a okno Windows by bliklo.
/// Zmena cudzieho okna navyše čaká na jeho appku a tá nesmie zaseknúť ostrov.
pub struct Watch {
    thread: Option<std::thread::JoinHandle<()>>,
    id: u32,
}

impl Watch {
    pub fn start() -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || unsafe {
            let mut m = MSG::default();
            // Rad správ musí byť skôr, ako mu niekto pošle koniec.
            _ = PeekMessageW(&mut m, None, 0, 0, PM_NOREMOVE);
            _ = tx.send(GetCurrentThreadId());
            _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
            let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
            let hook = SetWinEventHook(EVENT_OBJECT_CREATE, EVENT_OBJECT_SHOW, None, Some(event), 0, 0, flags);
            while GetMessageW(&mut m, None, 0, 0).as_bool() {
                if m.message == WM_TIMER {
                    tick();
                }
                DispatchMessageW(&m);
            }
            _ = UnhookWinEvent(hook);
            // Nič nesmie ostať neviditeľné. O otvorené výbery sa postará `start`.
            let s = seen(std::mem::take);
            for h in s.hidden.into_iter().filter(|h| !s.handled.contains(h) && is_ghost(*h)) {
                ghost(h, false);
            }
        });
        Self { thread: Some(thread), id: rx.recv().unwrap_or(0) }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if unsafe { PostThreadMessageW(self.id, WM_QUIT, WPARAM(0), LPARAM(0)) }.is_ok()
            && let Some(t) = self.thread.take()
        {
            _ = t.join();
        }
    }
}

extern "system" fn event(_: HWINEVENTHOOK, event: u32, h: HWND, object: i32, _: i32, _: u32, _: u32) {
    // Udalosť chodí aj za časti okien, zaujíma nás iba okno.
    if object != OBJID_WINDOW.0 {
        return;
    }
    if event == EVENT_OBJECT_CREATE && newborn(h) {
        guard(h);
        // Kým sa čakalo na appku, okno sa mohlo ukázať a hláška by ostala neviditeľná.
        if unsafe { IsWindowVisible(h) }.as_bool() {
            look(h, TRIES);
        }
    } else if event == EVENT_OBJECT_SHOW && class(h) == "#32770" {
        look(h, TRIES);
    }
}

/// Skryje okno a stráži, aby skryté ostalo.
fn guard(h: HWND) {
    seen(|s| {
        s.hidden.retain(|&b| b != h);
        s.hidden.push(h);
    });
    ghost(h, true);
    wake();
}

/// Časovač beží, iba kým je čo strážiť.
fn wake() {
    seen(|s| {
        if s.timer == 0 {
            s.timer = unsafe { SetTimer(None, 0, AGAIN, None) };
        }
    });
}

fn tick() {
    for h in seen(|s| {
        s.hidden.retain(|&h| is_ghost(h));
        s.hidden.clone()
    }) {
        if !clear(h) {
            fade_out(h);
            // Správca ho medzitým mohol ukázať.
            if !is_ghost(h) {
                ghost(h, false);
            }
        }
    }
    for (h, left) in seen(|s| std::mem::take(&mut s.waits)) {
        look(h, left);
    }
    seen(|s| {
        if s.hidden.is_empty() && s.waits.is_empty() {
            unsafe { _ = KillTimer(None, std::mem::take(&mut s.timer)) };
        }
    });
}

/// Zobrazený dialóg: na výber súboru otvorí Ostro, hlášku hneď ukáže. Nehotový výber ostane neviditeľný a skúsi sa znova.
fn look(h: HWND, left: u8) {
    let target = find(h);
    let new = seen(|s| {
        s.waits.retain(|w| w.0 != h);
        s.handled.retain(|&d| unsafe { IsWindow(Some(d)) }.as_bool());
        let new = !s.handled.contains(&h);
        if new && target.is_some() {
            s.handled.push(h);
        }
        new
    });
    if !new || !unsafe { IsWindow(Some(h)) }.as_bool() {
        return;
    }
    if target.is_some() {
        if let Err(e) = start(h) {
            eprintln!("výber: {e}");
        }
        return;
    }
    if is_ghost(h) && (left == 0 || !lists_files(&children(h))) {
        ghost(h, false);
    }
    if left > 0 {
        seen(|s| s.waits.push((h, left - 1)));
        wake();
    }
}

/// Dialóg, ktorý sa práve vytvára a ešte ho nevidno. Prvky nemá, či je na výber súboru, sa ukáže až po zobrazení.
fn newborn(h: HWND) -> bool {
    let style = unsafe { GetWindowLongPtrW(h, GWL_STYLE) };
    let layered = unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) } & WS_EX_LAYERED.0 as isize != 0;
    class(h) == "#32770" && style & (WS_CHILD.0 | WS_VISIBLE.0) as isize == 0 && !layered
}

fn is_ghost(h: HWND) -> bool {
    !unsafe { GetPropW(h, MARK) }.is_invalid()
}

/// Dialóg nevidno, no potvrdenie prijme, `ShowWindow` by ho neprijalo. Treba oboje: priehľadnosť appka Claude
/// dialógu ruší, preto nemá ani tvar, a okolo okna bez tvaru by Windows stále kreslil tieň.
fn ghost(h: HWND, on: bool) {
    unsafe {
        if on {
            _ = SetPropW(h, MARK, Some(HANDLE(1 as _)));
            fade_out(h);
        } else {
            // Značka prvá, inak by ho strážca hneď znova skryl.
            _ = RemovePropW(h, MARK);
            SetWindowLongPtrW(h, GWL_EXSTYLE, GetWindowLongPtrW(h, GWL_EXSTYLE) & !(WS_EX_LAYERED.0 as isize));
        }
        let empty = on.then(|| CreateRectRgn(0, 0, 0, 0));
        // Tvar si po úspechu nechá Windows.
        if SetWindowRgn(h, empty, true) == 0
            && let Some(r) = empty
        {
            _ = DeleteObject(r.into());
        }
        // Kým sa čakalo na appku, mohlo sa ukázať, že je to hláška, a tá musí ostať viditeľná.
        if on && !is_ghost(h) && IsWindow(Some(h)).as_bool() {
            ghost(h, false);
        }
    }
}

fn fade_out(h: HWND) {
    unsafe {
        SetWindowLongPtrW(h, GWL_EXSTYLE, GetWindowLongPtrW(h, GWL_EXSTYLE) | WS_EX_LAYERED.0 as isize);
        _ = SetLayeredWindowAttributes(h, COLORREF(0), 0, LWA_ALPHA);
    }
}

/// Je úplne priehľadné.
fn clear(h: HWND) -> bool {
    let (mut alpha, mut how) = (255, LAYERED_WINDOW_ATTRIBUTES_FLAGS(0));
    unsafe { GetLayeredWindowAttributes(h, None, Some(&mut alpha), Some(&mut how)) }.is_ok() && alpha == 0
}

/// Pamäť na text, ktorému cudzia appka určuje dĺžku. `CB_GETLBTEXT` hranicu nepozná a text sa medzi otázkou na dĺžku
/// a čítaním môže zmeniť. Za koncom je nepridelená pamäť, takže dlhší zápis zlyhá a nič neprepíše.
struct Page(*mut u16);

impl Page {
    const LEN: usize = 0x8000;

    fn new() -> Option<Self> {
        unsafe {
            let all = VirtualAlloc(None, Self::LEN * 4, MEM_RESERVE, PAGE_NOACCESS);
            if all.is_null() {
                return None;
            }
            // Vlastníkom je už štruktúra, pri neúspechu sa rezervácia uvoľní.
            let page = Self(all.cast());
            (!VirtualAlloc(Some(all), Self::LEN * 2, MEM_COMMIT, PAGE_READWRITE).is_null()).then_some(page)
        }
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        unsafe { _ = VirtualFree(self.0.cast(), 0, MEM_RELEASE) };
    }
}

fn send(h: HWND, msg: u32, wp: usize, lp: isize) -> Option<usize> {
    let mut r = 0usize;
    let ok = unsafe { SendMessageTimeoutW(h, msg, WPARAM(wp), LPARAM(lp), SMTO_ABORTIFHUNG, 1000, Some(&mut r)) };
    (ok.0 != 0).then_some(r)
}

/// Do poľa s názvom: jeden súbor celou cestou, viac súborov v úvodzovkách.
pub fn text(paths: &[PathBuf]) -> String {
    match paths {
        [one] => one.display().to_string(),
        many => many.iter().map(|p: &PathBuf| format!("\"{}\"", p.display())).collect::<Vec<_>>().join(" "),
    }
}

/// Kam uložiť: priečinok panela a názov. Prázdny alebo cudzí názov (s lomkou) neprejde.
pub fn save_path(dir: &Path, name: &str) -> Option<PathBuf> {
    let name = name.trim();
    let plain = !name.is_empty() && !name.contains(['\\', '/', ':', '"', '*', '?', '<', '>', '|']);
    (plain && name != "." && name != ".." && dir.is_dir()).then(|| dir.join(name))
}

/// Ostrov: otvorí Ostro na výber pre tento dialóg.
fn start(dialog: HWND) -> std::io::Result<()> {
    let mut c = std::process::Command::new(std::env::current_exe()?);
    let id = dialog.0 as isize;
    // Najprv schovať, spustenie procesu trvá desiatky ms a dialóg by zatiaľ blikol.
    guard(dialog);
    let mut child = c.args(["--vyber", &id.to_string()]).spawn().inspect_err(|_| ghost(dialog, false))?;
    unsafe { _ = AllowSetForegroundWindow(child.id()) };
    // Po skončení výberu (aj páde) dialóg, ktorý ostal, nesmie byť schovaný.
    std::thread::spawn(move || {
        let _ = child.wait();
        // Potvrdený dialóg sa ešte zatvára.
        std::thread::sleep(std::time::Duration::from_millis(600));
        ghost(HWND(id as *mut _), false);
    });
    Ok(())
}

/// Okno správcu na výber má vlastnú triedu, aby mu ostrov neposielal priečinky na otvorenie.
pub const CLASS: PCWSTR = w!("OstroVyber");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_are_read_and_change_the_name() {
        let all: Vec<Kind> = [
            "Dokument (nový) (*.docx)",
            "PDF (*.pdf)",
            "Obrázky (*.jpg; *.jpeg)",
            "Archív (*.tar.gz;*.gz)",
            "Všetky súbory (*.*)",
            "Bez masky",
            "Text (UTF-8)",
        ]
        .map(Kind::new)
        .into();
        let masks: Vec<&str> = all.iter().map(|k| &*k.mask).collect();
        assert_eq!(masks, ["*.docx", "*.pdf", "*.jpg;*.jpeg", "*.tar.gz;*.gz", "", "", ""]);
        for (name, to, want) in [
            ("a.docx", 1, "a.pdf"),
            ("a.DOCX", 1, "a.pdf"),
            ("Správa v1.2", 1, "Správa v1.2.pdf"),
            ("ž.jpeg", 2, "ž.jpeg"),
            ("a.tar.gz", 1, "a.pdf"),
            ("a.docx", 4, "a.docx"),
            (".pdf", 0, ".pdf.docx"),
            ("", 1, ""),
        ] {
            assert_eq!(retype(name, &all, &all[to]), want, "{name}");
        }
    }

    #[test]
    fn what_goes_into_the_name_box() {
        let d = std::env::temp_dir();
        assert_eq!(save_path(&d, " a.txt "), Some(d.join("a.txt")));
        for bad in ["", "..", "a\\b", "c:x", "a*"] {
            assert_eq!(save_path(&d, bad), None, "{bad}");
        }
        assert_eq!(save_path(Path::new("Z:\\nič\\tu"), "a"), None);
        assert_eq!(text(&[PathBuf::from("C:\\a b")]), "C:\\a b");
        assert_eq!(text(&[PathBuf::from("C:\\a"), "C:\\b".into()]), "\"C:\\a\" \"C:\\b\"");
    }
}
