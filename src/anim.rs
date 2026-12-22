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
