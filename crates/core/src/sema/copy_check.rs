//! `@copy` validation (D32.2, slice S2a; provisional, docs/LOW_DESIGN.md).
//!
//! A struct marked `@copy` is copied instead of moved when it is bound to another name, passed by value or given
//! back. As in Rust, that is only sound when every field is itself Copy, so a `@copy` struct may hold:
//!
//! * numbers (every integer and float type), `bool` and `char`;
//! * shared references (`&T`, `&L T`), never `&mut`;
//! * `Ptr<T>` (a raw pointer, which is Copy in Rust too);
//! * other `@copy` structs declared in the program;
//! * a tuple, a fixed-size array or an optional (`T?`) of those.
//!
//! It may not hold a `string` (Rust's `String` is not Copy), a list or another collection, a `Unique`, `Shared` or
//! `SyncShared`, an enum (enums have no `@copy` marker yet), a closure or function value, a `&mut` reference, a
//! slice, a task, or a name this pass cannot see to be Copy (a generic parameter, a struct without `@copy`).
//! A struct that is not marked `@copy` is not looked at: it simply moves.
//!
//! Purely a walk over the declarations: the check needs no inferred types, only the program's own struct and enum
//! names. One violation per bad field. Reported as `MOVE-002` by `sema::analyse`, one layer up, the same split
//! `move_check::Violation` has to `MOVE-001`.
//!
//! Known gaps, in the same spirit as the rest of the move checker: only top-level structs are looked at, `@copy` on
//! anything but a struct is ignored like any other attribute, and a type alias is not followed.

use std::collections::HashSet;

use crate::ast::declarations::{StructDecl, StructMember};
use crate::ast::root::{Item, Program};
use crate::ast::types::{Type, TypeKind};
use crate::lexer::Span;

/// One `@copy` struct field whose type is not Copy.
#[derive(Debug, Clone)]
pub struct Violation {
    pub struct_name: String,
    pub field:       String,
    pub field_span:  Span,
    /// Why the field's type is not Copy, in words (`` `string` is not Copy ``).
    pub reason:      String,
}

/// Does the struct carry `@copy`?
fn is_copy_marked(s: &StructDecl<'_>) -> bool {
    s.attributes.iter().any(|a| a.name == "copy")
}

/// The names the walk needs to see a field's type for what it is.
struct Names<'a> {
    copy_structs:  HashSet<&'a str>,
    plain_structs: HashSet<&'a str>,
    enums:         HashSet<&'a str>,
}

fn collect<'a>(program: &Program<'a>) -> Names<'a> {
    let mut names = Names { copy_structs: HashSet::new(), plain_structs: HashSet::new(), enums: HashSet::new() };
    for item in program.items {
        match item {
            Item::Struct(s) => {
                if is_copy_marked(s) {
                    names.copy_structs.insert(s.name);
                } else {
                    names.plain_structs.insert(s.name);
                }
            }
            Item::Enum(e) => {
                names.enums.insert(e.name);
            }
            _ => {}
        }
    }
    names
}

/// `Ok(())` when a value of this type is Copy, otherwise the reason it is not.
fn copy_reason(ty: &Type<'_>, names: &Names<'_>) -> Result<(), String> {
    match &ty.kind {
        TypeKind::Int | TypeKind::Uint | TypeKind::Long | TypeKind::Ulong | TypeKind::Short | TypeKind::Ushort
        | TypeKind::Byte | TypeKind::Ubyte | TypeKind::Float | TypeKind::Double | TypeKind::Bool | TypeKind::Char
        | TypeKind::I8 | TypeKind::I16 | TypeKind::I32 | TypeKind::I64
        | TypeKind::U8 | TypeKind::U16 | TypeKind::U32 | TypeKind::U64
        | TypeKind::F32 | TypeKind::F64 | TypeKind::Isize | TypeKind::Usize => Ok(()),
        TypeKind::Str => Err("`string` is not Copy (as Rust's `String`)".to_string()),
        TypeKind::Void => Err("`void` has no value to copy".to_string()),
        TypeKind::List(_) => Err("a list is not Copy".to_string()),
        TypeKind::Dictionary(_) => Err("a dictionary is not Copy".to_string()),
        TypeKind::Set(_) => Err("a set is not Copy".to_string()),
        TypeKind::Queue(_) => Err("a queue is not Copy".to_string()),
        TypeKind::Stack(_) => Err("a stack is not Copy".to_string()),
        TypeKind::InlineList(_) => Err("an inline list is not Copy".to_string()),
        TypeKind::Slice(_) => Err("a slice is not Copy".to_string()),
        TypeKind::Fallible(_) => Err("a fallible value is not Copy".to_string()),
        TypeKind::Task(_) => Err("a task is not Copy".to_string()),
        TypeKind::Dyn { name, .. } => Err(format!("`dyn {name}` is not Copy")),
        TypeKind::Function(_) => Err("a function or closure value is not Copy".to_string()),
        TypeKind::Infer => Err("a field type that is not written out cannot be checked".to_string()),
        TypeKind::Reference { mutable: true, .. } => Err("a `&mut` reference is not Copy".to_string()),
        TypeKind::Reference { mutable: false, .. } => Ok(()),
        TypeKind::Optional(inner) => copy_reason(inner, names),
        TypeKind::Array { elem, .. } => copy_reason(elem, names),
        TypeKind::Tuple(items) => {
            for item in items.iter() {
                copy_reason(item, names)?;
            }
            Ok(())
        }
        TypeKind::Named { path, .. } => {
            if path.len() != 1 {
                return Err(format!("`{}` is not known to be Copy", path.join(".")));
            }
            let name = path[0];
            if name == "Ptr" || names.copy_structs.contains(name) {
                Ok(())
            } else if names.plain_structs.contains(name) {
                Err(format!("struct `{name}` is not `@copy`"))
            } else if names.enums.contains(name) {
                Err(format!("enum `{name}` is not Copy (an enum has no `@copy` marker yet)"))
            } else if matches!(name, "Unique" | "Shared" | "SyncShared") {
                Err(format!("`{name}` owns memory and is never Copy"))
            } else {
                Err(format!("`{name}` is not known to be Copy"))
            }
        }
    }
}

/// Every field of every `@copy` struct whose type is not Copy.
pub fn check_program<'ast>(program: &Program<'ast>) -> Vec<Violation> {
    let names = collect(program);
    let mut violations = Vec::new();
    for item in program.items {
        let Item::Struct(s) = item else { continue };
        if !is_copy_marked(s) {
            continue;
        }
        for member in s.members {
            let StructMember::Field(field) = member else { continue };
            if let Err(reason) = copy_reason(field.ty, &names) {
                violations.push(Violation {
                    struct_name: s.name.to_string(),
                    field:       field.name.to_string(),
                    field_span:  field.span,
                    reason,
                });
            }
        }
    }
    violations
}
