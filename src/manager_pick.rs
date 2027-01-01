//! Správca na výber pre okno „Uložiť ako“, „Otvoriť“ alebo výber priečinka: spodný pruh a potvrdenie.
use super::*;
use crate::manager_ui::{BAR, GAP, hot};
use crate::pick::{self, Kind, Target};

/// Časovač, ktorý zavrie výber, keď dialóg medzitým zmizol.
pub const T_PICK: usize = 7;

const FOLDER_HINT: &str = "Najprv vyber priečinok na tomto počítači";

pub struct Pick {
    pub target: Target,
    /// Názov, pod ktorým sa uloží. Pri otváraní sa nepoužíva.
    pub name: Line,
    /// Píše sa názov, klávesy patria jemu.
    pub naming: bool,
    /// Cesta je vložená, zavretie okna už dialóg nezruší.
    pub sent: bool,
    /// Typy súborov z dialógu a ktorý platí.
    pub kinds: Vec<Kind>,
    pub kind: usize,
}

impl Pick {
    pub fn new(target: Target) -> Self {
        let name = if target.save { target.name() } else { String::new() };
        // Prípona ostáva mimo výberu, písanie ju neprepíše.
        let stem = name.rfind('.').filter(|&i| i > 0).map_or(name.chars().count(), |i| name[..i].chars().count());
        let mut name = Line::new(&name);
        (name.anchor, name.caret) = (0, stem);
        let (kinds, kind) = target.kinds();
        Self { target, name, naming: false, sent: false, kinds, kind }
    }

    /// Masky, podľa ktorých sa ukazujú súbory. Pri ukladaní vidno všetky, aby človek videl, čo už v priečinku je.
    pub fn mask(&self) -> &str {
        self.kinds.get(self.kind).filter(|_| !self.target.save).map_or("", |k| &k.mask)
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
        } else if p.target.folder {
            self.toast(tr(FOLDER_HINT).into(), false);
        } else {
            self.pick_send(&[path.into()]);
        }
    }

    /// Iný typ súboru: hneď aj v dialógu, appka podľa neho pripraví možnosti.
    pub(super) fn pick_kind(&mut self, i: usize) {
        self.dirty = true;
        let Some(p) = self.pick.as_mut().filter(|p| i < p.kinds.len() && i != p.kind) else { return };
        if !p.target.set_kind(i) {
            return self.toast(tr("Typ súboru sa nepodarilo zmeniť").into(), false);
        }
        p.kind = i;
        if p.target.save {
            let name = pick::retype(&p.name.string(), &p.kinds, &p.kinds[i]);
            p.name = Line::new(&name);
        } else {
            (0..self.shown()).for_each(|i| self.load(i));
        }
    }

    /// Riadky ponuky s typmi, číslo je poradie od jednotky.
    pub(super) fn pick_kinds(&self) -> Vec<crate::menu::Row> {
        let Some(p) = &self.pick else { return Vec::new() };
        let row = |(i, k): (usize, &Kind)| {
            let row = crate::menu::Row::new(i + 1, icons::CHECK, k.name.clone());
            crate::menu::Row { icon: row.icon.filter(|_| i == p.kind), ..row }
        };
        p.kinds.iter().enumerate().map(row).collect()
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
        } else if p.target.folder {
            self.pick_send(&[self.pick_folder()]);
        } else {
            let files: Vec<PathBuf> = self.chosen(pane).into_iter().filter(|p| p.is_file()).collect();
            self.pick_send(&files);
        }
    }

    /// Jeden označený priečinok, inak ten, v ktorom panel práve je.
    fn pick_folder(&self) -> PathBuf {
        let t = self.panes[self.active].tab();
        let marked = if t.count.marked == 1 { self.chosen(self.active) } else { Vec::new() };
        marked.into_iter().find(|p| p.is_dir()).unwrap_or_else(|| t.path.clone())
    }

    fn pick_send(&mut self, paths: &[PathBuf]) {
        let Some(p) = &self.pick else { return };
        // Z archívu, Koša a zo servera cesta pre cudziu appku neexistuje.
        let (save, folder) = (p.target.save, p.target.folder);
        if paths.is_empty() || !save && !paths.iter().all(|p| if folder { p.is_dir() } else { p.is_file() }) {
            let say = if folder { tr(FOLDER_HINT) } else { tr("Najprv vyber súbor na tomto počítači") };
            return self.toast(say.into(), false);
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
            } else if key == VK_UP || key == VK_DOWN {
                let i = if key == VK_UP { p.kind.checked_sub(1) } else { Some(p.kind + 1) };
                i.into_iter().for_each(|i| self.pick_kind(i));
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
        let ok = match pick.target {
            Target { save: true, .. } => tr("Uložiť sem"),
            Target { folder: true, .. } => tr("Vybrať priečinok"),
            _ => tr("Otvoriť"),
        };
        for (name, a, main) in [(ok, Act::PickOk, true), (tr("Zrušiť"), Act::Close, false)] {
            let n = p.width(name, Font::Semibold, 12.5) + 30.0;
            let r = rect(right - n, top, n, height);
            let over = hot(ui, r, a);
            let fill = if main { fade(self.th.accent, if over { 0.5 } else { 0.32 }) } else {
                fade(WHITE, if over { 0.13 } else { 0.06 })
            };
            p.fill(r, ROUND_S * self.th.round, fill);
            p.text(name, r, Font::Semibold, 12.5, Align::Center, WHITE);
            right = r.left - GAP;
        }
        let r = Rect { left: GAP, top, right, bottom: top + height };
        let toast = self.work.toast.as_ref().map(|t| &*t.0);
        if let Some(text) = toast {
            return p.text(text, r, Font::Regular, 12.5, Align::Left, fade(WHITE, 0.95));
        }
        if pick.target.folder {
            let dir = self.pick_folder().display().to_string();
            return p.text(&dir, r, Font::Regular, 12.5, Align::Left, fade(WHITE, 0.9));
        }
        let mut r = r;
        if let Some(k) = pick.kinds.get(pick.kind) {
            let n = (p.width(&k.name, Font::Regular, 12.5) + 40.0).min((r.right - r.left) * 0.42);
            let c = Rect { left: r.right - n, ..r };
            let over = hot(ui, c, Act::PickKind);
            p.fill(c, ROUND_S * self.th.round, fade(WHITE, if over { 0.14 } else { 0.07 }));
            let t = Rect { left: c.left + 10.0, right: c.right - 26.0, ..c };
            p.text(&k.name, t, Font::Regular, 12.5, Align::Left, fade(WHITE, 0.9));
            p.icon(icons::DOWN, c.right - 15.0, (c.top + c.bottom) / 2.0, 10.0, 2.4, fade(WHITE, 0.6));
            r.right = c.left - GAP;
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
        p.fill(field, ROUND_S * self.th.round, fade(WHITE, if pick.naming { 0.14 } else { 0.07 }));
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
