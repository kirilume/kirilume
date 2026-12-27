//! Pointer velocity estimation, ported from the reference
//! `core/utils/VelocityTracker.{h,cpp}` (Android's least-squares strategy with
//! TJS additions). Default-degree = 2, weighting = none, 100 ms horizon.

#![allow(dead_code)]

const HORIZON: u64 = 100;
const HISTORY_SIZE: usize = 20;
const MAX_DEGREE: usize = 4;

#[derive(Clone, Copy, Default)]
struct Estimator {
    time: u64,
    x_coeff: [f32; MAX_DEGREE + 1],
    y_coeff: [f32; MAX_DEGREE + 1],
    degree: u32,
    confidence: f32,
}

impl Estimator {
    fn clear(&mut self) {
        *self = Estimator::default();
    }
}

#[derive(Clone, Copy, Default)]
struct Movement {
    event_time: u64,
    x: f32,
    y: f32,
    using_this: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Weighting {
    None,
    Delta,
    Central,
    Recent,
}

fn vector_dot(a: &[f32], b: &[f32], m: usize) -> f32 {
    let mut r = 0.0f32;
    for i in 0..m {
        r += a[i] * b[i];
    }
    r
}

fn vector_norm(a: &[f32], m: usize) -> f32 {
    let mut r = 0.0f32;
    for i in 0..m {
        let t = a[i];
        r += t * t;
    }
    r.sqrt()
}

fn solve_least_squares(
    x: &[f32],
    y: &[f32],
    w: &[f32],
    m: usize,
    n: usize,
    out_b: &mut [f32],
    out_det: &mut f32,
) -> bool {
    let mut a = vec![vec![0.0f32; m]; n];
    for h in 0..m {
        a[0][h] = w[h];
        for i in 1..n {
            a[i][h] = a[i - 1][h] * x[h];
        }
    }
    let mut q = vec![vec![0.0f32; m]; n];
    let mut r = vec![vec![0.0f32; n]; n];
    for j in 0..n {
        for h in 0..m {
            q[j][h] = a[j][h];
        }
        for i in 0..j {
            let dot = vector_dot(&q[j], &q[i], m);
            for h in 0..m {
                q[j][h] -= dot * q[i][h];
            }
        }
        let norm = vector_norm(&q[j], m);
        if norm < 0.000001f32 {
            return false;
        }
        let inv_norm = 1.0f32 / norm;
        for h in 0..m {
            q[j][h] *= inv_norm;
        }
        for i in 0..n {
            r[j][i] = if i < j {
                0.0
            } else {
                vector_dot(&q[j], &a[i], m)
            };
        }
    }
    let mut wy = vec![0.0f32; m];
    for h in 0..m {
        wy[h] = y[h] * w[h];
    }
    let mut i = n;
    while i > 0 {
        i -= 1;
        out_b[i] = vector_dot(&q[i], &wy, m);
        for j in (i + 1..n).rev() {
            out_b[i] -= r[i][j] * out_b[j];
        }
        out_b[i] /= r[i][i];
    }
    let mut ymean = 0.0f32;
    for h in 0..m {
        ymean += y[h];
    }
    ymean /= m as f32;
    let mut sserr = 0.0f32;
    let mut sstot = 0.0f32;
    for h in 0..m {
        let mut err = y[h] - out_b[0];
        let mut term = 1.0f32;
        for i in 1..n {
            term *= x[h];
            err -= term * out_b[i];
        }
        sserr += w[h] * w[h] * err * err;
        let var = y[h] - ymean;
        sstot += w[h] * w[h] * var * var;
    }
    *out_det = if sstot > 0.000001f32 {
        1.0f32 - (sserr / sstot)
    } else {
        1.0
    };
    true
}

#[derive(Clone)]
struct LeastSquaresVelocityTrackerStrategy {
    degree: u32,
    weighting: Weighting,
    index: usize,
    movements: [Movement; HISTORY_SIZE],
}

impl LeastSquaresVelocityTrackerStrategy {
    fn new(degree: u32, weighting: Weighting) -> Self {
        LeastSquaresVelocityTrackerStrategy {
            degree,
            weighting,
            index: 0,
            movements: [Movement::default(); HISTORY_SIZE],
        }
    }

    fn clear(&mut self) {
        self.index = 0;
        self.movements = [Movement::default(); HISTORY_SIZE];
    }

    fn add_movement(&mut self, event_time: u64, x: f32, y: f32) {
        self.index += 1;
        if self.index == HISTORY_SIZE {
            self.index = 0;
        }
        let m = &mut self.movements[self.index];
        m.event_time = event_time;
        m.x = x;
        m.y = y;
        m.using_this = true;
    }

    fn choose_weight(&self, index: usize) -> f32 {
        match self.weighting {
            Weighting::Delta => {
                if index == self.index {
                    return 1.0;
                }
                let next_index = (index + 1) % HISTORY_SIZE;
                let delta_millis = self.movements[next_index]
                    .event_time
                    .wrapping_sub(self.movements[index].event_time) as f32;
                if delta_millis < 0.0 {
                    0.5
                } else if delta_millis < 10.0 {
                    0.5 + delta_millis * 0.05
                } else {
                    1.0
                }
            }
            Weighting::Central => {
                let age_millis = self.movements[self.index]
                    .event_time
                    .wrapping_sub(self.movements[index].event_time) as f32;
                if age_millis < 0.0 {
                    0.5
                } else if age_millis < 10.0 {
                    0.5 + age_millis * 0.05
                } else if age_millis < 50.0 {
                    1.0
                } else if age_millis < 60.0 {
                    0.5 + (60.0 - age_millis) * 0.05
                } else {
                    0.5
                }
            }
            Weighting::Recent => {
                let age_millis = self.movements[self.index]
                    .event_time
                    .wrapping_sub(self.movements[index].event_time) as f32;
                if age_millis < 50.0 {
                    1.0
                } else if age_millis < 100.0 {
                    0.5 + (100.0 - age_millis) * 0.01
                } else {
                    0.5
                }
            }
            Weighting::None => 1.0,
        }
    }

    fn get_estimator(&self, out: &mut Estimator) -> bool {
        out.clear();
        let mut x = [0.0f32; HISTORY_SIZE];
        let mut y = [0.0f32; HISTORY_SIZE];
        let mut w = [0.0f32; HISTORY_SIZE];
        let mut time = [0.0f32; HISTORY_SIZE];
        let mut m = 0usize;
        let mut index = self.index;
        let newest = self.movements[self.index];
        loop {
            let movement = &self.movements[index];
            if !movement.using_this {
                break;
            }
            let age = newest.event_time.wrapping_sub(movement.event_time);
            if age > HORIZON {
                break;
            }
            x[m] = movement.x;
            y[m] = movement.y;
            w[m] = self.choose_weight(index);
            time[m] = -((age as i64) as f32) * 0.001f32;
            index = if index == 0 { HISTORY_SIZE } else { index } - 1;
            m += 1;
            if m >= HISTORY_SIZE {
                break;
            }
        }
        if m == 0 {
            return false;
        }
        let mut degree = self.degree;
        if degree as usize > m - 1 {
            degree = (m - 1) as u32;
        }
        if degree >= 1 {
            let n = degree as usize + 1;
            let mut xdet = 0.0f32;
            let mut ydet = 0.0f32;
            let mut xc = [0.0f32; MAX_DEGREE + 1];
            let mut yc = [0.0f32; MAX_DEGREE + 1];
            if solve_least_squares(&time[..m], &x[..m], &w[..m], m, n, &mut xc, &mut xdet)
                && solve_least_squares(&time[..m], &y[..m], &w[..m], m, n, &mut yc, &mut ydet)
            {
                out.x_coeff = xc;
                out.y_coeff = yc;
                out.time = newest.event_time;
                out.degree = degree;
                out.confidence = xdet * ydet;
                return true;
            }
        }
        out.x_coeff[0] = x[0];
        out.y_coeff[0] = y[0];
        out.time = newest.event_time;
        out.degree = 0;
        out.confidence = 1.0;
        true
    }
}

/// Single-pointer velocity tracker (`VelocityTracker` in the reference).
#[derive(Clone)]
pub struct VelocityTracker {
    strategy: LeastSquaresVelocityTrackerStrategy,
    id: i64,
}

impl Default for VelocityTracker {
    fn default() -> Self {
        VelocityTracker::new()
    }
}

impl VelocityTracker {
    pub fn new() -> Self {
        VelocityTracker {
            strategy: LeastSquaresVelocityTrackerStrategy::new(2, Weighting::None),
            id: -1,
        }
    }

    pub fn clear(&mut self) {
        self.id = -1;
        self.strategy.clear();
    }

    pub fn add_movement(&mut self, event_time: u64, x: f32, y: f32) {
        self.strategy.add_movement(event_time, x, y);
    }

    pub fn get_velocity(&self) -> Option<(f32, f32)> {
        let mut estimator = Estimator::default();
        if self.strategy.get_estimator(&mut estimator) && estimator.degree >= 1 {
            Some((estimator.x_coeff[1], estimator.y_coeff[1]))
        } else {
            None
        }
    }

    pub fn id(&self) -> i64 {
        self.id
    }

    pub fn set_id(&mut self, id: i64) {
        self.id = id;
    }

    pub fn clear_id(&mut self) {
        self.id = -1;
    }
}

/// Multi-pointer tracker collection (`VelocityTrackers`, max 10 pointers).
#[derive(Clone)]
pub struct VelocityTrackers {
    trackers: [VelocityTracker; 10],
}

impl Default for VelocityTrackers {
    fn default() -> Self {
        VelocityTrackers {
            trackers: std::array::from_fn(|_| VelocityTracker::new()),
        }
    }
}

impl VelocityTrackers {
    fn find_empty(&self) -> Option<usize> {
        (0..self.trackers.len()).find(|&i| self.trackers[i].id() < 0)
    }

    fn find(&self, id: i64) -> Option<usize> {
        (0..self.trackers.len()).find(|&i| self.trackers[i].id() == id)
    }

    pub fn start(&mut self, id: i64) {
        if let Some(index) = self.find_empty() {
            self.trackers[index].clear();
            self.trackers[index].set_id(id);
        }
    }

    pub fn update(&mut self, id: i64, tick: u32, x: f32, y: f32) {
        if let Some(index) = self.find(id) {
            self.trackers[index].add_movement(tick as u64, x, y);
        }
    }

    pub fn end(&mut self, id: i64) {
        if let Some(index) = self.find(id) {
            self.trackers[index].clear_id();
        }
    }

    pub fn get_velocity(&self, id: i64) -> Option<(f32, f32, f32)> {
        let index = self.find(id)?;
        let (vx, vy) = self.trackers[index].get_velocity()?;
        Some((vx, vy, vx.hypot(vy)))
    }
}
