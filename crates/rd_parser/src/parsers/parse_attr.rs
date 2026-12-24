// crates/rd_parser/src/parsers/parse_attr.rs
//! Attribute parsing: `@name(args)` before any declaration.
//!
//! Every declaration parser calls `parse_attribute_list` first, collects
//! all `@` annotations, then proceeds to parse the declaration keyword.
//!
//! # Built-in attributes
//!
//! Recognised via a `phf_map!` keyed on the attribute name string.
//! Unknown names are accepted as custom attributes — they are stored in the
//! AST and passed through to downstream tools (ECS codegen, IDE, etc.).

use phf::phf_map;

use ubel_stratum::{
    ast::{
        arena::BumpVec,
        common::{AttrArg, AttrOp, AttrValue, Attribute, TierAnnotation},
    },
    error_management::errors::ParseContext,
    lexer::{Span, TokenType},
};

use crate::parser::{cap, Parser};

// ── Built-in attribute registry ───────────────────────────────────────────────

/// Compiler-recognised attribute names.
/// Unknown names → custom attribute, stored as-is, no validation here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinAttr {
    /// `@tier(high | mid | low)` — memory tier annotation.
    Tier,
    /// `@cfg(predicate)` — conditional compilation.
    Cfg,
    /// `@cfg_attr(predicate, attr, ...)` — attributes added when the predicate holds.
    CfgAttr,
    /// `@core` — ECS: pack this component into a dense Archetype table.
    Core,
    /// `@tag` — ECS: store in a bitset/sparse-set (zero-size marker).
    Tag,
    /// `@system` — ECS: marks a function as an update system.
    System,
    /// `@doc("...")` — documentation comment attribute.
    Doc,
    /// `@inline` — hint to the codegen to inline this function.
    Inline,
    /// `@cold` — hint that this function is rarely called (error paths, etc.).
    Cold,
    /// `@derive(PartialEq)` — opt a `struct` into structural (field-wise)
    /// `==`, replacing the tier-consistent `Rc::ptr_eq` default. See
    /// docs/PRINT_FORMAT_RULES.md §6 for why `Debug`/`Display` are
    /// deliberately NOT part of this — both are automatic already, no
    /// opt-in attribute needed.
    Derive,
}

/// O(1) lookup: attribute name string → `BuiltinAttr`.
/// `phf_map!` keys are `&'static str` — valid because names are string literals.
static BUILTIN_ATTRS: phf::Map<&'static str, BuiltinAttr> = phf_map! {
    "tier"   => BuiltinAttr::Tier,
    "cfg"    => BuiltinAttr::Cfg,
    "cfg_attr" => BuiltinAttr::CfgAttr,
    "core"   => BuiltinAttr::Core,
    "tag"    => BuiltinAttr::Tag,
    "system" => BuiltinAttr::System,
    "doc"    => BuiltinAttr::Doc,
    "inline" => BuiltinAttr::Inline,
    "cold"   => BuiltinAttr::Cold,
    "derive" => BuiltinAttr::Derive,
};

// ── Public entry point ────────────────────────────────────────────────────────

impl<'ast, 'tok> Parser<'ast, 'tok> {
    /// Parse zero or more `@attr` annotations that precede a declaration.
    ///
    /// Returns an arena-interned slice of `Attribute` nodes.
    /// Also returns the resolved `TierAnnotation` if a `@tier(...)` was found,
    /// so the declaration parser can set `self.tier` before parsing the body.
    ///
    /// Stops as soon as the current token is not `@`.
    pub(crate) fn parse_attribute_list(
        &mut self,
    ) -> (&'ast [Attribute<'ast>], Option<TierAnnotation>) {
        let mut attrs: BumpVec<Attribute<'ast>> =
            self.bump_vec_cap(cap::ATTR_ARGS);
        let mut resolved_tier: Option<TierAnnotation> = None;

        while self.cursor.is_at(&TokenType::At) {
            let prev_ctx = self.enter(ParseContext::AttributeDecl);

            // A failed attribute has reported its error and skipped what was
            // left of itself, so the item after it parses as written.
            if let Some(attr) = self.parse_single_attr() {
                // If this is @tier(...), extract and record the tier.
                if let Some(tier) = try_extract_tier(&attr) {
                    resolved_tier = Some(tier);
                }
                attrs.push(attr);
            }

            self.leave(prev_ctx);
        }

        (attrs.into_bump_slice(), resolved_tier)
    }

    // ── Single attribute ──────────────────────────────────────────────────────

    /// Parse one `@name` or `@name(arg, arg, ...)` annotation.
    /// The leading `@` must be the current token.
    fn parse_single_attr(&mut self) -> Option<Attribute<'ast>> {
        let at_span = self.advance_span(); // consume `@`

        // Attribute name must be an identifier immediately after `@` — no space.
        let Some((name, name_span)) = self.expect_ident() else {
            self.skip_to_attr_or_decl();
            return None;
        };

        // Validate against built-in list (or pass through as custom).
        let builtin = BUILTIN_ATTRS.get(name).copied();

        // Args are optional: `@cold` has no parens, `@tier(low)` does.
        let args: &'ast [AttrArg<'ast>] = if self.cursor.is_at(&TokenType::LeftParen) {
            let open = self.cursor.position();
            match self.parse_attr_arg_list(name, builtin) {
                Some(args) => args,
                None => {
                    self.skip_attr_args(open);
                    return None;
                }
            }
        } else {
            // No argument list — check built-ins that REQUIRE args.
            if let Some(b) = builtin {
                if requires_args(b) {
                    self.report_missing_args(b, name_span);
                    return None;
                }
            }
            &[]
        };

        let span = at_span.merge(&self.span());
        Some(Attribute { name, args, span })
    }

    #[cold]
    fn report_missing_args(&mut self, builtin: BuiltinAttr, at: Span) {
        let (what, reason, hint) = match builtin {
            BuiltinAttr::Tier => (
                "@tier",
                "@tier requires an argument: @tier(high), @tier(mid), or @tier(low)",
                "add (high), (mid), or (low) after @tier",
            ),
            BuiltinAttr::CfgAttr => (
                "@cfg_attr",
                "`@cfg_attr` needs a predicate and the attributes to add",
                "write `@cfg_attr(predicate, attribute)`",
            ),
            _ => ("@cfg", "`@cfg` needs a predicate", "write `@cfg(predicate)`"),
        };
        self.emit(crate::error::illegal_here(what, reason, at, Some(hint)));
    }

    // ── Recovery ──────────────────────────────────────────────────────────────

    /// After a bad argument list: skip to the `)` that closes the `(` at token
    /// `open`. If that `)` is missing, stop at the first token that cannot be
    /// inside an argument list, so the item after the attribute survives.
    #[cold]
    fn skip_attr_args(&mut self, open: usize) {
        self.cursor.restore(open);
        let mut depth = 0usize;
        while !self.cursor.is_eof() {
            match self.cursor.peek() {
                TokenType::LeftParen => depth += 1,
                TokenType::RightParen => {
                    depth -= 1;
                    if depth == 0 {
                        self.cursor.advance();
                        return;
                    }
                }
                tt if ends_attr_args(tt) => return,
                _ => {}
            }
            self.cursor.advance();
        }
    }

    /// `@` with no name after it: skip to the next `@` or declaration keyword.
    #[cold]
    fn skip_to_attr_or_decl(&mut self) {
        while !self.cursor.is_eof()
            && !self.cursor.is_at(&TokenType::At)
            && !ends_attr_args(self.cursor.peek())
        {
            self.cursor.advance();
        }
    }

    // ── Argument list ─────────────────────────────────────────────────────────

    /// Parse `( arg, arg, ... )` for an attribute.
    /// The `(` must be the current token.
    fn parse_attr_arg_list(
        &mut self,
        _attr_name: &str,
        builtin:   Option<BuiltinAttr>,
    ) -> Option<&'ast [AttrArg<'ast>]> {
        match builtin {
            Some(BuiltinAttr::Cfg) => return self.parse_cfg_args(),
            Some(BuiltinAttr::CfgAttr) => return self.parse_cfg_attr_args(),
            _ => {}
        }

        let open_span = self.span();
        // consume `(`
        self.cursor.advance();

        // Empty arg list `@attr()` — unusual but valid.
        if self.cursor.eat(&TokenType::RightParen) {
            return Some(&[]);
        }

        let mut args: BumpVec<AttrArg<'ast>> = self.bump_vec_cap(cap::ATTR_ARGS);

        loop {
            args.push(self.parse_generic_attr_arg()?);

            if self.cursor.eat(&TokenType::Comma) {
                // Trailing comma before `)` is allowed.
                if self.cursor.is_at(&TokenType::RightParen) {
                    break;
                }
            } else {
                break;
            }
        }

        self.close_attr_paren(open_span)?;

        Some(args.into_bump_slice())
    }

    /// The `)` of an argument list. A list cut off by a declaration or the end
    /// of the file keeps what it has; any other token in the way drops the
    /// attribute, and `skip_attr_args` finds the real `)`.
    fn close_attr_paren(&mut self, open_span: Span) -> Option<()> {
        if self.cursor.eat(&TokenType::RightParen) {
            return Some(());
        }
        if self.cursor.is_eof() {
            let at = self.span();
            self.emit(crate::error::unclosed('(', open_span, None, at));
            return Some(());
        }
        if ends_attr_args(self.cursor.peek()) {
            // The `)` is missing and the next item starts here.
            self.expected(&["')'"]);
            return Some(());
        }
        self.expected(&["','", "')'"]);
        None
    }

    // ── @cfg and @cfg_attr ────────────────────────────────────────────────────
    //
    //   cfg       ::= "cfg" "(" predicate ")"
    //   cfg_attr  ::= "cfg_attr" "(" predicate "," (attr ("," attr)*)? ","? ")"
    //   predicate ::= "true" | "false"
    //               | "not" "(" predicate ")"
    //               | ("any" | "all") "(" (predicate ("," predicate)*)? ","? ")"
    //               | path (("=" | "<" | "<=" | ">" | ">=") (string | integer))?
    //   path      ::= Ident ("." Ident)*
    //
    // Syntax only: nothing evaluates a predicate yet (docs/CFG_DESIGN.md).

    /// `@cfg(predicate)`: exactly one predicate. The `(` is the current token.
    fn parse_cfg_args(&mut self) -> Option<&'ast [AttrArg<'ast>]> {
        let prev_ctx = self.enter(ParseContext::CfgAttribute);
        let result = self.parse_cfg_args_inner();
        self.leave(prev_ctx);
        result
    }

    fn parse_cfg_args_inner(&mut self) -> Option<&'ast [AttrArg<'ast>]> {
        let open_span = self.span();
        self.cursor.advance(); // consume `(`

        if self.cursor.is_at(&TokenType::RightParen) {
            self.report_missing_args(BuiltinAttr::Cfg, open_span);
            return None;
        }
        let predicate = self.parse_cfg_predicate()?;
        if self.cursor.eat(&TokenType::Comma) && !self.cursor.is_at(&TokenType::RightParen) {
            let at = self.span();
            self.emit(crate::error::illegal_here(
                "a second predicate",
                "`@cfg` takes one predicate",
                at,
                Some("combine them: `@cfg(all(first, second))` or `@cfg(any(first, second))`"),
            ));
            return None;
        }
        self.close_attr_paren(open_span)?;
        Some(self.arena.alloc_slice_clone(&[predicate]))
    }

    /// One predicate. `not`, `any` and `all` nest, so the depth is bounded.
    fn parse_cfg_predicate(&mut self) -> Option<AttrArg<'ast>> {
        let result = if self.enter_nesting() { self.parse_cfg_predicate_inner() } else { None };
        self.leave_nesting();
        result
    }

    fn parse_cfg_predicate_inner(&mut self) -> Option<AttrArg<'ast>> {
        if self.cursor.eat(&TokenType::True) {
            return Some(AttrArg::Bool(true));
        }
        if self.cursor.eat(&TokenType::False) {
            return Some(AttrArg::Bool(false));
        }

        let name_span = self.span();
        let name = self.parse_cfg_path()?;
        let is_operator = matches!(name, "not" | "any" | "all");

        if self.cursor.is_at(&TokenType::LeftParen) {
            return match name {
                "not" => self.parse_cfg_not(name),
                "any" | "all" => self.parse_cfg_list(name),
                _ => {
                    self.emit(crate::error::illegal_here(
                        &format!("{}(..)", name),
                        "only `not`, `any` and `all` take predicates",
                        name_span,
                        Some("compare a key with `=`, or use `not`, `any` or `all`"),
                    ));
                    None
                }
            };
        }
        if is_operator {
            self.emit(crate::error::illegal_here(
                name,
                "a cfg operator is followed by its predicates in parentheses",
                name_span,
                Some(&format!("write `{}(..)`", name)),
            ));
            return None;
        }

        let op = match self.cursor.peek() {
            TokenType::Equal => AttrOp::Eq,
            TokenType::Less => AttrOp::Lt,
            TokenType::LessEqual => AttrOp::Le,
            TokenType::Greater => AttrOp::Gt,
            TokenType::GreaterEqual => AttrOp::Ge,
            TokenType::EqualEqual => {
                let at = self.span();
                self.emit(crate::error::illegal_here(
                    "==",
                    "`@cfg` compares with a single `=`",
                    at,
                    Some("replace `==` with `=`"),
                ));
                return None;
            }
            TokenType::BangEqual => {
                let at = self.span();
                self.emit(crate::error::illegal_here(
                    "!=",
                    "`@cfg` has no `!=` operator",
                    at,
                    Some(&format!("write `not({} = ..)`", name)),
                ));
                return None;
            }
            // A bare key: `@cfg(editor.enabled)`
            _ => return Some(AttrArg::Ident(name)),
        };
        self.cursor.advance();
        let value = self.parse_cfg_value()?;
        Some(AttrArg::Named { key: name, op, value })
    }

    /// `editor`, `target.os.version`: a dotted path, kept as one string.
    fn parse_cfg_path(&mut self) -> Option<&'ast str> {
        // `not` is a keyword of the language, so `eat_ident` does not take it.
        if self.cursor.eat(&TokenType::Not) {
            return Some("not");
        }
        let Some((first, _)) = self.eat_ident() else {
            self.expected(&["a cfg predicate"]);
            return None;
        };
        if !self.cursor.is_at(&TokenType::Dot) {
            return Some(first);
        }
        let mut path = String::from(first);
        while self.cursor.eat(&TokenType::Dot) {
            let (segment, _) = self.expect_ident()?;
            path.push('.');
            path.push_str(segment);
        }
        Some(self.intern(&path))
    }

    /// The right-hand side of a cfg comparison: a string or an integer.
    fn parse_cfg_value(&mut self) -> Option<AttrValue<'ast>> {
        match self.cursor.peek().clone() {
            TokenType::StringLit(s) => {
                let s = self.intern(&s);
                self.cursor.advance();
                Some(AttrValue::Str(s))
            }
            TokenType::IntLit(n) => {
                self.cursor.advance();
                Some(AttrValue::Int(n))
            }
            _ => {
                self.expected(&["a string", "an integer"]);
                None
            }
        }
    }

    /// `not(predicate)`: exactly one.
    fn parse_cfg_not(&mut self, name: &'ast str) -> Option<AttrArg<'ast>> {
        let open_span = self.span();
        self.cursor.advance(); // consume `(`
        if self.cursor.is_at(&TokenType::RightParen) {
            return self.report_not_arity(open_span);
        }
        let predicate = self.parse_cfg_predicate()?;
        if self.cursor.eat(&TokenType::Comma) && !self.cursor.is_at(&TokenType::RightParen) {
            let at = self.span();
            return self.report_not_arity(at);
        }
        self.close_attr_paren(open_span)?;
        let args = self.arena.alloc_slice_clone(&[predicate]);
        Some(AttrArg::Nested { name, args })
    }

    #[cold]
    fn report_not_arity(&mut self, at: Span) -> Option<AttrArg<'ast>> {
        self.emit(crate::error::illegal_here(
            "not(..)",
            "`not` takes exactly one predicate",
            at,
            Some("negate a group with `not(any(..))` or `not(all(..))`"),
        ));
        None
    }

    /// `any(..)` and `all(..)`: any number of predicates, `all()` included.
    fn parse_cfg_list(&mut self, name: &'ast str) -> Option<AttrArg<'ast>> {
        let open_span = self.span();
        self.cursor.advance(); // consume `(`
        let mut inner: BumpVec<AttrArg<'ast>> = self.bump_vec_cap(cap::ATTR_ARGS);
        while !self.cursor.is_at(&TokenType::RightParen) {
            inner.push(self.parse_cfg_predicate()?);
            if !self.cursor.eat(&TokenType::Comma) {
                break;
            }
        }
        self.close_attr_paren(open_span)?;
        let args = inner.into_bump_slice();
        Some(AttrArg::Nested { name, args })
    }

    /// `@cfg_attr(predicate, attr, ...)`. The result holds the predicate
    /// first, then each attribute: `Ident` when it has no arguments, `Nested`
    /// when it has them. The `(` is the current token.
    fn parse_cfg_attr_args(&mut self) -> Option<&'ast [AttrArg<'ast>]> {
        let prev_ctx = self.enter(ParseContext::CfgAttribute);
        let result = if self.enter_nesting() { self.parse_cfg_attr_inner() } else { None };
        self.leave_nesting();
        self.leave(prev_ctx);
        result
    }

    fn parse_cfg_attr_inner(&mut self) -> Option<&'ast [AttrArg<'ast>]> {
        let open_span = self.span();
        self.cursor.advance(); // consume `(`

        if self.cursor.is_at(&TokenType::RightParen) {
            self.report_missing_args(BuiltinAttr::CfgAttr, open_span);
            return None;
        }
        let mut args: BumpVec<AttrArg<'ast>> = self.bump_vec_cap(cap::ATTR_ARGS);
        args.push(self.parse_cfg_predicate()?);
        if !self.cursor.eat(&TokenType::Comma) {
            let at = self.span();
            self.emit(crate::error::illegal_here(
                "@cfg_attr",
                "`@cfg_attr` needs a `,` after its predicate, then the attributes to add",
                at,
                Some("write `@cfg_attr(predicate, attribute)`, or `@cfg(predicate)` to remove an item"),
            ));
            return None;
        }
        while !self.cursor.is_at(&TokenType::RightParen) {
            args.push(self.parse_added_attr()?);
            if !self.cursor.eat(&TokenType::Comma) {
                break;
            }
        }
        self.close_attr_paren(open_span)?;
        Some(args.into_bump_slice())
    }

    /// One attribute inside `@cfg_attr`, written without its `@`.
    fn parse_added_attr(&mut self) -> Option<AttrArg<'ast>> {
        if self.cursor.is_at(&TokenType::At) {
            let at = self.span();
            self.emit(crate::error::illegal_here(
                "@",
                "attributes inside `@cfg_attr` are written without `@`",
                at,
                Some("remove the `@`"),
            ));
            return None;
        }
        let Some((name, name_span)) = self.eat_ident() else {
            self.expected(&["an attribute name"]);
            return None;
        };
        let builtin = BUILTIN_ATTRS.get(name).copied();
        if self.cursor.is_at(&TokenType::LeftParen) {
            let args = self.parse_attr_arg_list(name, builtin)?;
            return Some(AttrArg::Nested { name, args });
        }
        if let Some(b) = builtin {
            if requires_args(b) {
                self.report_missing_args(b, name_span);
                return None;
            }
        }
        Some(AttrArg::Ident(name))
    }

    // ── Generic attribute argument (non-cfg) ──────────────────────────────────

    /// Parse one argument inside a non-`@cfg` attribute.
    ///
    /// ```text
    /// arg ::= Ident                         // bare: @deprecated
    ///       | StringLit                     // string: @doc("blah")
    ///       | IntLit                        // integer: @version(2)
    ///       | "true" | "false"              // boolean: @inline(true)
    ///       | Ident "=" AttrValue           // key=value: @min(value=0)
    ///       | Ident "(" AttrArg* ")"        // nested: (custom use)
    /// ```
    fn parse_generic_attr_arg(&mut self) -> Option<AttrArg<'ast>> {
        match self.cursor.peek().clone() {
            // String literal
            TokenType::StringLit(s) => {
                let s = self.intern(&s);
                self.cursor.advance();
                Some(AttrArg::Str(s))
            }
            // Integer literal
            TokenType::IntLit(n) => {
                self.cursor.advance();
                Some(AttrArg::Int(n))
            }
            // Boolean: `true` / `false`
            TokenType::True => { self.cursor.advance(); Some(AttrArg::Bool(true)) }
            TokenType::False => { self.cursor.advance(); Some(AttrArg::Bool(false)) }
            // Identifier: bare, key=value, or nested(...). Routed through
            // eat_ident() (rather than matching TokenType::Ident directly)
            // so keyword-shaped identifiers are accepted too — in
            // particular `high`/`mid`/`low` for `@tier(mid)`, which lex as
            // TokenType::High/Mid/Low, not TokenType::Ident. See
            // eat_ident()'s own doc comment and docs/MEMORY_MODEL.md.
            _ => {
                if let Some((name, _span)) = self.eat_ident() {
                    if self.cursor.eat(&TokenType::Equal) {
                        // key = value
                        let value = self.parse_attr_value()?;
                        Some(AttrArg::Named { key: name, op: AttrOp::Eq, value })
                    } else if self.cursor.is_at(&TokenType::LeftParen) {
                        // nested(args)
                        let inner = if self.enter_nesting() {
                            self.parse_attr_arg_list(name, None)
                        } else {
                            None
                        };
                        self.leave_nesting();
                        Some(AttrArg::Nested { name, args: inner? })
                    } else {
                        Some(AttrArg::Ident(name))
                    }
                } else {
                    self.expected(&["attribute argument"]);
                    None
                }
            }
        }
    }

    // ── AttrValue ─────────────────────────────────────────────────────────────

    /// Parse the right-hand side of a `key = <value>` attribute argument.
    fn parse_attr_value(&mut self) -> Option<AttrValue<'ast>> {
        match self.cursor.peek().clone() {
            TokenType::StringLit(s) => {
                let s = self.intern(&s);
                self.cursor.advance();
                Some(AttrValue::Str(s))
            }
            TokenType::IntLit(n) => {
                self.cursor.advance();
                Some(AttrValue::Int(n))
            }
            TokenType::True  => { self.cursor.advance(); Some(AttrValue::Bool(true)) }
            TokenType::False => { self.cursor.advance(); Some(AttrValue::Bool(false)) }
            TokenType::Ident(name) => {
                let name = name.clone();
                self.cursor.advance();
                Some(AttrValue::Ident(self.intern(&name)))
            }
            _ => {
                self.expected(&["string", "integer", "true", "false", "identifier"]);
                None
            }
        }
    }
}

// ── Small predicates ──────────────────────────────────────────────────────────

/// Built-ins that mean nothing without an argument list.
fn requires_args(builtin: BuiltinAttr) -> bool {
    matches!(builtin, BuiltinAttr::Tier | BuiltinAttr::Cfg | BuiltinAttr::CfgAttr)
}

/// Tokens that never appear inside an attribute's arguments. Recovery stops
/// at one of these when the closing `)` is missing.
fn ends_attr_args(tt: &TokenType) -> bool {
    matches!(tt,
        TokenType::LeftBrace | TokenType::RightBrace
        | TokenType::Fn | TokenType::Async | TokenType::Struct | TokenType::Edge
        | TokenType::Enum | TokenType::Trait | TokenType::Impl | TokenType::Extend
        | TokenType::Extern | TokenType::Unsafe | TokenType::Const | TokenType::Static
        | TokenType::TypeKw | TokenType::Pub | TokenType::Summon | TokenType::From
        | TokenType::Eof
    )
}

/// `@cfg` and `@cfg_attr`: the only attributes accepted on imports, fields and
/// variants, and at the head of a block inside a body.
pub(crate) fn is_cfg_attribute(attr: &Attribute<'_>) -> bool {
    matches!(attr.name, "cfg" | "cfg_attr")
}

// ── Tier extraction helper ────────────────────────────────────────────────────

/// Pull the resolved `TierAnnotation` out of a `@tier(...)` attribute.
/// Returns `None` if the attribute is not `@tier` or has invalid args.
fn try_extract_tier(attr: &Attribute<'_>) -> Option<TierAnnotation> {
    if attr.name != "tier" { return None; }

    // @tier must have exactly one bare-identifier argument.
    let arg = attr.args.first()?;
    match arg {
        AttrArg::Ident(tier_name) => match *tier_name {
            "high" => Some(TierAnnotation::High),
            "mid"  => Some(TierAnnotation::Mid),
            "low"  => Some(TierAnnotation::Low),
            _      => None, // invalid tier name — tier_check will catch it
        },
        _ => None,
    }
}

// ── Public re-export helper for declaration parsers ───────────────────────────

/// Whether the attribute list writes a `@tier(...)` at all, valid or not.
/// This, and not "the list is empty", decides whether an item keeps the tier
/// of the block, struct or impl around it: an unrelated attribute such as
/// `@inline` or `@doc(...)` must never change which tier a method has.
pub(crate) fn has_own_tier(attrs: &[Attribute<'_>]) -> bool {
    attrs.iter().any(|a| a.name == "tier")
}

/// Convenience: given an attribute list already parsed, find the tier.
/// Called by parse_decl.rs so it doesn't re-implement the extraction.
pub(crate) fn extract_tier_from_attrs(attrs: &[Attribute<'_>]) -> TierAnnotation {
    attrs
        .iter()
        .find_map(|a| try_extract_tier(a))
        .unwrap_or(TierAnnotation::High)
    }
