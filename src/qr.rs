//! QR kód jednej veľkosti: verzia 4 s úrovňou opráv M, zmestí sa 62 bajtov. Adrese pre mobil to stačí.

pub const SIDE: usize = 33;
const DATA: usize = 64;
const BLOCK: usize = 32;
const ECC: usize = 18;

/// Riadky štvorčekov, `true` je tmavý. `None`, ak je text pridlhý.
pub type Code = [[bool; SIDE]; SIDE];

pub fn encode(text: &str) -> Option<Code> {
    let words = codewords(text.as_bytes())?;
    let mut m = [[false; SIDE]; SIDE];
    // Miesta, kam dáta nepatria.
    let mut taken = [[false; SIDE]; SIDE];
    let mut set = |x: usize, y: usize, on: bool| {
        m[y][x] = on;
        taken[y][x] = true;
    };

    for i in 0..SIDE {
        set(6, i, i % 2 == 0);
        set(i, 6, i % 2 == 0);
    }
    // Tri veľké značky v rohoch aj so svetlým okrajom.
    for (cx, cy) in [(3, 3), (SIDE as i32 - 4, 3), (3, SIDE as i32 - 4)] {
        for dy in -4i32..=4 {
            for dx in -4i32..=4 {
                let (x, y) = (cx + dx, cy + dy);
                if (0..SIDE as i32).contains(&x) && (0..SIDE as i32).contains(&y) {
                    let d = dx.abs().max(dy.abs());
                    set(x as usize, y as usize, d != 2 && d != 4);
                }
            }
        }
    }
    for dy in -2i32..=2 {
        for dx in -2i32..=2 {
            set((26 + dx) as usize, (26 + dy) as usize, dx.abs().max(dy.abs()) != 1);
        }
    }
    // Popis kódu pre úroveň M a masku 0, zapisuje sa dvakrát.
    let bit = |i: usize| 0x5412 >> i & 1 == 1;
    for i in 0..15 {
        match i {
            0..6 => set(8, i, bit(i)),
            6 | 7 => set(8, i + 1, bit(i)),
            8 => set(7, 8, bit(i)),
            _ => set(14 - i, 8, bit(i)),
        }
        if i < 8 { set(SIDE - 1 - i, 8, bit(i)) } else { set(8, SIDE - 15 + i, bit(i)) }
    }
    set(8, SIDE - 8, true);

    // Dáta idú po dvojiciach stĺpcov sprava, striedavo hore a dole.
    let mut bits = words.iter().flat_map(|w| (0..8).rev().map(move |i| w >> i & 1 == 1));
    for (n, right) in [32, 30, 28, 26, 24, 22, 20, 18, 16, 14, 12, 10, 8, 5, 3, 1].into_iter().enumerate() {
        for i in 0..SIDE {
            let y = if n % 2 == 0 { SIDE - 1 - i } else { i };
            for x in [right, right - 1] {
                if !taken[y][x] {
                    m[y][x] = bits.next().unwrap_or(false) ^ ((x + y) % 2 == 0);
                }
            }
        }
    }
    Some(m)
}

/// Dáta v dvoch prepletených blokoch, za nimi ich opravné bajty.
fn codewords(text: &[u8]) -> Option<Vec<u8>> {
    if text.len() > DATA - 2 {
        return None;
    }
    // 4 bity druh (bajty), 8 bitov dĺžka, dáta a 4 bity koniec: všetko je posunuté o pol bajtu.
    let mut half = vec![4, text.len() as u8 >> 4, text.len() as u8 & 15];
    half.extend(text.iter().flat_map(|b| [b >> 4, b & 15]));
    half.push(0);
    let mut data: Vec<u8> = half.as_chunks::<2>().0.iter().map(|h| h[0] << 4 | h[1]).collect();
    data.extend([0xec, 0x11].into_iter().cycle().take(DATA - data.len()));

    let blocks: Vec<_> = data.chunks(BLOCK).collect();
    let ecc: Vec<_> = blocks.iter().map(|b| remainder(b)).collect();
    let mut out = Vec::new();
    (0..BLOCK).for_each(|i| out.extend(blocks.iter().map(|b| b[i])));
    (0..ECC).for_each(|i| out.extend(ecc.iter().map(|e| e[i])));
    Some(out)
}

/// Násobenie v telese GF(256), ktoré používa QR.
fn mul(x: u8, y: u8) -> u8 {
    (0..8).rev().fold(0, |z: u8, i| (z << 1) ^ ((z >> 7) * 0x1d) ^ ((y >> i & 1) * x))
}

/// Opravné bajty podľa Reeda a Solomona.
fn remainder(data: &[u8]) -> [u8; ECC] {
    let mut div = [0u8; ECC];
    div[ECC - 1] = 1;
    let mut root = 1;
    for _ in 0..ECC {
        for j in 0..ECC {
            div[j] = mul(div[j], root) ^ div.get(j + 1).copied().unwrap_or(0);
        }
        root = mul(root, 2);
    }
    let mut out = [0u8; ECC];
    for b in data {
        let k = b ^ out[0];
        out.rotate_left(1);
        out[ECC - 1] = 0;
        for (o, d) in out.iter_mut().zip(div) {
            *o ^= mul(d, k);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_divide_by_generator() {
        let w = codewords(b"http://192.168.1.10:47800/0123456789abcdef0123456789abcdef").unwrap();
        assert_eq!(w.len(), 100);
        // Bezchybný blok má pre každý koreň generátora hodnotu 0.
        for b in 0..2 {
            for r in 0..ECC {
                let root = (0..r).fold(1, |x, _| mul(x, 2));
                assert_eq!(w.iter().skip(b).step_by(2).fold(0, |s, c| mul(s, root) ^ c), 0);
            }
        }
    }

    #[test]
    fn fits_the_longest_address() {
        assert!(encode(&"a".repeat(62)).is_some() && encode(&"a".repeat(63)).is_none());
    }
}
