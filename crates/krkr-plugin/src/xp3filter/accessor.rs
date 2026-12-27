//! Original `CBinaryAccessor` (`plugins/xp3filter.h/.cpp`): the byte-buffer
//! object passed to the `xp3filter.tjs` decoder callback.
//!
//! Exposes numeric read/write indexing (`buf[i]`), `.ptr` / `.count`
//! properties and the `.xor(offset, len, value)` method.

use tjs2::{native_class, ClassOps, ObjId, TjsThrow, Value, Vm};

pub struct BinaryAccessorState {
    pub buff: Vec<u8>,
    pub ptr: i64,
}

impl Default for BinaryAccessorState {
    fn default() -> Self {
        BinaryAccessorState {
            buff: Vec::new(),
            ptr: 0,
        }
    }
}

impl tjs2::NativeState for BinaryAccessorState {}

fn ba_get_count(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<BinaryAccessorState>(this)?;
    Ok(Value::Integer(st.buff.len() as i64))
}

fn ba_get_ptr(vm: &mut Vm, this: ObjId) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<BinaryAccessorState>(this)?;
    Ok(Value::Integer(st.ptr))
}

fn ba_set_ptr(vm: &mut Vm, this: ObjId, val: Value) -> Result<(), TjsThrow> {
    let v = tjs2::ops::to_integer(&val);
    vm.native_state_mut::<BinaryAccessorState>(this)?.ptr = v;
    Ok(())
}

fn ba_get_index(vm: &mut Vm, this: ObjId, idx: &Value) -> Result<Value, TjsThrow> {
    let st = vm.native_state::<BinaryAccessorState>(this)?;
    let n = match idx {
        Value::Integer(i) => *i,
        Value::Real(r) => *r as i64,
        Value::String(s) => {
            let key: &str = s;
            match key {
                "ptr" => return Ok(Value::Integer(st.ptr)),
                "count" => return Ok(Value::Integer(st.buff.len() as i64)),
                _ => match key.trim().parse::<i64>() {
                    Ok(v) => v,
                    Err(_) => return Ok(Value::Void),
                },
            }
        }
        _ => return Err(TjsThrow::error("invalid index")),
    };
    let pos = st.ptr.saturating_add(n);
    if pos < 0 || pos as usize >= st.buff.len() {
        return Ok(Value::Void);
    }
    Ok(Value::Integer(st.buff[pos as usize] as i64))
}

fn ba_set_index(vm: &mut Vm, this: ObjId, idx: &Value, val: Value) -> Result<(), TjsThrow> {
    let byte = tjs2::ops::to_integer(&val) as u8;
    let st = vm.native_state_mut::<BinaryAccessorState>(this)?;
    let n = match idx {
        Value::Integer(i) => *i,
        Value::Real(r) => *r as i64,
        Value::String(s) => {
            let key: &str = s;
            match key {
                "ptr" => {
                    st.ptr = tjs2::ops::to_integer(&val);
                    return Ok(());
                }
                _ => match key.trim().parse::<i64>() {
                    Ok(v) => v,
                    Err(_) => return Err(TjsThrow::error("member not found")),
                },
            }
        }
        _ => return Err(TjsThrow::error("invalid index")),
    };
    let pos = st.ptr.saturating_add(n);
    if pos < 0 || pos as usize >= st.buff.len() {
        return Err(TjsThrow::error("member not found"));
    }
    st.buff[pos as usize] = byte;
    Ok(())
}

fn ba_xor(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 3 {
        return Err(TjsThrow::error("too few arguments"));
    }
    let bufoff = tjs2::ops::to_integer(&args[0]);
    let len = tjs2::ops::to_integer(&args[1]);
    let xorval = tjs2::ops::to_integer(&args[2]) as u8;
    let st = vm.native_state_mut::<BinaryAccessorState>(this)?;
    if len <= 0 {
        return Ok(Value::Void);
    }
    let start = st.ptr.saturating_add(bufoff);
    if start < 0 || start as usize >= st.buff.len() {
        return Ok(Value::Void);
    }
    let start = start as usize;
    let end = start.saturating_add(len as usize).min(st.buff.len());
    for b in &mut st.buff[start..end] {
        *b ^= xorval;
    }
    Ok(Value::Void)
}

// Reference `CBinaryAccessor::PropGet` returns S_OK + void for unknown names.
fn ba_get_member(
    _vm: &mut Vm,
    _this: ObjId,
    _name: &str,
) -> Result<Option<Value>, TjsThrow> {
    Ok(Some(Value::Void))
}

static BINARY_ACCESSOR_OPS: ClassOps = ClassOps {
    get_member: Some(ba_get_member),
    get_index: Some(ba_get_index),
    set_index: Some(ba_set_index),
    delete_index: None,
    call: None,
};

native_class! {
    class BinaryAccessorImpl: BINARY_ACCESSOR_CLASS {
        name: "CBinaryAccessor";
        state: BinaryAccessorState;
        ops: &BINARY_ACCESSOR_OPS;
        members: {
            (getter "count" => ba_get_count),
            (getter "ptr" => ba_get_ptr),
            (setter "ptr" => ba_set_ptr),
            (method "xor" => ba_xor),
        }
    }
}
