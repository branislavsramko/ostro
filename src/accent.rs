//! Farba zvýraznenia Windows podľa témy Ostra. Svetlý a tmavý režim Windows ostáva na používateľovi. Pôvodné hodnoty sa pred prvou zmenou odložia do súboru.
//! Windows na to nemá verejné rozhranie, hodnoty sú tie isté, ktoré zapisujú jeho Nastavenia.
use crate::card::mix;
use crate::gfx::Color;
use crate::settings;
use crate::theme::{WHITE, rgb};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Registry::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, w};

const FILE: &str = "farba-windows.txt";
const DWM: &str = "Software\\Microsoft\\Windows\\DWM";
const MENU: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent";
const DESK: &str = "Control Panel\\Desktop";
const MODE: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";

/// Kľúč, názov, typ a hodnota. `None` = hodnota tam nebola.
type Value = (&'static str, &'static str, REG_VALUE_TYPE, Option<Vec<u8>>);

/// Odtiene od najsvetlejšieho po najtmavší. V tmavom režime appky kreslia druhým, vo svetlom piatym, tie majú byť akcent.
fn shades(c: Color, light: bool) -> [Color; 7] {
    let up = |t| mix(c, WHITE, t);
    let down = |t| mix(c, rgb(0), t);
    if light {
        [up(0.6), up(0.4), up(0.2), up(0.08), up(0.0), down(0.2), down(0.45)]
    } else {
        [up(0.35), up(0.0), down(0.15), down(0.3), down(0.42), down(0.55), down(0.7)]
    }
}

fn wanted(c: Color, light: bool) -> Vec<Value> {
    let bytes = |c: Color| [c.r, c.g, c.b].map(|v| (v * 255.0).round() as u8);
    let all = shades(c, light).map(bytes);
    let mut palette: Vec<u8> = all.iter().flat_map(|[r, g, b]| [*r, *g, *b, 0]).collect();
    // Ôsma farba je doplnková, Windows ju má pri každej farbe rovnakú.
    palette.extend([0x88, 0x17, 0x98, 0]);
    let abgr = |[r, g, b]: [u8; 3]| Some(vec![r, g, b, 0xff]);
    let argb = |[r, g, b]: [u8; 3]| Some(vec![b, g, r, 0xc4]);
    let number = |n: u32| Some(n.to_le_bytes().to_vec());
    vec![
        (DWM, "AccentColor", REG_DWORD, abgr(all[3])),
        (DWM, "ColorizationColor", REG_DWORD, argb(all[3])),
        (DWM, "ColorizationAfterglow", REG_DWORD, argb(all[3])),
        (MENU, "AccentColorMenu", REG_DWORD, abgr(all[3])),
        (MENU, "StartColorMenu", REG_DWORD, abgr(all[4])),
        (MENU, "AccentPalette", REG_BINARY, Some(palette)),
        // Inak by si Windows farbu znova zobral z tapety.
        (DESK, "AutoColorization", REG_DWORD, number(0)),
    ]
}

/// Režim Windows kedysi menilo aj Ostro. Už iba vráti hodnoty zo staršej zálohy.
fn old_mode() -> [Value; 2] {
    ["AppsUseLightTheme", "SystemUsesLightTheme"].map(|n| (MODE, n, REG_DWORD, Some(vec![0; 4])))
}

#[cfg(test)]
pub fn is_light(bg: Color) -> bool {
    0.3 * bg.r + 0.59 * bg.g + 0.11 * bg.b > 0.5
}

pub fn apply(c: Color) {
    let light = get("", MODE, "AppsUseLightTheme").is_some_and(|v| v.first() == Some(&1));
    let want = wanted(c, light);
    if settings::read(FILE).is_empty() {
        let now: Vec<Value> = want.iter().map(|v| (v.0, v.1, v.2, get("", v.0, v.1))).collect();
        // Bez zálohy by sa pôvodná farba nedala vrátiť.
        if let Err(e) = settings::write(FILE, &text(&now)) {
            return eprintln!("farba Windows: {e}");
        }
    }
    put("", &want);
}

/// Vráti farbu spred zapnutia.
pub fn give_back() {
    let old = settings::read(FILE);
    if old.is_empty() {
        return;
    }
    put("", &parse(&old));
    if let Err(e) = std::fs::remove_file(settings::dir().join(FILE)) {
        eprintln!("farba Windows: {e}");
    }
}

fn text(all: &[Value]) -> String {
    let hex = |v: &Option<Vec<u8>>| v.iter().flatten().map(|b| format!("{b:02x}")).collect::<String>();
    all.iter().map(|v| format!("{}={}\n", v.1, hex(&v.3))).collect()
}

/// Kľúče a typy sa berú z kódu, zo súboru iba hodnoty známej dĺžky.
fn parse(s: &str) -> Vec<Value> {
    let mut all = wanted(WHITE, false);
    all.extend(old_mode());
    all.retain_mut(|v| {
        let Some((_, hex)) = s.lines().filter_map(|l| l.split_once('=')).find(|l| l.0 == v.1) else { return false };
        let byte = |i| hex.get(i..i + 2).and_then(|h| u8::from_str_radix(h, 16).ok());
        let old: Option<Vec<u8>> = (0..hex.len()).step_by(2).map(byte).collect();
        let size = v.3.as_ref().map_or(0, Vec::len);
        v.3 = old.filter(|o| o.len() == size);
        hex.is_empty() || v.3.is_some()
    });
    all
}

/// Zapíše iba zmenené a povie o tom Windowsu. `under` je predpona kľúčov pre test.
fn put(under: &str, all: &[Value]) -> bool {
    let mut changed = false;
    for (key, name, kind, value) in all.iter().filter(|v| get(under, v.0, v.1) != v.3) {
        let (key, name) = (HSTRING::from(format!("{under}{key}")), HSTRING::from(*name));
        let r = unsafe {
            match value {
                Some(v) => {
                    RegSetKeyValueW(HKEY_CURRENT_USER, &key, &name, kind.0, Some(v.as_ptr().cast()), v.len() as u32)
                }
                None => RegDeleteKeyValueW(HKEY_CURRENT_USER, &key, &name),
            }
        };
        if r.is_err() {
            eprintln!("farba Windows {name:?}: {r:?}");
        }
        changed = true;
    }
    if changed && under.is_empty() {
        // Na vlastnom vlákne: odpovedajú všetky okná a zaseknuté by zdržalo ostrov.
        std::thread::spawn(|| unsafe {
            let what = LPARAM(w!("ImmersiveColorSet").as_ptr() as isize);
            SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, WPARAM(0), what, SMTO_ABORTIFHUNG, 200, None);
        });
    }
    changed
}

fn get(under: &str, key: &str, name: &str) -> Option<Vec<u8>> {
    let mut buf = [0u8; 64];
    let mut n = buf.len() as u32;
    let (key, name) = (HSTRING::from(format!("{under}{key}")), HSTRING::from(name));
    let to = Some(buf.as_mut_ptr().cast());
    unsafe { RegGetValueW(HKEY_CURRENT_USER, &key, &name, RRF_RT_ANY, None, to, Some(&mut n)) }.ok().ok()?;
    Some(buf[..n as usize].to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Na skúšobnom mieste registra, skutočnej farby sa nedotkne.
    #[test]
    fn colour_there_and_back() {
        let top = format!("Software\\OstroTest-farba-{}", std::process::id());
        let under = format!("{top}\\");
        let first = wanted(rgb(0x506773), false);
        put(&under, &first[1..]);
        let read = || first.iter().map(|v| (v.0, v.1, v.2, get(&under, v.0, v.1))).collect::<Vec<Value>>();
        let before = read();
        assert!(before[0].3.is_none() && before[5].3.as_ref().unwrap().len() == 32);

        assert!(first.iter().all(|v| v.0 != MODE), "režim Windows nemení Ostro");
        assert_eq!(parse("AppsUseLightTheme=01000000"), [(MODE, "AppsUseLightTheme", REG_DWORD, Some(vec![1, 0, 0, 0]))]);
        assert!(crate::theme::THEMES.iter().all(|t| !is_light(t.bg)) && is_light(WHITE), "hotové témy sú tmavé");
        let mine = wanted(rgb(0x8b7cf6), false);
        assert_eq!(mine[5].3.as_ref().unwrap()[4..7], [0x8b, 0x7c, 0xf6], "appky v tmavom režime kreslia druhým");
        assert!(put(&under, &mine) && !put(&under, &mine), "druhýkrát niet čo meniť");
        assert_eq!(read(), mine);
        put(&under, &parse(&text(&before)));
        assert_eq!(read(), before);
        assert!(parse("AccentColor=xx\nAccentPalette=00\nneznáme=1").is_empty());
        unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(&top)) }.ok().unwrap();
    }
}
