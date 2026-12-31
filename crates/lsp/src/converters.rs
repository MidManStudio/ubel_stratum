// ============================================================================
// NOTICE: Full documentation, design decisions, and fix history for this file
// live in docs/ubel_stratum_lsp.md, section "converters.rs"
// ============================================================================
// crates/lsp/src/converters.rs
//! Compiler diagnostics to LSP diagnostics.
//!
//! Compiler spans carry byte offsets plus a 1-based line and column. LSP
//! positions are 0-based, and their column counts UTF-16 code units, so the
//! conversion walks the source text instead of trusting the compiler's
//! column on lines that contain non-ASCII characters.

use tower_lsp::lsp_types::{
    Diagnostic as LspDiagnostic, DiagnosticRelatedInformation, DiagnosticSeverity, Location,
    NumberOrString, Position, Range, Url,
};
use ubel_stratum::error_management::{Diagnostic, Severity};
use ubel_stratum::lexer::Span;

/// LSP position for a byte offset in `source`. An offset past the end is
/// clamped to the end; one inside a multi-byte character is moved back to
/// that character's start.
pub fn position_at(source: &str, offset: usize) -> Position {
    let mut offset = offset.min(source.len());
    while !source.is_char_boundary(offset) {
        offset -= 1;
    }
    let before = &source[..offset];
    let line = before.bytes().filter(|&b| b == b'\n').count() as u32;
    let line_start = before.rfind('\n').map(|i| i + 1).unwrap_or(0);
    let character = source[line_start..offset].encode_utf16().count() as u32;
    Position::new(line, character)
}

/// LSP range for a compiler span. Falls back to the span's own line and
/// column, one character wide, when its offsets do not fit the text (spans
/// produced while parsing a string-interpolation hole can be relative to
/// the hole, not the file).
pub fn range_for(span: &Span, source: &str) -> Range {
    if span.start <= span.end && span.end <= source.len() {
        return Range::new(position_at(source, span.start), position_at(source, span.end));
    }
    let line = span.line.saturating_sub(1) as u32;
    let col  = span.column.saturating_sub(1) as u32;
    Range::new(Position::new(line, col), Position::new(line, col + 1))
}

/// Where a compiler span is for the editor: the file's URI and text, and the
/// span counted from the start of that text.
pub struct Place<'a> {
    pub uri:    Url,
    pub source: &'a str,
    pub span:   Span,
}

/// Convert one compiler diagnostic of a single file.
pub fn to_diagnostic(d: &Diagnostic, source: &str, uri: &Url) -> LspDiagnostic {
    to_diagnostic_at(d, &|span| Place { uri: uri.clone(), source, span })
}

/// Convert one compiler diagnostic, asking `locate` where each of its spans is.
/// A suggestion becomes a `help:` line after the message, and secondary spans
/// become related information.
pub fn to_diagnostic_at<'a>(d: &Diagnostic, locate: &dyn Fn(Span) -> Place<'a>) -> LspDiagnostic {
    let mut message = d.message.clone();
    if let Some(s) = &d.suggestion {
        message.push_str("\nhelp: ");
        message.push_str(s);
    }

    let related: Vec<DiagnosticRelatedInformation> = d.secondary.iter()
        .map(|(span, label)| {
            let place = locate(*span);
            DiagnosticRelatedInformation {
                location: Location::new(place.uri, range_for(&place.span, place.source)),
                message:  label.clone(),
            }
        })
        .collect();

    let primary = locate(d.primary_span);

    LspDiagnostic {
        range:               range_for(&primary.span, primary.source),
        severity:            Some(match d.severity {
            Severity::Error   => DiagnosticSeverity::ERROR,
            Severity::Warning => DiagnosticSeverity::WARNING,
        }),
        code:                Some(NumberOrString::String(d.code.to_string())),
        source:              Some("ubel".to_string()),
        message,
        related_information: if related.is_empty() { None } else { Some(related) },
        ..Default::default()
    }
}

/// Convert every diagnostic for one document.
pub fn to_diagnostics(diags: &[Diagnostic], source: &str, uri: &Url) -> Vec<LspDiagnostic> {
    diags.iter().map(|d| to_diagnostic(d, source, uri)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uri() -> Url {
        Url::parse("file:///t.ubl").unwrap()
    }

    #[test]
    fn positions_are_zero_based_across_lines() {
        let src = "ab\ncde\nf";
        assert_eq!(position_at(src, 0), Position::new(0, 0));
        assert_eq!(position_at(src, 2), Position::new(0, 2));
        assert_eq!(position_at(src, 3), Position::new(1, 0));
        assert_eq!(position_at(src, 5), Position::new(1, 2));
        assert_eq!(position_at(src, 7), Position::new(2, 0));
    }

    #[test]
    fn columns_count_utf16_units_not_bytes() {
        // "é" is 2 bytes and 1 UTF-16 unit; "😀" is 4 bytes and 2 units.
        let src = "é😀x";
        assert_eq!(position_at(src, 2), Position::new(0, 1));
        assert_eq!(position_at(src, 6), Position::new(0, 3));
        assert_eq!(position_at(src, 7), Position::new(0, 4));
    }

    #[test]
    fn an_offset_inside_a_character_moves_back_to_its_start() {
        assert_eq!(position_at("é", 1), Position::new(0, 0));
    }

    #[test]
    fn an_offset_past_the_end_is_clamped() {
        assert_eq!(position_at("ab", 99), Position::new(0, 2));
    }

    #[test]
    fn a_span_that_does_not_fit_falls_back_to_line_and_column() {
        let span = Span { start: 500, end: 510, line: 3, column: 4 };
        let r = range_for(&span, "short");
        assert_eq!(r.start, Position::new(2, 3));
        assert_eq!(r.end, Position::new(2, 4));
    }

    #[test]
    fn a_related_span_can_be_in_another_file() {
        let diagnostic = Diagnostic {
            code:          "TYPE-101",
            message:       "mismatch".into(),
            primary_span:  Span { start: 0, end: 1, line: 1, column: 1 },
            primary_label: None,
            secondary:     vec![(Span { start: 100, end: 102, line: 2, column: 1 }, "here".into())],
            suggestion:    None,
            severity:      Severity::Error,
        };
        let other = Url::parse("file:///other.ubl").unwrap();
        let locate = |span: Span| {
            if span.start < 100 {
                Place { uri: uri(), source: "a", span }
            } else {
                let local = Span { start: span.start - 97, end: span.end - 97, ..span };
                Place { uri: other.clone(), source: "x\nyzw", span: local }
            }
        };
        let lsp = to_diagnostic_at(&diagnostic, &locate);
        let related = &lsp.related_information.unwrap()[0];
        assert_eq!(related.location.uri, other);
        assert_eq!(related.location.range.start, Position::new(1, 1));
    }

    #[test]
    fn a_real_diagnostic_converts_with_code_and_source() {
        let src = "fn main() void { let x: int = \"a\" }\n";
        let diags = ubel_stratum_rd::check_source(src).diagnostics;
        let lsp = to_diagnostics(&diags, src, &uri());
        assert_eq!(lsp.len(), 1);
        assert_eq!(lsp[0].code, Some(NumberOrString::String("TYPE-101".into())));
        assert_eq!(lsp[0].source.as_deref(), Some("ubel"));
        assert_eq!(lsp[0].range.start.line, 0);
        assert_eq!(lsp[0].severity, Some(DiagnosticSeverity::ERROR));
    }
}
