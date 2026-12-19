//! Copying `@copy` struct values (D32.2, slice S2c; provisional, docs/LOW_DESIGN.md).
//!
//! A struct value is shared (an `Rc`) everywhere in the interpreter: `let b = a` makes `b` an alias of `a`. D32.2 says
//! a `@copy` struct is a value that is copied, but only where the LOW rules apply: when it is passed into a LOW
//! function (so also from HIGH or MID, the boundary the owner chose), when a LOW function gives one back, and when it
//! is bound with `let` or assigned inside a LOW function. HIGH and MID code keeps sharing, exactly as before.
//!
//! A copy has its own field map. A nested `@copy` struct is copied too (it is plain data by the rule `copy_check`
//! enforces); everything else a field holds (a string, a shared reference, a raw pointer) is cloned as the value it is.
//! Not `Value::deep_clone`: that would also copy what a reference points at.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::interpreter::value::Value;

use super::Interpreter;

impl<'ast> Interpreter<'ast> {
    /// The value, copied when it is a struct declared `@copy`; any other value is just cloned (shared).
    pub(crate) fn copy_if_copy_struct(&self, v: &Value) -> Value {
        match v {
            Value::Struct { type_name, fields, .. } if self.copy_structs.contains(type_name) => {
                let copied: HashMap<String, Value> =
                    fields.borrow().iter().map(|(k, x)| (k.clone(), self.copy_if_copy_struct(x))).collect();
                let mut out = v.clone();
                if let Value::Struct { fields: new_fields, .. } = &mut out {
                    *new_fields = Rc::new(RefCell::new(copied));
                }
                out
            }
            _ => v.clone(),
        }
    }
}
