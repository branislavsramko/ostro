//! Stránky karty: rýchle ovládanie, hovor a spúšťač.
use crate::apps::Apps;
use crate::card::{Action, Ui, W, focus_ring, time};
use crate::controls::{Cmd, State};
use crate::files::{Seen, Thumbs};
use crate::gfx::*;
use crate::icons;
use crate::lang::{tf, tr};
use crate::mic::{Call, Mute};
use crate::quick::{Kind, Quick};
use crate::sound::Sound;
use crate::theme::*;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;

/// O koľko sú dlaždice vyššie než jeden rad, všetko pod nimi je nižšie.
const TILES: f32 = 110.0;
pub const CONTROL_H: f32 = TILES + 266.0;
pub const APPS_H: f32 = 284.0;
/// Šírka jednej strany spúšťača, 6 stĺpcov × 2 riadky.
pub const APPS_STEP: f32 = 552.0;
pub const RED: Color = rgb(0xe5484d);
const GREEN: Color = rgb(0x3f8f6b);
const X: f32 = 33.0;
const CW: f32 = W - 2.0 * X;

pub struct Panel<'a> {
    pub level: f32,
    /// Otvorený zvuk namiesto dlaždíc.
    pub sound: Option<&'a Sound>,
    /// Otvorená podstránka, napríklad Wi‑Fi.
    pub quick: Option<&'a Quick>,
    pub state: &'a State,
    pub mic: bool,
    pub muted: Mute,
    /// Skratka na stlmenie, vypnutá je prázdna.
    pub hotkey: String,
    /// Skratku už má iná appka.
    pub taken: bool,
    pub call: Option<&'a Call>,
    pub apps: &'a Apps,
    pub typing: bool,
    /// Ikony pri hodinách, iba so zapnutým dockom.
    pub tray: &'a [(Option<ID2D1Bitmap1>, &'a str)],
}

// --- Ovládanie ---

pub fn control(p: &Painter, ui: &mut Ui, d: &Panel) {
    let half = (CW - 10.0) / 2.0;
    slider(p, ui, rect(X, 50.0, half - 40.0, 44.0), icons::SPEAKER, Some(d.level), Action::Volume);
    // Zariadenia a zmiešavač.
    let more = rect(X + half - 34.0, 50.0, 34.0, 44.0);
    let hot = ui.hot(more, Action::Sound);
    p.fill(more, 13.0, fade(WHITE, if hot { 0.17 } else { 0.1 }));
    p.icon(icons::RIGHT, more.left + 17.0, more.top + 22.0, 16.0, 2.0, WHITE);
    focus_ring(p, ui, more, 13.0, Action::Sound);
    slider(p, ui, rect(X + half + 10.0, 50.0, half, 44.0), icons::SUN, d.state.bright, Action::Bright);

    let s = d.state;
    let (blue, orange, violet, green) = (rgb(0x4a8fe7), rgb(0xe0913a), rgb(0x8a78d6), GREEN);
    // Dlaždica prepína, šípka na nej otvorí podstránku. Bez prepínača otvára podstránku celá.
    type Tile = (&'static str, &'static str, Color, Option<(Option<bool>, fn(bool) -> Cmd)>, Option<Kind>);
    let tiles: [Tile; 9] = [
        (icons::WIFI, "Wi\u{2011}Fi", blue, Some((s.wifi, Cmd::Wifi)), Some(Kind::Wifi)),
        (icons::BLUETOOTH, "Bluetooth", blue, Some((s.bluetooth, Cmd::Bluetooth)), Some(Kind::Bluetooth)),
        (icons::AIRPLANE, tr("V lietadle"), orange, Some((s.airplane, Cmd::Airplane)), None),
        (icons::LEAF, tr("Šetrič energie"), green, Some((s.saver, Cmd::Saver)), None),
        (icons::NIGHT, tr("Nočné svetlo"), orange, Some((s.night, Cmd::Night)), Some(Kind::Night)),
        (icons::MOON, tr("Sústredenie"), violet, Some((s.quiet, Cmd::Quiet)), None),
        (icons::HOTSPOT, tr("Hotspot"), blue, Some((s.hotspot, Cmd::Hotspot)), Some(Kind::Hotspot)),
        (icons::ACCESS, tr("Prístupnosť"), blue, None, Some(Kind::Access)),
        (icons::DESKTOP, tr("Premietanie"), blue, None, Some(Kind::Project)),
    ];
    let step = (CW + 8.0) / 3.0;
    for (i, (icon, name, color, main, page)) in tiles.into_iter().enumerate() {
        let r = rect(X + step * (i % 3) as f32, 104.0 + 58.0 * (i / 3) as f32, step - 8.0, 50.0);
        let on = main.and_then(|m| m.0);
        let a = match (main, page) {
            (None, Some(k)) => Action::Page(k),
            _ => Action::Control(main.map_or(Cmd::Refresh, |m| m.1(on != Some(true)))),
        };
        let live = main.is_none() || on.is_some();
        let hot = live && ui.hot(r, a);
        let dim = if live { 1.0 } else { 0.4 };
        p.fill(r, ROUND_L, fade(WHITE, if hot { 0.17 } else { 0.1 }));
        let bubble = if on == Some(true) { color } else { fade(WHITE, 0.14) };
        p.circle(r.left + 24.0, r.top + 25.0, 15.0, bubble);
        p.icon(icon, r.left + 24.0, r.top + 25.0, 18.0, 1.9, fade(WHITE, dim));
        if let Some(k) = page {
            let b = rect(r.right - 32.0, r.top, 32.0, 50.0);
            let open = Action::Page(k);
            let hot = main.is_some() && ui.hot(b, open);
            p.fill(rect(b.left + 2.0, b.top + 11.0, 26.0, 28.0), ROUND_S, fade(WHITE, if hot { 0.17 } else { 0.0 }));
            p.icon(icons::RIGHT, b.left + 15.0, b.top + 25.0, 14.0, 2.0, fade(WHITE, 0.8));
            if main.is_some() {
                focus_ring(p, ui, b, ROUND_S, open);
            }
        }
        if main.is_none() {
            let line = rect(r.left + 46.0, r.top + 16.0, step - 88.0, 18.0);
            p.text(name, line, Font::Semibold, 12.5, Align::Left, WHITE);
            focus_ring(p, ui, r, ROUND_L, a);
            continue;
        }
        let line = |y: f32, h: f32| rect(r.left + 46.0, r.top + y, step - if page.is_some() { 88.0 } else { 58.0 }, h);
        p.text(name, line(7.0, 18.0), Font::Semibold, 12.5, Align::Left, fade(WHITE, dim));
        let text = match on {
            Some(true) if icon == icons::MOON => tr("Nerušiť"),
            Some(true) => tr("Zapnuté"),
            Some(false) => tr("Vypnuté"),
            None => tr("Nedostupné"),
        };
        p.text(text, line(25.0, 17.0), Font::Regular, 12.0, Align::Left, fade(WHITE, 0.6 * dim));
        focus_ring(p, ui, r, ROUND_L, a);
    }

    let r = rect(X, TILES + 170.0, CW, 40.0);
    p.fill(r, 14.0, fade(WHITE, 0.1));
    let w = CW / 3.0;
    for (i, (icon, name)) in [(icons::LEAF, tr("Úspora")), (icons::GAUGE, tr("Vyvážený")), (icons::BOLT, tr("Výkon"))]
        .into_iter()
        .enumerate()
    {
        let r = rect(X + w * i as f32 + 3.0, TILES + 173.0, w - 6.0, 34.0);
        let on = s.power == Some(i);
        let hot = s.power.is_some() && ui.hot(r, Action::Control(Cmd::Power(i)));
        p.fill(r, 11.0, if on { rgb(0xf2f1ed) } else { fade(WHITE, if hot { 0.12 } else { 0.0 }) });
        let c = if on { rgb(0x111111) } else { fade(WHITE, if s.power.is_some() { 0.8 } else { 0.35 }) };
        let tw = p.width(name, Font::Semibold, 13.5);
        let x = (r.left + r.right - tw - 24.0) / 2.0;
        p.icon(icon, x + 8.0, r.top + 17.0, 17.0, 1.9, c);
        p.text(name, rect(x + 24.0, r.top, tw + 6.0, 34.0), Font::Semibold, 13.5, Align::Left, c);
    }

    // Služby Windows: rýchle nastavenia, kalendár a karta s ikonami pri hodinách.
    let all = [
        (icons::SLIDERS, tr("Rýchle nastavenia"), Action::Quick),
        (icons::BELL, tr("Kalendár a notifikácie"), Action::Calendar),
        (icons::GRID, tr("Služby"), Action::Page(Kind::Services)),
    ];
    // Bez ikon by karta služieb bola prázdna.
    let all = &all[..if d.tray.is_empty() { 2 } else { 3 }];
    // Šírka podľa textu, kalendár by sa do tretiny nezmestil.
    let wide = |name: &str| p.width(name, Font::Semibold, 13.0) + 24.0;
    let gaps = 8.0 * (all.len() - 1) as f32;
    let spare = (CW - gaps - all.iter().map(|b| wide(b.1)).sum::<f32>()) / all.len() as f32;
    let mut left = X;
    for &(icon, name, a) in all {
        let r = rect(left, TILES + 220.0, wide(name) + spare, 34.0);
        left = r.right + 8.0;
        let hot = ui.hot(r, a);
        p.fill(r, ROUND_M, fade(WHITE, if hot { 0.17 } else { 0.1 }));
        let tw = p.width(name, Font::Semibold, 13.0);
        let x = (r.left + r.right - tw - 24.0) / 2.0;
        p.icon(icon, x + 8.0, r.top + 17.0, 16.0, 1.8, fade(WHITE, 0.85));
        p.text(name, rect(x + 24.0, r.top, tw + 6.0, 34.0), Font::Semibold, 13.0, Align::Left, fade(WHITE, 0.9));
        focus_ring(p, ui, r, ROUND_M, a);
    }
}

/// Prepínač 46 × 26.
pub fn switch(p: &Painter, ui: &mut Ui, x: f32, y: f32, on: bool, a: Action) {
    let r = rect(x, y, 46.0, 26.0);
    let hot = ui.hot(r, a);
    p.fill(r, 13.0, if on { rgb(0x3f8f6b) } else { fade(WHITE, if hot { 0.24 } else { 0.16 }) });
    p.circle(if on { r.right - 13.0 } else { r.left + 13.0 }, r.top + 13.0, 9.5, WHITE);
    focus_ring(p, ui, rect(r.left - 4.0, r.top - 4.0, 54.0, 34.0), 17.0, a);
}

fn slider(p: &Painter, ui: &mut Ui, r: Rect, icon: &'static str, value: Option<f32>, a: Action) {
    p.fill(r, 15.0, fade(WHITE, 0.13));
    let v = value.unwrap_or(0.0);
    let w = r.right - r.left;
    let path = icons::parse(&format!("R {} {} {w} {} 15", r.left, r.top, r.bottom - r.top));
    if value.is_some() {
        ui.hot(r, a);
        if let Ok(geo) = p.g.path(&path, true) {
            p.clip(&geo, || p.fill(rect(r.left, r.top, w * v, r.bottom - r.top), 0.0, rgb(0xf2f1ed)));
        }
    }
    let ink = |x: f32| if r.left + w * v > x { rgb(0x1a1a1a) } else { fade(WHITE, 0.85) };
    p.icon(icon, r.left + 25.0, r.top + 22.0, 22.0, 1.8, ink(r.left + 25.0));
    let text = value.map_or(tr("nedostupné").into(), |v| format!("{:.0} %", v * 100.0));
    let t = rect(r.right - 110.0, r.top + 2.0, 96.0, 40.0);
    p.text(&text, t, Font::Semibold, 14.0, Align::Right, ink(r.right - 30.0));
}

// --- Hovor ---

pub fn call(p: &Painter, ui: &mut Ui, d: &Panel) {
    let muted = d.muted == Mute::On;
    let r = rect(X, 56.0, 92.0, 92.0);
    let hot = d.mic && ui.hot(r, Action::Mic);
    let c = if !d.mic {
        fade(WHITE, 0.12)
    } else if muted {
        RED
    } else {
        GREEN
    };
    p.fill(r, 28.0, c);
    p.fill(r, 28.0, fade(WHITE, if hot { 0.14 } else { 0.0 }));
    p.icon(if muted { icons::MIC_OFF } else { icons::MIC }, 79.0, 102.0, 44.0, 1.6, WHITE);
    focus_ring(p, ui, r, 28.0, Action::Mic);

    let title = match (d.call, muted) {
        (Some(c), _) => c.app.as_str(),
        _ if d.muted == Mute::Partial => tr("Nie je stlmené všetko"),
        _ if !d.mic => tr("Mikrofón sa nedá ovládať"),
        (_, true) => tr("Mikrofón je stlmený"),
        _ => tr("Mikrofón je zapnutý"),
    };
    let tw = if d.call.is_some() { 270.0 } else { 416.0 };
    p.text(title, rect(150.0, 66.0, tw, 34.0), Font::Semibold, 24.0, Align::Left, WHITE);
    let k = &d.hotkey;
    let sub = match (d.call.is_some(), muted) {
        _ if d.muted == Mute::Partial => tr("Niektorý mikrofón sa nedá stlmiť, môže ťa byť počuť").into(),
        _ if k.is_empty() => tr("Skratka na stlmenie je vypnutá").into(),
        _ if d.taken => tf("Skratku {} už používa iná appka", &[k]),
        (true, true) => tf("Mikrofón je stlmený, zapne ho {}", &[k]),
        (true, false) => tf("Mikrofón je zapnutý, stlmí ho {}", &[k]),
        (false, true) => tf("{} ho znova zapne", &[k]),
        (false, false) => tf("{} ho stlmí vo všetkých appkách", &[k]),
    };
    p.text(&sub, rect(150.0, 102.0, 416.0, 28.0), Font::Regular, 16.0, Align::Left, fade(WHITE, 0.62));
    if let Some(c) = d.call {
        let t = rect(420.0, 66.0, 147.0, 34.0);
        p.text(&time(c.seconds()), t, Font::Mono, 24.0, Align::Right, WHITE);
    }
}

/// Čo ukazuje ostrov v pokoji počas hovoru a chvíľu po stlmení.
pub struct Live<'a> {
    pub call: Option<&'a Call>,
    pub muted: Mute,
}

pub fn live<'a>(l: Live<'a>) -> Pill<'a> {
    let muted = l.muted == Mute::On;
    let text = match l.call {
        _ if l.muted == Mute::Partial => tr("Nestlmené všetko"),
        Some(_) if muted => tr("Stlmený"),
        Some(c) => &c.app,
        None if muted => tr("Mikrofón stlmený"),
        None => tr("Mikrofón zapnutý"),
    };
    Pill {
        icon: if muted { icons::MIC_OFF } else { icons::MIC },
        color: if muted { RED } else { GREEN },
        text,
        clock: l.call.map(|c| time(c.seconds())),
    }
}

/// Zavretý ostrov počas nahrávania v OBS.
pub fn recording(seconds: f32) -> Pill<'static> {
    Pill { icon: icons::RECORD, color: RED, text: tr("Nahráva sa"), clock: Some(time(seconds)) }
}

/// Zavretý ostrov, na ktorom sa práve niečo deje: hovor, nahrávanie, pripomienka alebo časovač.
pub struct Pill<'a> {
    pub icon: &'static str,
    pub color: Color,
    pub text: &'a str,
    pub clock: Option<String>,
}

pub fn pill(p: &Painter, side: bool, l: &Pill, width: f32) {
    let at = if side { rect(6.0, 9.0, 24.0, 24.0) } else { rect(7.0, 6.0, 24.0, 24.0) };
    p.fill(at, ROUND_S, l.color);
    p.icon(l.icon, at.left + 12.0, at.top + 12.0, 17.0, 2.0, WHITE);
    let clock = &l.clock;
    if side {
        // Na úzkom ostrove idú časti času aj znak % pod seba.
        let parts: Vec<_> = clock.iter().flat_map(|t| t.split([':', ' '])).collect();
        for (i, t) in parts.iter().enumerate() {
            let y = 137.0 - 18.0 * (parts.len() - i) as f32;
            p.text(t, rect(0.0, y, 36.0, 18.0), Font::Semibold, 15.0, Align::Center, WHITE);
        }
        return;
    }
    let tw = width - 40.0 - if clock.is_some() { 82.0 } else { 14.0 };
    p.text(l.text, rect(40.0, 0.0, tw, 35.0), Font::Semibold, 13.5, Align::Left, fade(WHITE, 0.85));
    if let Some(t) = clock {
        p.text(t, rect(width - 86.0, 0.0, 70.0, 35.0), Font::Semibold, 15.0, Align::Right, WHITE);
    }
}

// --- Spúšťač ---

const CELL: (f32, f32) = (92.0, 88.0);
pub const PER_PAGE: usize = 12;

pub fn apps_scroll(n: usize) -> f32 {
    n.div_ceil(PER_PAGE).saturating_sub(1) as f32 * APPS_STEP
}

/// Textové pole. `spare` je miesto vpravo, kam text nesmie.
#[allow(clippy::too_many_arguments)]
pub fn field(
    p: &Painter,
    ui: &mut Ui,
    r: Rect,
    icon: &'static str,
    hint: &str,
    q: &str,
    typing: bool,
    spare: f32,
    a: Action,
) {
    let (h, hot) = (r.bottom - r.top, ui.hot(r, a));
    p.fill(r, h / 2.0, fade(WHITE, if typing || hot { 0.18 } else { 0.1 }));
    p.icon(icon, r.left + 19.0, r.top + h / 2.0, 17.0, 2.1, fade(WHITE, 0.7));
    let (left, room) = (r.left + 36.0, r.right - r.left - 48.0);
    if q.is_empty() && !typing {
        return p.text(hint, rect(left, r.top, room, h), Font::Regular, 14.5, Align::Left, fade(WHITE, 0.55));
    }
    // Dlhý text sa posúva, aby bolo vidno jeho koniec.
    let room = room - spare;
    let w = p.width(q, Font::Regular, 14.5);
    let x = left - (w - room + 6.0).max(0.0);
    let path = icons::parse(&format!("R {} {} {} {h} 1", left - 1.0, r.top, room + 2.0));
    if let Ok(geo) = p.g.path(&path, true) {
        p.clip(&geo, || {
            p.text(q, rect(x, r.top, w + 20.0, h), Font::Regular, 14.5, Align::Left, WHITE);
            if typing {
                p.fill(rect(x + w + 1.5, r.top + h / 2.0 - 9.0, 1.5, 18.0), 0.7, WHITE);
            }
        });
    }
}

/// Miesto `n`-tej dlaždice, ak ju pri danom posune vidno.
pub fn spot(n: usize, scroll: f32) -> Option<(f32, f32)> {
    let (page, col, row) = (n / PER_PAGE, n % 6, n / 6 % 2);
    let x = 24.0 + APPS_STEP * page as f32 + CELL.0 * col as f32 - scroll;
    (x >= -CELL.0 && x <= W).then_some((x, 90.0 + CELL.1 * row as f32))
}

/// Dlaždica s obrázkom širokým `size` a názvom. Vráti jej plochu a či je nad ňou myš.
#[allow(clippy::too_many_arguments)]
pub fn cell(
    p: &Painter,
    ui: &mut Ui,
    (x, y): (f32, f32),
    name: &str,
    pic: Seen,
    size: f32,
    first: bool,
    a: Action,
) -> (Rect, bool) {
    let r = rect(x + 2.0, y, CELL.0 - 4.0, CELL.1 - 4.0);
    let hot = ui.hot(r, a);
    p.fill(r, ROUND_L, fade(WHITE, if hot || first { 0.12 } else { 0.0 }));
    let (cx, cy) = (x + CELL.0 / 2.0, y + 30.0);
    let tile = rect(cx - 21.0, cy - 21.0, 42.0, 42.0);
    match pic {
        Seen::Picture(b) => {
            // Ikony stránok bývajú tmavé, na čiernej karte by ich nebolo vidno.
            if size < 42.0 {
                p.fill(tile, ROUND_M, rgb(0xf2f1ed));
            }
            p.image(&b, rect(cx - size / 2.0, cy - size / 2.0, size, size), 1.0)
        }
        Seen::Loading => {}
        _ => {
            p.fill(tile, ROUND_M, fade(WHITE, 0.14));
            let letter = name.chars().take(1).collect::<String>().to_uppercase();
            p.text(&letter, tile, Font::Semibold, 20.0, Align::Center, WHITE);
        }
    }
    let t = rect(x + 6.0, y + 57.0, CELL.0 - 12.0, 20.0);
    p.text(name, t, Font::Regular, 12.5, Align::Center, fade(WHITE, if hot { 1.0 } else { 0.8 }));
    (r, hot)
}

pub fn launcher(p: &Painter, ui: &mut Ui, d: &Panel, thumbs: &Thumbs, scroll: f32) {
    let q = &d.apps.query;
    field(p, ui, rect(X, 46.0, 260.0, 34.0), icons::SEARCH, tr("Hľadať appku"), q, d.typing, 0.0, Action::Search);
    if d.apps.shown.is_empty() {
        let text = if d.apps.all.is_empty() { tr("Načítavam appky…") } else { tr("Nič sa nenašlo") };
        let r = rect(X, 160.0, CW, 30.0);
        p.text(text, r, Font::Regular, 16.0, Align::Center, fade(WHITE, 0.55));
    }
    for (n, &i) in d.apps.shown.iter().enumerate() {
        let Some(at) = spot(n, scroll) else { continue };
        let a = &d.apps.all[i];
        // Pri hľadaní spustí Enter prvú appku, preto je zvýraznená.
        let first = d.typing && n == 0 && !q.is_empty();
        let (r, hot) = cell(p, ui, at, &a.name, thumbs.get(&a.path), 42.0, first, Action::App(i));
        if hot || a.pinned {
            let b = rect(r.right - 24.0, r.top + 2.0, 22.0, 22.0);
            let over = hot && ui.hot(b, Action::AppPin(i));
            let c = if a.pinned { rgb(0xf0c04a) } else { WHITE };
            let shade = if over || (a.pinned && !hot) { 1.0 } else { 0.7 };
            let (cx, cy) = (b.left + 11.0, b.top + 11.0);
            p.icon(icons::PIN, cx, cy, 14.0, if a.pinned { 0.0 } else { 2.0 }, fade(c, shade));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_pages() {
        assert_eq!([0, 1, 12, 13, 25].map(apps_scroll), [0.0, 0.0, 0.0, APPS_STEP, 2.0 * APPS_STEP]);
    }
}
