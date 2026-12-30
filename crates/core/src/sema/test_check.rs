// src/sema/test_check.rs
//! Discovery and validation pass for `@test` attributes.
//!
//! Runs after `type_infer` (or structurally alongside `lifetime_check`) and
//! records every valid top-level `@test` function in `SemaContext::test_fns`
//! so `ubel test` never re-parses attributes. Also enforces mutual exclusion
//! between `@test` and `@bench` and rejects `@test`/`@bench` on non-function
//! declarations.
//!
//! `@cfg(build.test)` filtering runs before sema in `ast::cfg_filter`; other
//! `@cfg` predicates and module/import resolution stay outside this pass.

use crate::ast::common::{AttrArg, AttrOp, AttrValue, Attribute, Span};
use crate::ast::declarations::{FunctionDecl, Param, ParamKind, ReturnType};
use crate::ast::root::{Item, Program};
use crate::ast::types::TypeKind;
use crate::error_management::{errors::TestError, ErrorManager};
use crate::sema::sema_context::{BenchFnMeta, TestFnMeta};
use crate::sema::SemaContext;

/// Inspect every top-level item in `program`, validate `@test` attributes
/// (and `@test`/`@bench` placement and mutual exclusion), and populate
/// `ctx.test_fns`.
pub fn check<'ast>(
    program: &Program<'ast>,
    ctx:     &mut SemaContext,
    errors:  &mut ErrorManager,
) {
    for item in program.items {
        match item {
            Item::Function(f)  => check_function(f, ctx, errors),
            Item::Struct(s)    => reject_attrs(s.attributes, item.kind_name(), errors),
            Item::Enum(e)      => reject_attrs(e.attributes, item.kind_name(), errors),
            Item::Trait(t)     => reject_attrs(t.attributes, item.kind_name(), errors),
            Item::Impl(i)      => reject_attrs(i.attributes, item.kind_name(), errors),
            Item::Extend(e)    => reject_attrs(e.attributes, item.kind_name(), errors),
            Item::Const(c)     => reject_attrs(c.attributes, item.kind_name(), errors),
            Item::Static(s)    => reject_attrs(s.attributes, item.kind_name(), errors),
            Item::TypeAlias(a) => reject_attrs(a.attributes, item.kind_name(), errors),
        }
    }
}

fn reject_attrs(attributes: &[Attribute<'_>], item_kind: &'static str, errors: &mut ErrorManager) {
    for attr in attributes {
        let label = match attr.name {
            "test"  => "test",
            "bench" => "bench",
            _       => continue,
        };
        errors.add_test_error(TestError::InvalidTarget {
            attr: label,
            item_kind,
            span: attr.span,
        });
    }
}

fn check_function(
    f:      &FunctionDecl<'_>,
    ctx:    &mut SemaContext,
    errors: &mut ErrorManager,
) {
    let mut first_test: Option<&Attribute<'_>> = None;
    let mut first_bench: Option<&Attribute<'_>> = None;
    let mut had_error = false;

    for attr in f.attributes {
        match attr.name {
            "test" => {
                if let Some(prev) = first_test {
                    errors.add_test_error(TestError::DuplicateAttribute {
                        fn_name:    f.name.to_string(),
                        first_span: prev.span,
                        dup_span:   attr.span,
                    });
                    had_error = true;
                } else {
                    first_test = Some(attr);
                }
            }
            "bench" => {
                if let Some(prev) = first_bench {
                    errors.add_test_error(TestError::DuplicateBenchAttribute {
                        fn_name:    f.name.to_string(),
                        first_span: prev.span,
                        dup_span:   attr.span,
                    });
                    had_error = true;
                } else {
                    first_bench = Some(attr);
                }
            }
            _ => {}
        }
    }

    if let (Some(test_attr), Some(bench_attr)) = (first_test, first_bench) {
        errors.add_test_error(TestError::ConflictingAttributes {
            fn_name:    f.name.to_string(),
            test_span:  test_attr.span,
            bench_span: bench_attr.span,
        });
        return;
    }

    if let Some(bench_attr) = first_bench {
        check_bench_function(f, bench_attr, had_error, ctx, errors);
        return;
    }

    let Some(test_attr) = first_test else {
        return;
    };

    let mut ignore = false;
    let mut should_panic = false;
    for arg in test_attr.args {
        match arg {
            AttrArg::Ident("ignore")       => ignore = true,
            AttrArg::Ident("should_panic") => should_panic = true,
            other => {
                errors.add_test_error(TestError::UnknownArg {
                    arg:  format_attr_arg(other),
                    span: test_attr.span,
                });
                had_error = true;
            }
        }
    }

    if !f.params.is_empty() {
        errors.add_test_error(TestError::InvalidSignature {
            fn_name: f.name.to_string(),
            reason:  format!(
                "expected 0 parameters, found {}",
                f.params.len()
            ),
            span: f.span,
        });
        had_error = true;
    }

    if let Some(reason) = validate_return_type(f.is_async, f.return_type) {
        errors.add_test_error(TestError::InvalidSignature {
            fn_name: f.name.to_string(),
            reason,
            span: f.return_type.map_or(f.span, |rt| rt.ty.span),
        });
        had_error = true;
    }

    if !had_error {
        ctx.test_fns.push(TestFnMeta {
            name:         f.name.to_string(),
            span:         f.span,
            attr_span:    test_attr.span,
            is_async:     f.is_async,
            ignore,
            should_panic,
        });
    }
}

fn check_bench_function(
    f:          &FunctionDecl<'_>,
    bench_attr: &Attribute<'_>,
    mut had_error: bool,
    ctx:        &mut SemaContext,
    errors:     &mut ErrorManager,
) {
    let mut ignore = false;
    let mut warmup: Option<usize> = None;
    let mut iters: Option<usize> = None;

    for arg in bench_attr.args {
        match arg {
            AttrArg::Ident("ignore") => ignore = true,
            AttrArg::Named { key: "warmup", op: AttrOp::Eq, value: AttrValue::Int(n) } if *n >= 0 => {
                warmup = Some(*n as usize);
            }
            AttrArg::Named { key: "iters", op: AttrOp::Eq, value: AttrValue::Int(n) } if *n >= 1 => {
                iters = Some(*n as usize);
            }
            other => {
                errors.add_test_error(TestError::UnknownBenchArg {
                    arg:  format_attr_arg(other),
                    span: bench_attr.span,
                });
                had_error = true;
            }
        }
    }

    if f.is_async {
        errors.add_test_error(TestError::InvalidBenchSignature {
            fn_name: f.name.to_string(),
            reason:  "async `@bench` functions are not supported yet (planned for TB3)".to_string(),
            span:    f.span,
        });
        had_error = true;
    }

    let has_bencher = match f.params {
        [] => false,
        [param] if is_bencher_param(param) => true,
        [param] => {
            errors.add_test_error(TestError::InvalidBenchSignature {
                fn_name: f.name.to_string(),
                reason:  "a `@bench` parameter must have type `Bencher`".to_string(),
                span:    param.span,
            });
            had_error = true;
            false
        }
        _ => {
            errors.add_test_error(TestError::InvalidBenchSignature {
                fn_name: f.name.to_string(),
                reason:  format!(
                    "expected 0 parameters or 1 `Bencher` parameter, found {}",
                    f.params.len()
                ),
                span: f.span,
            });
            had_error = true;
            false
        }
    };

    if let Some(reason) = validate_bench_return_type(f.return_type) {
        errors.add_test_error(TestError::InvalidBenchSignature {
            fn_name: f.name.to_string(),
            reason,
            span: f.return_type.map_or(f.span, |rt| rt.ty.span),
        });
        had_error = true;
    }

    if !had_error {
        ctx.bench_fns.push(BenchFnMeta {
            name:        f.name.to_string(),
            span:        f.span,
            attr_span:   bench_attr.span,
            ignore,
            warmup,
            iters,
            has_bencher,
        });
    }
}

fn is_bencher_param(param: &Param<'_>) -> bool {
    let ty = match &param.kind {
        ParamKind::Named { ty: Some(t), .. } | ParamKind::Discard { ty: Some(t) } => *t,
        _ => return false,
    };
    matches!(ty.kind, TypeKind::Named { path, args } if path == ["Bencher"] && args.is_empty())
}

fn validate_bench_return_type(return_type: Option<ReturnType<'_>>) -> Option<String> {
    let Some(rt) = return_type else {
        return None;
    };
    if rt.is_fallible {
        return Some("benchmark function cannot have a fallible return type (`!`)".to_string());
    }
    match rt.ty.kind {
        TypeKind::Void => None,
        _ => Some("benchmark function must return `void` (or omit the return type)".to_string()),
    }
}

fn validate_return_type(is_async: bool, return_type: Option<ReturnType<'_>>) -> Option<String> {
    let Some(rt) = return_type else {
        return None;
    };
    if rt.is_fallible {
        return Some("test function cannot have a fallible return type (`!`)".to_string());
    }
    match rt.ty.kind {
        TypeKind::Void if !is_async => None,
        TypeKind::Task(None) if is_async => None,
        TypeKind::Task(Some(inner)) if is_async && matches!(inner.kind, TypeKind::Void) => None,
        _ if is_async => {
            Some("async test function must return `Task<void>` (or omit the return type)".to_string())
        }
        _ => Some("test function must return `void`".to_string()),
    }
}

fn format_attr_arg(arg: &AttrArg<'_>) -> String {
    match arg {
        AttrArg::Ident(name)         => (*name).to_string(),
        AttrArg::Str(s)              => format!("\"{s}\""),
        AttrArg::Int(n)              => n.to_string(),
        AttrArg::Bool(b)             => b.to_string(),
        AttrArg::Named { key, .. }   => (*key).to_string(),
        AttrArg::Nested { name, .. } => format!("{name}(...)"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::arena::AstArena;
    use crate::ast::common::{TierAnnotation, Visibility};
    use crate::ast::declarations::{Param, ParamKind, StructDecl};
    use crate::ast::statements::Block;
    use crate::ast::types::Type;

    fn span_n(n: usize) -> Span {
        Span { start: n, end: n + 1, line: n + 1, column: 1 }
    }

    fn empty_program<'ast>(arena: &'ast AstArena, items: &'ast [Item<'ast>]) -> Program<'ast> {
        Program { package: None, imports: &[], items, span: span_n(0) }
    }

    fn make_fn<'ast>(
        name: &'ast str,
        attributes: &'ast [Attribute<'ast>],
        is_async: bool,
        params: &'ast [Param<'ast>],
        return_type: Option<ReturnType<'ast>>,
        span: Span,
    ) -> Item<'ast> {
        Item::Function(FunctionDecl {
            attributes,
            tier: TierAnnotation::High,
            visibility: Visibility::Private,
            is_async,
            name,
            lifetime_params: &[],
            generic_params: &[],
            params,
            return_type,
            body: Block { stmts: &[], span },
            span,
        })
    }

    #[test]
    fn collects_valid_sync_and_async_tests() {
        let arena = AstArena::new();
        let test_attr = arena.alloc_slice_copy(&[Attribute {
            name: "test", args: &[], span: span_n(1),
        }]);
        let mod_attr = arena.alloc_slice_copy(&[Attribute {
            name: "test",
            args: arena.alloc_slice_copy(&[AttrArg::Ident("ignore"), AttrArg::Ident("should_panic")]),
            span: span_n(3),
        }]);
        let void_ty = arena.alloc(Type { kind: TypeKind::Void, span: span_n(5) });
        let task_void = arena.alloc(Type { kind: TypeKind::Task(Some(void_ty)), span: span_n(6) });

        let items = arena.alloc_slice_copy(&[
            make_fn("t1", test_attr, false, &[], Some(ReturnType { ty: void_ty, is_fallible: false }), span_n(2)),
            make_fn("t2", mod_attr, true, &[], Some(ReturnType { ty: task_void, is_fallible: false }), span_n(4)),
        ]);
        let prog = empty_program(&arena, items);
        let mut ctx = SemaContext::new();
        let mut errors = ErrorManager::new(String::new());

        check(&prog, &mut ctx, &mut errors);
        assert!(!errors.has_errors());
        assert_eq!(ctx.test_fns.len(), 2);
        assert_eq!(ctx.test_fns[0].name, "t1");
        assert!(!ctx.test_fns[0].ignore);
        assert!(!ctx.test_fns[0].should_panic);
        assert!(!ctx.test_fns[0].is_async);

        assert_eq!(ctx.test_fns[1].name, "t2");
        assert!(ctx.test_fns[1].ignore);
        assert!(ctx.test_fns[1].should_panic);
        assert!(ctx.test_fns[1].is_async);
    }

    #[test]
    fn rejects_test_on_struct() {
        let arena = AstArena::new();
        let attrs = arena.alloc_slice_copy(&[Attribute {
            name: "test", args: &[], span: span_n(1),
        }]);
        let items = arena.alloc_slice_copy(&[Item::Struct(StructDecl {
            attributes: attrs,
            visibility: Visibility::Private,
            is_edge: false,
            name: "Foo",
            lifetime_params: &[],
            generic_params: &[],
            members: &[],
            span: span_n(2),
        })]);
        let prog = empty_program(&arena, items);
        let mut ctx = SemaContext::new();
        let mut errors = ErrorManager::new(String::new());

        check(&prog, &mut ctx, &mut errors);
        let errs = errors.take_test_errors();
        assert_eq!(errs.len(), 1);
        assert!(matches!(errs[0], TestError::InvalidTarget { attr: "test", .. }));
    }

    #[test]
    fn rejects_conflicting_duplicate_unknown_arg_and_bad_sig() {
        let arena = AstArena::new();
        let int_ty = arena.alloc(Type { kind: TypeKind::Int, span: span_n(10) });

        let both = arena.alloc_slice_copy(&[
            Attribute { name: "test", args: &[], span: span_n(1) },
            Attribute { name: "bench", args: &[], span: span_n(2) },
        ]);
        let dup = arena.alloc_slice_copy(&[
            Attribute { name: "test", args: &[], span: span_n(3) },
            Attribute { name: "test", args: &[], span: span_n(4) },
        ]);
        let bad_arg = arena.alloc_slice_copy(&[Attribute {
            name: "test",
            args: arena.alloc_slice_copy(&[AttrArg::Ident("bogus")]),
            span: span_n(5),
        }]);
        let bad_sig = arena.alloc_slice_copy(&[Attribute {
            name: "test", args: &[], span: span_n(6),
        }]);
        let params = arena.alloc_slice_copy(&[Param {
            kind: ParamKind::Named { mutable: false, name: "x", ty: Some(int_ty), default: None },
            span: span_n(7),
        }]);

        let items = arena.alloc_slice_copy(&[
            make_fn("both", both, false, &[], None, span_n(11)),
            make_fn("dup", dup, false, &[], None, span_n(12)),
            make_fn("bad_arg", bad_arg, false, &[], None, span_n(13)),
            make_fn("bad_sig", bad_sig, false, params, Some(ReturnType { ty: int_ty, is_fallible: false }), span_n(14)),
        ]);
        let prog = empty_program(&arena, items);
        let mut ctx = SemaContext::new();
        let mut errors = ErrorManager::new(String::new());

        check(&prog, &mut ctx, &mut errors);
        assert!(ctx.test_fns.is_empty());
        let errs = errors.take_test_errors();
        // both(1) + dup(1) + bad_arg(1) + bad_sig params(1) + bad_sig return(1) = 5
        assert_eq!(errs.len(), 5);
    }

    #[test]
    fn collects_valid_bench_and_modifiers() {
        let arena = AstArena::new();
        let plain = arena.alloc_slice_copy(&[Attribute {
            name: "bench", args: &[], span: span_n(1),
        }]);
        let tuned = arena.alloc_slice_copy(&[Attribute {
            name: "bench",
            args: arena.alloc_slice_copy(&[
                AttrArg::Ident("ignore"),
                AttrArg::Named { key: "warmup", op: AttrOp::Eq, value: AttrValue::Int(3) },
                AttrArg::Named { key: "iters", op: AttrOp::Eq, value: AttrValue::Int(25) },
            ]),
            span: span_n(3),
        }]);
        let void_ty = arena.alloc(Type { kind: TypeKind::Void, span: span_n(5) });
        let items = arena.alloc_slice_copy(&[
            make_fn("b1", plain, false, &[], None, span_n(2)),
            make_fn("b2", tuned, false, &[], Some(ReturnType { ty: void_ty, is_fallible: false }), span_n(4)),
        ]);
        let prog = empty_program(&arena, items);
        let mut ctx = SemaContext::new();
        let mut errors = ErrorManager::new(String::new());
        check(&prog, &mut ctx, &mut errors);
        assert!(!errors.has_errors());
        assert_eq!(ctx.bench_fns.len(), 2);
        assert_eq!(ctx.bench_fns[0].name, "b1");
        assert!(!ctx.bench_fns[0].ignore);
        assert_eq!(ctx.bench_fns[0].warmup, None);
        assert_eq!(ctx.bench_fns[0].iters, None);
        assert!(!ctx.bench_fns[0].has_bencher);
        assert_eq!(ctx.bench_fns[1].name, "b2");
        assert!(ctx.bench_fns[1].ignore);
        assert_eq!(ctx.bench_fns[1].warmup, Some(3));
        assert_eq!(ctx.bench_fns[1].iters, Some(25));
        assert!(!ctx.bench_fns[1].has_bencher);
    }

    #[test]
    fn accepts_bencher_param_and_rejects_wrong_param_type() {
        let arena = AstArena::new();
        let attr = arena.alloc_slice_copy(&[Attribute {
            name: "bench", args: &[], span: span_n(1),
        }]);
        let bencher_path = arena.alloc_slice_copy(&["Bencher"]);
        let bencher_ty = arena.alloc(Type {
            kind: TypeKind::Named { path: bencher_path, args: &[] },
            span: span_n(2),
        });
        let int_ty = arena.alloc(Type { kind: TypeKind::Int, span: span_n(3) });
        let ok_params = arena.alloc_slice_copy(&[Param {
            kind: ParamKind::Named { mutable: false, name: "b", ty: Some(bencher_ty), default: None },
            span: span_n(4),
        }]);
        let bad_params = arena.alloc_slice_copy(&[Param {
            kind: ParamKind::Named { mutable: false, name: "x", ty: Some(int_ty), default: None },
            span: span_n(5),
        }]);
        let items = arena.alloc_slice_copy(&[
            make_fn("ok_b", attr, false, ok_params, None, span_n(6)),
            make_fn("bad_p", attr, false, bad_params, None, span_n(7)),
        ]);
        let prog = empty_program(&arena, items);
        let mut ctx = SemaContext::new();
        let mut errors = ErrorManager::new(String::new());
        check(&prog, &mut ctx, &mut errors);
        assert_eq!(ctx.bench_fns.len(), 1);
        assert_eq!(ctx.bench_fns[0].name, "ok_b");
        assert!(ctx.bench_fns[0].has_bencher);
        let errs = errors.take_test_errors();
        assert_eq!(errs.len(), 1);
    }

    #[test]
    fn rejects_bench_duplicate_unknown_arg_and_bad_sig() {
        let arena = AstArena::new();
        let int_ty = arena.alloc(Type { kind: TypeKind::Int, span: span_n(10) });
        let dup = arena.alloc_slice_copy(&[
            Attribute { name: "bench", args: &[], span: span_n(1) },
            Attribute { name: "bench", args: &[], span: span_n(2) },
        ]);
        let bad_arg = arena.alloc_slice_copy(&[Attribute {
            name: "bench",
            args: arena.alloc_slice_copy(&[
                AttrArg::Named { key: "iters", op: AttrOp::Eq, value: AttrValue::Int(0) },
            ]),
            span: span_n(3),
        }]);
        let bad_async = arena.alloc_slice_copy(&[Attribute {
            name: "bench", args: &[], span: span_n(4),
        }]);
        let bad_sig = arena.alloc_slice_copy(&[Attribute {
            name: "bench", args: &[], span: span_n(5),
        }]);
        let params = arena.alloc_slice_copy(&[Param {
            kind: ParamKind::Named { mutable: false, name: "x", ty: Some(int_ty), default: None },
            span: span_n(6),
        }]);
        let items = arena.alloc_slice_copy(&[
            make_fn("dup", dup, false, &[], None, span_n(11)),
            make_fn("bad_arg", bad_arg, false, &[], None, span_n(12)),
            make_fn("bad_async", bad_async, true, &[], None, span_n(13)),
            make_fn("bad_sig", bad_sig, false, params, Some(ReturnType { ty: int_ty, is_fallible: false }), span_n(14)),
        ]);
        let prog = empty_program(&arena, items);
        let mut ctx = SemaContext::new();
        let mut errors = ErrorManager::new(String::new());
        check(&prog, &mut ctx, &mut errors);
        assert!(ctx.bench_fns.is_empty());
        let errs = errors.take_test_errors();
        // dup(1) + bad_arg(1) + bad_async(1) + bad_sig params(1) + bad_sig return(1) = 5
        assert_eq!(errs.len(), 5);
    }
}
