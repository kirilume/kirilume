//! Native `Date` class, mirroring the original TJS2 `tjsDate.cpp` API.
//!
//! Time is stored as seconds since the Unix epoch. Conversions use a proleptic
//! Gregorian calendar (UTC); `getTimezoneOffset` reports 0.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::TjsThrow;
use crate::native_class;
use crate::{ops, ObjId, Value, Vm};

#[derive(Default)]
pub(crate) struct DateState {
    /// Seconds since 1970-01-01T00:00:00Z.
    time: i64,
}

impl crate::NativeState for DateState {}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Days since 1970-01-01 for a civil date (`m` is 1..=12).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Civil date `(year, month 1..=12, day)` for days since 1970-01-01.
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

struct DateParts {
    year: i64,
    month0: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
    weekday: i64,
}

fn timestamp_to_parts(t: i64) -> DateParts {
    let days = t.div_euclid(86400);
    let secs = t.rem_euclid(86400);
    let (year, month, day) = civil_from_days(days);
    DateParts {
        year,
        month0: month - 1,
        day,
        hour: secs / 3600,
        minute: (secs % 3600) / 60,
        second: secs % 60,
        weekday: (days + 4).rem_euclid(7),
    }
}

fn parts_to_timestamp(p: &DateParts) -> i64 {
    let year = p.year + p.month0.div_euclid(12);
    let month = p.month0.rem_euclid(12) + 1;
    let days = days_from_civil(year, month, 1) + (p.day - 1);
    days * 86400 + p.hour * 3600 + p.minute * 60 + p.second
}

fn parse_date_string(s: &str) -> i64 {
    let mut nums: Vec<i64> = Vec::new();
    let mut cur = String::new();
    for ch in s.chars() {
        if ch.is_ascii_digit() {
            cur.push(ch);
        } else if !cur.is_empty() {
            if let Ok(v) = cur.parse::<i64>() {
                nums.push(v);
            }
            cur.clear();
        }
    }
    if !cur.is_empty() {
        if let Ok(v) = cur.parse::<i64>() {
            nums.push(v);
        }
    }
    if nums.len() < 3 {
        return 0;
    }
    let p = DateParts {
        year: nums[0],
        month0: nums[1] - 1,
        day: nums[2],
        hour: nums.get(3).copied().unwrap_or(0),
        minute: nums.get(4).copied().unwrap_or(0),
        second: nums.get(5).copied().unwrap_or(0),
        weekday: 0,
    };
    parts_to_timestamp(&p)
}

fn date_construct(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let t = if args.is_empty() {
        now_unix_secs()
    } else if matches!(args[0], Value::String(_)) {
        parse_date_string(&ops::to_string(&args[0]))
    } else {
        let p = DateParts {
            year: ops::to_integer(&args[0]),
            month0: args.get(1).map(ops::to_integer).unwrap_or(0),
            day: args.get(2).map(ops::to_integer).unwrap_or(1),
            hour: args.get(3).map(ops::to_integer).unwrap_or(0),
            minute: args.get(4).map(ops::to_integer).unwrap_or(0),
            second: args.get(5).map(ops::to_integer).unwrap_or(0),
            weekday: 0,
        };
        parts_to_timestamp(&p)
    };
    vm.native_state_mut::<DateState>(this)?.time = t;
    Ok(Value::Void)
}

fn date_time(vm: &Vm, this: ObjId) -> Result<i64, TjsThrow> {
    Ok(vm.native_state::<DateState>(this)?.time)
}

fn set_parts<F: FnOnce(&mut DateParts)>(vm: &mut Vm, this: ObjId, f: F) -> Result<(), TjsThrow> {
    let t = date_time(vm, this)?;
    let mut p = timestamp_to_parts(t);
    f(&mut p);
    let t = parts_to_timestamp(&p);
    vm.native_state_mut::<DateState>(this)?.time = t;
    Ok(())
}

fn date_set_year(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let v = args.first().map(ops::to_integer).unwrap_or(0);
    set_parts(vm, this, |p| p.year = v)?;
    Ok(Value::Void)
}

fn date_set_month(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let v = args.first().map(ops::to_integer).unwrap_or(0);
    set_parts(vm, this, |p| p.month0 = v)?;
    Ok(Value::Void)
}

fn date_set_date(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let v = args.first().map(ops::to_integer).unwrap_or(1);
    set_parts(vm, this, |p| p.day = v)?;
    Ok(Value::Void)
}

fn date_set_hours(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let v = args.first().map(ops::to_integer).unwrap_or(0);
    set_parts(vm, this, |p| p.hour = v)?;
    Ok(Value::Void)
}

fn date_set_minutes(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let v = args.first().map(ops::to_integer).unwrap_or(0);
    set_parts(vm, this, |p| p.minute = v)?;
    Ok(Value::Void)
}

fn date_set_seconds(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let v = args.first().map(ops::to_integer).unwrap_or(0);
    set_parts(vm, this, |p| p.second = v)?;
    Ok(Value::Void)
}

fn date_set_time(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let v = args.first().map(ops::to_integer).unwrap_or(0);
    vm.native_state_mut::<DateState>(this)?.time = v;
    Ok(Value::Void)
}

fn date_get_date(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(timestamp_to_parts(date_time(vm, this)?).day))
}

fn date_get_day(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(
        timestamp_to_parts(date_time(vm, this)?).weekday,
    ))
}

fn date_get_hours(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(
        timestamp_to_parts(date_time(vm, this)?).hour,
    ))
}

fn date_get_minutes(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(
        timestamp_to_parts(date_time(vm, this)?).minute,
    ))
}

fn date_get_month(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(
        timestamp_to_parts(date_time(vm, this)?).month0,
    ))
}

fn date_get_seconds(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(
        timestamp_to_parts(date_time(vm, this)?).second,
    ))
}

fn date_get_time(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(date_time(vm, this)?))
}

fn date_get_timezone_offset(_vm: &mut Vm, _this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(0))
}

fn date_get_year(vm: &mut Vm, this: ObjId, _args: &[Value]) -> Result<Value, TjsThrow> {
    Ok(Value::Integer(
        timestamp_to_parts(date_time(vm, this)?).year,
    ))
}

fn date_parse(vm: &mut Vm, this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    if args.is_empty() {
        return Err(TjsThrow::error("parse requires a string"));
    }
    let t = parse_date_string(&ops::to_string(&args[0]));
    vm.native_state_mut::<DateState>(this)?.time = t;
    Ok(Value::Void)
}

native_class! {
    class Date: DATE_CLASS {
        name: "Date";
        state: DateState;
        construct: date_construct;
        members: {
            (method "setYear" => date_set_year),
            (method "setMonth" => date_set_month),
            (method "setDate" => date_set_date),
            (method "setHours" => date_set_hours),
            (method "setMinutes" => date_set_minutes),
            (method "setSeconds" => date_set_seconds),
            (method "setTime" => date_set_time),
            (method "getDate" => date_get_date),
            (method "getDay" => date_get_day),
            (method "getHours" => date_get_hours),
            (method "getMinutes" => date_get_minutes),
            (method "getMonth" => date_get_month),
            (method "getSeconds" => date_get_seconds),
            (method "getTime" => date_get_time),
            (method "getTimezoneOffset" => date_get_timezone_offset),
            (method "getYear" => date_get_year),
            (method "parse" => date_parse),
            (method "finalize" => crate::native::empty_finalize),
        }
    }
}
