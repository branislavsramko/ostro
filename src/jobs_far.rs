//! Fronta a servery: sťahovanie, nahrávanie, presun, premenovanie a mazanie na SFTP a FTP.
//! Platí to isté čo na disku: hotový súbor ide na miesto až celý, nič sa neprepíše bez otázky
//! a pri presune sa pôvodný zmaže, až keď je kópia znova prečítaná a rovnaká.
use super::*;
use crate::browse::{self, Entry};
use crate::remote::{self, INTERNET};

/// Súbor alebo priečinok, ktorý sa má preniesť. Priečinok je v zozname vždy pred tým, čo je v ňom.
struct Node {
    src: PathBuf,
    dst: PathBuf,
    /// Odkaz na priečinok priečinkom nie je, nič sa cezeň nezmaže ani neskopíruje.
    dir: bool,
    size: u64,
    time: u64,
}

#[derive(Default)]
struct Far {
    nodes: Vec<Node>,
    /// Čo je v priečinkoch na serveri, aby sa naň nešlo pri každom súbore.
    there: HashMap<PathBuf, HashMap<OsString, Side>>,
    /// Čo ostalo na pôvodnom mieste alebo sa neprenieslo.
    kept: Vec<PathBuf>,
}

impl Far {
    fn whole(&self, p: &Path) -> bool {
        !self.kept.iter().any(|k| k.starts_with(p))
    }
}

fn gone() -> io::Error {
    remote::refused(io::ErrorKind::NotFound, "")
}

fn glance(p: &Path) -> io::Result<Entry> {
    if remote::is(p) {
        return remote::stat(p)?.ok_or_else(gone);
    }
    let m = fs::symlink_metadata(p)?;
    Ok(Entry::new(p.file_name().unwrap_or_default().into(), &m))
}

/// Značku odkazu majú na disku aj obyčajné súbory OneDrive, tam rozhodne až sám súbor.
fn is_link(p: &Path, e: &Entry) -> bool {
    remote::is_link(e) && (remote::is(p) || fs::symlink_metadata(p).is_ok_and(|m| super::is_link(&m)))
}

fn name_of(p: &Path) -> OsString {
    p.file_name().unwrap_or_default().into()
}

impl Run<'_> {
    pub(super) fn far(&mut self) -> Step<()> {
        let job = self.job;
        match job.what {
            What::Copy | What::Move | What::Rename => self.far_transfer(),
            What::Erase => self.far_erase(),
            _ => {
                for (src, _) in &job.pairs {
                    self.refuse(src, tr("Na serveri sa toto spraviť nedá").into())?;
                }
                Ok(())
            }
        }
    }

    /// Zoznam všetkého, čo treba preniesť alebo zmazať. Čo sa nedá prečítať, ostane na mieste.
    fn gather(&mut self, src: PathBuf, dst: PathBuf, e: &Entry, f: &mut Far) -> Step<()> {
        self.q.gate()?;
        let link = is_link(&src, e);
        if link && self.job.what != What::Erase {
            self.refuse(&src, tr("Je to odkaz na iné miesto, ten sa kopírovať nedá").into())?;
            f.kept.push(src);
            return Ok(());
        }
        let dir = e.is_dir() && !link;
        f.nodes.push(Node { src: src.clone(), dst: dst.clone(), dir, size: e.size, time: e.time });
        if !dir {
            self.q.step(|p| (p.files_all, p.bytes_all) = (p.files_all + 1, p.bytes_all + e.size));
            return Ok(());
        }
        self.name(&src);
        // FTP server vo Windows spojovací priečinok neoznačí. Takto zmizne iba on, nie to, kam vedie.
        if self.job.what == What::Erase && remote::with(&src, |s, p| s.rmdir(p)).is_ok() {
            f.nodes.pop();
            return Ok(());
        }
        let rows = loop {
            match browse::read(&src) {
                Ok(r) => break r,
                Err(e) if self.refuse(&src, why(&e))? => {}
                Err(_) => {
                    f.kept.push(src);
                    return Ok(());
                }
            }
        };
        let down = remote::is(&src) && !remote::is(&dst);
        for e in rows {
            let name = if down { remote::local_name(&e.name) } else { e.name.clone() };
            self.gather(src.join(&e.name), dst.join(name), &e, f)?;
        }
        Ok(())
    }

    fn gather_top(&mut self, src: PathBuf, dst: PathBuf, f: &mut Far) -> Step<()> {
        loop {
            match glance(&src) {
                Ok(e) => return self.gather(src, dst, &e, f),
                Err(e) if self.refuse(&src, why(&e))? => {}
                Err(_) => {
                    f.kept.push(src);
                    return Ok(());
                }
            }
        }
    }

    fn far_transfer(&mut self) -> Step<()> {
        let job = self.job;
        let (mut f, mut tops) = (Far::default(), Vec::new());
        self.q.step(|p| p.counting = true);
        for (src, dst) in &job.pairs {
            self.q.gate()?;
            self.name(src);
            let (src, dst) = match (remote::is(src), remote::is(dst)) {
                (true, true) if self.moves() && remote::same_site(src, dst) => {
                    self.far_rename(src, dst)?;
                    continue;
                }
                (true, false) => (src.clone(), long(&dst.with_file_name(remote::local_name(&name_of(dst))))),
                (false, true) => (long(src), dst.clone()),
                _ => {
                    let why = tr("Zo servera na server sa kopírovať nedá, najprv súbory skopíruj do PC");
                    self.refuse(src, why.into())?;
                    continue;
                }
            };
            tops.push(src.clone());
            self.gather_top(src, dst, &mut f)?;
        }
        if self.moves() {
            // Každý súbor sa po prenose ešte raz číta.
            self.q.step(|p| p.bytes_all *= 2);
        }
        self.start_pace();
        let r = self.far_nodes(&mut f);
        for (d, t) in self.dirs.iter().filter(|d| *d.1 > 0) {
            dir_time(d, archive::moment(*t));
        }
        if self.moves() {
            // Presunuté zo servera by sa muselo vrátiť nahratím, späť sa dá iba premenovanie.
            self.back.retain(|b| !b.1.as_os_str().is_empty());
        }
        r?;
        self.count += tops.iter().filter(|t| f.whole(t)).count();
        Ok(())
    }

    fn far_nodes(&mut self, f: &mut Far) -> Step<()> {
        let nodes = std::mem::take(&mut f.nodes);
        // Priečinky, ktoré sa v cieli nepodarilo vytvoriť.
        let mut dead: Vec<PathBuf> = Vec::new();
        for n in &nodes {
            self.q.gate()?;
            self.name(&n.src);
            let place = if n.dir { &n.dst } else { n.dst.parent().unwrap_or(&n.dst) };
            let ok = !dead.iter().any(|d| n.dst.starts_with(d)) && {
                let ok = if remote::is(place) { self.far_folder(place, f)? } else { self.folder(place)? };
                if !ok {
                    dead.push(place.into());
                }
                ok
            };
            if n.dir && ok {
                if let Some(t) = self.dirs.get_mut(&n.dst) {
                    *t = n.time;
                }
                continue;
            }
            if !ok || !self.far_file(n, f)? {
                f.kept.push(n.src.clone());
                if !n.dir {
                    self.passed(n.size);
                }
            }
        }
        if self.moves() {
            for n in nodes.iter().rev().filter(|n| n.dir) {
                if f.whole(&n.src) && !self.far_drop(n)? {
                    f.kept.push(n.src.clone());
                }
            }
        }
        Ok(())
    }

    /// Priečinok na serveri, aj s chýbajúcimi nad ním.
    fn far_folder(&mut self, dir: &Path, f: &mut Far) -> Step<bool> {
        if f.there.contains_key(dir) {
            return Ok(true);
        }
        loop {
            // O priečinku, ktorého obsah sa už čítal, sa vie aj bez pýtania.
            let up = dir.parent().and_then(|u| f.there.get(u));
            let missing = up.is_some_and(|u| !u.contains_key(&name_of(dir)));
            let r = if missing { Err(gone()) } else { remote::list(dir) };
            let e = match r {
                Ok(rows) => {
                    let one = |e: Entry| {
                        let dir = e.is_dir();
                        (e.name, Side { size: e.size, time: e.time, dir })
                    };
                    f.there.insert(dir.into(), rows.into_iter().map(one).collect());
                    return Ok(true);
                }
                Err(e) if missing || matches!(remote::stat(dir), Ok(None)) => {
                    let Some(up) = dir.parent() else { return Ok(false) };
                    if !self.far_folder(up, f)? {
                        return Ok(false);
                    }
                    match remote::with(dir, |s, p| s.mkdir(p)) {
                        Ok(()) => {
                            f.there.insert(dir.into(), HashMap::new());
                            if let Some(u) = f.there.get_mut(up) {
                                u.insert(name_of(dir), Side { size: 0, time: 0, dir: true });
                            }
                            return Ok(true);
                        }
                        Err(new) if new.kind() == io::ErrorKind::NotFound => e,
                        Err(new) => new,
                    }
                }
                Err(e) => e,
            };
            // Mohol medzitým vzniknúť, nabudúce sa server spýta.
            if let Some(u) = dir.parent() {
                f.there.remove(u);
            }
            if !self.refuse(dir, why(&e))? {
                return Ok(false);
            }
        }
    }

    /// Jeden súbor aj s otázkami. `false` = neprenesený.
    fn far_file(&mut self, n: &Node, f: &mut Far) -> Step<bool> {
        let up = remote::is(&n.dst);
        let parent = n.dst.parent().unwrap_or(&n.dst).to_path_buf();
        let old = if up {
            f.there.get(&parent).and_then(|d| d.get(&name_of(&n.dst))).copied()
        } else {
            fs::symlink_metadata(&n.dst).ok().map(|m| side(&m))
        };
        let new = Side { size: n.size, time: n.time, dir: false };
        let (to, how) = match old {
            None => (n.dst.clone(), How::New),
            Some(old) => match self.clash(&n.dst, new, old)? {
                Some(x) => x,
                None => return Ok(false),
            },
        };
        let from = self.bytes_done();
        loop {
            let tmp = self.temp_name(&to);
            let r = if up { self.far_put(n, &tmp, from) } else { self.far_get(n, &tmp, from) };
            let over = how == How::Over;
            let r = r.and_then(|_| {
                let r = if up { remote::rename(&tmp, &to, over) } else { rename(&tmp, &to, over) };
                r.inspect_err(|_| far_clean(&tmp))
            });
            let Err(e) = r else { break };
            self.q.step(|p| p.bytes = from);
            self.q.gate()?;
            if !self.refuse(&n.src, why(&e))? {
                return Ok(false);
            }
        }
        self.q.step(|p| p.files += 1);
        if up {
            f.there.entry(parent).or_default().insert(name_of(&to), new);
        } else if how == How::New {
            self.back.push((to, PathBuf::new()));
        }
        Ok(!self.moves() || self.far_drop(n)?)
    }

    fn far_get(&mut self, n: &Node, tmp: &Path, from: u64) -> io::Result<()> {
        let q = self.q.clone();
        let (mut all, mut sum) = (0, Sum::new(SHA256)?);
        let mut out = OpenOptions::new().write(true).create_new(true).open(tmp)?;
        let r = remote::with(&n.src, |s, p| {
            s.get(p, &mut |b| {
                out.write_all(b)?;
                sum.add(b)?;
                all += b.len() as u64;
                q.step(|p| p.bytes = from + all);
                q.gate().map_err(|_| io::ErrorKind::Interrupted.into())
            })
        });
        drop(out);
        let r = r.and_then(|_| {
            if all < n.size {
                return Err(io::Error::other(tr("Súbor neprišiel celý")));
            }
            archive::mark(tmp, Some(INTERNET));
            if n.time > 0 {
                let t = fs::FileTimes::new().set_modified(archive::moment(n.time));
                let _ = OpenOptions::new().write(true).open(tmp).and_then(|f| f.set_times(t));
            }
            if self.moves() {
                sync(tmp)?;
                let (mut f, mut copy) = (uncached(tmp)?, Sum::new(SHA256)?);
                let (b, _) = self.blocks.get_or_insert_with(|| (block(), block()));
                let b = bytes(b);
                let mut at = from + all;
                loop {
                    let n = fill(&mut f, b)?;
                    copy.add(&b[..n])?;
                    at += n as u64;
                    q.step(|p| p.bytes = at);
                    q.gate().map_err(|_| io::ErrorKind::Interrupted)?;
                    if n < b.len() {
                        break;
                    }
                }
                alike(sum, copy)?;
            }
            Ok(())
        });
        r.inspect_err(|_| far_clean(tmp))
    }

    fn far_put(&mut self, n: &Node, tmp: &Path, from: u64) -> io::Result<()> {
        let q = self.q.clone();
        let mut f = fs::File::open(&n.src)?;
        let (mut all, mut sum, mut began) = (0, Sum::new(SHA256)?, false);
        let r = remote::with(tmp, |s, p| {
            began = true;
            s.put(p, n.time, &mut |b| {
                q.gate().map_err(|_| io::ErrorKind::Interrupted)?;
                let k = f.read(b)?;
                sum.add(&b[..k])?;
                all += k as u64;
                q.step(|p| p.bytes = from + all);
                Ok(k)
            })
        });
        let r = r.and_then(|_| {
            unchanged(n)?;
            if self.moves() {
                let (mut copy, mut back) = (Sum::new(SHA256)?, 0);
                remote::with(tmp, |s, p| {
                    s.get(p, &mut |b| {
                        copy.add(b)?;
                        back += b.len() as u64;
                        q.step(|p| p.bytes = from + all + back);
                        q.gate().map_err(|_| io::ErrorKind::Interrupted.into())
                    })
                })?;
                alike(sum, copy)?;
            }
            Ok(())
        });
        // Bez spojenia na serveri nič nevzniklo a upratovanie by sa iba znova pýtalo na heslo.
        r.inspect_err(|_| {
            if began {
                far_clean(tmp)
            }
        })
    }

    /// Zmaže jeden pôvodný súbor alebo prázdny priečinok.
    fn far_drop(&mut self, n: &Node) -> Step<bool> {
        loop {
            self.q.gate()?;
            let r = match (remote::is(&n.src), n.dir) {
                (true, true) => remote::with(&n.src, |s, p| s.rmdir(p)),
                (true, false) => remote::with(&n.src, |s, p| s.remove(p)),
                (false, true) => fs::remove_dir(&n.src),
                (false, false) => unchanged(n).and_then(|_| {
                    unlock(&n.src);
                    fs::remove_file(&n.src)
                }),
            };
            match r {
                Ok(()) => return Ok(true),
                Err(e) if self.refuse(&n.src, why(&e))? => {}
                Err(_) => return Ok(false),
            }
        }
    }

    /// Presun na tom istom serveri je iba nový názov.
    fn far_rename(&mut self, src: &Path, dst: &Path) -> Step<()> {
        if src == dst {
            return Ok(());
        }
        if dst.starts_with(src) {
            return self.refuse(src, tr("Priečinok sa nedá vložiť sám do seba").into()).map(|_| ());
        }
        loop {
            self.q.gate()?;
            // Server, ktorý veľkosť písmen nerozlišuje, by pri prepísaní zmazal ten istý súbor.
            let same = low(src) == low(dst);
            let look = || Ok((glance(src)?, if same { None } else { remote::stat(dst)? }));
            let e = match look() {
                Ok((new, old)) => {
                    let side = |e: &Entry| Side { size: e.size, time: e.time, dir: e.is_dir() };
                    let place = match old {
                        None => Some((dst.to_path_buf(), How::New)),
                        Some(old) => self.clash(dst, side(&new), side(&old))?,
                    };
                    let Some((to, how)) = place else { return Ok(()) };
                    match remote::rename(src, &to, how == How::Over) {
                        Ok(()) => {
                            self.count += 1;
                            self.back.push((to, src.into()));
                            return Ok(());
                        }
                        Err(e) => e,
                    }
                }
                Err(e) => e,
            };
            if !self.refuse(src, why(&e))? {
                return Ok(());
            }
        }
    }

    fn far_erase(&mut self) -> Step<()> {
        let job = self.job;
        let mut f = Far::default();
        self.q.step(|p| p.counting = true);
        for (p, _) in &job.pairs {
            self.gather_top(p.clone(), PathBuf::new(), &mut f)?;
        }
        // Pri mazaní na veľkosti nezáleží.
        self.q.step(|p| p.bytes_all = 0);
        self.start_pace();
        for n in std::mem::take(&mut f.nodes).iter().rev() {
            self.name(&n.src);
            // Priečinok, v ktorom niečo ostalo, sa zmazať nedá a netreba sa naň pýtať zvlášť.
            if n.dir && !f.whole(&n.src) {
                continue;
            }
            if !self.far_drop(n)? {
                f.kept.push(n.src.clone());
            }
            if !n.dir {
                self.q.step(|p| p.files += 1);
            }
        }
        self.count += job.pairs.iter().filter(|p| f.whole(&p.0)).count();
        Ok(())
    }
}

/// Po chybe nesmie ostať rozrobený súbor. Ak sa ani to nepodarí, dôležitejšia je pôvodná chyba.
fn far_clean(tmp: &Path) {
    let _ = if remote::is(tmp) { remote::with(tmp, |s, p| s.remove(p)) } else { fs::remove_file(tmp) };
}

/// Miestny súbor je stále ten, ktorý sa prenášal.
fn unchanged(n: &Node) -> io::Result<()> {
    let m = fs::symlink_metadata(&n.src)?;
    let same = (m.file_size(), m.last_write_time()) == (n.size, n.time);
    if same { Ok(()) } else { Err(io::Error::other(tr("Súbor sa medzitým zmenil"))) }
}

fn alike(a: Sum, b: Sum) -> io::Result<()> {
    if a.end()? == b.end()? { Ok(()) } else { Err(io::Error::other(tr("Kópia sa nezhoduje s originálom"))) }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{Temp, junction, run};
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};
    use std::sync::Mutex;

    /// Skúšobný server z priečinka `skusky`, počúva iba na tomto počítači.
    struct Py(Child, u16);

    impl Py {
        fn new(script: &str, args: &[&str], home: &Path) -> Self {
            let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("skusky").join(script);
            let mut c = Command::new("python");
            c.arg("-u").arg(script).args(args).env("SKUSKA_DOMOV", home).stdout(Stdio::piped());
            let mut c = c.spawn().unwrap();
            let mut out = BufReader::new(c.stdout.take().unwrap());
            let mut port = String::new();
            out.read_line(&mut port).unwrap();
            std::thread::spawn(move || io::copy(&mut out, &mut io::sink()));
            Self(c, port.trim().parse().unwrap())
        }
    }

    impl Drop for Py {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// Čo sa Ostro pýtalo a čo sa mu odpovie. `None` = odmietnuté.
    static ASKED: Mutex<Vec<String>> = Mutex::new(Vec::new());
    static SAY: Mutex<Vec<Option<&str>>> = Mutex::new(Vec::new());

    fn asked(say: &[Option<&'static str>]) -> Vec<String> {
        *SAY.lock().unwrap() = say.iter().rev().copied().collect();
        std::mem::take(&mut ASKED.lock().unwrap())
    }

    fn url(s: &str) -> PathBuf {
        remote::typed(s).unwrap()
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<_> = remote::list(dir).unwrap().iter().map(|e| e.name.to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    fn clean(t: &Temp) -> bool {
        !t.all().iter().any(|n| n.contains(TEMP))
    }

    /// Celá cesta tam a späť. `far` je na serveri ten istý priečinok ako `disk`.
    /// `exact` = server vie čas na sekundu, `links` = odkazy označí.
    fn scene(far: &Path, disk: &Temp, exact: bool, links: bool) {
        let here = Temp::new("server-tu");
        let big: String = (0..400_000).map(|i| format!("{i} ")).collect();
        disk.put("a/b/velky.txt", &big);
        disk.put("a/prazdny", "");
        disk.put("a/č ž\u{f03a}x.txt", "dvojbodka");
        disk.put("ciel odkazu/nemazat", "x");
        junction(&disk.at("a/odkaz"), &disk.at("ciel odkazu"));
        let t = archive::moment(remote::filetime(1_600_000_000));
        fs::File::options().write(true).open(disk.at("a/b/velky.txt")).unwrap().set_modified(t).unwrap();

        // Sťahovanie: obsah, čas, značka z internetu a odkaz sa vynechá.
        assert_eq!(names(&far.join("a")), ["b", "odkaz", "prazdny", "č ž\u{f03a}x.txt"]);
        let rows = remote::list(&far.join("a")).unwrap();
        let link = rows.iter().find(|e| e.name == "odkaz").unwrap();
        assert!(link.is_dir() && remote::is_link(link) == links);
        let (d, q) = run(Job::into_dir(What::Copy, &[far.join("a")], &here.0), &[(Answer::Skip, false)]);
        assert_eq!((d.count, d.skipped, q.len()), if links { (0, 1, 1) } else { (1, 0, 0) }, "{q:?}");
        assert_eq!(here.get("a/b/velky.txt").as_deref(), Some(&*big));
        assert_eq!(
            (here.get("a/prazdny").as_deref(), here.get("a/č ž\u{f03a}x.txt").as_deref()),
            (Some(""), Some("dvojbodka"))
        );
        assert!(
            here.get("a/b/velky.txt:Zone.Identifier").unwrap().contains("ZoneId=3")
                && here.at("a/odkaz").exists() != links
        );
        if exact {
            assert_eq!(fs::metadata(here.at("a/b/velky.txt")).unwrap().modified().unwrap(), t);
        }

        // Nahrávanie: nový priečinok, prepísanie iba so súhlasom, obe a preskočenie.
        let one = here.put("hore/x.txt", "nové");
        here.put("hore/pod/y.txt", "y");
        fs::File::options().write(true).open(&one).unwrap().set_modified(t).unwrap();
        let up = |answers: &[(Answer, bool)]| run(Job::into_dir(What::Copy, &[here.at("hore")], far), answers);
        assert_eq!(
            (up(&[]).0.count, disk.get("hore/x.txt").as_deref(), disk.get("hore/pod/y.txt").as_deref()),
            (1, Some("nové"), Some("y"))
        );
        if exact {
            assert_eq!(fs::metadata(disk.at("hore/x.txt")).unwrap().modified().unwrap(), t);
        }
        here.put("hore/x.txt", "novšie");
        let (_, q) = up(&[(Answer::Skip, true)]);
        assert!(
            matches!(q[..], [Question::Exists { .. }]) && disk.get("hore/x.txt").as_deref() == Some("nové"),
            "{q:?}"
        );
        up(&[(Answer::Both, true)]);
        assert_eq!(
            (disk.get("hore/x.txt").as_deref(), disk.get("hore/x (2).txt").as_deref()),
            (Some("nové"), Some("novšie"))
        );
        up(&[(Answer::Over, true)]);
        assert_eq!(disk.get("hore/x.txt").as_deref(), Some("novšie"));

        // Presun tam aj späť, pôvodný zmizne.
        let m = here.put("presun/m.txt", &big);
        let (d, q) = run(Job::into_dir(What::Move, &[here.at("presun")], far), &[]);
        assert_eq!((d.count, d.back.is_some(), q.len(), m.exists()), (1, false, 0, false));
        assert!(!here.at("presun").exists() && disk.get("presun/m.txt").as_deref() == Some(&*big));
        let (d, _) = run(Job::into_dir(What::Move, &[far.join("presun")], &here.0), &[]);
        assert_eq!((d.count, disk.at("presun").exists(), here.get("presun/m.txt").as_deref()), (1, false, Some(&*big)));

        // Premenovanie na serveri sa dá vrátiť, cez existujúci sa pýta.
        let ren = |a: &str, b: &str, say: &[(Answer, bool)]| {
            run(Job { what: What::Rename, pairs: vec![(far.join(a), far.join(b))], undo: false, seen: vec![] }, say)
        };
        let (d, _) = ren("hore/x.txt", "hore/z.txt", &[]);
        assert!(!disk.at("hore/x.txt").exists() && disk.get("hore/z.txt").as_deref() == Some("novšie"));
        run(d.back.unwrap(), &[]);
        assert_eq!(disk.get("hore/x.txt").as_deref(), Some("novšie"));
        let (_, q) = ren("hore/pod/y.txt", "hore/x.txt", &[(Answer::Skip, false)]);
        assert!(q.len() == 1 && disk.get("hore/x.txt").as_deref() == Some("novšie"));
        ren("hore/pod/y.txt", "hore/x.txt", &[(Answer::Over, false)]);
        assert!(disk.get("hore/x.txt").as_deref() == Some("y") && !disk.at("hore/pod/y.txt").exists());

        // Nový priečinok a premenovanie z okna.
        quick(HWND::default(), Deed::Folder, &far.join("nový"), &far.join("nový")).unwrap();
        assert!(disk.at("nový").is_dir());

        // Zastavenie uprostred nenechá nič rozrobené.
        for (src, dst) in [(far.join("obrovsky"), here.0.clone()), (here.at("obrovsky"), far.to_path_buf())] {
            let _ = fs::remove_file(here.at("obrovsky"));
            let f = if remote::is(&src) { disk.at("obrovsky") } else { here.at("obrovsky") };
            let _ = fs::remove_file(disk.at("obrovsky"));
            fs::File::create(f).unwrap().set_len(400 << 20).unwrap();
            let q = Queue::new(HWND::default(), 0);
            q.add(Job::into_dir(What::Copy, &[src], &dst));
            while q.view().now.is_none_or(|p| p.bytes < 1 << 20) {
                std::thread::sleep(Duration::from_millis(1));
            }
            q.stop();
            let from = Instant::now();
            let d = loop {
                match q.done().pop() {
                    Some(d) => break d,
                    None => std::thread::sleep(Duration::from_millis(1)),
                }
            };
            assert!(d.stopped && from.elapsed() < Duration::from_secs(5), "{:?}", from.elapsed());
            assert!(clean(disk) && clean(&here), "{:?} {:?}", disk.all(), here.all());
        }

        // Mazanie nejde cez odkaz a čo tam nie je, to povie.
        let (d, q) = run(Job::remove(What::Erase, &[far.join("a"), far.join("hore")]), &[]);
        assert_eq!((d.count, q.len(), disk.at("a").exists(), disk.at("hore").exists()), (2, 0, false, false), "{q:?}");
        assert_eq!(disk.get("ciel odkazu/nemazat").as_deref(), Some("x"));
        let (d, q) = run(Job::remove(What::Erase, &[far.join("nie je")]), &[(Answer::Skip, false)]);
        assert!(d.count == 0 && matches!(&q[..], [Question::Trouble { why, .. }] if !why.is_empty()));
        assert!(clean(disk) && clean(&here));
    }

    /// `cargo build`, potom `cargo test pc_ftp_and_sftp -- --ignored --nocapture`. Treba Python a Git for Windows.
    #[test]
    #[ignore]
    fn pc_ftp_and_sftp() {
        let keep = Temp::new("server-kluce");
        let known = keep.at("known hosts");
        let exe = std::env::current_exe().unwrap();
        let exe = exe.ancestors().map(|p| p.join("ostro.exe")).find(|p| p.is_file()).expect("najprv cargo build");
        unsafe {
            std::env::set_var("APPDATA", &keep.0);
            // Cesta s medzerou a diakritikou, takú môže mať aj meno používateľa.
            let odd = keep.at("č medzera");
            fs::create_dir(&odd).unwrap();
            fs::hard_link(&exe, odd.join("ostro.exe"))
                .or_else(|_| fs::copy(&exe, odd.join("ostro.exe")).map(|_| ()))
                .unwrap();
            std::env::set_var("OSTRO_ASKPASS_TEST", odd.join("ostro.exe"));
            let file = known.to_string_lossy().replace('\\', "/");
            std::env::set_var(
                "OSTRO_SSH_TEST",
                format!("-F none -oUserKnownHostsFile=\"\\\"{file}\\\"\" -oGlobalKnownHostsFile=none"),
            );
        }
        remote::on_ask(|p| {
            ASKED.lock().unwrap().push(p.title);
            if let Some(Some(a)) = SAY.lock().unwrap().pop() {
                p.reply.send(a.into()).unwrap();
            }
        });
        let certs = keep.0.to_str().unwrap().to_string();
        let (wrong, first, change) = ("Heslo nesedí", "Server chce heslo", "Certifikát servera sa nedá overiť");
        for (scheme, opts, exact) in [
            ("ftp", &["reuse"][..], true),
            ("ftps", &["implicit"], true),
            ("ftp", &["plain", "old"], false),
            ("ftp", &["dos"], false),
        ] {
            println!("{scheme} {opts:?}");
            let disk = Temp::new("server-disk");
            let args = [&[disk.0.to_str().unwrap(), "skusac", "taj né", &certs], opts].concat();
            let s = Py::new("ftp_server.py", &args, &disk.0);
            let far = url(&format!("{scheme}://skusac@127.0.0.1:{}/", s.1));
            let consent = if opts.contains(&"plain") { "Server nevie šifrovať" } else { change };
            // Odmietnutie skončí bez hesla, zlé heslo sa pýta znova a dobré si pamätá.
            asked(&[None]);
            assert!(remote::list(&far).is_err());
            assert_eq!(asked(&[Some("áno"), Some("zle"), Some("taj né")]), [consent]);
            remote::list(&far).unwrap();
            assert_eq!(asked(&[]), [consent, first, wrong]);
            scene(&far, &disk, exact, !opts.contains(&"dos"));
            remote::forget();
            assert!(remote::list(&far).is_ok() && asked(&[]).is_empty());
            if opts.contains(&"reuse") {
                // Odrezaný prenos sa nesmie tváriť ako celý, hoci server hlási, že je hotovo.
                let port = format!("port={}", s.1);
                drop(s);
                remote::forget();
                let s = Py::new("ftp_server.py", &[&args[..4], &["cut", &*port]].concat(), &disk.0);
                assert!(remote::list(&far).is_err());
                drop(s);
                // Ten istý server zrazu nešifruje: varuje a heslo si pýta znova.
                let _s = Py::new("ftp_server.py", &[&args[..4], &["plain", &*port]].concat(), &disk.0);
                asked(&[Some("áno"), Some("taj né")]);
                remote::list(&far).unwrap();
                assert_eq!(asked(&[]), ["Server prestal šifrovať", first]);
                remote::forget();
            }
        }

        println!("sftp");
        let disk = Temp::new("server-disk");
        let s = Py::new("ssh_server.py", &[&certs, "skusac", "taj né"], &disk.0);
        let site = format!("sftp://skusac@127.0.0.1:{}", s.1);
        asked(&[None]);
        assert_eq!(remote::list(&url(&site)).err().unwrap().to_string(), tr("Pripojenie je zrušené"));
        assert_eq!(asked(&[Some("áno"), Some("zle"), Some("taj né")]), ["Neznámy server"]);
        disk.put("doma", "");
        assert_eq!(names(&url(&site)), ["doma"]);
        assert_eq!(asked(&[]), ["Neznámy server", first, wrong]);
        scene(&url(&site), &disk, true, true);
        let root = disk.0.to_string_lossy().replace('\\', "/").replacen("C:", "/c", 1);
        assert!(names(&url(&format!("{site}{root}"))).contains(&"doma".into()));
        remote::forget();
        remote::list(&url(&site)).unwrap();
        assert_eq!(asked(&[]), Vec::<String>::new());

        // Iný kľúč servera pripojenie zastaví, neponúkne sa ani heslo.
        let port = s.1.to_string();
        drop(s);
        remote::forget();
        fs::remove_file(keep.at("server.pem")).unwrap();
        fs::remove_file(keep.at("server.pem.pub")).unwrap();
        let _s = Py::new("ssh_server.py", &[&certs, "skusac", "taj né", &port], &disk.0);
        let e = remote::list(&url(&site)).err().unwrap().to_string();
        assert!(e.contains("known_hosts") && asked(&[]).is_empty(), "{e}");
    }
}
