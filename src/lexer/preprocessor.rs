//! Pré-processador mínimo, aplicado sobre tokens (não sobre texto).
//!
//! Suporta `#define` de objeto e de função, `#undef` e os cabeçalhos padrão
//! reconhecidos em [`header_prelude`]. Trabalhar com tokens mantém a posição
//! original de cada uso, então os erros apontam para a linha que o autor
//! escreveu. Compilação condicional (`#if`, `#ifdef`...) é recusada com um erro:
//! ignorá-la em silêncio compilaria um programa diferente do escrito.

use std::collections::HashMap;

use crate::common::builtins::BuiltinsLibs;
use crate::common::errors::{
    error_data::Span,
    types::{CompilerError, LexicalError, LexicalErrorKind},
};
use crate::lexer::tokens::{token::Token, token_kind::TokenKind};

#[derive(Debug, Clone)]
pub struct Macro {
    /// `None` para macro de objeto; `Some` (possivelmente vazio) para função.
    pub params: Option<Vec<String>>,
    pub body: Vec<Token>,
}

#[derive(Debug, Clone)]
pub enum Directive {
    Define(String, Macro),
    Undef(String),
}

/// Texto C que substitui `#include <header>`, sempre em uma única linha para
/// não deslocar a numeração. `None` se o cabeçalho não for conhecido.
pub fn header_prelude(header: &str, builtins: &mut BuiltinsLibs) -> Option<&'static str> {
    match header {
        "stdbool.h" => {
            builtins.stdbool = true;
            Some("typedef _Bool bool;")
        }
        "stdio.h" => {
            builtins.stdio = true;
            Some("typedef unsigned long size_t;")
        }
        "stdlib.h" => {
            builtins.stdlib = true;
            Some("typedef unsigned long size_t;")
        }
        "string.h" => {
            builtins.string = true;
            Some("typedef unsigned long size_t;")
        }
        "math.h" => {
            builtins.math = true;
            Some("")
        }
        "stddef.h" => Some("typedef unsigned long size_t;"),
        "stdint.h" => Some(
            "typedef signed char int8_t; typedef short int16_t; typedef int int32_t; \
             typedef long int64_t; typedef unsigned char uint8_t; typedef unsigned short uint16_t; \
             typedef unsigned int uint32_t; typedef unsigned long uint64_t;",
        ),
        "limits.h" => Some(""),
        _ => None,
    }
}

/// Macros que cada cabeçalho define, como pares `(nome, corpo)`.
pub fn header_macros(header: &str) -> &'static [(&'static str, &'static str)] {
    match header {
        "stdio.h" | "stdlib.h" | "string.h" | "stddef.h" => &[("NULL", "((void*)0)")],
        "limits.h" => &[
            ("CHAR_BIT", "8"),
            ("INT_MAX", "2147483647"),
            ("INT_MIN", "(-2147483647-1)"),
            ("UINT_MAX", "4294967295U"),
            ("LONG_MAX", "9223372036854775807L"),
            ("LONG_MIN", "(-9223372036854775807L-1L)"),
        ],
        _ => &[],
    }
}

/// Aplica as diretivas, na posição em que apareceram, sobre `tokens`.
pub fn expand(
    tokens: Vec<Token>,
    directives: Vec<(usize, Directive)>,
    diagnostics: &mut Vec<CompilerError>,
) -> Vec<Token> {
    if directives.is_empty() {
        return tokens;
    }
    let mut macros: HashMap<String, Macro> = HashMap::new();
    let mut out = Vec::with_capacity(tokens.len());
    let mut start = 0;
    for (position, directive) in directives {
        out.extend(expand_list(
            &tokens[start..position],
            &macros,
            &[],
            diagnostics,
        ));
        start = position;
        match directive {
            Directive::Define(name, body) => {
                macros.insert(name, body);
            }
            Directive::Undef(name) => {
                macros.remove(&name);
            }
        }
    }
    out.extend(expand_list(&tokens[start..], &macros, &[], diagnostics));
    out
}

/// `hide` guarda as macros em expansão: uma macro não se expande dentro de si.
fn expand_list(
    tokens: &[Token],
    macros: &HashMap<String, Macro>,
    hide: &[String],
    diagnostics: &mut Vec<CompilerError>,
) -> Vec<Token> {
    let mut out = Vec::with_capacity(tokens.len());
    let mut i = 0;
    while i < tokens.len() {
        let token = &tokens[i];
        i += 1;
        let TokenKind::Identifier(name) = &token.kind else {
            out.push(token.clone());
            continue;
        };
        let Some(definition) = macros.get(name).filter(|_| !hide.contains(name)) else {
            out.push(token.clone());
            continue;
        };

        let body = match &definition.params {
            None => definition.body.clone(),
            Some(params) => {
                if tokens.get(i).map(|t| &t.kind) != Some(&TokenKind::LeftParen) {
                    out.push(token.clone());
                    continue;
                }
                let Some((args, next)) = collect_args(tokens, i) else {
                    out.push(token.clone());
                    continue;
                };
                i = next;
                let takes_nothing = params.is_empty() && args.len() == 1 && args[0].is_empty();
                if args.len() != params.len() && !takes_nothing {
                    diagnostics.push(CompilerError::Lexical(LexicalError {
                        span: token_span(token),
                        kind: LexicalErrorKind::MacroArity {
                            name: name.clone(),
                            expected: params.len(),
                            found: args.len(),
                        },
                    }));
                    continue;
                }
                let args: Vec<Vec<Token>> = args
                    .into_iter()
                    .map(|arg| expand_list(&arg, macros, hide, diagnostics))
                    .collect();
                let mut body = Vec::new();
                for item in &definition.body {
                    let position = match &item.kind {
                        TokenKind::Identifier(id) => params.iter().position(|p| p == id),
                        _ => None,
                    };
                    match position {
                        Some(index) => body.extend(args[index].iter().cloned()),
                        None => body.push(item.clone()),
                    }
                }
                body
            }
        };

        // O corpo herda a posição do uso: é onde o autor enxerga o problema.
        let relocated: Vec<Token> = body
            .into_iter()
            .map(|mut item| {
                item.span = token.span;
                item.line = token.line;
                item.col = token.col;
                item
            })
            .collect();
        let mut nested = hide.to_vec();
        nested.push(name.clone());
        out.extend(expand_list(&relocated, macros, &nested, diagnostics));
    }
    out
}

/// Separa os argumentos de uma chamada; `open` aponta para o `(`.
fn collect_args(tokens: &[Token], open: usize) -> Option<(Vec<Vec<Token>>, usize)> {
    let mut args = vec![Vec::new()];
    let mut depth = 0usize;
    for (offset, token) in tokens[open..].iter().enumerate() {
        match token.kind {
            TokenKind::LeftParen | TokenKind::LeftBracket | TokenKind::LeftBrace => {
                depth += 1;
                if depth == 1 {
                    continue;
                }
            }
            TokenKind::RightParen | TokenKind::RightBracket | TokenKind::RightBrace => {
                depth -= 1;
                if depth == 0 {
                    return Some((args, open + offset + 1));
                }
            }
            TokenKind::Comma if depth == 1 => {
                args.push(Vec::new());
                continue;
            }
            _ => {}
        }
        args.last_mut()?.push(token.clone());
    }
    None
}

fn token_span(token: &Token) -> Span {
    Span {
        line: token.line,
        end_line: token.line,
        column_start: token.col,
        column_end: token.col + 1,
    }
}
