//! Spatial grid for area-of-interest queries (ARCHITECTURE.md §4, M5).
//!
//! Rebuilt from all entity positions once per tick (O(n log n)); a query
//! visits only the 3 × 3 cells around the centre, so building every
//! session's view costs O(entities nearby) instead of O(all entities).
//! Cells are square in the horizontal plane (`x`/`y`, `z` is up) with a side
//! of at least the query radius, so the 3 × 3 block covers every point
//! within the radius; the exact (3D) distance is checked by the caller.

/// Entities sorted by cell; positions refer to the caller's slice.
#[derive(Debug, Clone, Default)]
pub struct SpatialGrid {
    cell_m: f64,
    /// (cell, index into the caller's slice), sorted.
    entries: Vec<((i64, i64), usize)>,
}

impl SpatialGrid {
    /// Smallest cell side, so a tiny radius cannot create absurd cell counts.
    pub const MIN_CELL_M: f64 = 1.0;

    /// Grid over `positions` for queries up to `radius_m`.
    pub fn build(positions: impl IntoIterator<Item = [f32; 3]>, radius_m: f32) -> Self {
        let cell_m = f64::from(radius_m).max(Self::MIN_CELL_M);
        let cell_m = if cell_m.is_finite() {
            cell_m
        } else {
            Self::MIN_CELL_M
        };
        let mut entries: Vec<_> = positions
            .into_iter()
            .enumerate()
            .map(|(i, p)| (cell_of(p, cell_m), i))
            .collect();
        entries.sort_unstable();
        Self { cell_m, entries }
    }

    /// Indices (in cell order, unsorted) of all entities in the 3 × 3 cells
    /// around `center`: a superset of those within the radius.
    pub fn candidates(&self, center: [f32; 3], out: &mut Vec<usize>) {
        out.clear();
        let (cx, cy) = cell_of(center, self.cell_m);
        for dx in -1i64..=1 {
            for dy in -1i64..=1 {
                let key = (cx.saturating_add(dx), cy.saturating_add(dy));
                let start = self.entries.partition_point(|(k, _)| *k < key);
                let end = self.entries.partition_point(|(k, _)| *k <= key);
                if let Some(cell) = self.entries.get(start..end) {
                    out.extend(cell.iter().map(|(_, i)| *i));
                }
            }
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Cell of a position. Coordinates are finite and bounded by the protocol
/// (±`MAX_COORD`); anything else lands in cell 0 instead of panicking.
#[allow(clippy::cast_possible_truncation)] // bounded by MAX_COORD / MIN_CELL_M
fn cell_of(p: [f32; 3], cell_m: f64) -> (i64, i64) {
    let [x, y, _] = p;
    let axis = |v: f32| {
        let c = (f64::from(v) / cell_m).floor();
        if c.is_finite() { c as i64 } else { 0 }
    };
    (axis(x), axis(y))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_cover_the_radius() {
        let positions = [
            [0.0, 0.0, 0.0],
            [149.0, 0.0, 0.0],
            [-149.0, -149.0, 0.0],
            [151.0 * 2.0, 0.0, 0.0],
            [0.0, 1000.0, 0.0],
        ];
        let grid = SpatialGrid::build(positions, 150.0);
        let mut out = Vec::new();
        grid.candidates([0.0; 3], &mut out);
        assert!(out.contains(&0) && out.contains(&1) && out.contains(&2));
        assert!(!out.contains(&4), "far cell not visited");
        let mut unique = out.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), out.len(), "each entity once");
    }

    #[test]
    fn hostile_values_do_not_panic() {
        let grid = SpatialGrid::build(
            [
                [f32::NAN, f32::INFINITY, 0.0],
                [1e6, -1e6, 0.0],
                [f32::MAX, f32::MIN, 0.0],
            ],
            0.0,
        );
        let mut out = Vec::new();
        grid.candidates([f32::NAN, 0.0, 0.0], &mut out);
        grid.candidates([f32::MAX, f32::MIN, 0.0], &mut out);
        assert_eq!(grid.len(), 3);
        let _ = SpatialGrid::build([[0.0; 3]], f32::NAN);
    }
}
