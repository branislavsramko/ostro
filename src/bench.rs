//! Merania rýchlosti správcu súborov oproti enginu Prieskumníka (`IFileOperation`, shell). Všetko v `%TEMP%\ostro-bench`.
//! `cargo test --release bench_ -- --ignored --nocapture --test-threads=1`
//! Dáta sa vytvoria raz a ostávajú na ďalšie behy; zmaže ich `bench_zz_clean`.

use crate::find::{Find, Query, View};
use crate::jobs::{Job, Queue, What};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::HWND,
    System::{Com::*, Ole::OleInitialize},
    UI::Shell::*,
};
use windows::core::HSTRING;

fn root() -> PathBuf {
    let d = std::env::temp_dir().join("ostro-bench");
    fs::create_dir_all(&d).unwrap();
    d
}

/// 20 000 malých súborov (spolu asi 150 MB) v 200 priečinkoch po 100.
fn tree() -> PathBuf {
    let d = root().join("tree");
    if !d.join("done").exists() {
        let data = vec![b'x'; 64 << 10];
        for i in 0..200 {
            let sub = d.join(format!("dir{i:03}"));
            fs::create_dir_all(&sub).unwrap();
            for j in 0..100 {
                // 512 B až 32 kB, priemer asi 7,7 kB
                fs::write(sub.join(format!("file{i:03}-{j:03}.txt")), &data[..512 << (j % 7)]).unwrap();
            }
        }
        fs::write(d.join("done"), "").unwrap();
    }
    d
}

/// Štyri súbory po 256 MB.
fn big() -> PathBuf {
    let d = root().join("big");
    if !d.join("done").exists() {
        fs::create_dir_all(&d).unwrap();
        for i in 0..4u8 {
            fs::write(d.join(format!("big{i}.bin")), noise(256 << 20, i as u64)).unwrap();
        }
        fs::write(d.join("done"), "").unwrap();
    }
    d
}

fn noise(n: usize, seed: u64) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut out = vec![0; n];
    for c in out.chunks_mut(8) {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        c.copy_from_slice(&x.to_le_bytes()[..c.len()]);
    }
    out
}

/// ZIP so stromom (10 000 súborov) a ZIP s dvoma veľkými.
fn zips() -> (PathBuf, PathBuf) {
    let (small, large) = (root().join("small.zip"), root().join("large.zip"));
    if !small.exists() || !large.exists() {
        let src = root().join("zipsrc");
        let data = noise(16 << 10, 7);
        for i in 0..100 {
            let sub = src.join(format!("pkg{i:03}"));
            fs::create_dir_all(&sub).unwrap();
            for j in 0..100 {
                let text = format!("// {i} {j}\n").repeat(20 + j * 3);
                let mut b = text.into_bytes();
                b.extend_from_slice(&data[..j * 7]);
                fs::write(sub.join(format!("f{j:03}.rs")), b).unwrap();
            }
        }
        run(Job::into_dir(What::Pack, &[], &root()), "");
        run(Job { what: What::Pack, pairs: vec![(src.clone(), small.clone())], undo: false, seen: vec![] }, "");
        let l = root().join("zipbig");
        fs::create_dir_all(&l).unwrap();
        for i in 0..2u64 {
            let mut b = noise(32 << 20, 100 + i);
            // Napoly stlačiteľné, ako bežné dáta.
            b.iter_mut().for_each(|x| *x &= 0x0f);
            fs::write(l.join(format!("v{i}.bin")), b.repeat(8)).unwrap();
        }
        run(Job { what: What::Pack, pairs: vec![(l.clone(), large.clone())], undo: false, seen: vec![] }, "");
        fs::remove_dir_all(src).unwrap();
        fs::remove_dir_all(l).unwrap();
    }
    (small, large)
}

/// Spustí úlohu vo fronte a vráti čas v sekundách. `label` prázdny = nič nevypisovať.
fn run(job: Job, label: &str) -> (f64, Option<Job>) {
    let q = Queue::new(HWND::default(), 0);
    let t = Instant::now();
    q.add(job);
    while q.busy() {
        assert!(q.view().ask.is_none(), "otázka: {:?}", q.view().ask);
        std::thread::sleep(Duration::from_millis(1));
    }
    let s = t.elapsed().as_secs_f64();
    let done = q.done().pop().unwrap();
    assert!(!done.stopped && done.skipped == 0 && done.no_bin.is_empty(), "preskočené {}", done.skipped);
    if !label.is_empty() {
        println!("BENCH {label:32} {s:8.3} s");
    }
    (s, done.back)
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap().flatten() {
        let t = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_tree(&e.path(), &t);
        } else {
            fs::copy(e.path(), t).unwrap();
        }
    }
}

fn fresh(name: &str) -> PathBuf {
    let d = root().join(name);
    if d.exists() {
        fs::remove_dir_all(&d).unwrap();
    }
    d
}

/// Čerstvá kópia stromu, na ktorú sa potom siaha. Po zápise sa chvíľu počká, nech disk dopíše.
fn victim(name: &str) -> PathBuf {
    let d = fresh(name);
    copy_tree(&tree(), &d);
    settle();
    d
}

fn settle() {
    std::thread::sleep(Duration::from_secs(3));
}

// --- Prieskumník ---

fn item(p: &Path) -> IShellItem {
    unsafe { SHCreateItemFromParsingName(&HSTRING::from(crate::shell::plain(p).as_path()), None).unwrap() }
}

/// To, čo robí Prieskumník, bez okna s priebehom (jeho kreslenie by ho ešte spomalilo).
fn explorer(label: &str, flags: FILEOPERATION_FLAGS, fill: impl Fn(&IFileOperation)) -> f64 {
    unsafe {
        let _ = OleInitialize(None);
        let t = Instant::now();
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL).unwrap();
        op.SetOperationFlags(flags | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI | FOF_NOCONFIRMMKDIR).unwrap();
        fill(&op);
        op.PerformOperations().unwrap();
        assert!(!op.GetAnyOperationsAborted().unwrap().as_bool());
        let s = t.elapsed().as_secs_f64();
        println!("BENCH {label:32} {s:8.3} s");
        s
    }
}

fn children(p: &Path) -> Vec<IShellItem> {
    unsafe {
        let all: IEnumShellItems = item(p).BindToHandler(None, &BHID_EnumItems).unwrap();
        let mut out = Vec::new();
        loop {
            let mut one = [None];
            let mut n = 0;
            all.Next(&mut one, Some(&mut n)).unwrap();
            match one[0].take() {
                Some(i) if n == 1 => out.push(i),
                _ => return out,
            }
        }
    }
}

#[test]
#[ignore]
fn bench_delete() {
    for _ in 0..3 {
        let d = victim("del");
        run(Job::remove(What::Erase, &[d]), "mazanie trvale Ostro");
        let d = victim("del");
        explorer("mazanie trvale Prieskumnik", Default::default(), |op| unsafe {
            op.DeleteItem(&item(&d), None).unwrap()
        });
        assert!(!d.exists());
        // Kôš: hneď sa vráti, v Koši po teste nič neostane.
        let d = victim("del");
        let (_, back) = run(Job::remove(What::Bin, std::slice::from_ref(&d)), "do Kosa Ostro (priecinok)");
        run(back.unwrap(), "vratenie z Kosa Ostro");
        let many: Vec<PathBuf> = (0..200).map(|i| d.join(format!("dir{i:03}"))).collect();
        let (_, back) = run(Job::remove(What::Bin, &many), "do Kosa Ostro (200 poloziek)");
        run(back.unwrap(), "");
        fs::remove_dir_all(d).unwrap();
    }
}

#[test]
#[ignore]
fn bench_unpack() {
    let (small, large) = zips();
    for _ in 0..3 {
        for (zip, what) in [(&small, "10k suborov"), (&large, "2x256 MB")] {
            let out = fresh("unz");
            fs::create_dir_all(&out).unwrap();
            settle();
            let inner = zip.join(if zip == &small { "zipsrc" } else { "zipbig" });
            let job = Job { what: What::Unpack, pairs: vec![(inner, out.join("x"))], undo: false, seen: vec![] };
            run(job, &format!("rozbalenie {what} Ostro"));
            let out = fresh("unz");
            fs::create_dir_all(&out).unwrap();
            settle();
            explorer(&format!("rozbalenie {what} Prieskumnik"), Default::default(), |op| {
                for c in children(zip) {
                    unsafe { op.CopyItem(&c, &item(&out), None, None).unwrap() };
                }
            });
        }
    }
    fresh("unz");
}

#[test]
#[ignore]
fn bench_copy_move() {
    let (tree, big) = (tree(), big());
    for _ in 0..3 {
        for (src, what) in [(&tree, "20k malych"), (&big, "1 GB")] {
            let out = fresh("copy");
            fs::create_dir_all(&out).unwrap();
            settle();
            run(Job::into_dir(What::Copy, std::slice::from_ref(src), &out), &format!("kopirovanie {what} Ostro"));
            let out2 = fresh("copy2");
            fs::create_dir_all(&out2).unwrap();
            settle();
            explorer(&format!("kopirovanie {what} Prieskumnik"), Default::default(), |op| unsafe {
                op.CopyItem(&item(src), &item(&out2), None, None).unwrap()
            });
            // Presun v rámci disku: celý priečinok naraz, a jeho obsah do priečinka, kde už niečo je.
            let a = out.join(src.file_name().unwrap());
            let to = fresh("moved");
            fs::create_dir_all(&to).unwrap();
            run(Job::into_dir(What::Move, &[a], &to), &format!("presun {what} Ostro"));
            let b = out2.join(src.file_name().unwrap());
            let to2 = fresh("moved2");
            fs::create_dir_all(&to2).unwrap();
            explorer(&format!("presun {what} Prieskumnik"), Default::default(), |op| unsafe {
                op.MoveItem(&item(&b), &item(&to2), None, None).unwrap()
            });
            // Do priečinka s rovnakým menom: spájanie, každá položka sa premenuje zvlášť.
            let merge = fresh("merge");
            let inside = merge.join(src.file_name().unwrap());
            for e in fs::read_dir(src).unwrap().flatten().filter(|e| e.file_type().unwrap().is_dir()) {
                fs::create_dir_all(inside.join(e.file_name())).unwrap();
            }
            fs::create_dir_all(&inside).unwrap();
            settle();
            run(
                Job::into_dir(What::Move, &[to.join(src.file_name().unwrap())], &merge),
                &format!("spojenie {what} Ostro"),
            );
            let merge2 = fresh("merge2");
            let inside = merge2.join(src.file_name().unwrap());
            fs::create_dir_all(&inside).unwrap();
            for e in fs::read_dir(src).unwrap().flatten().filter(|e| e.file_type().unwrap().is_dir()) {
                fs::create_dir_all(inside.join(e.file_name())).unwrap();
            }
            settle();
            explorer(&format!("spojenie {what} Prieskumnik"), Default::default(), |op| unsafe {
                op.MoveItem(&item(&to2.join(src.file_name().unwrap())), &item(&merge2), None, None).unwrap()
            });
        }
    }
    for d in ["copy", "copy2", "moved", "moved2", "merge", "merge2"] {
        fresh(d);
    }
}

/// Priečinok so 100 000 prázdnymi súbormi.
fn flat() -> PathBuf {
    let d = root().join("flat");
    if !d.join("done").exists() {
        fs::create_dir_all(&d).unwrap();
        for i in 0..100_000 {
            fs::File::create(d.join(format!("item-{i:06}.dat"))).unwrap();
        }
        fs::write(d.join("done"), "").unwrap();
    }
    d
}

fn search(dir: &Path, name: &str, text: &str) -> (f64, usize) {
    let mut f = Find::new(Query { name: name.into(), text: text.into(), ..Default::default() }).unwrap();
    let t = Instant::now();
    let h = f.start(dir, View { sort: crate::browse::SORT, hidden: true, filter: String::new(), mask: String::new() });
    h.run(std::thread::available_parallelism().map_or(4, |n| n.get()).min(8));
    let s = t.elapsed().as_secs_f64();
    (s, h.rows.lock().unwrap().len())
}

#[test]
#[ignore]
fn bench_search() {
    let tree = tree();
    let win = crate::apps::system_dir();
    for _ in 0..3 {
        for (dir, name, text, what) in [
            (&tree, "file123-*", "", "nazov v 20k"),
            (&tree, "*", "nenajde-sa", "obsah v 20k"),
            (&win, "*.dll", "", "*.dll v System32"),
        ] {
            let (s, n) = search(dir, name, text);
            println!("BENCH {:32} {s:8.3} s  ({n} najdenych)", format!("hladanie {what} Ostro"));
        }
        // Referencia: shell prechod priečinkov, to robí Prieskumník mimo indexovaných miest.
        for (dir, name, what) in [(&tree, "file123-*", "nazov v 20k"), (&win, "*.dll", "*.dll v System32")] {
            let t = Instant::now();
            let out = std::process::Command::new("cmd")
                .args(["/c", "dir", "/s", "/b", "/a"])
                .arg(crate::shell::plain(&dir.join(name)))
                .output()
                .unwrap();
            let n = out.stdout.iter().filter(|b| **b == b'\n').count();
            println!(
                "BENCH {:32} {:8.3} s  ({n} najdenych)",
                format!("hladanie {what} dir /s"),
                t.elapsed().as_secs_f64()
            );
        }
    }
}

#[test]
#[ignore]
fn bench_open() {
    let d = flat();
    for _ in 0..3 {
        let t = Instant::now();
        let rows = crate::browse::read(&d).unwrap();
        let read = t.elapsed().as_secs_f64();
        let order = crate::browse::order(&rows, crate::browse::SORT, false, "", "");
        println!(
            "BENCH {:32} {:8.3} s  ({} riadkov, z toho citanie {read:.3})",
            "otvorenie 100k Ostro",
            t.elapsed().as_secs_f64(),
            order.len()
        );
        unsafe {
            let _ = OleInitialize(None);
        }
        let t = Instant::now();
        let mut n = 0;
        for i in children(&d) {
            unsafe { CoTaskMemFree(Some(i.GetDisplayName(SIGDN_NORMALDISPLAY).unwrap().0.cast())) };
            n += 1;
        }
        println!("BENCH {:32} {:8.3} s  ({n} riadkov)", "otvorenie 100k shell", t.elapsed().as_secs_f64());
    }
}

#[test]
#[ignore]
fn bench_zz_clean() {
    fs::remove_dir_all(root()).unwrap();
}

/// Zmaže z Koša iba to, čo tam dali tieto merania: záznam `$I` nesie pôvodnú cestu.
fn purge_bin() {
    let drive = root().components().next().unwrap().as_os_str().to_string_lossy().into_owned();
    let mine = crate::shell::plain(&root()).to_string_lossy().to_lowercase() + "\\";
    let mut n = 0;
    for user in fs::read_dir(format!("{drive}\\$Recycle.Bin")).unwrap().flatten() {
        for e in fs::read_dir(user.path()).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(rest) = name.strip_prefix("$I") else { continue };
            let Ok(b) = fs::read(e.path()) else { continue };
            // Verzia 2: 8 verzia, 8 veľkosť, 8 čas, 4 dĺžka, cesta v UTF-16.
            if b.len() < 28 || b[0] != 2 {
                continue;
            }
            let wide: Vec<u16> =
                b[28..].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).take_while(|c| *c != 0).collect();
            if !String::from_utf16_lossy(&wide).to_lowercase().starts_with(&mine) {
                continue;
            }
            let real = e.path().with_file_name(format!("$R{rest}"));
            if real.is_dir() {
                fs::remove_dir_all(&real).unwrap()
            } else {
                let _ = fs::remove_file(&real);
            }
            fs::remove_file(e.path()).unwrap();
            n += 1;
        }
    }
    println!("BENCH z Kosa upratane: {n}");
}

#[test]
#[ignore]
fn bench_erase() {
    for _ in 0..5 {
        let d = victim("del");
        run(Job::remove(What::Erase, &[d]), "mazanie trvale Ostro");
    }
}

/// Kôš po položkách: 50 priečinkov, hneď upratané.
#[test]
#[ignore]
fn bench_bin_folders() {
    let d = fresh("bin");
    fs::create_dir_all(&d).unwrap();
    let items: Vec<PathBuf> = (0..50)
        .map(|i| {
            let p = d.join(format!("p{i:02}"));
            fs::create_dir(&p).unwrap();
            fs::write(p.join("f"), "x").unwrap();
            p
        })
        .collect();
    settle();
    explorer("do Kosa 50 priecinkov Prieskumnik", FOF_ALLOWUNDO, |op| unsafe {
        items.iter().for_each(|p| op.DeleteItem(&item(p), None).unwrap());
    });
    purge_bin();
    fs::remove_dir_all(d).unwrap();
}

/// Veľký skutočný strom, iba čítanie.
#[test]
#[ignore]
fn bench_search_windows() {
    let win = PathBuf::from(std::env::var("SystemRoot").unwrap());
    search(&win, "*.dll", "");
    for _ in 0..5 {
        let (s, n) = search(&win, "*.dll", "");
        println!("BENCH {:32} {s:8.3} s  ({n} najdenych)", "hladanie *.dll vo Windows Ostro");
    }
    for _ in 0..2 {
        let t = Instant::now();
        let out = std::process::Command::new("cmd")
            .args(["/c", "dir", "/s", "/b", "/a"])
            .arg(win.join("*.dll"))
            .output()
            .unwrap();
        let n = out.stdout.iter().filter(|b| **b == b'\n').count();
        println!(
            "BENCH {:32} {:8.3} s  ({n} najdenych)",
            "hladanie *.dll vo Windows dir /s",
            t.elapsed().as_secs_f64()
        );
    }
}

/// Spojenie priečinkov: 20 000 súborov do rovnakej štruktúry.
#[test]
#[ignore]
fn bench_merge() {
    for _ in 0..3 {
        let from = victim("moved");
        let merge = fresh("merge");
        for i in 0..200 {
            fs::create_dir_all(merge.join("moved").join(format!("dir{i:03}"))).unwrap();
        }
        settle();
        let (_, back) = run(Job::into_dir(What::Move, &[from], &merge), "spojenie 20k malych Ostro");
        run(back.unwrap(), "vratenie spojenia Ostro");
    }
    fresh("moved");
    fresh("merge");
}
