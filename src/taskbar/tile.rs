//! Ikona appky na rovnakom zaoblenom štvorci ako v návrhu Apple docku. Ikony rôznych tvarov tak vyzerajú ako sada.

/// Body sú BGRA s vynásobenou priehľadnosťou, `side` × `side`. Ikona, ktorá je sama štvorec, ho vyplní celý, ostatné
/// sedia v jeho strede na podklade. Ten je v tmavom režime (`night`) tmavý, iba pod takmer čiernou ikonou sivý;
/// vo svetlom je svetlý, iba pod veľmi svetlou ikonou tmavý.
pub fn tile(px: &[u8], side: usize, night: bool) -> Vec<u8> {
    let at = |x: usize, y: usize| &px[(y * side + x) * 4..][..4];
    // Obdĺžnik, v ktorom ikona naozaj je, lebo priesvitné okraje má každá iné.
    let (mut x0, mut y0, mut x1, mut y1) = (side, side, 0, 0);
    let (mut solid, mut light) = (0usize, 0.0f32);
    for y in 0..side {
        for x in 0..side {
            let p = at(x, y);
            if p[3] > 200 {
                (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1));
                solid += 1;
                light += (0.07 * p[0] as f32 + 0.72 * p[1] as f32 + 0.21 * p[2] as f32) / p[3] as f32;
            }
        }
    }
    if solid == 0 {
        return px.to_vec();
    }
    let (w, h) = ((x1 - x0) as f32, (y1 - y0) as f32);
    // Štvorec aj so zaoblenými rohmi pokrýva aspoň 90 % svojho obdĺžnika, kruh iba 79 %.
    let full = w.min(h) / w.max(h) > 0.95 && solid as f32 >= 0.9 * w * h;
    let light = light / solid as f32;
    // Modrá, zelená, červená.
    let (top, bottom): ([f32; 3], [f32; 3]) = match night {
        true if light < 0.12 => ([150.0, 140.0, 137.0], [112.0, 103.0, 100.0]),
        false if light <= 0.72 => ([255.0, 255.0, 255.0], [236.0, 227.0, 223.0]),
        _ => ([87.0, 77.0, 74.0], [34.0, 28.0, 27.0]),
    };
    let size = side as f32;
    // Koľko bodov ikony pripadá na bod štvorca.
    let step = w.max(h) / (size * if full { 1.0 } else { 0.7 });
    let sample = |u: f32, v: f32| -> [f32; 4] {
        let (u, v) = (u - 0.5, v - 0.5);
        let (fx, fy) = (u - u.floor(), v - v.floor());
        let mut out = [0.0; 4];
        for (dx, dy, k) in [(0, 0, (1.0 - fx) * (1.0 - fy)), (1, 0, fx * (1.0 - fy)), (0, 1, (1.0 - fx) * fy), (1, 1, fx * fy)] {
            let (x, y) = (u.floor() as isize + dx, v.floor() as isize + dy);
            if x >= x0 as isize && y >= y0 as isize && x < x1 as isize && y < y1 as isize {
                let p = at(x as usize, y as usize);
                (0..4).for_each(|i| out[i] += k * p[i] as f32);
            }
        }
        out
    };
    let (cx, cy) = (x0 as f32 + w / 2.0, y0 as f32 + h / 2.0);
    // Polomer rohu je štvrtina strany.
    let (half, radius) = (size / 2.0, size / 4.0);
    let mut out = vec![0u8; side * side * 4];
    for y in 0..side {
        for x in 0..side {
            let (dx, dy) = (x as f32 + 0.5 - half, y as f32 + 0.5 - half);
            let (qx, qy) = ((dx.abs() - half + radius).max(0.0), (dy.abs() - half + radius).max(0.0));
            let cover = (radius + 0.5 - qx.hypot(qy)).clamp(0.0, 1.0);
            let mut icon = [0.0; 4];
            for (ox, oy) in [(-0.25, -0.25), (0.25, -0.25), (-0.25, 0.25), (0.25, 0.25)] {
                let s = sample(cx + (dx + ox) * step, cy + (dy + oy) * step);
                (0..4).for_each(|i| icon[i] += s[i] / 4.0);
            }
            let down = (y as f32 + 0.5) / size;
            let under = |i: usize| if i == 3 { 255.0 } else { top[i] + (bottom[i] - top[i]) * down };
            let q = &mut out[(y * side + x) * 4..][..4];
            (0..4).for_each(|i| q[i] = ((icon[i] + under(i) * (1.0 - icon[3] / 255.0)) * cover).round() as u8);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draw(inside: impl Fn(f32, f32) -> bool, color: [u8; 4]) -> Vec<u8> {
        (0..64 * 64).flat_map(|i| if inside((i % 64) as f32 - 31.5, (i / 64) as f32 - 31.5) { color } else { [0; 4] }).collect()
    }

    #[test]
    fn square_icons_fill_the_tile_and_others_sit_on_it() {
        let red = [0, 0, 255, 255];
        let px = |t: &[u8], x: usize, y: usize| <[u8; 4]>::try_from(&t[(y * 64 + x) * 4..][..4]).unwrap();
        let square = tile(&draw(|x, y| x.abs() < 24.0 && y.abs() < 24.0, red), 64, false);
        assert_eq!((px(&square, 32, 2), px(&square, 0, 0)), (red, [0; 4]));
        let circle = tile(&draw(|x, y| x.hypot(y) < 24.0, red), 64, false);
        assert_eq!(px(&circle, 32, 32), red);
        assert!(px(&circle, 32, 2)[0] > 240 && px(&circle, 0, 0) == [0; 4]);
        // Biela ikona dostane tmavý podklad, aby ju bolo vidno.
        assert!(px(&tile(&draw(|x, y| x.hypot(y) < 24.0, [255; 4]), 64, false), 32, 2)[0] < 120);
        // V tmavom režime je tmavý aj pod farebnou ikonou, takmer čierna ostane na sivom.
        let dim = |color| px(&tile(&draw(|x, y| x.hypot(y) < 24.0, color), 64, true), 32, 2)[0];
        assert!(dim(red) < 120 && dim([0, 0, 0, 255]) > 120);
    }
}
