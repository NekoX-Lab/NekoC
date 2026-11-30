//! Bounded dynamic prefix grid for ordered short-range separation.
//! Unsupported initial inputs retain the baseline; runtime rejection resumes
//! strictly after the last committed pair, using the existing AVX/scalar kernel.
use super::{STRIDE, STRIDE_SQUARED, Vector};

#[cfg(test)]
use super::pair_tests;

#[path = "physics_soft_dense_suffix.rs"]
mod baseline_suffix;

// Keep the verified internal 64-point domain for direct kernel coverage.
// Production dispatch requires at least 256 points after the R8 small-mesh regression.
const MIN_POINTS: usize = 64;
const MAX_POINTS: usize = 1024;
const COORDINATE_LIMIT: f64 = 1_099_511_627_776.0; // Exactly 2^40.
const CAPACITY: usize = 8;
const NO_BUCKET: usize = usize::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Resume {
    pub a: usize,
    pub b: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Attempt {
    /// Only preflight can return this. Points are bit-for-bit unmodified.
    Declined,
    /// A runtime failure is handled here, never by restarting the caller.
    Finished,
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
struct Bucket {
    ids: [u16; CAPACITY],
    len: u16,
}

impl Bucket {
    fn insert(&mut self, id: u16) -> bool {
        let length = self.len as usize;
        if length == CAPACITY {
            return false;
        }
        let mut position = length;
        while position != 0 && self.ids[position - 1] > id {
            self.ids[position] = self.ids[position - 1];
            position -= 1;
        }
        self.ids[position] = id;
        self.len += 1;
        true
    }

    fn remove(&mut self, id: u16) -> bool {
        let length = self.len as usize;
        let Some(position) = self.ids[..length].iter().position(|&value| value == id) else {
            return false;
        };
        self.ids.copy_within(position + 1..length, position);
        self.len -= 1;
        true
    }
}

#[derive(Clone, Copy)]
struct Cell {
    x: i64,
    y: i64,
}

struct Grid {
    minimum: Cell,
    width: usize,
    height: usize,
    buckets: Vec<Bucket>,
    point_bucket: Vec<u16>,
}

fn supported(point: &Vector<f64>) -> bool {
    point.x.is_finite()
        && point.y.is_finite()
        && point.x.abs() <= COORDINATE_LIMIT
        && point.y.abs() <= COORDINATE_LIMIT
}

/// Only called after the finite/range guard. floor is an exactly representable
/// integer here; the cast is exact and in i64 range. Euclidean division is
/// essential for negative values, including the negative minimum subnormal.
fn axis(value: f64) -> i64 {
    (value.floor() as i64).div_euclid(2)
}

impl Grid {
    #[cfg(test)]
    fn assert_prefix(&self, points: &[Vector<f64>], a: usize) {
        if !pair_tests::dense_trace_enabled() {
            return;
        }
        let mut seen = vec![false; a];
        for (key, bucket) in self.buckets.iter().enumerate() {
            assert!(bucket.len as usize <= CAPACITY);
            let ids = &bucket.ids[..bucket.len as usize];
            assert!(ids.windows(2).all(|pair| pair[0] < pair[1]));
            for &id in ids {
                let id = id as usize;
                assert!(id < a);
                assert!(!seen[id]);
                seen[id] = true;
                assert_eq!(self.point_bucket[id] as usize, key);
                assert_eq!(self.locate(&points[id]).map(|(_, key)| key), Some(key));
            }
        }
        assert!(seen.into_iter().all(|found| found));
    }

    /// All allocations and the full initial occupancy check precede point writes.
    fn prepare(points: &[Vector<f64>]) -> Option<Self> {
        if !(MIN_POINTS..=MAX_POINTS).contains(&points.len()) {
            return None;
        }
        let first = points.first()?;
        let (mut min_x, mut max_x) = (first.x, first.x);
        let (mut min_y, mut max_y) = (first.y, first.y);
        for point in points {
            if !supported(point) {
                return None;
            }
            if point.x < min_x {
                min_x = point.x;
            }
            if point.x > max_x {
                max_x = point.x;
            }
            if point.y < min_y {
                min_y = point.y;
            }
            if point.y > max_y {
                max_y = point.y;
            }
        }
        // Cell mapping is monotone: the AABB needs only four floor operations.
        let minimum = Cell {
            x: axis(min_x).checked_sub(1)?,
            y: axis(min_y).checked_sub(1)?,
        };
        let maximum = Cell {
            x: axis(max_x).checked_add(1)?,
            y: axis(max_y).checked_add(1)?,
        };
        let width = usize::try_from(maximum.x.checked_sub(minimum.x)?.checked_add(1)?).ok()?;
        let height = usize::try_from(maximum.y.checked_sub(minimum.y)?.checked_add(1)?).ok()?;
        let area = width.checked_mul(height)?;
        if area > points.len().checked_mul(4)?.min(4096) {
            return None;
        }
        let mut grid = Self {
            minimum,
            width,
            height,
            buckets: vec![Bucket::default(); area],
            point_bucket: vec![0; points.len()],
        };
        for (id, point) in points.iter().enumerate() {
            let (_, key) = grid.locate(point)?;
            if !grid.buckets[key].insert(u16::try_from(id).ok()?) {
                return None;
            }
            grid.point_bucket[id] = u16::try_from(key).ok()?;
        }
        // Preflight used all points. Execution indexes only the completed prefix.
        for bucket in &mut grid.buckets {
            bucket.len = 0;
        }
        Some(grid)
    }

    fn index(&self, cell: Cell) -> Option<usize> {
        // Reject signed offsets before usize conversion; never clamp neighbors.
        let x = usize::try_from(cell.x.checked_sub(self.minimum.x)?).ok()?;
        let y = usize::try_from(cell.y.checked_sub(self.minimum.y)?).ok()?;
        if x >= self.width || y >= self.height {
            return None;
        }
        y.checked_mul(self.width)?.checked_add(x)
    }

    fn locate(&self, point: &Vector<f64>) -> Option<(Cell, usize)> {
        if !supported(point) {
            return None;
        }
        let cell = Cell {
            x: axis(point.x),
            y: axis(point.y),
        };
        Some((cell, self.index(cell)?))
    }

    fn epoch(&self, center: Cell, cursor: usize) -> Epoch {
        let mut epoch = Epoch {
            buckets: [NO_BUCKET; 9],
            positions: [0; 9],
        };
        let mut lane = 0;
        for dy in -1_i64..=1 {
            for dx in -1_i64..=1 {
                // Guarded cell coordinates are near +/-2^39, so +/-1 cannot
                // overflow. Off-grid cells are empty only while all prefix
                // members AND the current center remain within this grid.
                if let Some(key) = self.index(Cell {
                    x: center.x + dx,
                    y: center.y + dy,
                }) {
                    epoch.buckets[lane] = key;
                    let bucket = &self.buckets[key];
                    while (epoch.positions[lane] as usize) < bucket.len as usize
                        && (bucket.ids[epoch.positions[lane] as usize] as usize) < cursor
                    {
                        epoch.positions[lane] += 1;
                    }
                }
                lane += 1;
            }
        }
        epoch
    }

    fn relocate(&mut self, id: usize, new_key: usize) -> bool {
        let old_key = self.point_bucket[id] as usize;
        if old_key == new_key {
            // Membership maintenance only: caller still checks both updated
            // points and rebuilds every head from the latest current-a cell.
            return true;
        }
        if self.buckets[new_key].len as usize == CAPACITY {
            return false;
        }
        if !self.buckets[old_key].remove(id as u16) {
            return false; // Abandon the index; point state is still authoritative.
        }
        if !self.buckets[new_key].insert(id as u16) {
            return false;
        }
        self.point_bucket[id] = new_key as u16;
        true
    }
}

/// Value-only cursors; no references into buckets survive a correction.
struct Epoch {
    buckets: [usize; 9],
    positions: [u8; 9],
}

impl Epoch {
    fn next(&mut self, grid: &Grid) -> Option<usize> {
        let (mut best, mut lane) = (u16::MAX, NO_BUCKET);
        for candidate in 0..9 {
            let key = self.buckets[candidate];
            if key == NO_BUCKET {
                continue;
            }
            let bucket = &grid.buckets[key];
            let position = self.positions[candidate] as usize;
            if position < bucket.len as usize && bucket.ids[position] < best {
                best = bucket.ids[position];
                lane = candidate;
            }
        }
        if lane == NO_BUCKET {
            return None;
        }
        self.positions[lane] += 1;
        Some(best as usize)
    }
}

/// Exactly the frozen R7 scalar pair arithmetic and point-write order.
fn correct_pair(points: &mut [Vector<f64>], a: usize, b: usize) -> bool {
    let delta = points[a] - points[b];
    let squared = delta.norm_squared();
    if squared >= STRIDE_SQUARED {
        return false;
    }
    let distance = squared.sqrt();
    if distance > 1e-9 && distance < STRIDE {
        let correction = delta * ((STRIDE - distance) * 0.25 / distance);
        points[a] += correction;
        points[b] -= correction;
        return true;
    }
    false
}

fn finish_suffix(points: &mut [Vector<f64>], at: Resume) -> Attempt {
    baseline_suffix::resume(points, at);
    Attempt::Finished
}

pub(super) fn try_dense(points: &mut [Vector<f64>]) -> Attempt {
    #[cfg(test)]
    pair_tests::record_dense_attempt();
    let Some(mut grid) = Grid::prepare(points) else {
        #[cfg(test)]
        pair_tests::record_dense_decline();
        return Attempt::Declined;
    };
    #[cfg(test)]
    pair_tests::record_dense_prepared(grid.buckets.len());
    for a in 0..points.len() {
        let mut cursor = 0;
        let Some((cell, _)) = grid.locate(&points[a]) else {
            #[cfg(test)]
            pair_tests::record_dense_fallback(a, cursor, pair_tests::DenseFallback::PointMapping);
            return finish_suffix(points, Resume { a, b: cursor });
        };
        #[cfg(test)]
        {
            grid.assert_prefix(points, a);
            pair_tests::record_dense_epoch(a, cursor);
        }
        let mut epoch = grid.epoch(cell, cursor);
        while let Some(b) = epoch.next(&grid) {
            #[cfg(test)]
            pair_tests::record_dense_pair(a, b);
            // Every omitted ID in [cursor,b) is far at the current position.
            // Current-a never changes without discarding this complete epoch.
            cursor = b + 1;
            if correct_pair(points, a, b) {
                #[cfg(test)]
                pair_tests::record_dense_correction(a, b);
                // BOTH original writes have happened. Neither validation nor a
                // failed index update may prevent the original second write.
                let new_a = grid.locate(&points[a]);
                let new_b = grid.locate(&points[b]);
                let (Some((cell, _)), Some((_, key))) = (new_a, new_b) else {
                    #[cfg(test)]
                    pair_tests::record_dense_fallback(
                        a,
                        cursor,
                        pair_tests::DenseFallback::PointMapping,
                    );
                    return finish_suffix(points, Resume { a, b: cursor });
                };
                if !grid.relocate(b, key) {
                    #[cfg(test)]
                    pair_tests::record_dense_fallback(
                        a,
                        cursor,
                        pair_tests::DenseFallback::Relocation,
                    );
                    return finish_suffix(points, Resume { a, b: cursor });
                }
                // Even a same-bucket move resets heads: a may have changed,
                // and remove/insert can shift sorted positions in another bucket.
                #[cfg(test)]
                {
                    grid.assert_prefix(points, a);
                    pair_tests::record_dense_epoch(a, cursor);
                }
                epoch = grid.epoch(cell, cursor);
            }
        }
        // The unvisited row tail is far under the last stable epoch. Never use
        // the pass-2 initial mapping for a after its own row has moved it.
        let Some((_, key)) = grid.locate(&points[a]) else {
            #[cfg(test)]
            pair_tests::record_dense_fallback(a + 1, 0, pair_tests::DenseFallback::RowEndMapping);
            return finish_suffix(points, Resume { a: a + 1, b: 0 });
        };
        if !grid.buckets[key].insert(a as u16) {
            #[cfg(test)]
            pair_tests::record_dense_fallback(a + 1, 0, pair_tests::DenseFallback::RowEndCapacity);
            return finish_suffix(points, Resume { a: a + 1, b: 0 });
        }
        grid.point_bucket[a] = key as u16;
    }
    #[cfg(test)]
    pair_tests::record_dense_completed();
    Attempt::Finished
}

#[cfg(test)]
pub(super) fn resume_for_test(points: &mut [Vector<f64>], at: Resume) {
    baseline_suffix::resume(points, at);
}
