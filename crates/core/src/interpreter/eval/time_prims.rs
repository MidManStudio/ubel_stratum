// src/interpreter/eval/time_prims.rs
//! The calls and operators of `Duration` and `Instant` (docs/ASYNC_SYNC_DESIGN.md, AS5e).
//!
//! `Duration.secs(n)`, `.millis(n)`, `.micros(n)` and `.nanos(n)` make a length of time from a count
//! of at least 0, and `Duration.zero()` makes none. `Instant.now()` reads the monotonic clock. A
//! `Duration` has `as_secs()`, `as_millis()`, `as_micros()` and `as_nanos()` (whole units, as an `int`),
//! `as_secs_double()` (with the fraction) and `is_zero()`. An `Instant` has `elapsed()`.
//!
//! Operators: `Duration + Duration`, `Duration - Duration`, `Duration * int`, `Duration / int`,
//! `Instant + Duration`, `Instant - Duration`, `Instant - Instant` (a `Duration`), and the six
//! comparisons on two of the same type. Everything that could go below zero or past the 64 bits is a
//! run-time panic, with the message from `interpreter/time.rs`.

use crate::ast::BinOp;
use crate::interpreter::eval::Interpreter;
use crate::interpreter::time as clock;
use crate::interpreter::value::{EvalResult, Signal, Value};

fn panic(msg: String) -> Signal {
    Signal::Panic(msg)
}

fn expect_args(name: &str, args: &[Value], needed: usize) -> Result<(), Signal> {
    if args.len() == needed {
        return Ok(());
    }
    Err(panic(format!("`{name}` takes {needed} argument{}", if needed == 1 { "" } else { "s" })))
}

/// A whole-unit count as an `int`, refused when it does not fit.
fn as_int(what: &str, count: u64) -> EvalResult {
    i64::try_from(count)
        .map(Value::Int)
        .map_err(|_| panic(format!("`{what}` of this `Duration` is too large for an `int`")))
}

impl<'a> Interpreter<'a> {
    /// `Duration.secs(n)` and the others, `Duration.zero()` and `Instant.now()`.
    pub(crate) fn time_namespace_call(&mut self, namespace: &str, name: &str, args: Vec<Value>) -> EvalResult {
        if namespace == "Instant" {
            return match name {
                "now" => {
                    expect_args("Instant.now", &args, 0)?;
                    Ok(Value::Instant(clock::now_nanos()))
                }
                _ => Err(panic(format!("no function '{name}' on Instant"))),
            };
        }
        let unit = match name {
            "secs" => clock::NANOS_PER_SEC,
            "millis" => clock::NANOS_PER_MILLI,
            "micros" => clock::NANOS_PER_MICRO,
            "nanos" => 1,
            "zero" => {
                expect_args("Duration.zero", &args, 0)?;
                return Ok(Value::Duration(0));
            }
            _ => return Err(panic(format!("no function '{name}' on Duration"))),
        };
        let what = format!("Duration.{name}");
        expect_args(&what, &args, 1)?;
        match &args[0] {
            Value::Int(n) => clock::from_count(name, *n, unit).map(Value::Duration).map_err(panic),
            other => Err(panic(format!("`{what}` takes an int count, got {}", other.type_name()))),
        }
    }

    /// A method called on a `Duration` or an `Instant`.
    pub(crate) fn time_method(&mut self, receiver: &Value, name: &str, args: &[Value]) -> EvalResult {
        match receiver {
            Value::Duration(n) => {
                expect_args(name, args, 0)?;
                match name {
                    "as_secs" => as_int("as_secs", n / clock::NANOS_PER_SEC),
                    "as_millis" => as_int("as_millis", n / clock::NANOS_PER_MILLI),
                    "as_micros" => as_int("as_micros", n / clock::NANOS_PER_MICRO),
                    "as_nanos" => as_int("as_nanos", *n),
                    "as_secs_double" => Ok(Value::Double(*n as f64 / clock::NANOS_PER_SEC as f64)),
                    "is_zero" => Ok(Value::Bool(*n == 0)),
                    _ => Err(panic(format!("no method '{name}' on Duration"))),
                }
            }
            Value::Instant(at) => {
                expect_args(name, args, 0)?;
                match name {
                    // The clock never goes back, so this is only 0 for an instant that is still ahead.
                    "elapsed" => Ok(Value::Duration(clock::now_nanos().saturating_sub(*at))),
                    _ => Err(panic(format!("no method '{name}' on Instant"))),
                }
            }
            _ => Err(panic(format!("no method '{name}' on {}", receiver.type_name()))),
        }
    }
}

/// The result of `lhs op rhs` when either side is a `Duration` or an `Instant`, `None` when neither
/// is. Equality is not here: `Value::equals` already compares them.
pub(crate) fn time_binop(op: BinOp, lhs: &Value, rhs: &Value) -> Option<EvalResult> {
    let timed = |v: &Value| matches!(v, Value::Duration(_) | Value::Instant(_));
    if !timed(lhs) && !timed(rhs) {
        return None;
    }
    if matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge) {
        return Some(match (op, lhs.partial_cmp(rhs)) {
            (BinOp::Lt, Some(o)) => Ok(Value::Bool(o.is_lt())),
            (BinOp::Le, Some(o)) => Ok(Value::Bool(o.is_le())),
            (BinOp::Gt, Some(o)) => Ok(Value::Bool(o.is_gt())),
            (BinOp::Ge, Some(o)) => Ok(Value::Bool(o.is_ge())),
            _ => Err(panic("comparison between incomparable values".into())),
        });
    }
    let result = match (op, lhs, rhs) {
        (BinOp::Add, Value::Duration(a), Value::Duration(b)) => clock::add(*a, *b).map(Value::Duration),
        (BinOp::Sub, Value::Duration(a), Value::Duration(b)) => clock::sub(*a, *b).map(Value::Duration),
        (BinOp::Mul, Value::Duration(a), Value::Int(n)) => clock::mul(*a, *n).map(Value::Duration),
        (BinOp::Div, Value::Duration(a), Value::Int(n)) => clock::div(*a, *n).map(Value::Duration),
        (BinOp::Add, Value::Instant(at), Value::Duration(d)) => clock::instant_add(*at, *d).map(Value::Instant),
        (BinOp::Sub, Value::Instant(at), Value::Duration(d)) => clock::instant_sub(*at, *d).map(Value::Instant),
        (BinOp::Sub, Value::Instant(a), Value::Instant(b)) => clock::instant_diff(*a, *b).map(Value::Duration),
        (BinOp::Eq | BinOp::Ne, _, _) => return None,
        _ => Err(format!(
            "this operator is not defined for {} and {}",
            lhs.type_name(),
            rhs.type_name()
        )),
    };
    Some(result.map_err(panic))
}
