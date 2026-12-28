//! Správca na výber súboru pre okno „Uložiť ako“ alebo „Otvoriť“: spodný pruh a potvrdenie.
use super::*;
use crate::manager_ui::{BAR, GAP, hot};
use crate::pick::{self, Target};

/// Časovač, ktorý zavrie výber, keď dialóg medzitým zmizol.
pub const T_PICK: usize = 7;

pub struct Pick {
    pub target: Target,
    /// Názov, pod ktorým sa uloží. Pri otváraní sa nepoužíva.
    pub name: Line,
    /// Píše sa názov, klávesy patria jemu.
    pub naming: bool,
    /// Cesta je vložená, zavretie okna už dialóg nezruší.
    pub sent: bool,
}

impl Pick {
    pub fn new(target: Target) -> Self {
        let name = if target.save { target.name() } else { String::new() };
        // Prípona ostáva mimo výberu, písanie ju neprepíše.
        let stem = name.rfind('.').filter(|&i| i > 0).map_or(name.chars().count(), |i| name[..i].chars().count());
        let mut name = Line::new(&name);
        (name.anchor, name.caret) = (0, stem);
        Self { target, name, naming: false, sent: false }
    }
}

impl Manager {
    /// Enter na súbore: pri otváraní ho vyberie, pri ukladaní prevezme jeho názov (Windows sa opýta na prepísanie).
    pub(super) fn pick_file(&mut self, path: &Path) {
        let Some(p) = &mut self.pick else { return };
        if p.target.save {
            if let Some(n) = path.file_name() {
                p.name = Line::new(&n.to_string_lossy());
            }
            self.pick_confirm();
        } else {
            self.pick_send(&[path.into()]);
        }
    }

    pub(super) fn pick_confirm(&mut self) {
        let Some(p) = &self.pick else { return };
        let pane = self.active;
        if p.target.save {
            let name = p.name.string();
            match pick::save_path(&self.panes[pane].tab().path, &name) {
                Some(path) => self.pick_send(&[path]),
                None => self.toast(tr("Sem alebo pod týmto názvom sa uložiť nedá").into(), false),
            }
        } else {
            let files: Vec<PathBuf> = self.chosen(pane).into_iter().filter(|p| p.is_file()).collect();
            self.pick_send(&files);
        }
    }

    fn pick_send(&mut self, paths: &[PathBuf]) {
        let Some(p) = &self.pick else { return };
        // Z archívu, Koša a zo servera cesta pre cudziu appku neexistuje.
        if paths.is_empty() || !p.target.save && !paths.iter().all(|p| p.is_file()) {
            return self.toast(tr("Najprv vyber súbor na tomto počítači").into(), false);
        }
        let asks = p.target.save && paths.iter().any(|p| p.exists());
        if p.target.choose(&pick::text(paths), asks) {
            if let Some(p) = &mut self.pick {
                p.sent = true;
            }
            self.command(SC_CLOSE);
        } else {
            p.target.show();
            self.toast(tr("Cestu sa nepodarilo vložiť, použi okno Windows").into(), false);
        }
    }

    /// Klávesy výberu. `true`, keď ich už netreba spracovať inde.
    pub(super) fn pick_key(&mut self, key: VIRTUAL_KEY, ctrl: bool, shift: bool) -> bool {
        if self.covered() || self.palette.is_some() || self.edit.is_some() {
            return false;
        }
        let Some(p) = &mut self.pick else { return false };
        if key == VK_RETURN && (ctrl || p.naming) {
            self.pick_confirm();
        } else if p.naming {
            if key == VK_ESCAPE || key == VK_TAB {
                p.naming = false;
            } else {
                line_key(self.hwnd, &mut p.name, key, ctrl, shift);
            }
        } else if key == VK_ESCAPE && self.popup.is_none() && self.context.is_none() && self.look.is_none() {
            self.command(SC_CLOSE);
        } else {
            return false;
        }
        true
    }

    /// Spodný pruh namiesto klávesov: názov súboru, potvrdenie a zrušenie.
    pub(crate) fn pick_bar(&self, p: &Painter, ui: &mut Ui, pick: &Pick, w: f32, h: f32) {
        let (top, height) = (h - BAR + 5.0, BAR - 10.0);
        let mut right = w - GAP;
        let ok = if pick.target.save { tr("Uložiť sem") } else { tr("Otvoriť") };
        for (name, a, main) in [(ok, Act::PickOk, true), (tr("Zrušiť"), Act::Close, false)] {
            let n = p.width(name, Font::Semibold, 12.5) + 30.0;
            let r = rect(right - n, top, n, height);
            let over = hot(ui, r, a);
            let fill = if main { fade(self.th.accent, if over { 0.5 } else { 0.32 }) } else {
                fade(WHITE, if over { 0.13 } else { 0.06 })
            };
            p.fill(r, 8.0 * self.th.round, fill);
            p.text(name, r, Font::Semibold, 12.5, Align::Center, WHITE);
            right = r.left - GAP;
        }
        let r = Rect { left: GAP, top, right, bottom: top + height };
        let toast = self.work.toast.as_ref().map(|t| &*t.0);
        if let Some(text) = toast {
            return p.text(text, r, Font::Regular, 12.5, Align::Left, fade(WHITE, 0.95));
        }
        if !pick.target.save {
            let hint = tr("Vyber súbor: Enter alebo dvojklik. Esc zruší výber.");
            return p.text(hint, r, Font::Regular, 12.5, Align::Left, fade(WHITE, 0.7));
        }
        let label = tr("Názov súboru");
        let n = p.width(label, Font::Regular, 12.5) + 12.0;
        p.text(label, r, Font::Regular, 12.5, Align::Left, fade(WHITE, 0.6));
        let field = Rect { left: r.left + n, right: r.right.min(r.left + n + 460.0), ..r };
        hot(ui, field, Act::PickName);
        p.fill(field, 8.0 * self.th.round, fade(WHITE, if pick.naming { 0.14 } else { 0.07 }));
        let t = Rect { left: field.left + 10.0, right: field.right - 10.0, ..field };
        if pick.naming {
            let chars = |to: usize| pick.name.text[..to].iter().collect::<String>();
            let x = |to| t.left + p.width(&chars(to), Font::Regular, 13.0);
            let s = pick.name.picked();
            if !s.is_empty() {
                let sel = Rect { left: x(s.start), right: x(s.end).min(t.right), top: t.top + 5.0, bottom: t.bottom - 5.0 };
                p.fill(sel, 3.0, fade(self.th.accent, 0.45));
            }
            p.fill(rect(x(pick.name.caret).min(t.right), t.top + 6.0, 1.5, height - 12.0), 0.0, WHITE);
        }
        p.text(&pick.name.string(), t, Font::Regular, 13.0, Align::Left, WHITE);
    }
}
