// crates/core/src/builtins/global/testing.rs
//! Test assertion namespace members (`assert.*`).
//!
//! Registered under the `assert` builtin namespace in `builtins/mod.rs`
//! (while bare `assert(cond, msg?)` stays in `GLOBAL_BUILTINS` / `std.debug`).
//! For `assert.eq`, `assert.ne`, and `assert.contains`, `eval_call_with_receiver`
//! upgrades dispatch to invoke user-defined `PartialEq` (`values_equal`) and
//! format failing values through user `Display` (`display_value`), falling back
//! to `Value::to_string`.

use crate::interpreter::value::{EvalResult, Signal, Value};

pub fn assert_eq(args: &[Value]) -> EvalResult {
    let (left, right) = two_args("assert.eq", args)?;
    if left.equals(right) {
        return Ok(Value::Void);
    }
    Err(Signal::Panic(format_eq_failure(
        args.get(2),
        &left.to_string(),
        &right.to_string(),
        false,
    )))
}

pub fn assert_ne(args: &[Value]) -> EvalResult {
    let (left, right) = two_args("assert.ne", args)?;
    if !left.equals(right) {
        return Ok(Value::Void);
    }
    Err(Signal::Panic(format_eq_failure(
        args.get(2),
        &left.to_string(),
        &right.to_string(),
        true,
    )))
}

pub fn assert_true(args: &[Value]) -> EvalResult {
    let cond = args.first()
        .ok_or_else(|| Signal::Panic("assert.true() needs at least 1 argument".into()))?;
    let msg = args.get(1)
        .map(|v| v.to_string())
        .unwrap_or_else(|| "assertion failed: expected true, got false".into());
    match cond {
        Value::Bool(true)  => Ok(Value::Void),
        Value::Bool(false) => Err(Signal::Panic(msg)),
        other => Err(Signal::Panic(format!(
            "assert.true() condition must be bool, got {}",
            other.type_name()
        ))),
    }
}

pub fn assert_false(args: &[Value]) -> EvalResult {
    let cond = args.first()
        .ok_or_else(|| Signal::Panic("assert.false() needs at least 1 argument".into()))?;
    let msg = args.get(1)
        .map(|v| v.to_string())
        .unwrap_or_else(|| "assertion failed: expected false, got true".into());
    match cond {
        Value::Bool(false) => Ok(Value::Void),
        Value::Bool(true)  => Err(Signal::Panic(msg)),
        other => Err(Signal::Panic(format!(
            "assert.false() condition must be bool, got {}",
            other.type_name()
        ))),
    }
}

pub fn assert_null(args: &[Value]) -> EvalResult {
    let val = args.first()
        .ok_or_else(|| Signal::Panic("assert.null() needs at least 1 argument".into()))?;
    match val {
        Value::Null => Ok(Value::Void),
        other => {
            let msg = args.get(1)
                .map(|v| v.to_string())
                .unwrap_or_else(|| format!("assertion failed: expected null, got {other}"));
            Err(Signal::Panic(msg))
        }
    }
}

pub fn assert_not_null(args: &[Value]) -> EvalResult {
    let val = args.first()
        .ok_or_else(|| Signal::Panic("assert.not_null() needs at least 1 argument".into()))?;
    match val {
        Value::Null => {
            let msg = args.get(1)
                .map(|v| v.to_string())
                .unwrap_or_else(|| "assertion failed: expected non-null value, got null".into());
            Err(Signal::Panic(msg))
        }
        _ => Ok(Value::Void),
    }
}

pub fn assert_almost_eq(args: &[Value]) -> EvalResult {
    if args.len() < 3 {
        return Err(Signal::Panic(
            "assert.almost_eq() needs at least 3 arguments: left, right, epsilon".into(),
        ));
    }
    let left = numeric_to_f64(&args[0]).ok_or_else(|| {
        Signal::Panic(format!(
            "assert.almost_eq() first argument must be numeric, got {}",
            args[0].type_name()
        ))
    })?;
    let right = numeric_to_f64(&args[1]).ok_or_else(|| {
        Signal::Panic(format!(
            "assert.almost_eq() second argument must be numeric, got {}",
            args[1].type_name()
        ))
    })?;
    let eps = numeric_to_f64(&args[2]).ok_or_else(|| {
        Signal::Panic(format!(
            "assert.almost_eq() epsilon must be numeric, got {}",
            args[2].type_name()
        ))
    })?;
    if eps.is_nan() || eps < 0.0 {
        return Err(Signal::Panic(format!(
            "assert.almost_eq() epsilon must be non-negative, got {eps}"
        )));
    }
    let diff = (left - right).abs();
    if diff <= eps {
        return Ok(Value::Void);
    }
    let msg = args.get(3)
        .map(|v| v.to_string())
        .unwrap_or_else(|| {
            format!(
                "assertion failed: `{}` and `{}` differ by {} (tolerance {})",
                left, right, diff, eps
            )
        });
    Err(Signal::Panic(msg))
}

pub fn assert_contains(args: &[Value]) -> EvalResult {
    let (haystack, needle) = two_args("assert.contains", args)?;
    let found = match haystack {
        Value::Str(s) => match needle {
            Value::Str(sub) => s.contains(sub.as_str()),
            Value::Char(ch) => s.contains(*ch),
            other => {
                return Err(Signal::Panic(format!(
                    "assert.contains() on string expects string or char needle, got {}",
                    other.type_name()
                )));
            }
        },
        Value::List(list) => list.borrow().iter().any(|item| item.equals(needle)),
        Value::InlineList(list) => list.borrow().items.iter().any(|item| item.equals(needle)),
        Value::Queue(queue) => queue.borrow().iter().any(|item| item.equals(needle)),
        Value::Stack(stack) => stack.borrow().iter().any(|item| item.equals(needle)),
        Value::Dict(dict) => dict.borrow().iter().any(|(k, _)| k.equals(needle)),
        other => {
            return Err(Signal::Panic(format!(
                "assert.contains() not supported on {}",
                other.type_name()
            )));
        }
    };
    if found {
        return Ok(Value::Void);
    }
    Err(Signal::Panic(format_contains_failure(
        args.get(2),
        &haystack.to_string(),
        &needle.to_string(),
    )))
}

// ── Shared helpers (reused by `Interpreter` upgraded dispatch) ─────

pub(crate) fn format_eq_failure(
    custom_msg: Option<&Value>,
    left: &str,
    right: &str,
    negated: bool,
) -> String {
    let detail = if negated {
        format!("assertion failed: left == right\n  left: `{left}`\n right: `{right}`")
    } else {
        format!("assertion failed: left != right\n  left: `{left}`\n right: `{right}`")
    };
    match custom_msg {
        Some(m) => format!("{m}: {detail}"),
        None => detail,
    }
}

pub(crate) fn format_contains_failure(
    custom_msg: Option<&Value>,
    haystack: &str,
    needle: &str,
) -> String {
    let detail = format!("assertion failed: `{haystack}` does not contain `{needle}`");
    match custom_msg {
        Some(m) => format!("{m}: {detail}"),
        None => detail,
    }
}

fn two_args<'a>(name: &str, args: &'a [Value]) -> Result<(&'a Value, &'a Value), Signal> {
    if args.len() < 2 {
        return Err(Signal::Panic(format!("{name}() needs at least 2 arguments")));
    }
    Ok((&args[0], &args[1]))
}

/// Optimization barrier for benchmarks (`black_box(value)`).
///
/// In the tree-walking interpreter this simply returns a clone of `value`
/// through `std::hint::black_box` so the signature and runtime behavior match
/// Criterion-style benchmarks; sema preserves the exact argument type `T`.
pub fn black_box(args: &[Value]) -> EvalResult {
    if args.len() != 1 {
        return Err(Signal::Panic(format!(
            "black_box() expects exactly 1 argument, got {}",
            args.len()
        )));
    }
    Ok(std::hint::black_box(args[0].clone()))
}

fn numeric_to_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Int(n)    => Some(*n as f64),
        Value::I8(n)     => Some(*n as f64),
        Value::I16(n)    => Some(*n as f64),
        Value::I32(n)    => Some(*n as f64),
        Value::U8(n)     => Some(*n as f64),
        Value::U16(n)    => Some(*n as f64),
        Value::U32(n)    => Some(*n as f64),
        Value::UInt(n)   => Some(*n as f64),
        Value::Float(f)  => Some(*f as f64),
        Value::Double(d) => Some(*d),
        _                => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[test]
    fn assert_eq_and_ne_compare_values() {
        assert!(assert_eq(&[Value::Int(3), Value::Int(3)]).is_ok());
        let err = assert_eq(&[Value::Int(3), Value::Int(4)]).unwrap_err();
        assert!(matches!(err, Signal::Panic(m) if m.contains("3") && m.contains("4")));

        assert!(assert_ne(&[Value::Int(3), Value::Int(4)]).is_ok());
        assert!(assert_ne(&[Value::Int(3), Value::Int(3)]).is_err());
    }

    #[test]
    fn assert_true_false_check_bools() {
        assert!(assert_true(&[Value::Bool(true)]).is_ok());
        assert!(assert_true(&[Value::Bool(false)]).is_err());
        assert!(assert_true(&[Value::Int(1)]).is_err());

        assert!(assert_false(&[Value::Bool(false)]).is_ok());
        assert!(assert_false(&[Value::Bool(true)]).is_err());
        assert!(assert_false(&[Value::Int(0)]).is_err());
    }

    #[test]
    fn assert_null_and_not_null() {
        assert!(assert_null(&[Value::Null]).is_ok());
        assert!(assert_null(&[Value::Int(1)]).is_err());
        assert!(assert_not_null(&[Value::Int(1)]).is_ok());
        assert!(assert_not_null(&[Value::Null]).is_err());
    }

    #[test]
    fn assert_almost_eq_checks_tolerance() {
        assert!(assert_almost_eq(&[
            Value::Double(0.1 + 0.2),
            Value::Double(0.3),
            Value::Double(1e-9),
        ]).is_ok());
        assert!(assert_almost_eq(&[
            Value::Double(1.0),
            Value::Double(2.0),
            Value::Double(0.1),
        ]).is_err());
        assert!(assert_almost_eq(&[
            Value::Double(1.0),
            Value::Double(1.0),
            Value::Double(-0.1),
        ]).is_err());
    }

    #[test]
    fn assert_contains_handles_string_and_list_and_dict() {
        let s = Value::Str(Rc::new("ubel stratum".into()));
        let sub = Value::Str(Rc::new("stratum".into()));
        assert!(assert_contains(&[s.clone(), sub]).is_ok());
        assert!(assert_contains(&[s, Value::Char('u')]).is_ok());

        let list = Value::List(Rc::new(RefCell::new(vec![Value::Int(10), Value::Int(20)])));
        assert!(assert_contains(&[list.clone(), Value::Int(20)]).is_ok());
        assert!(assert_contains(&[list, Value::Int(99)]).is_err());

        let dict = Value::Dict(Rc::new(RefCell::new(vec![(Value::str_from("k"), Value::Int(1))])));
        assert!(assert_contains(&[dict.clone(), Value::str_from("k")]).is_ok());
        assert!(assert_contains(&[dict, Value::str_from("missing")]).is_err());
    }

    #[test]
    fn black_box_returns_value_and_checks_arity() {
        assert_eq!(black_box(&[Value::Int(42)]).unwrap(), Value::Int(42));
        let s = Value::str_from("bench");
        assert_eq!(black_box(&[s.clone()]).unwrap(), s);
        assert!(black_box(&[]).is_err());
        assert!(black_box(&[Value::Int(1), Value::Int(2)]).is_err());
    }
}
