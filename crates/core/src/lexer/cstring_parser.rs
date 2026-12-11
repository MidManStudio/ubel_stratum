//! `c"text"`, a C string literal (docs/FFI_DESIGN.md, slice 2b-1, D30; provisional).
//!
//! The logos lexer finds the two characters `c"` (`LogosToken::CStringStart`) and hands the rest to this scanner, as it
//! does for `@"` and `$"`. The escapes are the ones a plain string has: `\n`, `\t`, `\r`, `\\` and `\"`. Any other escape
//! is an error here, where a plain string keeps it as it is, and so is a NUL byte: a C string cannot hold one, so there
//! is no way to write one in a `c"..."` (Rust refuses the same). A literal may span lines, as a plain string may, and
//! text that is not ASCII is kept as its UTF-8 bytes. The token holds the text without the closing NUL; the emitter adds it.
//!
//! A bad literal is one error, not one per stray character after it: the scanner goes on to the closing quote before it
//! reports the first thing that was wrong, and says where the lexer is to go on from.

use crate::error_management::errors::{LexicalError, StringType};
use crate::lexer::{Span, Token, TokenType};

/// What a bad literal gives back: the first error in it, and the position, line and column to go on from.
pub type CStringError = (LexicalError, usize, usize, usize);

/// Scan the literal that starts at byte `start` of `input` (the `c` of `c"`), which is at `line` and `column`. Returns
/// the token and the position, line and column just after the closing quote.
pub fn parse_c_string(
    input: &str,
    start: usize,
    line: usize,
    column: usize,
) -> Result<(Token, usize, usize, usize), CStringError> {
    let mut pos = start + 2;
    let mut col = column + 2;
    let mut ln = line;
    let mut content = String::new();
    let mut first_error: Option<LexicalError> = None;
    while pos < input.len() {
        let ch = match input[pos..].chars().next() {
            Some(c) => c,
            None => break,
        };
        match ch {
            '"' => {
                pos += 1;
                col += 1;
                if let Some(err) = first_error {
                    return Err((err, pos, ln, col));
                }
                let span = Span::new(start, pos, line, column);
                let lexeme = input[start..pos].to_string();
                return Ok((Token::new(TokenType::CStringLit(content), span, lexeme), pos, ln, col));
            }
            '\\' => {
                let esc = input[pos + 1..].chars().next();
                let pushed = match esc {
                    Some('n') => Some('\n'),
                    Some('t') => Some('\t'),
                    Some('r') => Some('\r'),
                    Some('\\') => Some('\\'),
                    Some('"') => Some('"'),
                    _ => None,
                };
                match pushed {
                    Some(c) => content.push(c),
                    None => {
                        if first_error.is_none() {
                            let sequence = match esc {
                                Some(c) => format!("\\{c}"),
                                None => "\\".to_string(),
                            };
                            let width = 1 + esc.map_or(0, |c| c.len_utf8());
                            first_error = Some(LexicalError::InvalidEscape {
                                sequence,
                                span: Span::new(pos, pos + width, ln, col),
                                valid_escapes: ["\\n", "\\t", "\\r", "\\\\", "\\\""].iter().map(|s| s.to_string()).collect(),
                            });
                        }
                    }
                }
                // The backslash and what follows it (one character, whatever it is).
                let width = 1 + esc.map_or(0, |c| c.len_utf8());
                pos += width;
                col += 1 + usize::from(esc.is_some());
            }
            '\0' => {
                if first_error.is_none() {
                    first_error = Some(LexicalError::UnexpectedChar {
                        ch,
                        span: Span::new(pos, pos + 1, ln, col),
                        suggestion: Some("a C string cannot hold a NUL byte".to_string()),
                    });
                }
                pos += 1;
                col += 1;
            }
            '\n' => {
                content.push('\n');
                pos += 1;
                ln += 1;
                col = 1;
            }
            _ => {
                content.push(ch);
                pos += ch.len_utf8();
                col += 1;
            }
        }
    }
    let err = first_error
        .unwrap_or(LexicalError::UnterminatedString { span: Span::new(start, pos, line, column), string_type: StringType::Normal });
    Err((err, pos, ln, col))
}
