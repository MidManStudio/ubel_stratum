// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/CFG_DESIGN.md, section "Evaluation of build.test"
// ============================================================================
// crates/core/src/ast/cfg_filter.rs
//! Three-valued `@cfg` filter for the `build.test` predicate.
//!
//! Only `build.test` and boolean compositions whose outcome is decided by
//! `build.test` are evaluated here. Every other predicate (`true`, `false`,
//! `target.*`, `feature.*`, `build.debug_assertions`, `any()`, `all()`, and
//! key/value comparisons) evaluates to `None` and keeps the annotated item
//! intact until the full `cfg` workstream lands.

use crate::ast::arena::AstArena;
use crate::ast::common::{AttrArg, Attribute};
use crate::ast::declarations::{
    EnumVariant, EnumVariantPayload, FieldDecl, MethodDecl, StructMember, TraitItem,
};
use crate::ast::root::{Import, Item, Program};

/// Return `true` when every `@cfg(...)` attribute on `attrs` keeps the item
/// under `build_test`. Multiple `@cfg(...)` attributes accumulate with AND.
/// Unknown or undecided predicates return `None` and are conservatively kept.
pub fn eval_cfg_build_test(attrs: &[Attribute<'_>], build_test: bool) -> bool {
    for attr in attrs {
        if attr.name != "cfg" {
            continue;
        }
        if attr.args.len() != 1 {
            continue;
        }
        if eval_arg(&attr.args[0], build_test) == Some(false) {
            return false;
        }
    }
    true
}

fn eval_arg(arg: &AttrArg<'_>, build_test: bool) -> Option<bool> {
    match *arg {
        AttrArg::Ident("build.test") => Some(build_test),
        AttrArg::Nested { name: "not", args } if args.len() == 1 => {
            eval_arg(&args[0], build_test).map(|b| !b)
        }
        AttrArg::Nested { name: "all", args } => {
            if args.is_empty() {
                return None;
            }
            let mut all_true = true;
            for inner in args {
                match eval_arg(inner, build_test) {
                    Some(false) => return Some(false),
                    Some(true) => {}
                    None => all_true = false,
                }
            }
            if all_true { Some(true) } else { None }
        }
        AttrArg::Nested { name: "any", args } => {
            if args.is_empty() {
                return None;
            }
            let mut all_false = true;
            for inner in args {
                match eval_arg(inner, build_test) {
                    Some(true) => return Some(true),
                    Some(false) => {}
                    None => all_false = false,
                }
            }
            if all_false { Some(false) } else { None }
        }
        _ => None,
    }
}

/// Remove imports, top-level items, and nested members disabled by `@cfg`
/// when only `build.test` is evaluated.
///
/// Call this after parsing (so syntax errors in disabled code are still
/// reported) and before module loading, linking, and semantic analysis.
pub fn filter_program_build_test<'ast>(
    arena: &'ast AstArena,
    program: &mut Program<'ast>,
    build_test: bool,
) {
    program.imports = filter_imports(arena, program.imports, build_test);
    program.items = filter_items(arena, program.items, build_test);
}

fn filter_imports<'ast>(
    arena: &'ast AstArena,
    imports: &'ast [Import<'ast>],
    build_test: bool,
) -> &'ast [Import<'ast>] {
    if imports.is_empty() {
        return imports;
    }
    let mut kept = arena.vec_with_capacity::<Import<'ast>>(imports.len());
    for imp in imports {
        if eval_cfg_build_test(imp.attributes, build_test) {
            kept.push(*imp);
        }
    }
    kept.into_bump_slice()
}

fn filter_items<'ast>(
    arena: &'ast AstArena,
    items: &'ast [Item<'ast>],
    build_test: bool,
) -> &'ast [Item<'ast>] {
    if items.is_empty() {
        return items;
    }
    let mut kept = arena.vec_with_capacity::<Item<'ast>>(items.len());
    for item in items {
        let keep = match *item {
            Item::Function(f) => eval_cfg_build_test(f.attributes, build_test),
            Item::Struct(s) => eval_cfg_build_test(s.attributes, build_test),
            Item::Enum(e) => eval_cfg_build_test(e.attributes, build_test),
            Item::Trait(t) => eval_cfg_build_test(t.attributes, build_test),
            Item::Impl(i) => eval_cfg_build_test(i.attributes, build_test),
            Item::Extend(e) => eval_cfg_build_test(e.attributes, build_test),
            Item::Const(c) => eval_cfg_build_test(c.attributes, build_test),
            Item::Static(s) => eval_cfg_build_test(s.attributes, build_test),
            Item::TypeAlias(a) => eval_cfg_build_test(a.attributes, build_test),
        };
        if !keep {
            continue;
        }
        let updated = match *item {
            Item::Struct(mut s) => {
                s.members = filter_struct_members(arena, s.members, build_test);
                Item::Struct(s)
            }
            Item::Enum(mut e) => {
                e.variants = filter_enum_variants(arena, e.variants, build_test);
                Item::Enum(e)
            }
            Item::Trait(mut t) => {
                t.items = filter_trait_items(arena, t.items, build_test);
                Item::Trait(t)
            }
            Item::Impl(mut i) => {
                i.methods = filter_methods(arena, i.methods, build_test);
                Item::Impl(i)
            }
            Item::Extend(mut e) => {
                e.methods = filter_methods(arena, e.methods, build_test);
                Item::Extend(e)
            }
            other => other,
        };
        kept.push(updated);
    }
    kept.into_bump_slice()
}

fn filter_struct_members<'ast>(
    arena: &'ast AstArena,
    members: &'ast [StructMember<'ast>],
    build_test: bool,
) -> &'ast [StructMember<'ast>] {
    if members.is_empty() {
        return members;
    }
    let mut kept = arena.vec_with_capacity::<StructMember<'ast>>(members.len());
    for member in members {
        let keep = match *member {
            StructMember::Field(f) => eval_cfg_build_test(f.attributes, build_test),
            StructMember::Method(m) => eval_cfg_build_test(m.attributes, build_test),
            StructMember::Property(p) => eval_cfg_build_test(p.attributes, build_test),
        };
        if keep {
            kept.push(*member);
        }
    }
    kept.into_bump_slice()
}

fn filter_fields<'ast>(
    arena: &'ast AstArena,
    fields: &'ast [FieldDecl<'ast>],
    build_test: bool,
) -> &'ast [FieldDecl<'ast>] {
    if fields.is_empty() {
        return fields;
    }
    let mut kept = arena.vec_with_capacity::<FieldDecl<'ast>>(fields.len());
    for field in fields {
        if eval_cfg_build_test(field.attributes, build_test) {
            kept.push(*field);
        }
    }
    kept.into_bump_slice()
}

fn filter_enum_variants<'ast>(
    arena: &'ast AstArena,
    variants: &'ast [EnumVariant<'ast>],
    build_test: bool,
) -> &'ast [EnumVariant<'ast>] {
    if variants.is_empty() {
        return variants;
    }
    let mut kept = arena.vec_with_capacity::<EnumVariant<'ast>>(variants.len());
    for variant in variants {
        if !eval_cfg_build_test(variant.attributes, build_test) {
            continue;
        }
        let mut updated = *variant;
        if let EnumVariantPayload::Struct(fields) = updated.payload {
            updated.payload = EnumVariantPayload::Struct(filter_fields(arena, fields, build_test));
        }
        kept.push(updated);
    }
    kept.into_bump_slice()
}

fn filter_trait_items<'ast>(
    arena: &'ast AstArena,
    items: &'ast [TraitItem<'ast>],
    build_test: bool,
) -> &'ast [TraitItem<'ast>] {
    if items.is_empty() {
        return items;
    }
    let mut kept = arena.vec_with_capacity::<TraitItem<'ast>>(items.len());
    for item in items {
        let keep = match *item {
            TraitItem::MethodSig(sig) => eval_cfg_build_test(sig.attributes, build_test),
            TraitItem::DefaultMethod(m) => eval_cfg_build_test(m.attributes, build_test),
            TraitItem::AssociatedType { attributes, .. } => {
                eval_cfg_build_test(attributes, build_test)
            }
        };
        if keep {
            kept.push(*item);
        }
    }
    kept.into_bump_slice()
}

fn filter_methods<'ast>(
    arena: &'ast AstArena,
    methods: &'ast [MethodDecl<'ast>],
    build_test: bool,
) -> &'ast [MethodDecl<'ast>] {
    if methods.is_empty() {
        return methods;
    }
    let mut kept = arena.vec_with_capacity::<MethodDecl<'ast>>(methods.len());
    for method in methods {
        if eval_cfg_build_test(method.attributes, build_test) {
            kept.push(*method);
        }
    }
    kept.into_bump_slice()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::common::{AttrOp, AttrValue, Span, TierAnnotation, Visibility};
    use crate::ast::declarations::{
        EnumDecl, ExtendDecl, FunctionDecl, ImplBlock, StructDecl, TraitDecl,
    };
    use crate::ast::root::{ImportKind, Program};
    use crate::ast::statements::Block;
    use crate::ast::types::{Type, TypeKind};

    fn sp() -> Span {
        Span::new(0, 0, 1, 1)
    }

    fn cfg<'a>(arena: &'a AstArena, arg: AttrArg<'a>) -> &'a [Attribute<'a>] {
        let args = arena.alloc_slice_copy(&[arg]);
        arena.alloc_slice_copy(&[Attribute { name: "cfg", args, span: sp() }])
    }

    fn test_fn<'a>(name: &'a str, attributes: &'a [Attribute<'a>]) -> Item<'a> {
        Item::Function(FunctionDecl {
            attributes,
            tier: TierAnnotation::High,
            visibility: Visibility::Private,
            is_async: false,
            name,
            lifetime_params: &[],
            generic_params: &[],
            params: &[],
            return_type: None,
            body: Block::empty(sp()),
            span: sp(),
        })
    }

    fn test_method<'a>(name: &'a str, attributes: &'a [Attribute<'a>]) -> MethodDecl<'a> {
        MethodDecl {
            attributes,
            tier: TierAnnotation::High,
            visibility: Visibility::Private,
            is_async: false,
            name,
            generic_params: &[],
            params: &[],
            return_type: None,
            body: Block::empty(sp()),
            span: sp(),
        }
    }

    #[test]
    fn evaluates_build_test_and_boolean_compositions() {
        let arena = AstArena::new();
        let bt = AttrArg::Ident("build.test");
        let not_bt = AttrArg::Nested { name: "not", args: arena.alloc_slice_copy(&[bt]) };
        let other = AttrArg::Named {
            key: "target.os",
            op: AttrOp::Eq,
            value: AttrValue::Str("linux"),
        };

        assert!(!eval_cfg_build_test(cfg(&arena, bt), false));
        assert!(eval_cfg_build_test(cfg(&arena, bt), true));
        assert!(eval_cfg_build_test(cfg(&arena, not_bt), false));
        assert!(!eval_cfg_build_test(cfg(&arena, not_bt), true));

        // Short-circuiting AND/OR with an undecided predicate.
        let all_bt_other =
            AttrArg::Nested { name: "all", args: arena.alloc_slice_copy(&[bt, other]) };
        assert!(!eval_cfg_build_test(cfg(&arena, all_bt_other), false));
        assert!(eval_cfg_build_test(cfg(&arena, all_bt_other), true));

        let any_not_bt_other =
            AttrArg::Nested { name: "any", args: arena.alloc_slice_copy(&[not_bt, other]) };
        assert!(eval_cfg_build_test(cfg(&arena, any_not_bt_other), false));
        assert!(eval_cfg_build_test(cfg(&arena, any_not_bt_other), true));

        // Unimplemented predicates remain undecided (kept).
        assert!(eval_cfg_build_test(cfg(&arena, AttrArg::Bool(false)), false));
        assert!(eval_cfg_build_test(cfg(&arena, AttrArg::Bool(false)), true));
        assert!(eval_cfg_build_test(
            cfg(&arena, AttrArg::Nested { name: "any", args: &[] }),
            false,
        ));
        assert!(eval_cfg_build_test(
            cfg(&arena, AttrArg::Nested { name: "all", args: &[] }),
            false,
        ));
        assert!(eval_cfg_build_test(cfg(&arena, other), false));

        // Multiple @cfg attributes accumulate with AND.
        let both = arena.alloc_slice_copy(&[
            Attribute { name: "cfg", args: arena.alloc_slice_copy(&[bt]), span: sp() },
            Attribute { name: "cfg", args: arena.alloc_slice_copy(&[not_bt]), span: sp() },
        ]);
        assert!(!eval_cfg_build_test(both, false));
        assert!(!eval_cfg_build_test(both, true));
    }

    #[test]
    fn filters_imports_items_and_nested_members() {
        let arena = AstArena::new();
        let bt = cfg(&arena, AttrArg::Ident("build.test"));
        let not_bt = cfg(
            &arena,
            AttrArg::Nested {
                name: "not",
                args: arena.alloc_slice_copy(&[AttrArg::Ident("build.test")]),
            },
        );
        let int_ty = arena.alloc(Type { kind: TypeKind::Int, span: sp() });
        let path = arena.alloc_slice_copy(&["test_helper"]);

        let imports = arena.alloc_slice_copy(&[
            Import {
                visibility: Visibility::Private,
                attributes: bt,
                kind: ImportKind::Summon { path, alias: None },
                span: sp(),
            },
            Import {
                visibility: Visibility::Private,
                attributes: not_bt,
                kind: ImportKind::Summon { path, alias: None },
                span: sp(),
            },
        ]);

        let s_members = arena.alloc_slice_copy(&[
            StructMember::Field(FieldDecl {
                attributes: bt,
                visibility: Visibility::Private,
                name: "debug_id",
                ty: int_ty,
                span: sp(),
            }),
            StructMember::Field(FieldDecl {
                attributes: &[],
                visibility: Visibility::Private,
                name: "id",
                ty: int_ty,
                span: sp(),
            }),
            StructMember::Method(test_method("check_state", bt)),
        ]);

        let e_fields = arena.alloc_slice_copy(&[
            FieldDecl {
                attributes: bt,
                visibility: Visibility::Private,
                name: "trace",
                ty: int_ty,
                span: sp(),
            },
            FieldDecl {
                attributes: &[],
                visibility: Visibility::Private,
                name: "code",
                ty: int_ty,
                span: sp(),
            },
        ]);
        let variants = arena.alloc_slice_copy(&[
            EnumVariant {
                attributes: bt,
                name: "TestOnly",
                payload: EnumVariantPayload::None,
                span: sp(),
            },
            EnumVariant {
                attributes: &[],
                name: "Err",
                payload: EnumVariantPayload::Struct(e_fields),
                span: sp(),
            },
        ]);

        let trait_items = arena.alloc_slice_copy(&[
            TraitItem::AssociatedType { name: "Probe", attributes: bt, span: sp() },
            TraitItem::DefaultMethod(test_method("verify", not_bt)),
        ]);

        let items = arena.alloc_slice_copy(&[
            test_fn("only_test", bt),
            test_fn("only_app", not_bt),
            Item::Struct(StructDecl {
                attributes: &[],
                visibility: Visibility::Private,
                is_edge: false,
                name: "Item",
                lifetime_params: &[],
                generic_params: &[],
                members: s_members,
                span: sp(),
            }),
            Item::Enum(EnumDecl {
                attributes: &[],
                visibility: Visibility::Private,
                name: "Kind",
                generic_params: &[],
                variants,
                span: sp(),
            }),
            Item::Trait(TraitDecl {
                attributes: &[],
                visibility: Visibility::Private,
                name: "Spec",
                generic_params: &[],
                supertraits: &[],
                items: trait_items,
                span: sp(),
            }),
            Item::Impl(ImplBlock {
                attributes: &[],
                is_unsafe: false,
                tier: None,
                generic_params: &[],
                trait_path: None,
                trait_args: &[],
                target_type: int_ty,
                methods: arena.alloc_slice_copy(&[test_method("m_test", bt)]),
                span: sp(),
            }),
            Item::Extend(ExtendDecl {
                attributes: &[],
                generic_params: &[],
                target_type: int_ty,
                methods: arena.alloc_slice_copy(&[test_method("e_app", not_bt)]),
                span: sp(),
            }),
        ]);

        let mut app_prog = Program { package: None, imports, items, span: sp() };
        filter_program_build_test(&arena, &mut app_prog, false);
        assert_eq!(app_prog.imports.len(), 1);
        assert_eq!(app_prog.items.len(), 6);
        let Item::Struct(s) = app_prog.items[1] else { panic!("expected struct") };
        assert_eq!(s.members.len(), 1);
        let Item::Enum(e) = app_prog.items[2] else { panic!("expected enum") };
        assert_eq!(e.variants.len(), 1);
        let EnumVariantPayload::Struct(fs) = e.variants[0].payload else {
            panic!("expected struct variant");
        };
        assert_eq!(fs.len(), 1);
        let Item::Trait(t) = app_prog.items[3] else { panic!("expected trait") };
        assert_eq!(t.items.len(), 1);
        let Item::Impl(i) = app_prog.items[4] else { panic!("expected impl") };
        assert_eq!(i.methods.len(), 0);
        let Item::Extend(ext) = app_prog.items[5] else { panic!("expected extend") };
        assert_eq!(ext.methods.len(), 1);

        let mut test_prog = Program { package: None, imports, items, span: sp() };
        filter_program_build_test(&arena, &mut test_prog, true);
        assert_eq!(test_prog.imports.len(), 1);
        assert_eq!(test_prog.items.len(), 6);
        let Item::Struct(s) = test_prog.items[1] else { panic!("expected struct") };
        assert_eq!(s.members.len(), 3);
        let Item::Enum(e) = test_prog.items[2] else { panic!("expected enum") };
        assert_eq!(e.variants.len(), 2);
        let Item::Trait(t) = test_prog.items[3] else { panic!("expected trait") };
        assert_eq!(t.items.len(), 1);
        let Item::Impl(i) = test_prog.items[4] else { panic!("expected impl") };
        assert_eq!(i.methods.len(), 1);
        let Item::Extend(ext) = test_prog.items[5] else { panic!("expected extend") };
        assert_eq!(ext.methods.len(), 0);
    }
}
