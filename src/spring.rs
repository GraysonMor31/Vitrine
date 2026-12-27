//! A damped spring, the only animation primitive. No Windows calls.

/// Longest step integrated at once; larger steps are split so a stalled frame
/// cannot make the spring blow up.
const MAX_STEP: f32 = 1.0 / 240.0;

#[derive(Clone, Copy, Debug)]
pub struct Spring {
    pub value: f32,
    pub target: f32,
    velocity: f32,
    stiffness: f32,
    damping: f32,
}

impl Spring {
    pub fn new(value: f32, stiffness: f32, damping: f32) -> Self {
        Self { value, target: value, velocity: 0.0, stiffness, damping }
    }

    /// Advances by `dt` seconds. Returns `true` while still moving.
    pub fn step(&mut self, dt: f32) -> bool {
        let mut left = dt.clamp(0.0, 0.1);
        while left > 0.0 {
            let h = left.min(MAX_STEP);
            let force = (self.target - self.value) * self.stiffness - self.velocity * self.damping;
            self.velocity += force * h;
            self.value += self.velocity * h;
            left -= h;
        }
        if (self.target - self.value).abs() < 0.001 && self.velocity.abs() < 0.01 {
            self.value = self.target;
            self.velocity = 0.0;
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settles_on_target() {
        let mut spring = Spring::new(0.0, 320.0, 30.0);
        spring.target = 1.0;
        let mut frames = 0;
        while spring.step(1.0 / 60.0) {
            frames += 1;
            assert!(frames < 600, "spring never settled");
        }
        assert_eq!(spring.value, 1.0);
    }

    #[test]
    fn a_long_stall_stays_finite() {
        let mut spring = Spring::new(0.0, 320.0, 30.0);
        spring.target = 1.0;
        spring.step(30.0);
        assert!(spring.value.is_finite() && spring.value.abs() < 2.0);
    }
}
