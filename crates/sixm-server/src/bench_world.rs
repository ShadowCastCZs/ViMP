//! Benchmark world (`dev-insecure` only, removed by M7 load tests): entities
//! spread over a square and moving on circles, so AOI and bytes/s can be
//! measured with realistic spatial distribution. Server-side only; an entity
//! whose player sends inputs is moved by them instead.

/// Movement radius of each entity (metres).
const CIRCLE_M: f64 = 5.0;
/// One lap per this many seconds.
const LAP_S: f64 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BenchWorld {
    area_m: f64,
    tick_rate_hz: f64,
}

impl BenchWorld {
    pub fn new(area_m: f32, tick_rate_hz: u16) -> Self {
        Self {
            area_m: f64::from(area_m),
            tick_rate_hz: f64::from(tick_rate_hz.max(1)),
        }
    }

    /// Position of entity slot `index` at `tick`: a deterministic home in the
    /// square plus a point on its circle.
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    pub fn position(&self, index: u32, tick: u64) -> [f32; 3] {
        let h = splitmix(u64::from(index));
        let unit = |bits: u64| (bits & 0xFFFF_FFFF) as f64 / f64::from(u32::MAX) - 0.5;
        let home_x = unit(h) * self.area_m;
        let home_y = unit(h >> 32) * self.area_m;
        let phase = (h % 360) as f64 * std::f64::consts::PI / 180.0;
        let t = tick as f64 / self.tick_rate_hz;
        let angle = phase + t * std::f64::consts::TAU / LAP_S;
        // x/y horizontal, z up (as `sixm-movement`).
        [
            (home_x + CIRCLE_M * angle.cos()) as f32,
            (home_y + CIRCLE_M * angle.sin()) as f32,
            0.0,
        ]
    }
}

fn splitmix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_stay_in_area_and_move() {
        let w = BenchWorld::new(1000.0, 30);
        for i in 0..200 {
            let a = w.position(i, 0);
            let b = w.position(i, 30);
            assert!(a.iter().all(|c| c.is_finite() && c.abs() <= 505.0));
            assert_ne!(a, b);
            assert_eq!(a, w.position(i, 0), "deterministic");
        }
    }
}
