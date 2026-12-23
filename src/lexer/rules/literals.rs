use crate::common::errors::{
    error_data::Span,
    types::{CompilerError, LexicalError, LexicalErrorKind},
};
use crate::common::utils::char_utils::*;
use crate::lexer::scanner::Scanner;
use crate::lexer::tokens::TokenKind;

pub trait LiteralsRules {
    fn lex_number(&mut self, first: char, line: usize, col: usize);
    fn lex_string(&mut self, line: usize, col: usize);
    fn lex_char(&mut self, line: usize, col: usize);
}

impl LiteralsRules for Scanner {
    fn lex_number(&mut self, first: char, line: usize, col: usize) {
        let mut buf = String::from(first);

        // HEXADECIMAL: 0xf...
        // If responsavel para resolver Hexadecimais
        if first == '0' && matches!(self.src.peek(), Some('x') | Some('X')) {
            buf.push(self.src.advance().unwrap());

            // Consome todos os digitos do hex
            while let Some(c) = self.src.peek() {
                if is_hex_digit(c) {
                    buf.push(c);
                    self.src.advance();
                } else {
                    break;
                }
            }
            // Converte "FF" para i64 na base 16
            let value = u64::from_str_radix(&buf[2..], 16).ok();
            return self.emit_integer(value, &buf, false, line, col);
        }

        // -------------------------------------------------

        // OCTAL: 0755, ...
        // Responsável por resolver os octais
        if first == '0' && matches!(self.src.peek(), Some('0'..='9')) {
            // Consome todos os digitos do OCTAL
            while let Some(c) = self.src.peek() {
                if is_octal_digit(c) {
                    buf.push(c);
                    self.src.advance();
                } else if c.is_ascii_digit() {
                    // Dígito inválido para octal (8 ou 9)
                    let invalid = self.src.advance().unwrap();
                    let col_invalid = col + buf.len();
                    self.diagnostics.push(CompilerError::Lexical(LexicalError {
                        span: Span {
                            line,
                            end_line: line,
                            column_start: col_invalid,
                            column_end: col_invalid + 1,
                        },
                        kind: LexicalErrorKind::InvalidOctalDigit(invalid),
                    }));
                    // token_start normally points to the first char of the current token (the leading '0').
                    // For invalid octal digits the Unknown token should cover only the bad digit itself,
                    // so we reset token_start to the byte just before the digit that was consumed.
                    self.token_start = self.src.pos - invalid.len_utf8();
                    return self.emit_at(TokenKind::Unknown(invalid), line, col_invalid);
                } else {
                    break;
                }
            }
            // Converte na base 8 pulando o 0 inicial
            let value = u64::from_str_radix(&buf[1..], 8).ok();
            return self.emit_integer(value, &buf, false, line, col);
        }

        // -------------------------------------------------

        // Decimal: 42, 3.14, 1e10 e etc...
        // Consome todos os digitos decimais restantes
        while let Some(c) = self.src.peek() {
            if is_decimal_digit(c) {
                buf.push(c);
                self.src.advance();
            } else {
                break;
            }
        }

        // Decide se é Int ou Float
        if matches!(self.src.peek(), Some('.') | Some('e') | Some('E')) {
            // Parte fracionaria
            if self.src.peek() == Some('.') {
                buf.push('.');
                self.src.advance();
                while let Some(c) = self.src.peek() {
                    if is_decimal_digit(c) {
                        buf.push(c);
                        self.src.advance();
                    } else {
                        break;
                    }
                }
            }

            // Checando a parte de expoente
            if matches!(self.src.peek(), Some('e') | Some('E')) {
                buf.push(self.src.advance().unwrap());

                if matches!(self.src.peek(), Some('-') | Some('+')) {
                    buf.push(self.src.advance().unwrap());
                }

                while let Some(c) = self.src.peek() {
                    if is_decimal_digit(c) {
                        buf.push(c);
                        self.src.advance();
                    } else {
                        break;
                    }
                }
            }

            // Parse da string completa para f64
            let value: f64 = buf.parse().unwrap_or(0.0);
            let mut single = false;
            while let Some(suffix @ ('f' | 'F' | 'l' | 'L')) = self.src.peek() {
                single |= matches!(suffix, 'f' | 'F');
                self.src.advance();
            }
            let kind = if single {
                TokenKind::SingleLiteral(value)
            } else {
                TokenKind::FloatLiteral(value)
            };
            self.emit_at(kind, line, col);
        } else {
            // Chechou tudo e é Inteiro
            let value = buf.parse().ok();
            self.emit_integer(value, &buf, true, line, col);
        }
    }

    fn lex_string(&mut self, line: usize, col: usize) {
        let mut value = String::new();
        let mut col_end = col + 1;

        loop {
            match self.src.advance() {
                Some('"') => {
                    break;
                }
                Some('\\') => {
                    col_end += 1;
                    if let Some(e) = self.src.advance() {
                        value.push(self.lex_escape(e));
                        col_end += 1;
                    }
                }
                None => {
                    self.emit_unterminated_literal("string", line, col, col_end);
                    break;
                }
                Some('\n') => {
                    self.emit_unterminated_literal("string", line, col, col_end);
                    break;
                }
                Some(c) => {
                    value.push(c);
                    col_end += 1;
                }
            }
        }
        self.emit_at(TokenKind::StringLiteral(value), line, col);
    }

    fn lex_char(&mut self, line: usize, col: usize) {
        let mut col_end = col + 1;

        let c = match self.src.advance() {
            Some('\\') => {
                col_end += 1;
                match self.src.advance() {
                    Some(e) => {
                        col_end += 1;
                        self.lex_escape(e)
                    }
                    None => {
                        self.emit_unterminated_literal("char", line, col, col_end);
                        '\0'
                    }
                }
            }
            Some(c) => {
                col_end += 1;
                c
            }
            None => {
                self.emit_unterminated_literal("char", line, col, col_end);
                '\0'
            }
        };

        // Fecha aspas simples
        match self.src.advance() {
            Some('\'') => {
                self.emit_at(TokenKind::CharLiteral(c), line, col);
            }
            Some(err) => self.emit_unknown(err, line, self.src.col() - 1),
            None => self.emit_unterminated_literal("char", line, col, col_end),
        }
    }
}

impl Scanner {
    /// Consome o sufixo e emite o literal com o tipo que o padrão C lhe dá: o
    /// primeiro em que o valor cabe. Decimais sem `U` nunca viram sem sinal.
    fn emit_integer(
        &mut self,
        value: Option<u64>,
        text: &str,
        decimal: bool,
        line: usize,
        col: usize,
    ) {
        let (mut unsigned, mut long) = (false, false);
        while let Some(suffix @ ('u' | 'U' | 'l' | 'L')) = self.src.peek() {
            unsigned |= matches!(suffix, 'u' | 'U');
            long |= matches!(suffix, 'l' | 'L');
            self.src.advance();
        }

        let fits = match value {
            Some(v) => !(decimal && !unsigned && v > i64::MAX as u64),
            None => false,
        };
        if !fits {
            self.diagnostics.push(CompilerError::Lexical(LexicalError {
                span: Span {
                    line,
                    end_line: line,
                    column_start: col,
                    column_end: col + text.len(),
                },
                kind: LexicalErrorKind::IntegerTooLarge(text.to_string()),
            }));
            return self.emit_at(TokenKind::IntLiteral(0), line, col);
        }

        let value = value.unwrap_or(0);
        if !decimal && !unsigned {
            unsigned = value > i64::MAX as u64
                || (!long && value > i32::MAX as u64 && value <= u32::MAX as u64);
        }
        if unsigned {
            long |= value > u32::MAX as u64;
        }
        let kind = if unsigned || long {
            TokenKind::TypedIntLiteral {
                value: value as i64,
                unsigned,
                long,
            }
        } else {
            TokenKind::IntLiteral(value as i64)
        };
        self.emit_at(kind, line, col);
    }

    /// Resolve o escape cujo primeiro char (após a `\`) é `first`, inclusive
    /// `\xHH` e octal de até três dígitos.
    fn lex_escape(&mut self, first: char) -> char {
        if first == 'x' {
            let mut byte = 0u32;
            while let Some(digit) = self.src.peek().and_then(|c| c.to_digit(16)) {
                byte = (byte << 4 | digit) & 0xff;
                self.src.advance();
            }
            return byte_to_char(byte as u8);
        }
        if let Some(digit) = first.to_digit(8) {
            let mut byte = digit;
            for _ in 0..2 {
                let Some(digit) = self.src.peek().and_then(|c| c.to_digit(8)) else {
                    break;
                };
                byte = (byte << 3 | digit) & 0xff;
                self.src.advance();
            }
            return byte_to_char(byte as u8);
        }
        resolve_escape(first).unwrap_or(first)
    }
}
