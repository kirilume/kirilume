//! Native `Math` class, mirroring the original TJS2 `tjsMath.cpp`.
//!
//! Constants are getters on the class object; methods are ordinary native
//! members called with the class object as `this`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::array::{new_array_object, ArrayState};
use crate::error::TjsThrow;
use crate::native_class;
use crate::{ops, ObjId, Value, Vm};

#[derive(Default)]
pub(crate) struct MathState;

impl crate::NativeState for MathState {}

fn arg_real(args: &[Value], i: usize) -> f64 {
    args.get(i).map(ops::to_real).unwrap_or(f64::NAN)
}

fn next_rand() -> f64 {
    static STATE: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15);
    let mut x = STATE.load(Ordering::Relaxed);
    if x == 0 {
        x = nanos | 1;
    }
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    STATE.store(x, Ordering::Relaxed);
    let r = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
    (r >> 11) as f64 / (1u64 << 53) as f64
}

macro_rules! unary_math {
    ($name:ident, $method:ident) => {
        fn $name(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
            Ok(Value::Real(arg_real(args, 0).$method()))
        }
    };
}

unary_math!(m_abs, abs);
unary_math!(m_floor, floor);
unary_math!(m_ceil, ceil);
unary_math!(m_round, round);
unary_math!(m_trunc, trunc);
unary_math!(m_sqrt, sqrt);
unary_math!(m_sin, sin);
unary_math!(m_cos, cos);
unary_math!(m_tan, tan);
unary_math!(m_asin, asin);
unary_math!(m_acos, acos);
unary_math!(m_atan, atan);
unary_math!(m_exp, exp);
unary_math!(m_log, ln);
unary_math!(m_log2, log2);
unary_math!(m_log10, log10);

fn m_pow(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Real(arg_real(args, 0).powf(arg_real(args, 1))))
}

fn m_max(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let mut m = f64::NEG_INFINITY;
    for a in args {
        let v = ops::to_real(a);
        if v > m || v.is_nan() {
            m = v;
        }
    }
    Ok(Value::Real(m))
}

fn m_min(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let mut m = f64::INFINITY;
    for a in args {
        let v = ops::to_real(a);
        if v < m || v.is_nan() {
            m = v;
        }
    }
    Ok(Value::Real(m))
}

fn m_random(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Real(next_rand()))
}

fn m_atan2(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Real(arg_real(args, 0).atan2(arg_real(args, 1))))
}

fn m_sign(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let v = arg_real(args, 0);
    let r = if v.is_nan() {
        v
    } else if v > 0.0 {
        1.0
    } else if v < 0.0 {
        -1.0
    } else {
        v
    };
    Ok(Value::Real(r))
}

macro_rules! const_getter {
    ($name:ident, $val:expr) => {
        fn $name(_vm: &mut Vm, _this: ObjId) -> Result<Value, TjsThrow> {
            Ok(Value::Real($val))
        }
    };
}

const_getter!(m_e, std::f64::consts::E);
const_getter!(m_log2e, std::f64::consts::LOG2_E);
const_getter!(m_log10e, std::f64::consts::LOG10_E);
const_getter!(m_ln10, std::f64::consts::LN_10);
const_getter!(m_ln2, std::f64::consts::LN_2);
const_getter!(m_pi, std::f64::consts::PI);
const_getter!(m_sqrt1_2, std::f64::consts::FRAC_1_SQRT_2);
const_getter!(m_sqrt2, std::f64::consts::SQRT_2);

native_class! {
    class Math: MATH_CLASS {
        name: "Math";
        state: MathState;
        members: {
            (static method "abs" => m_abs),
            (static method "acos" => m_acos),
            (static method "asin" => m_asin),
            (static method "atan" => m_atan),
            (static method "atan2" => m_atan2),
            (static method "ceil" => m_ceil),
            (static method "exp" => m_exp),
            (static method "floor" => m_floor),
            (static method "log" => m_log),
            (static method "pow" => m_pow),
            (static method "max" => m_max),
            (static method "min" => m_min),
            (static method "random" => m_random),
            (static method "round" => m_round),
            (static method "sin" => m_sin),
            (static method "cos" => m_cos),
            (static method "sqrt" => m_sqrt),
            (static method "tan" => m_tan),
            (static method "trunc" => m_trunc),
            (static method "log2" => m_log2),
            (static method "log10" => m_log10),
            (static method "sign" => m_sign),
            (static getter "E" => m_e),
            (static getter "LOG2E" => m_log2e),
            (static getter "LOG10E" => m_log10e),
            (static getter "LN10" => m_ln10),
            (static getter "LN2" => m_ln2),
            (static getter "PI" => m_pi),
            (static getter "SQRT1_2" => m_sqrt1_2),
            (static getter "SQRT2" => m_sqrt2),
            (method "finalize" => crate::native::empty_finalize),
        }
    }
}

// ---------------------------------------------------------------------------
// Math.RandomGenerator (tjsRandomGenerator.cpp)
// ---------------------------------------------------------------------------

#[derive(Default)]
pub(crate) struct RandomGeneratorState {
    mt: Vec<u32>,
    index: usize,
}

impl crate::NativeState for RandomGeneratorState {}

fn rg_seed_from_time() -> u32 {
    (SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15)
        & 0xffff_ffff) as u32
        ^ 0x9E37_79B9
}

impl RandomGeneratorState {
    fn seed(&mut self, seed: u32) {
        self.mt.clear();
        self.mt.resize(624, 0);
        self.mt[0] = seed;
        for i in 1..624 {
            let prev = self.mt[i - 1];
            self.mt[i] = 1812433253u32
                .wrapping_mul(prev ^ (prev >> 30))
                .wrapping_add(i as u32);
        }
        self.index = 624;
    }

    fn next_u32(&mut self) -> u32 {
        if self.mt.len() != 624 {
            self.seed(rg_seed_from_time());
        }
        if self.index >= 624 {
            for i in 0..624 {
                let y = (self.mt[i] & 0x8000_0000) | (self.mt[(i + 1) % 624] & 0x7fff_ffff);
                let mag = if y & 1 != 0 { 0x9908_b0df } else { 0 };
                let other = self.mt[(i + 397) % 624];
                self.mt[i] = other ^ (y >> 1) ^ mag;
            }
            self.index = 0;
        }
        let mut y = self.mt[self.index];
        self.index += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c_5680;
        y ^= (y << 15) & 0xefc6_0000;
        y ^= y >> 18;
        y
    }
}

fn rg_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    rg_randomize(vm, this, args)
}

fn rg_randomize(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() || matches!(args[0], Value::Void) {
        vm.native_state_mut::<RandomGeneratorState>(this)?
            .seed(rg_seed_from_time());
        return Ok(Value::Void);
    }
    // Restore a serialized generator: a Dictionary with `state` (624 ints)
    // and `next` (index).
    if let Value::Object(id) = &args[0] {
        let state = vm.get_prop_value(&Value::Object(*id), "state")?;
        if let Value::Object(aid) = state {
            if let Ok(arr) = vm.native_state::<ArrayState>(aid) {
                if arr.items.len() == 624 {
                    let mt: Vec<u32> = arr
                        .items
                        .iter()
                        .map(|v| ops::to_integer(v) as u32)
                        .collect();
                    let next = vm.get_prop_value(&Value::Object(*id), "next")?;
                    let index = (ops::to_integer(&next).max(0) as usize).min(624);
                    let st = vm.native_state_mut::<RandomGeneratorState>(this)?;
                    st.mt = mt;
                    st.index = index;
                    return Ok(Value::Void);
                }
            }
        }
    }
    // Seed from an Array's items or from the numeric argument.
    let seed = match &args[0] {
        Value::Object(id) => {
            if let Ok(arr) = vm.native_state::<ArrayState>(*id) {
                let mut s: u32 = 0x9E37_79B9;
                for v in &arr.items {
                    s = s.rotate_left(5) ^ (ops::to_integer(v) as u32);
                }
                s
            } else {
                ops::to_integer(&args[0]) as u32
            }
        }
        other => ops::to_integer(other) as u32,
    };
    vm.native_state_mut::<RandomGeneratorState>(this)?.seed(seed);
    Ok(Value::Void)
}

fn rg_random(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state_mut::<RandomGeneratorState>(this)?;
    let hi = (st.next_u32() >> 5) as f64;
    let lo = (st.next_u32() >> 6) as f64;
    Ok(Value::Real((hi * 67_108_864.0 + lo) / 9_007_199_254_740_992.0))
}

fn rg_random32(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let v = vm.native_state_mut::<RandomGeneratorState>(this)?.next_u32();
    Ok(Value::Integer(v as i64))
}

fn rg_random63(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state_mut::<RandomGeneratorState>(this)?;
    let lo = st.next_u32() as u64;
    let hi = st.next_u32() as u64;
    Ok(Value::Integer(((hi << 32) | lo) as i64 & i64::MAX))
}

fn rg_random64(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let st = vm.native_state_mut::<RandomGeneratorState>(this)?;
    let lo = st.next_u32() as u64;
    let hi = st.next_u32() as u64;
    Ok(Value::Integer(((hi << 32) | lo) as i64))
}

fn rg_serialize(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    let (mt, index) = {
        let st = vm.native_state::<RandomGeneratorState>(this)?;
        (st.mt.clone(), st.index)
    };
    let items: Vec<Value> = mt.iter().map(|v| Value::Integer(*v as i64)).collect();
    let arr = new_array_object(vm, items);
    let dict = crate::dictionary::new_dictionary_object(vm);
    vm.put_prop(dict, "state", Value::Object(arr));
    vm.put_prop(dict, "next", Value::Integer(index as i64));
    Ok(Value::Object(dict))
}

native_class! {
    class RandomGenerator: RANDOM_GENERATOR_CLASS {
        name: "RandomGenerator";
        state: RandomGeneratorState;
        construct: rg_construct;
        members: {
            (method "randomize" => rg_randomize),
            (method "random" => rg_random),
            (method "random32" => rg_random32),
            (method "random63" => rg_random63),
            (method "random64" => rg_random64),
            (method "serialize" => rg_serialize),
            (method "finalize" => crate::native::empty_finalize),
        }
    }
}
