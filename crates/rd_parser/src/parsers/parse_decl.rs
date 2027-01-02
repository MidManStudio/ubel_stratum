// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/ubel_stratum_rd.md, section "parsers/parse_decl.rs"
// ============================================================================
//
// crates/rd_parser/src/parsers/parse_decl.rs
//
// Declaration parser: fn, struct, enum, trait, impl, extend, const, type alias.
//
// EBNF summary (see docs/ubel.ebnf for full spec):
//   Item        ::= FunctionDecl | StructDecl | EnumDecl | TraitDecl |
//                   ImplBlock | ExtendDecl | ConstDecl | TypeAlias
//   FunctionDecl::= TierAttr? Attributes? "pub"? "async"? "fn" Ident
//                   LifetimeParams? GenericParams? "(" ParamList? ")" ReturnSpec? Block
//   StructDecl  ::= "pub"? "edge"? "struct" Ident LifetimeParams? GenericParams? "{" StructBody "}"
//   ... (see EBNF for full rules)

use ubel_stratum::{
    ast::{
        common::{Attribute, TierAnnotation, TraitBound, Visibility},
        declarations::{
            ConstDecl, EnumDecl, EnumVariant, EnumVariantPayload, ExtendDecl,
            FieldDecl, FunctionDecl, ImplBlock, MethodDecl, MethodSig,
            Param, ParamKind, PropertyDecl, ReturnType, StaticDecl, StructDecl,
            StructMember, TraitDecl, TraitItem, TypeAlias,
        },
        root::{Item, Import, ImportItem, ImportItems, ImportKind, PackageDecl},
        types::Type,
    },
    error_management::errors::ParseContext,
    lexer::{Span, TokenType},
};

use crate::parser::{cap, Parser};
use crate::parsers::parse_attr::{extract_tier_from_attrs, has_own_tier, is_cfg_attribute};

impl<'ast, 'tok> Parser<'ast, 'tok> {

    // ── Visibility ────────────────────────────────────────────────────────────

    #[inline(always)]
    pub(crate) fn parse_visibility(&mut self) -> Visibility {
        if self.cursor.eat(&TokenType::Pub) { Visibility::Public }
        else { Visibility::Private }
    }

    // ── Top-level item dispatcher ─────────────────────────────────────────────

    /// Parse one top-level item OR a `@attr(...) { item item item }`
    /// attribute block, pushing whatever it produces into `out`.
    ///
    /// A block applies its attrs/tier to every item inside, wholesale — but
    /// only where an inner item didn't already write its own `@tier(...)`
    /// (checked specifically, not "any attrs present"), so an unrelated
    /// `@doc(...)` on one item doesn't silently opt it out of the block's
    /// tier. The block's generic attrs are always appended regardless. See
    /// docs/PARSER_RULES.md §5.7.
    pub(crate) fn parse_item_or_block(&mut self, out: &mut Vec<Item<'ast>>) {
        let wrote_attrs = self.cursor.is_at(&TokenType::At);
        let (attrs, tier_opt) = if wrote_attrs {
            self.parse_attribute_list()
        } else {
            (&[][..], None)
        };
        let tier = tier_opt.unwrap_or(self.default_tier);

        // Block form — recurse so nested blocks work for free, then apply
        // this block's attrs/tier to whatever each recursive call produced.
        // `wrote_attrs`, not "has attributes": after a rejected one the braces
        // still group items, and must not be reported a second time.
        if wrote_attrs && self.cursor.is_at(&TokenType::LeftBrace) {
            self.cursor.advance(); // consume `{`
            loop {
                while self.eat_sep() {}
                if self.cursor.is_at(&TokenType::RightBrace) || self.cursor.is_eof() { break; }
                let before = out.len();
                self.parse_item_or_block(out);
                let newly_added: Vec<Item<'ast>> = out.split_off(before);
                for item in newly_added {
                    out.push(self.apply_block_attrs(item, attrs, tier));
                }
                if before == out.len() {
                    // The recursive call emitted an error and produced
                    // nothing (already recovered internally) — avoid
                    // spinning forever on the same token.
                    break;
                }
            }
            if let Err(e) = self.cursor.expect(&TokenType::RightBrace) {
                self.emit(crate::error::from_cursor(e, ParseContext::TopLevel));
            }
            return;
        }

        let vis = self.parse_visibility();

        // `safe extern fn ...`: `safe` is a contextual word, read by its text and only when `extern`
        // follows it, so it stays a valid identifier everywhere else. docs/FFI_DESIGN.md, D19.
        let is_safe = matches!(self.cursor.peek(), TokenType::Ident(w) if w == "safe")
            && matches!(self.cursor.peek_nth(1), TokenType::Extern);
        if is_safe { self.cursor.advance(); }

        let prev = self.enter(ParseContext::TopLevel);
        let result = match self.cursor.peek().clone() {
            TokenType::Extern =>
                self.parse_extern_item(attrs, tier_opt, vis, is_safe),
            TokenType::Async | TokenType::Fn =>
                self.parse_fn_decl(attrs, tier, vis).map(Item::Function),
            TokenType::Edge | TokenType::Struct =>
                self.parse_struct_decl(attrs, vis).map(Item::Struct),
            TokenType::Enum  =>
                self.parse_enum_decl(attrs, vis).map(Item::Enum),
            TokenType::Trait =>
                self.parse_trait_decl(attrs, vis).map(Item::Trait),
            TokenType::Impl  =>
                self.parse_impl_block(attrs).map(Item::Impl),
            TokenType::Unsafe =>
                self.parse_unsafe_impl(attrs).map(Item::Impl),
            TokenType::Extend =>
                self.parse_extend_decl(attrs).map(Item::Extend),
            TokenType::Const => {
                self.reject_own_tier_on_const(attrs);
                self.parse_const_decl(attrs, vis).map(Item::Const)
            }
            TokenType::Static => {
                self.require_high_tier_on_static(attrs, tier_opt);
                self.parse_static_decl(attrs, vis).map(Item::Static)
            }
            TokenType::TypeKw =>
                self.parse_type_alias(attrs, vis).map(Item::TypeAlias),
            _ => {
                self.expected(&[
                    "'fn'", "'struct'", "'enum'", "'trait'",
                    "'impl'", "'extend'", "'const'", "'static'", "'type'",
                ]);
                self.recover_to_decl();
                None
            }
        };
        self.leave(prev);

        match result {
            Some(item) => out.push(item),
            None => {
                // The item parser already emitted an error and advanced past
                // garbage. If we're still stuck, force advance to avoid an
                // infinite loop — mirrors parse_program.rs's old recovery.
                if !self.cursor.is_eof() && !matches!(self.cursor.peek(),
                    TokenType::Fn | TokenType::Struct | TokenType::Enum |
                    TokenType::Trait | TokenType::Impl | TokenType::Extend |
                    TokenType::Extern |
                    TokenType::Const | TokenType::Static | TokenType::TypeKw |
                    TokenType::Pub |
                    TokenType::At | TokenType::Edge | TokenType::RightBrace |
                    TokenType::Eof
                ) {
                    self.cursor.advance();
                }
            }
        }
    }

    /// Applies a block's attrs/tier to one item parsed inside it. A function
    /// takes the tier itself. A struct, an `impl`, an `extend` and a trait pass it on to
    /// each of their methods that writes no `@tier` of its own, unless the item
    /// writes one (then its methods already took it at parse time). Everything
    /// else just gets the generic attrs appended. `has_own_tier` gates the tier
    /// override specifically (not "attrs.is_empty()"), so e.g. a lone
    /// `@doc(...)` on one function doesn't silently pull it out of the
    /// block's tier.
    fn apply_block_attrs(
        &self, item: Item<'ast>, block_attrs: &'ast [Attribute<'ast>], block_tier: TierAnnotation,
    ) -> Item<'ast> {
        // The methods of one block-less item that write no tier of their own,
        // moved to the block's tier. Nothing is allocated when none moves.
        let retier_methods = |methods: &'ast [MethodDecl<'ast>]| -> &'ast [MethodDecl<'ast>] {
            if methods.iter().all(|m| has_own_tier(m.attributes)) { return methods; }
            let mut moved: Vec<MethodDecl<'ast>> = Vec::with_capacity(methods.len());
            for m in methods {
                let mut m = m.clone();
                if !has_own_tier(m.attributes) { m.tier = block_tier; }
                moved.push(m);
            }
            self.arena.alloc_slice_clone(&moved)
        };
        let retier_trait_items = |items: &'ast [TraitItem<'ast>]| -> &'ast [TraitItem<'ast>] {
            let mut moved: Vec<TraitItem<'ast>> = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    TraitItem::MethodSig(sig) if !has_own_tier(sig.attributes) => {
                        let mut sig = sig.clone();
                        sig.tier = block_tier;
                        moved.push(TraitItem::MethodSig(sig));
                    }
                    TraitItem::DefaultMethod(m) if !has_own_tier(m.attributes) => {
                        let mut m = m.clone();
                        m.tier = block_tier;
                        moved.push(TraitItem::DefaultMethod(m));
                    }
                    other => moved.push(other.clone()),
                }
            }
            self.arena.alloc_slice_clone(&moved)
        };
        let retier_members = |members: &'ast [StructMember<'ast>]| -> &'ast [StructMember<'ast>] {
            let mut moved: Vec<StructMember<'ast>> = Vec::with_capacity(members.len());
            for member in members {
                match member {
                    StructMember::Method(m) if !has_own_tier(m.attributes) => {
                        let mut m = m.clone();
                        m.tier = block_tier;
                        moved.push(StructMember::Method(m));
                    }
                    other => moved.push(other.clone()),
                }
            }
            self.arena.alloc_slice_clone(&moved)
        };

        let merge_attrs = |own: &'ast [Attribute<'ast>]| -> &'ast [Attribute<'ast>] {
            if block_attrs.is_empty() { return own; }
            if own.is_empty() { return block_attrs; }
            let mut merged: Vec<Attribute<'ast>> = Vec::with_capacity(own.len() + block_attrs.len());
            merged.extend_from_slice(own);
            merged.extend_from_slice(block_attrs);
            self.arena.alloc_slice_clone(&merged)
        };

        match item {
            Item::Function(mut f) => {
                if !has_own_tier(f.attributes) { f.tier = block_tier; }
                f.attributes = merge_attrs(f.attributes);
                Item::Function(f)
            }
            Item::Struct(mut s) => {
                if !has_own_tier(s.attributes) { s.members = retier_members(s.members); }
                s.attributes = merge_attrs(s.attributes);
                Item::Struct(s)
            }
            Item::Enum(mut e)   => { e.attributes = merge_attrs(e.attributes); Item::Enum(e) }
            Item::Trait(mut t) => {
                if !has_own_tier(t.attributes) { t.items = retier_trait_items(t.items); }
                t.attributes = merge_attrs(t.attributes);
                Item::Trait(t)
            }
            Item::Impl(mut i) => {
                if i.tier.is_none() && !has_own_tier(i.attributes) {
                    i.tier = Some(block_tier);
                    i.methods = retier_methods(i.methods);
                }
                i.attributes = merge_attrs(i.attributes);
                Item::Impl(i)
            }
            Item::Extend(mut e) => {
                if !has_own_tier(e.attributes) { e.methods = retier_methods(e.methods); }
                e.attributes = merge_attrs(e.attributes);
                Item::Extend(e)
            }
            Item::Const(mut c)     => { c.attributes = merge_attrs(c.attributes); Item::Const(c) }
            // A block's `@tier` is deliberately not applied to a static
            // (always HIGH) or a const (tier-agnostic), only its generic
            // attributes, so `@tier(low) { const N = 1  fn f() {} }` stays
            // legal. See `parse_item_or_block` for the direct-annotation check.
            Item::Static(mut s)    => { s.attributes = merge_attrs(s.attributes); Item::Static(s) }
            Item::TypeAlias(mut t) => { t.attributes = merge_attrs(t.attributes); Item::TypeAlias(t) }
        }
    }

    // ── Entries of a body ─────────────────────────────────────────────────────

    /// One entry of a struct, enum, trait, `impl` or `extend` body: a member
    /// with its attributes, or `@cfg(..) { member member }`, which gives the
    /// attributes to every member inside. `member` parses one member, given
    /// all the attributes that apply to it; `recover` resynchronises after one
    /// that failed inside a block. Returns `false` when the caller has to.
    fn parse_body_entry<T>(
        &mut self,
        out:     &mut Vec<T>,
        outer:   &'ast [Attribute<'ast>],
        member:  &mut dyn FnMut(&mut Self, &'ast [Attribute<'ast>]) -> Option<T>,
        recover: fn(&mut Self),
    ) -> bool {
        let wrote_attrs = self.cursor.is_at(&TokenType::At);
        let own: &'ast [Attribute<'ast>] = if wrote_attrs {
            self.parse_attribute_list().0
        } else {
            &[]
        };
        let attrs = self.join_attrs(own, outer);

        if wrote_attrs && self.cursor.is_at(&TokenType::LeftBrace) {
            self.require_cfg_only(own, "a block inside a body");
            if !self.enter_nesting() {
                self.leave_nesting();
                return false;
            }
            let open_span = self.span();
            self.cursor.advance(); // consume `{`
            loop {
                while self.eat_sep() {}
                if self.cursor.is_at(&TokenType::RightBrace) || self.cursor.is_eof() { break; }
                let pos_before = self.cursor.position();
                if !self.parse_body_entry(out, attrs, member, recover) {
                    recover(self);
                }
                self.guard_progress(pos_before);
            }
            if !self.cursor.eat(&TokenType::RightBrace) {
                let at = self.span();
                self.emit(crate::error::unclosed('{', open_span, None, at));
            }
            self.leave_nesting();
            return true;
        }

        match member(self, attrs) {
            Some(m) => { out.push(m); true }
            None => false,
        }
    }

    /// `own` followed by `outer`, allocating only when both have entries.
    fn join_attrs(
        &self,
        own:   &'ast [Attribute<'ast>],
        outer: &'ast [Attribute<'ast>],
    ) -> &'ast [Attribute<'ast>] {
        if outer.is_empty() { return own; }
        if own.is_empty() { return outer; }
        let mut all: Vec<Attribute<'ast>> = Vec::with_capacity(own.len() + outer.len());
        all.extend_from_slice(own);
        all.extend_from_slice(outer);
        self.arena.alloc_slice_clone(&all)
    }

    /// Reports the first attribute other than `@cfg` / `@cfg_attr` in a place
    /// that only takes those two.
    fn require_cfg_only(&mut self, attrs: &'ast [Attribute<'ast>], place: &str) {
        if let Some(other) = attrs.iter().find(|a| !is_cfg_attribute(a)) {
            let reason = format!("only `@cfg` and `@cfg_attr` can be written on {}", place);
            self.emit(crate::error::illegal_here(
                &format!("@{}", other.name),
                &reason,
                other.span,
                Some("move the attribute to a declaration or a method"),
            ));
        }
    }

    // ── Function declaration ──────────────────────────────────────────────────

    pub(crate) fn parse_fn_decl(
        &mut self,
        attrs: &'ast [Attribute<'ast>],
        tier:  TierAnnotation,
        vis:   Visibility,
    ) -> Option<FunctionDecl<'ast>> {
        let prev = self.enter(ParseContext::FunctionDecl);
        let lo   = self.span();

        let is_async = self.cursor.eat(&TokenType::Async);
        if let Err(e) = self.cursor.expect(&TokenType::Fn) {
            self.emit(crate::error::from_cursor(e, ParseContext::FunctionDecl));
            self.leave(prev);
            return None;
        }

        let (name, _) = self.expect_ident()?;

        // [lifetime L, ...] then <T: Bound, ...>
        let lifetime_params = self.parse_lifetime_params();
        let generic_params  = self.parse_generic_params();

        // Parameter list
        let open_span = self.span();
        if let Err(e) = self.cursor.expect(&TokenType::LeftParen) {
            self.emit(crate::error::from_cursor(e, ParseContext::FunctionParam));
            self.leave(prev);
            return None;
        }
        let params = self.parse_param_list();
        if !self.cursor.eat(&TokenType::RightParen) {
            let at = self.span();
            self.emit(crate::error::unclosed('(', open_span, None, at));
        }

        // Return type (optional)
        let return_type = self.parse_return_spec();

        // Body
        let body = self.parse_block()?;

        let span = lo.merge(&body.span);

        let prev_tier = self.enter_tier(tier);
        self.leave_tier(prev_tier);
        self.leave(prev);

        Some(FunctionDecl {
            attributes: attrs,
            tier,
            visibility: vis,
            is_async,
            name,
            lifetime_params,
            generic_params,
            params,
            return_type,
            body,
            span,
        })
    }

    // -- Extern declarations (docs/FFI_DESIGN.md, D13 to D24) ------------------------------------

    /// `extern fn` and `extern type`, with the cursor on `extern` (`pub` and `safe` already read).
    ///
    /// Both desugar to nodes the AST already has, so nothing downstream needs a new node. They carry an
    /// attribute named `extern` that user code cannot write (`@extern` does not parse: `extern` is a
    /// keyword, and an attribute name must be an identifier). An `extern fn` becomes a function with an
    /// empty body and `@tier(low)`; an `extern type` becomes a struct with no members.
    pub(crate) fn parse_extern_item(
        &mut self,
        attrs:    &'ast [Attribute<'ast>],
        tier_opt: Option<TierAnnotation>,
        vis:      Visibility,
        is_safe:  bool,
    ) -> Option<Item<'ast>> {
        let lo = self.span();
        self.cursor.advance(); // `extern`
        if self.cursor.is_at(&TokenType::Async) {
            let span = self.span();
            self.illegal_in_extern(
                "`async` on an extern fn".to_string(),
                "C functions are not tasks: an extern fn is called directly and returns its result",
                span,
                Some("remove `async`"),
            );
            self.cursor.advance();
        }
        match self.cursor.peek().clone() {
            TokenType::Fn =>
                self.parse_extern_fn(attrs, tier_opt, vis, is_safe, lo).map(Item::Function),
            TokenType::TypeKw =>
                self.parse_extern_type(attrs, vis, is_safe, lo).map(Item::Struct),
            _ => {
                self.expected(&["'fn'", "'type'"]);
                self.recover_to_decl();
                None
            }
        }
    }

    /// The attribute list of an extern item: the user's own, then a synthesized `@tier(low)` (only for a
    /// function that wrote no tier, so a `@tier(...) { }` block cannot move it: `has_own_tier` sees it),
    /// then the `extern` marker, with the argument `safe` for `safe extern fn`.
    fn extern_attrs(
        &mut self,
        attrs:     &'ast [Attribute<'ast>],
        with_tier: bool,
        is_safe:   bool,
        at:        Span,
    ) -> &'ast [Attribute<'ast>] {
        use ubel_stratum::ast::common::AttrArg;
        let mut all: Vec<Attribute<'ast>> = Vec::with_capacity(attrs.len() + 2);
        all.extend_from_slice(attrs);
        if with_tier && !has_own_tier(attrs) {
            let low = self.arena.alloc_slice_clone(&[AttrArg::Ident("low")]);
            all.push(Attribute { name: "tier", args: low, span: at });
        }
        let args: &'ast [AttrArg<'ast>] = if is_safe {
            self.arena.alloc_slice_clone(&[AttrArg::Ident("safe")])
        } else {
            &[]
        };
        all.push(Attribute { name: "extern", args, span: at });
        self.arena.alloc_slice_clone(&all)
    }

    fn illegal_in_extern(&mut self, what: String, reason: &str, span: Span, suggestion: Option<&str>) {
        self.emit(ubel_stratum::error_management::errors::ParseError::IllegalInContext {
            what,
            reason:     reason.to_string(),
            span,
            suggestion: suggestion.map(|s| s.to_string()),
        });
    }

    /// D15 (docs/FFI_DESIGN.md): an extern signature spells integers by width. Ubel's `int` is 64-bit and a C `int`
    /// is 32-bit, so the names that could mean either are refused here, with the spelling to write instead.
    /// `float` and `double` mean what they mean in C and stay allowed.
    fn check_extern_type(&mut self, t: &ubel_stratum::ast::types::Type) {
        use ubel_stratum::ast::types::TypeKind as K;
        let (what, write) = match t.kind {
            K::Int => ("`int`", "`i64` (Ubel's int) or `i32` (a C int)"),
            K::Long => ("`long`", "`i64`"),
            K::Uint => ("`uint`", "`u32` or `u64`, whichever the C function takes"),
            K::Ulong => ("`ulong`", "`u64`"),
            K::Short => ("`short`", "`i16`"),
            K::Ushort => ("`ushort`", "`u16`"),
            K::Byte => ("`byte`", "`i8` or `u8`"),
            K::Ubyte => ("`ubyte`", "`u8`"),
            // `Ptr<int>` is `int` in an extern signature: a pointer is checked through what it points to.
            K::Named { args, .. } => {
                for a in args.iter() {
                    self.check_extern_type(a);
                }
                return;
            }
            _ => return,
        };
        let hint = format!("write {}", write);
        self.illegal_in_extern(
            format!("{} in an extern signature", what),
            "an extern signature spells integers by width, because Ubel's integer names do not match C's on every target",
            t.span,
            Some(&hint),
        );
    }

    fn parse_extern_fn(
        &mut self,
        attrs:    &'ast [Attribute<'ast>],
        tier_opt: Option<TierAnnotation>,
        vis:      Visibility,
        is_safe:  bool,
        lo:       Span,
    ) -> Option<FunctionDecl<'ast>> {
        let prev = self.enter(ParseContext::FunctionDecl);
        self.cursor.advance(); // `fn`
        let Some((name, _)) = self.expect_ident() else {
            self.leave(prev);
            return None;
        };

        // An extern fn is always LOW: C code owns its memory, outside the collector and the arenas.
        if let Some(t) = tier_opt {
            if t != TierAnnotation::Low {
                let span = Self::own_tier_attr_span(attrs).unwrap_or(lo);
                self.illegal_in_extern(
                    format!("`@tier({})` on an extern fn", if t == TierAnnotation::Mid { "mid" } else { "high" }),
                    "an extern fn is always LOW tier, because C code owns its memory",
                    span,
                    Some("remove the annotation or write `@tier(low)`"),
                );
            }
        }

        if matches!(self.cursor.peek(), TokenType::Less | TokenType::LeftBracket) {
            let span = self.span();
            self.illegal_in_extern(
                "generics on an extern fn".to_string(),
                "C functions are not generic: an extern fn has one fixed signature",
                span,
                None,
            );
            let _ = self.parse_lifetime_params();
            let _ = self.parse_generic_params();
        }

        let open_span = self.span();
        if let Err(e) = self.cursor.expect(&TokenType::LeftParen) {
            self.emit(crate::error::from_cursor(e, ParseContext::FunctionParam));
            self.leave(prev);
            return None;
        }
        let params = self.parse_param_list();
        let close_span = self.span();
        if !self.cursor.eat(&TokenType::RightParen) {
            let at = self.span();
            self.emit(crate::error::unclosed('(', open_span, None, at));
        }
        for p in params {
            let bad = match p.kind {
                ParamKind::Named { ty: Some(_), default: None, .. } => None,
                ParamKind::Discard { ty: Some(_) } => None,
                ParamKind::Named { default: Some(_), .. } => Some("a default value"),
                ParamKind::Named { ty: None, .. } | ParamKind::Discard { ty: None } => Some("a parameter without a type"),
                _ => Some("a `self` parameter"),
            };
            if let Some(what) = bad {
                self.illegal_in_extern(
                    format!("{} in an extern fn", what),
                    "an extern fn describes a C function: each parameter has a name and a type and nothing else",
                    p.span,
                    None,
                );
            }
        }

        for p in params {
            if let ParamKind::Named { ty: Some(t), .. } | ParamKind::Discard { ty: Some(t) } = p.kind {
                self.check_extern_type(t);
            }
        }

        // The result type has no arrow and `fn(...)` is itself a type, so a declaration without a result
        // would swallow the `fn` of the next item as its type. A result must start on the line of the `)`.
        let result_on_this_line = self.cursor.peek_token().span.line == close_span.line;
        let return_type = if result_on_this_line { self.parse_return_spec() } else { None };
        if let Some(rt) = &return_type {
            self.check_extern_type(rt.ty);
            if rt.is_fallible || matches!(rt.ty.kind, ubel_stratum::ast::types::TypeKind::Fallible(_)) {
                self.illegal_in_extern(
                    "a fallible return type on an extern fn".to_string(),
                    "C has no fallible returns: a function reports failure through its result value",
                    close_span,
                    None,
                );
            }
        }

        // A declaration only: the body is the C function.
        if self.cursor.is_at(&TokenType::LeftBrace) {
            let span = self.span();
            self.illegal_in_extern(
                "a body on an extern fn".to_string(),
                "an extern fn is declared here and defined in C, so it has no body",
                span,
                Some("remove the body"),
            );
            self.cursor.skip_balanced(&TokenType::LeftBrace, &TokenType::RightBrace);
        }

        let attributes = self.extern_attrs(attrs, true, is_safe, lo);
        self.leave(prev);
        Some(FunctionDecl {
            attributes,
            tier: TierAnnotation::Low,
            visibility: vis,
            is_async: false,
            name,
            lifetime_params: &[],
            generic_params: &[],
            params,
            return_type,
            body: ubel_stratum::ast::statements::Block::empty(close_span),
            span: lo.merge(&close_span),
        })
    }

    fn parse_extern_type(
        &mut self,
        attrs:   &'ast [Attribute<'ast>],
        vis:     Visibility,
        is_safe: bool,
        lo:      Span,
    ) -> Option<StructDecl<'ast>> {
        let prev = self.enter(ParseContext::StructDecl);
        self.cursor.advance(); // `type`
        let Some((name, name_span)) = self.expect_ident() else {
            self.leave(prev);
            return None;
        };
        if is_safe {
            self.illegal_in_extern(
                "`safe` on an extern type".to_string(),
                "`safe` marks a function that is safe to call; a type has no calls",
                name_span,
                Some("remove `safe`"),
            );
        }
        if matches!(
            self.cursor.peek(),
            TokenType::Equal | TokenType::Less | TokenType::LeftBracket | TokenType::LeftBrace
        ) {
            let span = self.span();
            self.illegal_in_extern(
                "a definition on an extern type".to_string(),
                "an extern type is an opaque C handle: it has no fields, no generics and no value to alias",
                span,
                Some("write `extern type Name` and nothing after the name"),
            );
            self.recover_to_decl();
        }
        let attributes = self.extern_attrs(attrs, false, false, lo);
        self.leave(prev);
        Some(StructDecl {
            attributes,
            visibility: vis,
            is_edge: false,
            name,
            lifetime_params: &[],
            generic_params: &[],
            members: &[],
            span: lo.merge(&name_span),
        })
    }

    // ── Parameter list ────────────────────────────────────────────────────────

    fn parse_param_list(&mut self) -> &'ast [Param<'ast>] {
        let mut params: Vec<Param<'ast>> = Vec::with_capacity(cap::FN_PARAMS);

        while !self.cursor.is_at(&TokenType::RightParen) && !self.cursor.is_eof() {
            let prev = self.enter(ParseContext::FunctionParam);
            if let Some(p) = self.parse_param() {
                params.push(p);
            } else {
                // Skip to next param or close
                while !self.cursor.is_at(&TokenType::Comma)
                    && !self.cursor.is_at(&TokenType::RightParen)
                    && !self.cursor.is_eof()
                {
                    self.cursor.advance();
                }
            }
            self.leave(prev);
            self.eat_sep(); // optional comma or semicolon
        }

        self.arena.alloc_slice_clone(&params)
    }

    fn parse_param(&mut self) -> Option<Param<'ast>> {
        let lo = self.span();
        match self.cursor.peek().clone() {
            // `self`, `mut self`, `&self`, `&mut self`
            TokenType::SelfKw => {
                self.cursor.advance();
                Some(Param { kind: ParamKind::SelfVal, span: lo })
            }
            TokenType::Amp => {
                self.cursor.advance();
                let mutable = self.cursor.eat(&TokenType::Mut);
                if let Err(e) = self.cursor.expect(&TokenType::SelfKw) {
                    self.emit(crate::error::from_cursor(e, ParseContext::FunctionParam));
                    return None;
                }
                let kind = if mutable { ParamKind::SelfRefMut } else { ParamKind::SelfRef };
                Some(Param { kind, span: lo })
            }
            TokenType::Mut => {
                self.cursor.advance();
                if self.cursor.eat(&TokenType::SelfKw) {
                    Some(Param { kind: ParamKind::SelfMut, span: lo })
                } else {
                    // `mut name: Type`
                    let (name, _) = self.expect_ident()?;
                    let ty = self.parse_type_annotation();
                    let default = if self.cursor.eat(&TokenType::Equal) {
                        self.parse_expr_or_none()
                    } else { None };
                    Some(Param {
                        kind: ParamKind::Named { mutable: true, name, ty, default },
                        span: lo,
                    })
                }
            }
            TokenType::Underscore => {
                self.cursor.advance();
                let ty = self.parse_type_annotation();
                Some(Param { kind: ParamKind::Discard { ty }, span: lo })
            }
            TokenType::Ident(_) => {
                let (name, _) = self.eat_ident().unwrap();
                let ty = self.parse_type_annotation();
                let default = if self.cursor.eat(&TokenType::Equal) {
                    self.parse_expr_or_none()
                } else { None };
                Some(Param {
                    kind: ParamKind::Named { mutable: false, name, ty, default },
                    span: lo,
                })
            }
            _ => {
                self.expected(&["parameter name", "'self'", "'&self'", "'mut'"]);
                None
            }
        }
    }

    // ── Return type spec ──────────────────────────────────────────────────────

    fn parse_return_spec(&mut self) -> Option<ReturnType<'ast>> {
        let prev = self.enter(ParseContext::ReturnType);
        let result = if self.is_type_start() {
            let ty = self.parse_type_expr()?;
            let is_fallible = self.cursor.eat(&TokenType::Bang);
            Some(ReturnType { ty, is_fallible })
        } else { None };
        self.leave(prev);
        result
    }

    // ── Type annotation helper ────────────────────────────────────────────────

    pub(crate) fn parse_type_annotation(
        &mut self,
    ) -> Option<&'ast ubel_stratum::ast::types::Type<'ast>> {
        if self.cursor.eat(&TokenType::Colon) {
            self.parse_type_expr()
        } else {
            None
        }
    }

    // ── Struct declaration ────────────────────────────────────────────────────

    pub(crate) fn parse_struct_decl(
        &mut self,
        attrs: &'ast [Attribute<'ast>],
        vis:   Visibility,
    ) -> Option<StructDecl<'ast>> {
        let prev = self.enter(ParseContext::StructDecl);
        let lo   = self.span();

        let is_edge = self.cursor.eat(&TokenType::Edge);
        if let Err(e) = self.cursor.expect(&TokenType::Struct) {
            self.emit(crate::error::from_cursor(e, ParseContext::StructDecl));
            self.leave(prev);
            return None;
        }

        let (name, _) = self.expect_ident()?;

        // Lifetimes before generics: `[lifetime parse]`
        let lifetime_params = self.parse_lifetime_params();
        let generic_params  = self.parse_generic_params();

        // Struct body
        let open_span = self.span();
        if let Err(e) = self.cursor.expect(&TokenType::LeftBrace) {
            self.emit(crate::error::from_cursor(e, ParseContext::StructDecl));
            self.leave(prev);
            return None;
        }

        // `@tier(low) struct S { .. }`: the default tier of its methods.
        let default_tier = if has_own_tier(attrs) { extract_tier_from_attrs(attrs) }
                           else { self.default_tier };
        let members = self.parse_struct_body(default_tier);

        let close_span = self.span();
        if !self.cursor.eat(&TokenType::RightBrace) {
            self.emit(crate::error::unclosed('{', open_span, None, close_span));
        }

        let span = lo.merge(&close_span);
        self.leave(prev);

        Some(StructDecl {
            attributes: attrs,
            visibility: vis,
            is_edge,
            name,
            lifetime_params,
            generic_params,
            members,
            span,
        })
    }

    fn parse_struct_body(&mut self, default_tier: TierAnnotation) -> &'ast [StructMember<'ast>] {
        let mut members: Vec<StructMember<'ast>> = Vec::with_capacity(cap::STRUCT_FIELDS);

        while !self.cursor.is_at(&TokenType::RightBrace) && !self.cursor.is_eof() {
            let pos_before = self.cursor.position();
            let ok = self.parse_body_entry(
                &mut members,
                &[],
                &mut |p, attrs| p.parse_struct_member(default_tier, attrs),
                Self::recover_to_struct_member,
            );
            if !ok {
                self.recover_to_struct_member();
            }
            self.eat_sep(); // optional separator between members
            self.guard_progress(pos_before);
        }

        self.arena.alloc_slice_clone(&members)
    }

    fn parse_struct_member(
        &mut self,
        default_tier: TierAnnotation,
        attrs:        &'ast [Attribute<'ast>],
    ) -> Option<StructMember<'ast>> {
        let tier = if has_own_tier(attrs) { extract_tier_from_attrs(attrs) } else { default_tier };
        let vis  = self.parse_visibility();

        match self.cursor.peek().clone() {
            TokenType::Async | TokenType::Fn => {
                self.parse_method_decl_inner(attrs, tier, vis)
                    .map(StructMember::Method)
            }
            TokenType::Ident(_) => {
                self.require_cfg_only(attrs, "a struct field");
                self.parse_field_or_property(attrs, vis)
            }
            _ => {
                self.expected(&["field name", "'fn'", "'async fn'"]);
                None
            }
        }
    }

    fn parse_field_or_property(
        &mut self,
        attributes: &'ast [Attribute<'ast>],
        vis:        Visibility,
    ) -> Option<StructMember<'ast>> {
        let lo = self.span();
        let (name, _) = self.expect_ident()?;

        // Type annotation: `name: Type`
        let ty = self.parse_type_annotation()?;

        // Is this a property? `name: Type { get { } set { } }`
        if self.cursor.is_at(&TokenType::LeftBrace) {
            let prop = self.parse_property_body(attributes, vis, name, ty, lo)?;
            return Some(StructMember::Property(prop));
        }

        let default = if self.cursor.eat(&TokenType::Equal) {
            Some(self.parse_expr_or_none()?)
        } else {
            None
        };
        let span = match default {
            Some(expr) => lo.merge(&expr.span),
            None => lo.merge(&ty.span),
        };
        Some(StructMember::Field(FieldDecl { attributes, visibility: vis, name, ty, default, span }))
    }

    fn parse_property_body(
        &mut self,
        attributes: &'ast [Attribute<'ast>],
        vis:  Visibility,
        name: &'ast str,
        ty:   &'ast ubel_stratum::ast::types::Type<'ast>,
        lo:   Span,
    ) -> Option<PropertyDecl<'ast>> {
        let open_span = self.span();
        self.cursor.advance(); // consume `{`

        // `get { ... }`
        let (kw, _) = self.eat_ident()?;
        if kw != "get" {
            self.emit(crate::error::raw("expected 'get' accessor", self.span()));
            return None;
        }
        let getter = self.parse_block()?;

        // Optional `set { ... }`
        let setter = if let TokenType::Ident(ref s) = self.cursor.peek().clone() {
            if s == "set" {
                self.cursor.advance();
                Some(self.parse_block()?)
            } else { None }
        } else { None };

        let close_span = self.span();
        if !self.cursor.eat(&TokenType::RightBrace) {
            self.emit(crate::error::unclosed('{', open_span, None, close_span));
        }

        Some(PropertyDecl {
            attributes,
            visibility: vis,
            name,
            ty,
            getter,
            setter,
            span: lo.merge(&close_span),
        })
    }

    #[cold]
    fn recover_to_struct_member(&mut self) {
        while !self.cursor.is_eof() {
            match self.cursor.peek() {
                TokenType::RightBrace | TokenType::Eof => break,
                TokenType::Pub | TokenType::Fn | TokenType::Async | TokenType::At => break,
                TokenType::Ident(_) => break,
                _ => { self.cursor.advance(); }
            }
        }
    }

    // ── Method (shared between struct, impl, extend, trait) ───────────────────

    pub(crate) fn parse_method_decl_inner(
        &mut self,
        attrs: &'ast [Attribute<'ast>],
        tier:  TierAnnotation,
        vis:   Visibility,
    ) -> Option<MethodDecl<'ast>> {
        let lo       = self.span();
        let is_async = self.cursor.eat(&TokenType::Async);
        if let Err(e) = self.cursor.expect(&TokenType::Fn) {
            self.emit(crate::error::from_cursor(e, ParseContext::FunctionDecl));
            return None;
        }
        let (name, _) = self.expect_ident()?;
        let generic_params = self.parse_generic_params();

        let open_span = self.span();
        if let Err(e) = self.cursor.expect(&TokenType::LeftParen) {
            self.emit(crate::error::from_cursor(e, ParseContext::FunctionParam));
            return None;
        }
        let params = self.parse_param_list();
        if !self.cursor.eat(&TokenType::RightParen) {
            self.emit(crate::error::unclosed('(', open_span, None, self.span()));
        }

        let return_type = self.parse_return_spec();
        let body        = self.parse_block()?;
        let span        = lo.merge(&body.span);

        Some(MethodDecl { attributes: attrs, tier, visibility: vis, is_async,
                          name, generic_params, params, return_type, body, span })
    }

    // ── Enum declaration ──────────────────────────────────────────────────────

    pub(crate) fn parse_enum_decl(
        &mut self,
        attrs: &'ast [Attribute<'ast>],
        vis:   Visibility,
    ) -> Option<EnumDecl<'ast>> {
        let prev = self.enter(ParseContext::EnumDecl);
        let lo   = self.span();

        self.cursor.advance(); // consume `enum`
        let (name, _) = self.expect_ident()?;
        let generic_params = self.parse_generic_params();

        let open_span = self.span();
        if let Err(e) = self.cursor.expect(&TokenType::LeftBrace) {
            self.emit(crate::error::from_cursor(e, ParseContext::EnumDecl));
            self.leave(prev);
            return None;
        }

        let mut variants: Vec<EnumVariant<'ast>> = Vec::with_capacity(cap::ENUM_VARIANTS);
        while !self.cursor.is_at(&TokenType::RightBrace) && !self.cursor.is_eof() {
            let pos_before = self.cursor.position();
            let ok = self.parse_body_entry(
                &mut variants,
                &[],
                &mut |p, attrs| p.parse_enum_variant(attrs),
                Self::recover_to_struct_member,
            );
            if !ok {
                self.recover_to_struct_member();
            }
            self.eat_sep();
            self.guard_progress(pos_before);
        }

        let close_span = self.span();
        if !self.cursor.eat(&TokenType::RightBrace) {
            self.emit(crate::error::unclosed('{', open_span, None, close_span));
        }

        let span = lo.merge(&close_span);
        self.leave(prev);

        Some(EnumDecl {
            attributes: attrs,
            visibility: vis,
            name,
            generic_params,
            variants: self.arena.alloc_slice_clone(&variants),
            span,
        })
    }

    fn parse_enum_variant(&mut self, attributes: &'ast [Attribute<'ast>]) -> Option<EnumVariant<'ast>> {
        self.require_cfg_only(attributes, "an enum variant");
        let lo = self.span();
        let (name, _) = self.expect_ident()?;

        let payload = match self.cursor.peek().clone() {
            // Tuple variant: `Ok(T, U)`
            TokenType::LeftParen => {
                self.cursor.advance();
                let mut types = Vec::with_capacity(2);
                while !self.cursor.is_at(&TokenType::RightParen) && !self.cursor.is_eof() {
                    let pos_before = self.cursor.position();
                    if let Some(t) = self.parse_type_expr() { types.push(t); }
                    self.eat_sep();
                    self.guard_progress(pos_before);
                }
                self.cursor.eat(&TokenType::RightParen);
                let tys: Vec<&'ast ubel_stratum::ast::types::Type<'ast>> = types;
                let slice = self.arena.alloc_slice_clone(&tys);
                EnumVariantPayload::Tuple(slice)
            }
            // Struct variant: `Err { code: int }`
            TokenType::LeftBrace => {
                self.cursor.advance();
                let mut fields: Vec<FieldDecl<'ast>> = Vec::with_capacity(4);
                while !self.cursor.is_at(&TokenType::RightBrace) && !self.cursor.is_eof() {
                    let pos_before = self.cursor.position();
                    // A field that failed has reported it; `guard_progress` moves on.
                    self.parse_body_entry(
                        &mut fields,
                        &[],
                        &mut |p, attrs| p.parse_enum_field(attrs),
                        Self::recover_to_struct_member,
                    );
                    self.eat_sep();
                    self.guard_progress(pos_before);
                }
                self.cursor.eat(&TokenType::RightBrace);
                EnumVariantPayload::Struct(self.arena.alloc_slice_clone(&fields))
            }
            // Discriminant: `Active = 1`
            TokenType::Equal => {
                self.cursor.advance();
                if let Some(e) = self.parse_expr_or_none() {
                    EnumVariantPayload::Discriminant(e)
                } else {
                    EnumVariantPayload::None
                }
            }
            _ => EnumVariantPayload::None,
        };

        Some(EnumVariant { attributes, name, payload, span: lo.merge(&self.span()) })
    }

    fn parse_enum_field(&mut self, attributes: &'ast [Attribute<'ast>]) -> Option<FieldDecl<'ast>> {
        self.require_cfg_only(attributes, "a field of a variant");
        let lo  = self.span();
        let vis = self.parse_visibility();
        let (name, _) = self.expect_ident()?;
        let ty = self.parse_type_annotation()?;
        if self.cursor.is_at(&TokenType::Equal) {
            let eq_span = self.span();
            self.cursor.advance(); // consume `=`
            self.emit(ubel_stratum::error_management::errors::ParseError::IllegalInContext {
                what:       "default value on enum variant field".to_string(),
                reason:     "default values are only supported on struct fields".to_string(),
                span:       eq_span,
                suggestion: Some("remove the `= ...` default and pass the field value when constructing the variant".to_string()),
            });
            let _ = self.parse_expr_or_none();
            return None;
        }
        Some(FieldDecl { attributes, visibility: vis, name, ty, default: None, span: lo.merge(&ty.span) })
    }

    // ── Trait declaration ─────────────────────────────────────────────────────

    pub(crate) fn parse_trait_decl(
        &mut self,
        attrs: &'ast [Attribute<'ast>],
        vis:   Visibility,
    ) -> Option<TraitDecl<'ast>> {
        let prev = self.enter(ParseContext::TraitDecl);
        let lo   = self.span();

        self.cursor.advance(); // consume `trait`
        let (name, _) = self.expect_ident()?;
        let generic_params = self.parse_generic_params();
        let supertraits = self.parse_supertraits();

        // `@tier(mid) trait Tick { .. }`: the default tier of its methods.
        let default_tier = if has_own_tier(attrs) { extract_tier_from_attrs(attrs) }
                           else { self.default_tier };

        // Body is optional per EBNF: `("{ TraitItem* "}")?`
        let items: &'ast [TraitItem<'ast>] = if self.cursor.is_at(&TokenType::LeftBrace) {
            let open_span = self.span();
            self.cursor.advance();
            let mut items: Vec<TraitItem<'ast>> = Vec::with_capacity(cap::TRAIT_ITEMS);

            while !self.cursor.is_at(&TokenType::RightBrace) && !self.cursor.is_eof() {
                let pos_before = self.cursor.position();
                let ok = self.parse_body_entry(
                    &mut items,
                    &[],
                    &mut |p, attrs| p.parse_trait_item(default_tier, attrs),
                    Self::recover_to_decl,
                );
                if !ok { self.recover_to_decl(); }
                self.eat_sep();
                self.guard_progress(pos_before);
            }

            if !self.cursor.eat(&TokenType::RightBrace) {
                self.emit(crate::error::unclosed('{', open_span, None, self.span()));
            }
            self.arena.alloc_slice_clone(&items)
        } else { &[] };

        let span = lo.merge(&self.span());
        self.leave(prev);

        Some(TraitDecl { attributes: attrs, visibility: vis, name, generic_params, supertraits, items, span })
    }

    /// `: A + B<int>` after a trait's name and generic parameters: the
    /// traits it builds on. Returns an empty slice when no `:` follows. Each
    /// entry is written the way a bound on a type parameter is (`T: A +
    /// B<int>`); whether each name is a trait is sema's question.
    fn parse_supertraits(&mut self) -> &'ast [TraitBound<'ast>] {
        if !self.cursor.eat(&TokenType::Colon) { return &[]; }
        self.parse_trait_bound_list("supertrait name")
    }

    fn parse_trait_item(
        &mut self,
        default_tier: TierAnnotation,
        attrs:        &'ast [Attribute<'ast>],
    ) -> Option<TraitItem<'ast>> {
        // Associated type: `type Output`
        if self.cursor.eat(&TokenType::TypeKw) {
            let (name, span) = self.expect_ident()?;
            return Some(TraitItem::AssociatedType { name, attributes: attrs, span });
        }

        // Method signature or default method
        let is_async = self.cursor.eat(&TokenType::Async);
        if let Err(e) = self.cursor.expect(&TokenType::Fn) {
            self.emit(crate::error::from_cursor(e, ParseContext::TraitDecl));
            return None;
        }
        let (name, name_span) = self.expect_ident()?;
        let generic_params = self.parse_generic_params();

        let open_span = self.span();
        if let Err(e) = self.cursor.expect(&TokenType::LeftParen) {
            self.emit(crate::error::from_cursor(e, ParseContext::FunctionParam));
            return None;
        }
        let params = self.parse_param_list();
        if !self.cursor.eat(&TokenType::RightParen) {
            self.emit(crate::error::unclosed('(', open_span, None, self.span()));
        }
        let return_type = self.parse_return_spec();

        // The method's own `@tier`, otherwise the trait's (never "no
        // attributes": an unrelated `@doc` must not change a tier).
        let tier = if has_own_tier(attrs) { extract_tier_from_attrs(attrs) } else { default_tier };

        // Has body → default method
        if self.cursor.is_at(&TokenType::LeftBrace) {
            let body = self.parse_block()?;
            let span = body.span;
            return Some(TraitItem::DefaultMethod(MethodDecl {
                attributes: attrs,
                tier,
                visibility: Visibility::Public,
                is_async,
                name, generic_params, params, return_type, body, span,
            }));
        }

        // No body → required method signature
        Some(TraitItem::MethodSig(MethodSig {
            attributes: attrs, tier, is_async,
            name, generic_params, params, return_type,
            span: name_span,
        }))
    }

    // ── Impl block ────────────────────────────────────────────────────────────

    pub(crate) fn parse_impl_block(
        &mut self,
        attrs: &'ast [Attribute<'ast>],
    ) -> Option<ImplBlock<'ast>> {
        let prev = self.enter(ParseContext::ImplBlock);
        let lo   = self.span();

        self.cursor.advance(); // consume `impl`

        // The block's own type parameters: `impl<T: Show> Show for Box<T>`.
        let generic_params = self.parse_generic_params();

        // Block-level tier: `@tier(low) impl Foo { ... }` — all methods inherit
        let tier = extract_tier_from_attrs(attrs);

        // Check for trait impl: `impl TraitName for Type` vs `impl Type`
        // Heuristic: if we see `Ident` followed by `for`, it's a trait impl.
        let mut trait_args: &'ast [&'ast Type<'ast>] = &[];
        let trait_path: Option<&'ast [&'ast str]> = {
            let pos = self.cursor.position();
            // Speculatively collect a path
            let mut segs: Vec<&'ast str> = Vec::with_capacity(cap::PATH_SEGS);

            while let Some((seg, _)) = self.eat_ident() {
                segs.push(seg);
                if !self.cursor.eat(&TokenType::Dot) { break; }
            }
            // Generic args, if any: `impl Convert<int> for X`. Kept only when
            // `for` follows; `impl Box<T> { .. }` is an inherent impl of a
            // generic type and the args are re-read as part of its type.
            let args = self.try_parse_generic_args();

            if self.cursor.eat(&TokenType::For) {
                // Confirmed trait impl
                trait_args = args;
                let path = self.arena.alloc_slice_clone(&segs);
                Some(path)
            } else {
                // Wasn't a trait impl — restore and re-parse as the target type
                self.cursor.restore(pos);
                None
            }
        };

        // Parse the target type
        let target_type = self.parse_type_expr()?;

        let open_span = self.span();
        if let Err(e) = self.cursor.expect(&TokenType::LeftBrace) {
            self.emit(crate::error::from_cursor(e, ParseContext::ImplBlock));
            self.leave(prev);
            return None;
        }

        let mut methods: Vec<MethodDecl<'ast>> = Vec::with_capacity(cap::IMPL_ITEMS);
        while !self.cursor.is_at(&TokenType::RightBrace) && !self.cursor.is_eof() {
            let pos_before = self.cursor.position();
            let ok = self.parse_body_entry(
                &mut methods,
                &[],
                &mut |p, attrs| p.parse_body_method(attrs, tier),
                Self::recover_to_decl,
            );
            if !ok { self.recover_to_decl(); }
            self.eat_sep();
            self.guard_progress(pos_before);
        }

        let close_span = self.span();
        if !self.cursor.eat(&TokenType::RightBrace) {
            self.emit(crate::error::unclosed('{', open_span, None, close_span));
        }

        let span = lo.merge(&close_span);
        self.leave(prev);

        Some(ImplBlock {
            attributes: attrs,
            is_unsafe: false,
            tier: if tier == TierAnnotation::High { None } else { Some(tier) },
            generic_params,
            trait_path,
            trait_args,
            target_type,
            methods: self.arena.alloc_slice_clone(&methods),
            span,
        })
    }

    /// `unsafe impl Send for T {}`: the `unsafe` keyword in front of an impl block. Whether the
    /// trait may be unsafe is not the parser's question (`TYPE-146`, in sema).
    pub(crate) fn parse_unsafe_impl(
        &mut self,
        attrs: &'ast [Attribute<'ast>],
    ) -> Option<ImplBlock<'ast>> {
        let lo = self.span();
        self.cursor.advance(); // consume `unsafe`
        if !self.cursor.is_at(&TokenType::Impl) {
            self.expected(&["'impl' after 'unsafe'"]);
            self.recover_to_decl();
            return None;
        }
        let mut block = self.parse_impl_block(attrs)?;
        block.is_unsafe = true;
        block.span = lo.merge(&block.span);
        Some(block)
    }

    /// A method of an `impl` or `extend` block: its own `@tier`, otherwise
    /// the block's.
    fn parse_body_method(
        &mut self,
        attrs:      &'ast [Attribute<'ast>],
        block_tier: TierAnnotation,
    ) -> Option<MethodDecl<'ast>> {
        let tier = if has_own_tier(attrs) { extract_tier_from_attrs(attrs) } else { block_tier };
        let vis = self.parse_visibility();
        self.parse_method_decl_inner(attrs, tier, vis)
    }

    // ── Extend declaration ────────────────────────────────────────────────────

    pub(crate) fn parse_extend_decl(
        &mut self,
        attrs: &'ast [Attribute<'ast>],
    ) -> Option<ExtendDecl<'ast>> {
        let prev = self.enter(ParseContext::ExtendDecl);
        let lo   = self.span();

        self.cursor.advance(); // consume `extend`
        // The block's own type parameters: `extend<T> Box<T> { .. }`.
        let generic_params = self.parse_generic_params();
        let target_type = self.parse_type_expr()?;

        // Block-level tier: `@tier(low) extend Foo { .. }`. Each method that
        // writes no `@tier` of its own takes it, the same rule as an `impl`.
        let block_tier = extract_tier_from_attrs(attrs);

        // Body is optional per EBNF: `("{" ExtendItem* "}")?`
        let methods: &'ast [MethodDecl<'ast>] = if self.cursor.is_at(&TokenType::LeftBrace) {
            let open_span = self.span();
            self.cursor.advance();
            let mut ms: Vec<MethodDecl<'ast>> = Vec::with_capacity(cap::IMPL_ITEMS);

            while !self.cursor.is_at(&TokenType::RightBrace) && !self.cursor.is_eof() {
                let pos_before = self.cursor.position();
                let ok = self.parse_body_entry(
                    &mut ms,
                    &[],
                    &mut |p, attrs| p.parse_body_method(attrs, block_tier),
                    Self::recover_to_decl,
                );
                if !ok { self.recover_to_decl(); }
                self.eat_sep();
                self.guard_progress(pos_before);
            }

            if !self.cursor.eat(&TokenType::RightBrace) {
                self.emit(crate::error::unclosed('{', open_span, None, self.span()));
            }
            self.arena.alloc_slice_clone(&ms)
        } else { &[] };

        let span = lo.merge(&self.span());
        self.leave(prev);
        Some(ExtendDecl { attributes: attrs, generic_params, target_type, methods, span })
    }

    // ── Const declaration ─────────────────────────────────────────────────────

    pub(crate) fn parse_const_decl(
        &mut self,
        attrs: &'ast [Attribute<'ast>],
        vis:   Visibility,
    ) -> Option<ConstDecl<'ast>> {
        let prev = self.enter(ParseContext::ConstDecl);
        let lo   = self.span();

        self.cursor.advance(); // consume `const`
        let (name, _) = self.expect_ident()?;
        let ty = self.parse_type_annotation();

        if let Err(e) = self.cursor.expect(&TokenType::Equal) {
            self.emit(crate::error::from_cursor(e, ParseContext::ConstDecl));
            self.leave(prev);
            return None;
        }

        let value = self.parse_expr_or_none()?;
        let span  = lo.merge(&value.span);
        self.eat_sep();
        self.leave(prev);

        Some(ConstDecl { attributes: attrs, visibility: vis, name, ty, value, span })
    }

    // ── Static declaration ────────────────────────────────────────────────────

    /// `[pub] static NAME: Type = expr`. The type annotation is required:
    /// every function that assigns to the static would otherwise take part
    /// in deciding its type, and which body is inferred first must never
    /// change the answer. Missing `:` is an ordinary "expected ':'" error.
    pub(crate) fn parse_static_decl(
        &mut self,
        attrs: &'ast [Attribute<'ast>],
        vis:   Visibility,
    ) -> Option<StaticDecl<'ast>> {
        let prev = self.enter(ParseContext::StaticDecl);
        let lo   = self.span();

        // Every failure below has already emitted its diagnostic. Skip to
        // the next item boundary before returning, otherwise the leftover
        // tokens of this declaration (`= 5` after a missing `:`) would be
        // parsed as a top-level item and reported a second time.
        self.cursor.advance(); // consume `static`
        let Some((name, _)) = self.expect_ident() else {
            self.recover_to_decl();
            self.leave(prev);
            return None;
        };

        if let Err(e) = self.cursor.expect(&TokenType::Colon) {
            self.emit(crate::error::from_cursor(e, ParseContext::StaticDecl));
            self.recover_to_decl();
            self.leave(prev);
            return None;
        }
        let Some(ty) = self.parse_type_expr() else {
            self.recover_to_decl();
            self.leave(prev);
            return None;
        };

        if let Err(e) = self.cursor.expect(&TokenType::Equal) {
            self.emit(crate::error::from_cursor(e, ParseContext::StaticDecl));
            self.recover_to_decl();
            self.leave(prev);
            return None;
        }

        let Some(value) = self.parse_expr_or_none() else {
            self.recover_to_decl();
            self.leave(prev);
            return None;
        };
        let span = lo.merge(&value.span);
        self.eat_sep();
        self.leave(prev);

        Some(StaticDecl { attributes: attrs, visibility: vis, name, ty, value, span })
    }

    /// The span of the item's own `@tier(...)` attribute, if it wrote one.
    fn own_tier_attr_span(attrs: &'ast [Attribute<'ast>]) -> Option<Span> {
        attrs.iter().find(|a| a.name == "tier").map(|a| a.span)
    }

    /// A `const` is tier-agnostic (every tier may read it), so an explicit
    /// `@tier(...)` on the item itself would be silently ignored. Report it
    /// instead. A surrounding `@tier(...) { }` block is fine and is not an
    /// own attribute: `apply_block_attrs` never gives a const a tier.
    fn reject_own_tier_on_const(&mut self, attrs: &'ast [Attribute<'ast>]) {
        if let Some(span) = Self::own_tier_attr_span(attrs) {
            self.emit(ubel_stratum::error_management::errors::ParseError::IllegalInContext {
                what:       "a tier annotation on a const".to_string(),
                reason:     "a const can be read from every tier, so the annotation would have no effect".to_string(),
                span,
                suggestion: Some("remove the `@tier(...)` annotation".to_string()),
            });
        }
    }

    /// A `static` lives in the HIGH tier, so `@tier(high)` is accepted as a
    /// redundant spelling and `@tier(mid)` / `@tier(low)` are errors.
    fn require_high_tier_on_static(
        &mut self,
        attrs:    &'ast [Attribute<'ast>],
        tier_opt: Option<TierAnnotation>,
    ) {
        let Some(t) = tier_opt else { return; };
        if t == TierAnnotation::High { return; }
        let span = Self::own_tier_attr_span(attrs).unwrap_or_else(|| self.span());
        self.emit(ubel_stratum::error_management::errors::ParseError::IllegalInContext {
            what:       format!(
                "`@tier({})` on a static",
                if t == TierAnnotation::Mid { "mid" } else { "low" },
            ),
            reason:     "a static lives in the HIGH tier and can only be used from `@tier(high)` code".to_string(),
            span,
            suggestion: Some("remove the annotation or write `@tier(high)`".to_string()),
        });
    }

    // ── Type alias ────────────────────────────────────────────────────────────

    pub(crate) fn parse_type_alias(
        &mut self,
        attrs: &'ast [Attribute<'ast>],
        vis:   Visibility,
    ) -> Option<TypeAlias<'ast>> {
        let prev = self.enter(ParseContext::TypeAliasDecl);
        let lo   = self.span();

        self.cursor.advance(); // consume `type`
        let (name, _) = self.expect_ident()?;
        let generic_params = self.parse_generic_params();

        if let Err(e) = self.cursor.expect(&TokenType::Equal) {
            self.emit(crate::error::from_cursor(e, ParseContext::TypeAliasDecl));
            self.leave(prev);
            return None;
        }

        let ty   = self.parse_type_expr()?;
        let span = lo.merge(&ty.span);
        self.eat_sep();
        self.leave(prev);

        Some(TypeAlias { attributes: attrs, visibility: vis, name, generic_params, ty, span })
    }

    // ── Package + import (used by parse_program.rs) ───────────────────────────

    /// Whether the file starts with a `package` line, attributes included.
    /// Looks ahead only.
    pub(crate) fn starts_package(&self) -> bool {
        let at = self.skip_attribute_lookahead(0);
        matches!(self.cursor.peek_nth(at), TokenType::Package)
    }

    /// `@tier(low) package a.b`. The attributes apply to the whole file:
    /// `@tier` sets the tier of every function and method without one of its
    /// own. Call only when `starts_package` is true.
    pub(crate) fn parse_package(&mut self) -> Option<PackageDecl<'ast>> {
        let lo = self.span();
        let (attributes, tier) = if self.cursor.is_at(&TokenType::At) {
            self.parse_attribute_list()
        } else {
            (&[][..], None)
        };
        if let Some(other) = attributes.iter().find(|a| !is_cfg_attribute(a) && a.name != "tier") {
            self.emit(crate::error::illegal_here(
                &format!("@{}", other.name),
                "only `@tier`, `@cfg` and `@cfg_attr` can be written on the `package` line",
                other.span,
                Some("move the attribute to a declaration"),
            ));
        }
        if let Some(tier) = tier {
            self.default_tier = tier;
            self.tier = tier;
        }
        if !self.cursor.eat(&TokenType::Package) {
            self.expected(&["'package'"]);
            return None;
        }
        let (path, span) = self.parse_qualified_path()?;
        self.eat_sep();
        Some(PackageDecl { attributes, path, span: lo.merge(&span) })
    }

    /// The index of the first token at or after `i` that is not part of an
    /// attribute written there.
    fn skip_attribute_lookahead(&self, mut i: usize) -> usize {
        while matches!(self.cursor.peek_nth(i), TokenType::At) {
            i += 2; // `@` and the name
            if matches!(self.cursor.peek_nth(i), TokenType::LeftParen) {
                let mut depth = 0usize;
                loop {
                    match self.cursor.peek_nth(i) {
                        TokenType::LeftParen => depth += 1,
                        TokenType::RightParen => depth -= 1,
                        TokenType::Eof => return i,
                        _ => {}
                    }
                    i += 1;
                    if depth == 0 { break; }
                }
            }
        }
        i
    }

    /// Whether an import starts here: `summon`, `from` or `pub` before one, or
    /// attributes (with or without a block) in front of those. Looks ahead only.
    pub(crate) fn starts_import(&self) -> bool {
        let mut i = 0;
        loop {
            match self.cursor.peek_nth(i) {
                TokenType::Summon | TokenType::From => return true,
                TokenType::Pub => {
                    return matches!(self.cursor.peek_nth(i + 1), TokenType::Summon | TokenType::From);
                }
                TokenType::At => i = self.skip_attribute_lookahead(i),
                TokenType::LeftBrace if i > 0 => i += 1,
                _ => return false,
            }
        }
    }

    /// One import with its attributes, or `@cfg(..) { imports }`. Call only
    /// when `starts_import` is true.
    pub(crate) fn parse_import_entry(
        &mut self,
        out:   &mut Vec<Import<'ast>>,
        outer: &'ast [Attribute<'ast>],
    ) {
        let wrote_attrs = self.cursor.is_at(&TokenType::At);
        let own: &'ast [Attribute<'ast>] = if wrote_attrs {
            self.parse_attribute_list().0
        } else {
            &[]
        };
        self.require_cfg_only(own, "an import");
        let attrs = self.join_attrs(own, outer);

        if wrote_attrs && self.cursor.is_at(&TokenType::LeftBrace) {
            if !self.enter_nesting() {
                self.leave_nesting();
                return;
            }
            let open_span = self.span();
            self.cursor.advance(); // consume `{`
            loop {
                while self.eat_sep() {}
                if self.cursor.is_at(&TokenType::RightBrace) || self.cursor.is_eof() { break; }
                if !self.starts_import() {
                    // Imports come first in a file, so a block holds imports
                    // or items, not both.
                    self.expected(&["'summon'", "'from'", "'}'"]);
                    self.cursor.skip_balanced(&TokenType::LeftBrace, &TokenType::RightBrace);
                    self.leave_nesting();
                    return;
                }
                let pos_before = self.cursor.position();
                self.parse_import_entry(out, attrs);
                self.guard_progress(pos_before);
            }
            if !self.cursor.eat(&TokenType::RightBrace) {
                let at = self.span();
                self.emit(crate::error::unclosed('{', open_span, None, at));
            }
            self.leave_nesting();
            return;
        }

        let visibility = self.parse_visibility();
        match self.parse_import() {
            Some(mut import) => {
                import.attributes = attrs;
                import.visibility = visibility;
                out.push(import);
            }
            // Skip to the next thing that can start an import or an item.
            None => self.cursor.skip_until_any(&[
                TokenType::Summon, TokenType::From,
                TokenType::Fn, TokenType::Struct, TokenType::Enum,
                TokenType::Trait, TokenType::Impl, TokenType::Extend, TokenType::Extern,
                TokenType::Const, TokenType::Static, TokenType::TypeKw, TokenType::Pub,
                TokenType::At, TokenType::Edge, TokenType::Package, TokenType::RightBrace,
                TokenType::Eof,
            ]),
        }
    }

    pub(crate) fn parse_import(&mut self) -> Option<Import<'ast>> {
        let prev = self.enter(ParseContext::ImportDecl);
        let lo   = self.span();

        let kind = match self.cursor.peek().clone() {
            // `summon path.to.Thing`
            TokenType::Summon => {
                self.cursor.advance();
                let (path, _) = self.parse_qualified_path()?;
                let alias = self.parse_import_alias();
                ImportKind::Summon { path, alias }
            }
            // `from path.to summon [A, B]` or `from path.to summon A`
            TokenType::From => {
                self.cursor.advance();
                let (module_path, _) = self.parse_qualified_path()?;
                if let Err(e) = self.cursor.expect(&TokenType::Summon) {
                    self.emit(crate::error::from_cursor(e, ParseContext::ImportDecl));
                    self.leave(prev);
                    return None;
                }
                let items = if self.cursor.eat(&TokenType::LeftBracket) {
                    let mut names: Vec<ImportItem<'ast>> = Vec::with_capacity(cap::IMPORT_LIST);
                    while !self.cursor.is_at(&TokenType::RightBracket) && !self.cursor.is_eof() {
                        let pos_before = self.cursor.position();
                        if let Some((n, sp)) = self.eat_ident() {
                            let item = self.finish_import_item(n, sp);
                            names.push(item);
                        }
                        self.eat_sep();
                        self.guard_progress(pos_before);
                    }
                    self.cursor.eat(&TokenType::RightBracket);
                    ImportItems::List(self.arena.alloc_slice_clone(&names))
                } else {
                    let (n, sp) = self.expect_ident()?;
                    let item = self.finish_import_item(n, sp);
                    ImportItems::Single(item)
                };
                ImportKind::FromSummon { module_path, items }
            }
            _ => {
                self.expected(&["'summon'", "'from'"]);
                self.leave(prev);
                return None;
            }
        };

        let span = lo.merge(&self.span());
        self.eat_sep();
        self.leave(prev);
        Some(Import { visibility: Visibility::Private, attributes: &[], kind, span })
    }

    /// The rest of an import entry after its name: the optional `as Local`.
    fn finish_import_item(&mut self, name: &'ast str, name_span: Span) -> ImportItem<'ast> {
        let alias = self.parse_import_alias();
        ImportItem { name, alias, span: name_span }
    }

    /// The optional `as Local` after an imported name. A missing local name
    /// is reported, not skipped: dropping it would import the name
    /// un-renamed and hide the mistake.
    fn parse_import_alias(&mut self) -> Option<&'ast str> {
        if !self.cursor.eat(&TokenType::As) { return None; }
        match self.eat_ident() {
            Some((alias, _)) => Some(alias),
            None => { self.expected(&["identifier after 'as'"]); None }
        }
    }

    // ── Qualified path helper ─────────────────────────────────────────────────

    pub(crate) fn parse_qualified_path(&mut self) -> Option<(&'ast [&'ast str], Span)> {
        let lo = self.span();
        let mut segs: Vec<&'ast str> = Vec::with_capacity(cap::PATH_SEGS);
        let (first, _) = self.expect_ident()?;
        segs.push(first);
        while self.cursor.eat(&TokenType::Dot) {
            if let Some((seg, _)) = self.eat_ident() {
                segs.push(seg);
            } else {
                self.expected(&["identifier after '.'"]);
                break;
            }
        }
        let hi   = self.span();
        let path = self.arena.alloc_slice_clone(&segs);
        Some((path, lo.merge(&hi)))
    }

    // ── Expression stub (implemented in parse_expr.rs) ────────────────────────

    /// Thin wrapper — calls into parse_expr.rs.
    /// Returns None and emits an error if the expression fails.
    pub(crate) fn parse_expr_or_none(
        &mut self,
    ) -> Option<&'ast ubel_stratum::ast::expressions::Expr<'ast>> {
        crate::parsers::parse_expr::parse_expr(self)
    }
}

/// Free function version — callable from parse_stmt.rs and parse_expr.rs.
pub(crate) fn parse_type_annotation_opt<'ast, 'tok>(
    p: &mut Parser<'ast, 'tok>,
) -> Option<&'ast ubel_stratum::ast::types::Type<'ast>> {
    if p.cursor.eat(&TokenType::Colon) { p.parse_type_expr() } else { None }
            }
