//! Native `RegExp` class, mirroring the original TJS2 `tjsRegExp.cpp`.
//!
//! `/pattern/flags` literals are lowered by the compiler into
//! `new RegExp()._compile("//flags/pattern")` (the same lowering as the
//! original `T_REGEXP` codegen), so there is no dedicated VM instruction and
//! no special object kind: `RegExp` is an ordinary native class whose
//! instances carry [`RegExpState`] in the standard `NativeStore`.

use crate::array::new_array_object;
use crate::error::TjsThrow;
use crate::native::NativeState;
use crate::native_class;
use crate::ops;
use crate::regex::{Regex, RegexMatch};
use crate::value::Value;
use crate::vm::Vm;

#[derive(Default)]
pub(crate) struct RegExpState {
    pattern: String,
    flags: String,
    compiled: Option<Regex>,
    /// Next search start position (char index), changed by `exec`/`test` with
    /// the `g` flag.
    start: usize,
    index: usize,
    last_index: usize,
    input: String,
    last_match: String,
    last_paren: String,
    left_context: String,
    right_context: String,
    matches: Option<Value>,
}

pub(crate) fn is_regexp(vm: &Vm, id: crate::ObjId) -> bool {
    vm.native_state::<RegExpState>(id).is_ok()
}

impl NativeState for RegExpState {
    fn gc_children(&self, out: &mut Vec<crate::ObjId>) {
        if let Some(Value::Object(id)) = &self.matches {
            out.push(*id);
        }
    }
}

fn compile_state(st: &mut RegExpState, pattern: &str, flags: &str) -> Result<(), TjsThrow> {
    let pat = if pattern.is_empty() { "(?:)" } else { pattern };
    let re = Regex::compile_with_flags(pat, flags)
        .map_err(|e| TjsThrow::error(format!("regular expression error: {}", e)))?;
    st.pattern = pat.to_string();
    st.flags = flags.to_string();
    st.compiled = Some(re);
    st.start = 0;
    st.index = 0;
    st.last_index = 0;
    st.input.clear();
    st.last_match.clear();
    st.last_paren.clear();
    st.left_context.clear();
    st.right_context.clear();
    st.matches = None;
    Ok(())
}

fn regexp_construct(vm: &mut Vm, this: crate::ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let pattern = args.first().map(ops::to_string).unwrap_or_default();
    let flags = args.get(1).map(ops::to_string).unwrap_or_default();
    let st = vm.native_state_mut::<RegExpState>(this)?;
    compile_state(st, &pattern, &flags)?;
    Ok(Value::Void)
}

fn regexp_compile(vm: &mut Vm, this: crate::ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("compile requires a pattern"));
    }
    let pattern = ops::to_string(&args[0]);
    let flags = args.get(1).map(ops::to_string).unwrap_or_default();
    let st = vm.native_state_mut::<RegExpState>(this)?;
    compile_state(st, &pattern, &flags)?;
    Ok(Value::Void)
}

fn regexp_internal_compile(
    vm: &mut Vm,
    this: crate::ObjId,
    args: &[Value],
) -> Result<Value, TjsThrow> {
    if args.len() != 1 {
        return Err(TjsThrow::error("_compile requires one argument"));
    }
    let expr = ops::to_string(&args[0]);
    let Some(rest) = expr.strip_prefix("//") else {
        return Err(TjsThrow::error("invalid regular expression literal"));
    };
    let Some((flags, pattern)) = rest.split_once('/') else {
        return Err(TjsThrow::error("invalid regular expression literal"));
    };
    let st = vm.native_state_mut::<RegExpState>(this)?;
    compile_state(st, pattern, flags)?;
    Ok(Value::Void)
}

fn groups_to_items(chars: &[char], groups: &[Option<(usize, usize)>]) -> Vec<Value> {
    groups
        .iter()
        .map(|g| match g {
            Some((s, e)) => Value::string(chars[*s..*e].iter().collect::<String>()),
            None => Value::Void,
        })
        .collect()
}

fn char_slice(chars: &[char], range: (usize, usize)) -> String {
    chars[range.0..range.1].iter().collect()
}

/// Run one search from the current `start`, optionally updating the internal
/// status properties (like the original `Match`/`Exec` pair).
fn exec_impl(
    vm: &mut Vm,
    this: crate::ObjId,
    target: &str,
    update: bool,
) -> Result<(bool, Vec<Value>), TjsThrow> {
    let chars: Vec<char> = target.chars().collect();
    let (start, flags, found) = {
        let st = vm.native_state::<RegExpState>(this)?;
        let Some(re) = &st.compiled else {
            return Err(TjsThrow::error("RegExp is not compiled"));
        };
        let search_start = st.start.min(chars.len());
        let found: Option<RegexMatch> = if search_start >= chars.len() {
            if search_start == chars.len() {
                // Allow an empty match at the very end (e.g. /$/ against "").
                re.find_from_chars(&chars, search_start)
            } else {
                None
            }
        } else {
            re.find_from_chars(&chars, search_start)
        };
        (st.start, st.flags.clone(), found)
    };
    let matched = found.is_some();
    let groups: Vec<Option<(usize, usize)>> = found
        .as_ref()
        .map(|m| m.groups.clone())
        .unwrap_or_default();
    let items = if matched {
        groups_to_items(&chars, &groups)
    } else {
        Vec::new()
    };
    if update {
        let st = vm.native_state_mut::<RegExpState>(this)?;
        st.input = target.to_string();
        if let Some(m) = &found {
            let full = m.groups.first().copied().flatten().unwrap_or((start, start));
            let mut last_end = full.1;
            for g in m.groups.iter().flatten() {
                if g.1 > last_end {
                    last_end = g.1;
                }
            }
            st.index = full.0;
            st.last_index = last_end;
            st.last_match = char_slice(&chars, full);
            st.last_paren = m
                .groups
                .iter()
                .skip(1)
                .rev()
                .find_map(|g| *g)
                .map(|r| char_slice(&chars, r))
                .unwrap_or_default();
            st.left_context = chars[..full.0].iter().collect();
            st.right_context = chars[last_end.min(chars.len())..].iter().collect();
            if flags.contains('g') {
                st.start = last_end;
            }
        } else {
            st.index = start;
            st.last_index = start;
            st.last_match.clear();
            st.last_paren.clear();
            st.left_context = chars[start.min(chars.len())..].iter().collect();
            st.right_context.clear();
        }
    }
    Ok((matched, items))
}

fn regexp_test(vm: &mut Vm, this: crate::ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("test requires a target string"));
    }
    let target = ops::to_string(&args[0]);
    let (matched, _) = exec_impl(vm, this, &target, true)?;
    vm.last_regexp = Some(this);
    Ok(Value::bool(matched))
}

fn regexp_match(vm: &mut Vm, this: crate::ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("match requires a target string"));
    }
    let target = ops::to_string(&args[0]);
    let (_, items) = exec_impl(vm, this, &target, false)?;
    let id = new_array_object(vm, items);
    Ok(Value::Object(id))
}

fn regexp_exec(vm: &mut Vm, this: crate::ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("exec requires a target string"));
    }
    let target = ops::to_string(&args[0]);
    let (_, items) = exec_impl(vm, this, &target, true)?;
    let id = new_array_object(vm, items);
    let value = Value::Object(id);
    vm.native_state_mut::<RegExpState>(this)?.matches = Some(value.clone());
    vm.last_regexp = Some(this);
    Ok(value)
}

fn regexp_replace(vm: &mut Vm, this: crate::ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.len() < 2 {
        return Err(TjsThrow::error("replace requires two arguments"));
    }
    let target = ops::to_string(&args[0]);
    // Reference `replace_regex`: any object replacement is called as a
    // callback with one argument: an array `[match, group1, ...]`.
    let func = matches!(args.get(1), Some(Value::Object(_)));
    let replacement = if func {
        String::new()
    } else {
        ops::to_string(&args[1])
    };
    let (re, global) = {
        let mut st = vm.native_state_mut::<RegExpState>(this)?;
        let global = st.flags.contains('g');
        (st.compiled.take(), global)
    };
    let Some(re) = re else {
        return Err(TjsThrow::error("RegExp is not compiled"));
    };
    if !func {
        let out = re.replace(&target, &replacement, global);
        vm.native_state_mut::<RegExpState>(this)?.compiled = Some(re);
        return Ok(Value::string(out));
    }
    let chars: Vec<char> = target.chars().collect();
    let mut out = String::new();
    let mut last = 0usize;
    let mut search = 0usize;
    let func_val = args[1].clone();
    let mut call_err: Option<TjsThrow> = None;
    loop {
        let Some(m) = re.find_from_chars(&chars, search) else {
            break;
        };
        let Some((ms, me)) = m.groups.first().copied().flatten() else {
            break;
        };
        out.extend(&chars[last..ms]);
        let items: Vec<Value> = m
            .groups
            .iter()
            .map(|g| match g {
                Some((s, e)) => Value::string(chars[*s..*e].iter().collect::<String>()),
                None => Value::string(""),
            })
            .collect();
        let arr = new_array_object(vm, items);
        match vm.call_value(func_val.clone(), Some(this), vec![Value::Object(arr)]) {
            Ok(v) => out.push_str(&ops::to_string(&v)),
            Err(e) => {
                call_err = Some(e);
                break;
            }
        }
        last = me;
        if !global {
            break;
        }
        if me == ms {
            if me >= chars.len() {
                break;
            }
            out.push(chars[me]);
            last = me + 1;
            search = me + 1;
        } else {
            search = me;
        }
    }
    vm.native_state_mut::<RegExpState>(this)?.compiled = Some(re);
    if let Some(e) = call_err {
        return Err(e);
    }
    out.extend(&chars[last..]);
    Ok(Value::string(out))
}

fn regexp_split(vm: &mut Vm, this: crate::ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("split requires a target string"));
    }
    let target = ops::to_string(&args[0]);
    let purgeempty = args.get(2).map(ops::truthy).unwrap_or(false);
    let items: Vec<Value> = {
        let st = vm.native_state::<RegExpState>(this)?;
        let Some(re) = &st.compiled else {
            return Err(TjsThrow::error("RegExp is not compiled"));
        };
        split_strings(re, &target, purgeempty)
            .into_iter()
            .map(Value::string)
            .collect()
    };
    let id = new_array_object(vm, items);
    Ok(Value::Object(id))
}

fn split_strings(re: &Regex, target: &str, purgeempty: bool) -> Vec<String> {
    let chars: Vec<char> = target.chars().collect();
    let mut out = Vec::new();
    let mut last = 0usize;
    let mut search = 0usize;
    loop {
        let Some(m) = re.find_from_chars(&chars, search) else {
            break;
        };
        let Some((ms, me)) = m.groups.first().copied().flatten() else {
            break;
        };
        if !purgeempty || ms > last {
            out.push(chars[last..ms].iter().collect());
        }
        last = me;
        if me == ms {
            if me >= chars.len() {
                break;
            }
            search = me + 1;
        } else {
            search = me;
        }
    }
    if !purgeempty || chars.len() > last {
        out.push(chars[last..].iter().collect());
    }
    out
}

fn regexp_get_matches(vm: &mut Vm, this: crate::ObjId) -> Result<Value, TjsThrow> {
    Ok(vm
        .native_state::<RegExpState>(this)?
        .matches
        .clone()
        .unwrap_or(Value::Void))
}

fn regexp_get_start(vm: &mut Vm, this: crate::ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<RegExpState>(this)?.start as i64))
}

fn regexp_set_start(vm: &mut Vm, this: crate::ObjId, v: Value) -> Result<(), TjsThrow> {
    let start = ops::to_integer(&v).max(0) as usize;
    vm.native_state_mut::<RegExpState>(this)?.start = start;
    Ok(())
}

fn regexp_get_index(vm: &mut Vm, this: crate::ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(vm.native_state::<RegExpState>(this)?.index as i64))
}

fn regexp_get_last_index(vm: &mut Vm, this: crate::ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(
        vm.native_state::<RegExpState>(this)?.last_index as i64
    ))
}

fn regexp_get_input(vm: &mut Vm, this: crate::ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::string(
        vm.native_state::<RegExpState>(this)?.input.clone(),
    ))
}

fn regexp_get_last_match(vm: &mut Vm, this: crate::ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::string(
        vm.native_state::<RegExpState>(this)?.last_match.clone(),
    ))
}

fn regexp_get_last_paren(vm: &mut Vm, this: crate::ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::string(
        vm.native_state::<RegExpState>(this)?.last_paren.clone(),
    ))
}

fn regexp_get_left_context(vm: &mut Vm, this: crate::ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::string(
        vm.native_state::<RegExpState>(this)?.left_context.clone(),
    ))
}

fn regexp_get_right_context(vm: &mut Vm, this: crate::ObjId) -> Result<Value, TjsThrow> {
    Ok(Value::string(
        vm.native_state::<RegExpState>(this)?.right_context.clone(),
    ))
}

fn regexp_get_last(vm: &mut Vm, _this: crate::ObjId) -> Result<Value, TjsThrow> {
    Ok(match vm.last_regexp {
        Some(id) if vm.arena.get(id).is_some() => Value::Object(id),
        _ => Value::Void,
    })
}

native_class! {
    class RegExp: REGEXP_CLASS {
        name: "RegExp";
        state: RegExpState;
        construct: regexp_construct;
        members: {
            (method "compile" => regexp_compile),
            (method "_compile" => regexp_internal_compile),
            (method "test" => regexp_test),
            (method "match" => regexp_match),
            (method "exec" => regexp_exec),
            (method "replace" => regexp_replace),
            (method "split" => regexp_split),
            (getter "matches" => regexp_get_matches),
            (getter "start" => regexp_get_start),
            (setter "start" => regexp_set_start),
            (getter "index" => regexp_get_index),
            (getter "lastIndex" => regexp_get_last_index),
            (getter "input" => regexp_get_input),
            (getter "lastMatch" => regexp_get_last_match),
            (getter "lastParen" => regexp_get_last_paren),
            (getter "leftContext" => regexp_get_left_context),
            (getter "rightContext" => regexp_get_right_context),
            (static getter "last" => regexp_get_last),
            (method "finalize" => crate::native::empty_finalize),
        }
    }
}
