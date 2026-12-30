//! Shared E-mote physics (engine/common/emote).
//! Ported from `engine/common/emote/emote_physics.h/.cpp`.
//!
//! * `PhysicsSimulation` — the krkr emoteengine-facing API (rule templates,
//!   wind gusts, external forces, gains, rotation).
//! * `EmotePhysics` — the artemis-facing API (reset from the parsed
//!   `EmoteFile`, anchor labels, snapshot); a thin wrapper around
//!   `PhysicsSimulation`.

#![allow(non_snake_case)]

use crate::file::{EmoteBustRule, EmoteChainRule, EmoteFile};
use crate::math::Vector3;

// ---------------------------------------------------------------------------
// krkr-facing rule template structs (immutable copies live inside the
// simulation; multiple players may share one cached PSB). Field names match
// the original krkr definitions.
// ---------------------------------------------------------------------------
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BustState {
    pub op: Vector3,
    pub p: Vector3,
    pub pv: Vector3,
    pub ofs: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BustControl {
    pub param: BustState,
    pub enabled: bool,
    pub baseLayer: String,
    pub label: String,
    pub spring: f64,
    pub friction: f64,
    pub gravity: f64,
    pub scale_x: f64,
    pub scale_y: f64,
    pub var_lr: String,
    pub var_ud: String,
}

impl Default for BustControl {
    fn default() -> Self {
        Self {
            param: BustState::default(),
            enabled: true,
            baseLayer: String::new(),
            label: String::new(),
            spring: 0.03125,
            friction: 0.125,
            gravity: 0.3,
            scale_x: 1.0,
            scale_y: 1.0,
            var_lr: String::new(),
            var_ud: String::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UniSegment {
    pub bp: Vector3,
    pub p: Vector3,
    pub pv: Vector3,
    pub scale_x: f64,
    pub scale_y: f64,
    pub length: f64,
}

impl Default for UniSegment {
    fn default() -> Self {
        Self {
            bp: Vector3::zero(),
            p: Vector3::zero(),
            pv: Vector3::zero(),
            scale_x: 1.0,
            scale_y: 1.0,
            length: 0.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct UniControl {
    pub enabled: bool,
    pub baseLayer: String,
    pub label: String,
    pub segments: Vec<UniSegment>,
    pub b_rate: f64,
    pub gravity: f64,
    pub friction_x: f64,
    pub friction_y: f64,
    pub bend_spd: f64,
    pub bend_vol: f64,
    pub bendR: f64,
    pub bendS: f64,
    pub ofs: f64,
    pub op: Vector3,
    pub ud_eft: f64,
    pub v_bound: f64,
    pub var_lr: String,
    pub var_lrm: String,
    pub var_ud: String,
}

impl Default for UniControl {
    fn default() -> Self {
        Self {
            enabled: true,
            baseLayer: String::new(),
            label: String::new(),
            segments: Vec::new(),
            b_rate: 0.00390625,
            gravity: 0.5,
            friction_x: 0.03125,
            friction_y: 0.09375,
            bend_spd: 0.0,
            bend_vol: 0.0,
            bendR: 0.0,
            bendS: 0.0,
            ofs: 0.0,
            op: Vector3::zero(),
            ud_eft: 0.0,
            v_bound: 1.0,
            var_lr: String::new(),
            var_lrm: String::new(),
            var_ud: String::new(),
        }
    }
}

/// krkr-name aliases (the C++ classes are lower-case).
#[allow(non_camel_case_types)]
pub type bustControl = BustControl;
#[allow(non_camel_case_types)]
pub type uniSegment = UniSegment;
#[allow(non_camel_case_types)]
pub type uniControl = UniControl;

// ---------------------------------------------------------------------------
// PhysicsSimulation
// ---------------------------------------------------------------------------
#[derive(Clone, Copy, Debug, Default)]
pub struct Anchor {
    pub previous: Vector3,
    pub current: Vector3,
    pub origin: Vector3,
    pub initialized: bool,
    pub available: bool,
}

impl Anchor {
    pub fn set(&mut self, value: Vector3) {
        self.current = value;
        self.available = true;
    }
}

#[derive(Clone, Debug)]
pub struct BustInstance {
    pub rule: BustControl,
    pub anchor: Anchor,
    pub p: Vector3,
    pub velocity: Vector3,
}

#[derive(Clone, Debug)]
pub struct ChainInstance {
    pub rule: UniControl,
    pub anchor: Anchor,
    pub p: Vec<Vector3>,
    pub velocity: Vec<Vector3>,
    pub phase: f64,
    pub bend: f64,
    pub hair: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Gust {
    pub position: f64,
    pub strength: f64,
    pub active: bool,
}

/// Integrators and anchors belong to one simulation instance, including when
/// multiple players share the same cached PSB.
#[derive(Clone, Debug)]
pub struct PhysicsSimulation {
    pub busts: Vec<BustInstance>,
    pub chains: Vec<ChainInstance>,
    pub remainder: f64,
    pub wind: bool,
    pub windStart: f64,
    pub windGoal: f64,
    pub windSpeed: f64,
    pub windMin: f64,
    pub windMax: f64,
    pub gusts: [Gust; 128],
    pub windRemainder: f64,
    pub windRandom: u32,

    /// artemis' `EmotePhysics::update()` returns before writing anything when
    /// the accumulated fixed steps are zero; the krkr runner always writes the
    /// current state. Each adapter selects its original behaviour here.
    pub defer_until_step: bool,

    pub bustScale: f64,
    pub hairScale: f64,
    pub partsScale: f64,
    pub rotation: f64,
    pub bustForce: Vector3,
    pub hairForce: Vector3,
    pub partsForce: Vector3,
    /// O(1) membership test for `needsAnchor` (rebuilt by `reset`).
    pub anchorLabelSet: std::collections::HashSet<String>,
}

impl Default for PhysicsSimulation {
    fn default() -> Self {
        Self {
            busts: Vec::new(),
            chains: Vec::new(),
            remainder: 0.0,
            wind: false,
            windStart: 0.0,
            windGoal: 0.0,
            windSpeed: 0.0,
            windMin: 0.0,
            windMax: 0.0,
            gusts: [Gust::default(); 128],
            windRemainder: 0.0,
            windRandom: 0x9e3779b9,
            defer_until_step: false,
            bustScale: 1.0,
            hairScale: 1.0,
            partsScale: 1.0,
            rotation: 0.0,
            bustForce: Vector3::zero(),
            hairForce: Vector3::zero(),
            partsForce: Vector3::zero(),
            anchorLabelSet: std::collections::HashSet::new(),
        }
    }
}

impl PhysicsSimulation {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn randomWind(&mut self) -> f64 {
        self.windRandom ^= self.windRandom << 13;
        self.windRandom ^= self.windRandom >> 17;
        self.windRandom ^= self.windRandom << 5;
        (self.windRandom & 0x7fffff) as f64 / 8388608.0
    }

    pub fn advanceWind(&mut self) {
        if !self.wind {
            return;
        }
        self.windRemainder += self.windSpeed.abs();
        while self.windRemainder >= 1.0 {
            self.windRemainder -= 1.0;
            if self.randomWind() >= 0.0625 {
                continue;
            }
            if let Some(idx) = self.gusts.iter().position(|g| !g.active) {
                let strength = self.windMin + (self.windMax - self.windMin) * self.randomWind();
                self.gusts[idx] = Gust {
                    position: self.windStart,
                    strength,
                    active: true,
                };
            }
        }
        let wind_speed = self.windSpeed;
        let wind_goal = self.windGoal;
        for gust in self.gusts.iter_mut() {
            if gust.active {
                gust.position += wind_speed;
                if if wind_speed > 0.0 {
                    gust.position >= wind_goal
                } else {
                    gust.position <= wind_goal
                } {
                    gust.active = false;
                }
            }
        }
    }

    pub fn response(displacement: f64) -> f64 {
        // Authored +/-30 pose channels need a smooth limit, including during
        // abrupt placement changes. The gain belongs inside this curve.
        const ANGLE: f64 = 0.039269909262657166;
        (displacement * 1.149999976158142 * ANGLE).atan() / ANGLE
    }

    pub fn integrate(
        p: &mut Vector3,
        velocity: &mut Vector3,
        force: Vector3,
        fx: f64,
        fy: f64,
        dt: f64,
    ) {
        *velocity = *velocity + force * dt;
        velocity.x *= (1.0 - fx * dt).max(0.0);
        velocity.y *= (1.0 - fy * dt).max(0.0);
        *p = *p + *velocity * dt;
    }

    pub fn windAt(
        wind: bool,
        wind_start: f64,
        wind_goal: f64,
        gusts: &[Gust; 128],
        wind_speed: f64,
        p: Vector3,
    ) -> f64 {
        if !wind || wind_start == wind_goal {
            return 0.0;
        }
        // Wind consists of sparse travelling gusts, rather than a permanent
        // force applied to the whole range (which leaves hair fully deflected).
        for gust in gusts.iter() {
            if gust.active
                && (p.x - gust.position).abs() < (gust.strength * 2.0).abs()
            {
                return gust.strength * wind_speed;
            }
        }
        0.0
    }

    pub fn localForce(&self, force: Vector3) -> Vector3 {
        Self::local_force_rot(self.rotation, force)
    }
    pub fn local_force(&self, force: Vector3) -> Vector3 {
        self.localForce(force)
    }
    fn local_force_rot(rotation: f64, force: Vector3) -> Vector3 {
        let cosine = rotation.cos();
        let sine = rotation.sin();
        Vector3::new(
            cosine * force.x + sine * force.y,
            -sine * force.x + cosine * force.y,
            force.z,
        )
    }

    pub fn reset(
        &mut self,
        bust: &[&BustControl],
        hair: &[&UniControl],
        parts: &[&UniControl],
    ) {
        self.busts.clear();
        self.chains.clear();
        self.remainder = 0.0;
        self.stopWind();
        self.windRandom = 0x9e3779b9;
        for rule in bust {
            if rule.enabled {
                self.busts.push(BustInstance {
                    rule: (*rule).clone(),
                    anchor: Anchor::default(),
                    p: Vector3::zero(),
                    velocity: Vector3::zero(),
                });
            }
        }
        let add = |chains: &mut Vec<ChainInstance>, list: &[&UniControl], is_hair: bool| {
            for rule in list {
                if rule.enabled && !rule.segments.is_empty() {
                    let n = rule.segments.len();
                    chains.push(ChainInstance {
                        rule: (*rule).clone(),
                        anchor: Anchor::default(),
                        p: vec![Vector3::zero(); n],
                        velocity: vec![Vector3::zero(); n],
                        phase: rule.bendR,
                        bend: rule.bendS,
                        hair: is_hair,
                    });
                }
            }
        };
        add(&mut self.chains, hair, true);
        add(&mut self.chains, parts, false);
        self.anchorLabelSet.clear();
        for b in &self.busts {
            self.anchorLabelSet.insert(b.rule.baseLayer.clone());
        }
        for c in &self.chains {
            self.anchorLabelSet.insert(c.rule.baseLayer.clone());
        }
    }

    pub fn empty(&self) -> bool {
        self.busts.is_empty() && self.chains.is_empty()
    }

    pub fn needsAnchor(&self, label: &str) -> bool {
        self.anchorLabelSet.contains(label)
    }
    pub fn needs_anchor(&self, label: &str) -> bool {
        self.needsAnchor(label)
    }

    pub fn anchorLabels(&self) -> Vec<String> {
        let mut labels: Vec<String> = Vec::with_capacity(self.busts.len() + self.chains.len());
        for b in &self.busts {
            labels.push(b.rule.baseLayer.clone());
        }
        for c in &self.chains {
            labels.push(c.rule.baseLayer.clone());
        }
        labels.sort();
        labels.dedup();
        labels
    }
    pub fn anchor_labels(&self) -> Vec<String> {
        self.anchorLabels()
    }

    pub fn beginAnchors(&mut self) {
        for b in self.busts.iter_mut() {
            b.anchor.available = false;
        }
        for c in self.chains.iter_mut() {
            c.anchor.available = false;
        }
    }
    pub fn begin_anchors(&mut self) {
        self.beginAnchors();
    }

    pub fn setAnchor(&mut self, label: &str, p: Vector3) {
        if !p.x.is_finite() || !p.y.is_finite() {
            return;
        }
        for b in self.busts.iter_mut() {
            if b.rule.baseLayer == label {
                b.anchor.set(p);
            }
        }
        for c in self.chains.iter_mut() {
            if c.rule.baseLayer == label {
                c.anchor.set(p);
            }
        }
    }
    pub fn set_anchor(&mut self, label: &str, p: Vector3) {
        self.setAnchor(label, p);
    }

    pub fn startWind(
        &mut self,
        start: f64,
        goal: f64,
        speed: f64,
        minimum: f64,
        maximum: f64,
    ) {
        if !start.is_finite()
            || !goal.is_finite()
            || !speed.is_finite()
            || !minimum.is_finite()
            || !maximum.is_finite()
        {
            return;
        }
        self.wind = true;
        self.windStart = start;
        self.windGoal = goal;
        self.windSpeed = if goal > start { 1.0 } else { -1.0 } * speed.abs().min(128.0);
        self.gusts = [Gust::default(); 128];
        self.windRemainder = 0.0;
        self.windMin = minimum.min(maximum);
        self.windMax = maximum.max(minimum);
    }
    pub fn start_wind(&mut self, start: f64, goal: f64, speed: f64, minimum: f64, maximum: f64) {
        self.startWind(start, goal, speed, minimum, maximum);
    }

    pub fn stopWind(&mut self) {
        self.wind = false;
        self.gusts = [Gust::default(); 128];
        self.windRemainder = 0.0;
    }
    pub fn stop_wind(&mut self) {
        self.stopWind();
    }

    pub fn update<Write: FnMut(&str, f64)>(&mut self, frames: f64, mut write: Write) {
        if self.defer_until_step {
            if !frames.is_finite() || frames <= 0.0 {
                return;
            }
            if self.busts.is_empty() && self.chains.is_empty() {
                return;
            }
        } else if !frames.is_finite() || frames < 0.0 {
            return;
        }
        // Coefficients were authored for a 60 Hz Euler step. Accumulating fixed
        // steps preserves their damping at both low and high render rates.
        // Bound suspended intervals so resuming never runs an unbounded backlog.
        let elapsed = frames.min(15.0);
        self.remainder += elapsed;
        let steps = (self.remainder + 1e-9).floor() as i32;
        self.remainder -= steps as f64;
        if self.defer_until_step && steps <= 0 {
            return;
        }
        for b in self.busts.iter_mut() {
            if b.anchor.available && !b.anchor.initialized {
                b.anchor.origin = b.anchor.current;
                b.anchor.previous = b.anchor.current;
                b.anchor.initialized = true;
                b.p = b.rule.param.p;
                b.velocity = b.rule.param.pv;
            }
        }
        for c in self.chains.iter_mut() {
            if c.anchor.available && !c.anchor.initialized {
                c.anchor.origin = c.anchor.current;
                c.anchor.previous = c.anchor.current;
                c.anchor.initialized = true;
                for i in 0..c.p.len() {
                    c.p[i] = c.rule.segments[i].p;
                    c.velocity[i] = c.rule.segments[i].pv;
                }
            }
        }
        for step in 0..steps {
            let fraction = (f64::from(step) + 1.0) / f64::from(steps);
            self.advanceWind();
            for bi in 0..self.busts.len() {
                let rotation = self.rotation;
                let bust_force = self.bustForce;
                let b = &mut self.busts[bi];
                if !b.anchor.available {
                    continue;
                }
                let anchor = b.rule.param.op + b.anchor.previous - b.anchor.origin
                    + (b.anchor.current - b.anchor.previous) * fraction;
                let force = Self::local_force_rot(
                    rotation,
                    bust_force + Vector3::new(0.0, b.rule.gravity, 0.0),
                ) + (anchor - b.p) * b.rule.spring;
                Self::integrate(
                    &mut b.p,
                    &mut b.velocity,
                    force,
                    b.rule.friction,
                    b.rule.friction,
                    1.0,
                );
            }
            for ci in 0..self.chains.len() {
                let rotation = self.rotation;
                let hair_force = self.hairForce;
                let parts_force = self.partsForce;
                let hair_scale = self.hairScale;
                let parts_scale = self.partsScale;
                let wind = self.wind;
                let wind_start = self.windStart;
                let wind_goal = self.windGoal;
                let wind_speed = self.windSpeed;
                let c = &mut self.chains[ci];
                if !c.anchor.available {
                    continue;
                }
                let anchor = c.rule.op + c.anchor.previous - c.anchor.origin
                    + (c.anchor.current - c.anchor.previous) * fraction;
                let external = Self::local_force_rot(
                    rotation,
                    (if c.hair { hair_force } else { parts_force })
                        + Vector3::new(0.0, c.rule.gravity, 0.0),
                );
                for i in 0..c.p.len() {
                    let segment = &c.rule.segments[i];
                    let parent = if i != 0 { c.p[i - 1] } else { anchor };
                    let mut direction = parent - c.p[i];
                    let distance = direction.magnitude();
                    if distance > segment.length && distance > 1e-9 {
                        direction = direction / distance;
                        let extension = distance - segment.length;
                        if i == 0 {
                            c.velocity[i] = c.velocity[i] + direction * (extension * c.rule.b_rate);
                        } else {
                            c.p[i] = c.p[i] + direction * extension;
                            let v = c.velocity[i];
                            let along =
                                v.x * direction.x + v.y * direction.y + v.z * direction.z;
                            c.velocity[i] = v + direction * (-along * c.rule.v_bound);
                        }
                    }
                    let w = Self::windAt(
                        wind,
                        wind_start,
                        wind_goal,
                        &self.gusts,
                        wind_speed,
                        c.p[i],
                    );
                    Self::integrate(
                        &mut c.p[i],
                        &mut c.velocity[i],
                        external + Vector3::new(w, 0.0, 0.0),
                        c.rule.friction_x,
                        c.rule.friction_y,
                        1.0,
                    );
                }
                let gain = if c.hair { hair_scale } else { parts_scale };
                let primary = Self::response(
                    (c.p[0].x - anchor.x) * c.rule.segments[0].scale_x * gain,
                );
                // Extra bending is excited by a strong swing; it must decay at
                // rest instead of driving an artificial perpetual oscillation.
                c.bend = (c.bend
                    + (if primary.abs() > 28.0 { 1.0 } else { -1.0 }) / 32.0)
                    .clamp(0.0, 1.0);
                c.phase = (c.phase + c.rule.bend_spd * c.bend) % 6.283185307179586;
            }
        }
        for bi in 0..self.busts.len() {
            let bust_scale = self.bustScale;
            let b = &mut self.busts[bi];
            if !b.anchor.available {
                continue;
            }
            let anchor = b.rule.param.op + b.anchor.current - b.anchor.origin;
            let offset = (b.p - anchor) * bust_scale;
            if !b.rule.var_lr.is_empty() {
                write(&b.rule.var_lr, Self::response(offset.x * b.rule.scale_x));
            }
            if !b.rule.var_ud.is_empty() {
                write(
                    &b.rule.var_ud,
                    Self::response((offset.y - b.rule.param.ofs) * b.rule.scale_y),
                );
            }
            if steps != 0 {
                b.anchor.previous = b.anchor.current;
            }
        }
        for ci in 0..self.chains.len() {
            let hair_scale = self.hairScale;
            let parts_scale = self.partsScale;
            let c = &mut self.chains[ci];
            if !c.anchor.available {
                continue;
            }
            let scale = if c.hair { hair_scale } else { parts_scale };
            let anchor = c.rule.op + c.anchor.current - c.anchor.origin;
            let wave = c.phase.sin() * c.bend * c.rule.bend_vol;
            if !c.rule.var_lrm.is_empty() {
                write(
                    &c.rule.var_lrm,
                    Self::response(
                        (c.p[0].x - anchor.x) * c.rule.segments[0].scale_x * scale,
                    ) + wave,
                );
            }
            if !c.rule.var_lr.is_empty() {
                let last = c.p.len() - 1;
                write(
                    &c.rule.var_lr,
                    Self::response(
                        (c.p[last].x - anchor.x) * c.rule.segments[last].scale_x * scale,
                    ) - wave,
                );
            }
            if !c.rule.var_ud.is_empty() {
                let vertical = c
                    .rule
                    .ud_eft
                    .clamp(0.0, (c.p.len() - 1) as f64) as usize;
                let mut rest_y = anchor.y;
                for i in 0..=vertical {
                    rest_y += c.rule.segments[i].length;
                }
                write(
                    &c.rule.var_ud,
                    Self::response(
                        (c.p[vertical].y - rest_y + c.rule.ofs)
                            * c.rule.segments[vertical].scale_y
                            * scale,
                    ),
                );
            }
            if steps != 0 {
                c.anchor.previous = c.anchor.current;
            }
        }
    }

    /// Diagnostic: the state the next update would start from.
    pub fn snapshot(&self) -> Vec<SnapshotState> {
        let mut out = Vec::new();
        for b in &self.busts {
            out.push(SnapshotState {
                label: b.rule.baseLayer.clone(),
                px: b.p.x,
                py: b.p.y,
                ax: b.anchor.current.x,
                ay: b.anchor.current.y,
                anchored: b.anchor.available,
            });
        }
        for c in &self.chains {
            let mut s = SnapshotState {
                label: c.rule.baseLayer.clone(),
                px: 0.0,
                py: 0.0,
                ax: c.anchor.current.x,
                ay: c.anchor.current.y,
                anchored: c.anchor.available,
            };
            if let Some(last) = c.p.last() {
                s.px = last.x;
                s.py = last.y;
            }
            out.push(s);
        }
        out
    }
}

/// Diagnostic state entry (`PhysicsSimulation::SnapshotState`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SnapshotState {
    pub label: String,
    pub px: f64,
    pub py: f64,
    pub ax: f64,
    pub ay: f64,
    pub anchored: bool,
}

// ---------------------------------------------------------------------------
// Rule conversion helpers: parsed EmoteFile rules (EmoteBustRule /
// EmoteChainRule) -> simulation rule templates.
// ---------------------------------------------------------------------------
pub fn emote_to_bust_control(r: &EmoteBustRule) -> BustControl {
    let mut c = BustControl::default();
    c.label = r.label.clone();
    c.baseLayer = r.base_layer.clone();
    c.var_lr = r.var_lr.clone();
    c.var_ud = r.var_ud.clone();
    c.enabled = r.enabled;
    c.friction = r.friction;
    c.gravity = r.gravity;
    c.spring = r.spring;
    c.scale_x = r.scale_x;
    c.scale_y = r.scale_y;
    c.param.ofs = r.ofs;
    c.param.op = Vector3::new(r.op[0], r.op[1], r.op[2]);
    c.param.p = Vector3::new(r.p[0], r.p[1], r.p[2]);
    c.param.pv = Vector3::new(r.pv[0], r.pv[1], r.pv[2]);
    c
}

pub fn emote_to_uni_control(r: &EmoteChainRule) -> UniControl {
    let mut c = UniControl::default();
    c.label = r.label.clone();
    c.baseLayer = r.base_layer.clone();
    c.var_lr = r.var_lr.clone();
    c.var_lrm = r.var_lrm.clone();
    c.var_ud = r.var_ud.clone();
    c.enabled = r.enabled;
    c.b_rate = r.b_rate;
    c.gravity = r.gravity;
    c.friction_x = r.friction_x;
    c.friction_y = r.friction_y;
    c.bend_spd = r.bend_spd;
    c.bend_vol = r.bend_vol;
    c.bendR = r.bend_r;
    c.bendS = r.bend_s;
    c.ofs = r.ofs;
    c.ud_eft = r.ud_eft;
    c.v_bound = r.v_bound;
    c.op = Vector3::new(r.op[0], r.op[1], r.op[2]);
    c.segments.reserve(r.segments.len());
    for s in &r.segments {
        c.segments.push(UniSegment {
            bp: Vector3::new(s.bp[0], s.bp[1], s.bp[2]),
            p: Vector3::new(s.p[0], s.p[1], s.p[2]),
            pv: Vector3::new(s.pv[0], s.pv[1], s.pv[2]),
            scale_x: s.scale_x,
            scale_y: s.scale_y,
            length: s.length,
        });
    }
    c
}

/// Rebuild `sim` from the file's parsed physics rules (bust/hair/parts).
pub fn emote_reset_physics_from_file(sim: &mut PhysicsSimulation, file: &EmoteFile) {
    let bust_storage: Vec<BustControl> =
        file.bust_controls.iter().map(emote_to_bust_control).collect();
    let hair_storage: Vec<UniControl> = file
        .hair_controls
        .iter()
        .map(emote_to_uni_control)
        .collect();
    let parts_storage: Vec<UniControl> = file
        .parts_controls
        .iter()
        .map(emote_to_uni_control)
        .collect();
    let bust_refs: Vec<&BustControl> = bust_storage.iter().collect();
    let hair_refs: Vec<&UniControl> = hair_storage.iter().collect();
    let parts_refs: Vec<&UniControl> = parts_storage.iter().collect();
    sim.reset(&bust_refs, &hair_refs, &parts_refs);
}

// ---------------------------------------------------------------------------
// artemis-facing physics facade (original EmotePhysics API preserved).
// ---------------------------------------------------------------------------
#[derive(Clone, Debug, Default)]
pub struct EmotePhysics {
    pub sim: PhysicsSimulation,
    labels: Vec<String>,
}

impl EmotePhysics {
    pub fn new() -> Self {
        let mut sim = PhysicsSimulation::new();
        // Preserve artemis' original early-return behaviour for sub-step frames.
        sim.defer_until_step = true;
        Self {
            sim,
            labels: Vec::new(),
        }
    }

    /// Rebuild the runtime state from the file's parsed rules.
    pub fn reset(&mut self, file: &EmoteFile) {
        emote_reset_physics_from_file(&mut self.sim, file);
        self.labels = self.sim.anchorLabels();
    }

    pub fn empty(&self) -> bool {
        self.sim.empty()
    }

    /// Labels the host must sample this frame (the rules' baseLayer nodes).
    pub fn anchor_labels(&self) -> &[String] {
        &self.labels
    }
    pub fn anchorLabels(&self) -> &[String] {
        &self.labels
    }
    pub fn needs_anchor(&self, label: &str) -> bool {
        self.sim.needsAnchor(label)
    }
    pub fn needsAnchor(&self, label: &str) -> bool {
        self.sim.needsAnchor(label)
    }

    /// Drop last frame's anchors before feeding this frame's.
    pub fn begin_frame(&mut self) {
        self.sim.beginAnchors();
    }
    pub fn beginAnchors(&mut self) {
        self.sim.beginAnchors();
    }
    pub fn set_anchor(&mut self, label: &str, x: f64, y: f64) {
        self.sim.setAnchor(label, Vector3::new(x, y, 0.0));
    }
    pub fn setAnchor(&mut self, label: &str, x: f64, y: f64) {
        self.set_anchor(label, x, y);
    }

    /// Advance `frames` at 60 Hz and emit every variable the rules write.
    pub fn update<Write: FnMut(&str, f64)>(&mut self, frames: f64, write: Write) {
        self.sim.update(frames, write);
    }

    /// Diagnostic: the state the next update would start from.
    pub fn snapshot(&self) -> Vec<State> {
        self.sim
            .snapshot()
            .into_iter()
            .map(|s| State {
                label: s.label,
                px: s.px,
                py: s.py,
                ax: s.ax,
                ay: s.ay,
                anchored: s.anchored,
            })
            .collect()
    }
}

/// `EmotePhysics::State` diagnostic entry.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub label: String,
    pub px: f64,
    pub py: f64,
    pub ax: f64,
    pub ay: f64,
    pub anchored: bool,
}

impl EmotePhysics {
    pub fn startWind(&mut self, start: f64, goal: f64, speed: f64, minimum: f64, maximum: f64) {
        self.sim.startWind(start, goal, speed, minimum, maximum);
    }
    pub fn stopWind(&mut self) {
        self.sim.stopWind();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simulation_empty_and_anchors() {
        let sim = PhysicsSimulation::new();
        assert!(sim.empty());
        let mut sim2 = PhysicsSimulation::new();
        sim2.startWind(0.0, 100.0, 4.0, 10.0, 20.0);
        assert!(sim2.wind);
        assert_eq!(sim2.windSpeed, 4.0);
        sim2.stopWind();
        assert!(!sim2.wind);
    }

    #[test]
    fn anchor_dedup_labels() {
        let mut r = BustControl::default();
        r.baseLayer = "body".into();
        r.var_lr = "body_LR".into();
        let mut sim = PhysicsSimulation::new();
        sim.reset(&[&r], &[], &[]);
        assert!(!sim.empty());
        assert_eq!(sim.anchorLabels(), vec!["body".to_string()]);
        sim.beginAnchors();
        sim.setAnchor("body", Vector3::new(1.0, 2.0, 0.0));
        assert!(sim.busts[0].anchor.available);
        let mut out: Vec<(String, f64)> = Vec::new();
        sim.update(1.0, |k, v| out.push((k.to_string(), v)));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0, "body_LR");
    }
}
