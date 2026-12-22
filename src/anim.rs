/// Potiahnutie dvoma prstami do strany. Touchpad pošle veľa malých krokov a po zdvihnutí prstov ešte dobieha.
/// Jedno potiahnutie prepne najviac raz, nech je akokoľvek dlhé. Ďalšie sa začne, keď sa prsty zdvihnú a znova položia,
/// a kde sa dotyk zistiť nedá, keď kroky na chvíľu prestanú. Časy sú v milisekundách z `GetMessageTime`.
#[derive(Default)]
pub struct Swipe {
    sum: f32,
    /// Posledný krok, posledné hlásenie prstov a kedy sa prsty položili.
    at: u32,
    touch: u32,
    down: u32,
    done: bool,
}

impl Swipe {
    /// 120 je jeden zub kolieska.
    const FAR: f32 = 80.0;
    const PAUSE: u32 = 100;
    /// Prsty na touchpade sa hlásia aspoň každých 16 ms, zdvihnutie je dlhšia medzera.
    const LIFT: u32 = 60;
    /// Tak dlho po položení prstov ešte môžu prísť kroky, ktoré dobiehali z minulého ťahu.
    const LATE: u32 = 40;

    /// Touchpad hlási prsty.
    pub fn touch(&mut self, now: u32) {
        if now.wrapping_sub(self.touch) > Self::LIFT {
            (self.sum, self.done, self.down) = (0.0, false, now);
        }
        self.touch = now;
    }

    /// Vráti 1 alebo -1, keď sa má prepnúť.
    pub fn feed(&mut self, d: f32, now: u32) -> isize {
        let since = |t: u32| now.wrapping_sub(t);
        if since(self.at) > Self::PAUSE && since(self.touch) > Self::PAUSE {
            (self.sum, self.done) = (0.0, false);
        }
        self.at = now;
        if since(self.down) < Self::LATE {
            return 0;
        }
        if d * self.sum < 0.0 {
            self.sum = 0.0;
        }
        self.sum += d;
        if self.done || self.sum.abs() < Self::FAR {
            return 0;
        }
        self.done = true;
        self.sum.signum() as isize
    }

    /// Prsty idú zvislo, malý pohyb do strany sa neráta.
    pub fn vertical(&mut self, now: u32) {
        self.feed(0.0, now);
        self.sum = 0.0;
    }
}

/// Tlmená pružina: `response` je čas kmitu v sekundách, `damping` 1.0 = bez prekmitu.
#[derive(Clone, Copy)]
pub struct Spring {
    pub x: f32,
    v: f32,
    pub target: f32,
    response: f32,
    damping: f32,
}

impl Spring {
    pub fn new(x: f32, response: f32, damping: f32) -> Self {
        Self { x, v: 0.0, target: x, response, damping }
    }

    pub fn tune(&mut self, response: f32, damping: f32) {
        self.response = response;
        self.damping = damping;
    }

    pub fn snap(&mut self, x: f32) {
        (self.x, self.v, self.target) = (x, 0.0, x);
    }

    pub fn step(&mut self, dt: f32) {
        let w = std::f32::consts::TAU / self.response;
        let n = (dt / 0.002).ceil().max(1.0);
        let h = dt / n;
        for _ in 0..n as u32 {
            self.v += (w * w * (self.target - self.x) - 2.0 * self.damping * w * self.v) * h;
            self.x += self.v * h;
        }
        if !self.moving() {
            self.snap(self.target);
        }
    }

    /// Prah je relatívny, aby rovnako fungoval pre pixely aj pre rozsah 0..1.
    pub fn moving(&self) -> bool {
        let eps = self.target.abs().max(1.0) * 0.001;
        (self.x - self.target).abs() > eps || self.v.abs() > eps * 10.0
    }
}

pub fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_swipe_is_one_step() {
        let mut s = Swipe::default();
        // Čas správ pretečie po 49 dňoch behu Windows.
        let mut ms = u32::MAX - 500;
        let mut go = |s: &mut Swipe, steps: &[f32], gap: u32| -> isize {
            ms = ms.wrapping_add(gap);
            steps
                .iter()
                .map(|d| {
                    ms = ms.wrapping_add(10);
                    s.feed(*d, ms)
                })
                .sum()
        };
        let swipe: Vec<f32> =
            [4.0, 15.0, 30.0, 45.0, 60.0, 50.0].into_iter().chain((0..60).map(|i| 48.0 * 0.93f32.powi(i))).collect();
        let back: Vec<f32> = swipe.iter().map(|d| -d).collect();
        assert_eq!(go(&mut s, &swipe, 400), 1);
        // Dlhý ťah, ktorý uprostred zoslabne, znova zosilnie a na konci sa vráti, je stále jeden.
        assert_eq!(go(&mut s, &[&swipe[..], &swipe, &swipe, &back].concat(), 400), 1);
        assert_eq!(go(&mut s, &back, 120), -1);
        assert_eq!(go(&mut s, &back, 120), -1);
        // Drobný pohyb do strany pri posúvaní zoznamu neprepne.
        assert_eq!(go(&mut s, &[5.0, -4.0, 9.0, 12.0], 400), 0);
        // Koliesko, ktoré sa dá nakloniť.
        assert_eq!(go(&mut s, &[120.0], 400), 1);
    }

    #[test]
    fn lifted_fingers_start_a_new_swipe() {
        let (mut s, mut ms, mut steps) = (Swipe::default(), 10_000, 0);
        // Ťah prstami a hneď po ňom dobiehanie, do ktorého sa prsty položia znova.
        let mut go = |s: &mut Swipe, dir: f32, fingers: u32, coast: u32| {
            let before = steps;
            for i in 0..fingers + coast {
                ms += 10;
                if i < fingers {
                    s.touch(ms);
                }
                // Prvé kroky po položení prstov sú ešte zvyšok minulého ťahu opačným smerom.
                let d = if i < 3 { -60.0 * dir } else { [50.0, 5.0, 70.0][i as usize / 20 % 3] * dir };
                steps += s.feed(d, ms);
            }
            steps - before
        };
        for dir in [1.0, 1.0, -1.0, -1.0, 1.0] {
            assert_eq!(go(&mut s, dir, 15, 8), dir as isize);
        }
        // Dlhý ťah, ktorý sa zastaví, spomalí a znova zrýchli, je stále jeden.
        assert_eq!(go(&mut s, 1.0, 200, 100), 1);
    }

    #[test]
    fn spring_settles_and_stops() {
        for dt in [1.0 / 240.0, 1.0 / 60.0, 0.1] {
            let mut s = Spring::new(36.0, 0.38, 0.82);
            s.target = 225.0;
            let mut t = 0.0;
            while s.moving() && t < 3.0 {
                s.step(dt);
                t += dt;
            }
            assert!(t < 1.5, "dt {dt}: trvalo {t}s");
            assert_eq!(s.x, 225.0);
        }
    }
}
