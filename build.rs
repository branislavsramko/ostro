//! Vloží do exe ikonu pre Prieskumníka. Súbor `.res` sa skladá ručne, netreba naň Windows SDK.

fn entry(out: &mut Vec<u8>, kind: u16, id: u16, data: &[u8]) {
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(32u32.to_le_bytes());
    for v in [0xffff, kind, 0xffff, id, 0, 0, 0x1010, 0, 0, 0, 0, 0] {
        out.extend(v.to_le_bytes());
    }
    out.extend(data);
    out.resize(out.len().next_multiple_of(4), 0);
}

fn main() {
    let mut res = Vec::new();
    entry(&mut res, 0, 0, &[]);
    let mut id = 0;
    // Prvá skupina je ikona programu, druhá (index 1 v odkaze) patrí správcovi súborov.
    for (group_id, file) in [(1, "assets/app.ico"), (2, "assets/files.ico")] {
        println!("cargo:rerun-if-changed={file}");
        let ico = std::fs::read(file).unwrap();
        // Skupina má rovnakú hlavičku ako .ico, iba namiesto miesta v súbore je číslo obrázka.
        let mut group = ico[..6].to_vec();
        for i in 0..ico[4] as usize {
            let e = &ico[6 + 16 * i..][..16];
            let at = |o: usize| u32::from_le_bytes(e[o..o + 4].try_into().unwrap()) as usize;
            id += 1;
            entry(&mut res, 3, id, &ico[at(12)..at(12) + at(8)]);
            group.extend(&e[..12]);
            group.extend(id.to_le_bytes());
        }
        entry(&mut res, 14, group_id, &group);
    }
    let path = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("ikona.res");
    std::fs::write(&path, res).unwrap();
    println!("cargo:rustc-link-arg-bins={}", path.display());
}
