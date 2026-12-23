use crate::common::builtins::BuiltinsLibs;
use crate::common::errors::{
    error_data::Span,
    types::{CompilerError, LexicalError, LexicalErrorKind},
};
use crate::common::input::source::SourceFile;
use crate::common::utils::char_utils::{is_ident_continue, is_ident_start};
use crate::lexer::preprocessor::{expand, header_macros, header_prelude, Directive, Macro};
use crate::lexer::rules::{
    identifiers::IdentifierRules, literals::LiteralsRules, operators::OperatorRules,
};
use crate::lexer::tokens::{token::Token, token_kind::TokenKind};

pub struct Scanner {
    pub src: SourceFile,
    pub tokens: Vec<Token>,
    pub diagnostics: Vec<CompilerError>,
    pub builtins: BuiltinsLibs,
    /// Pilha de delimitadores abertos ainda não fechados: (char, linha, coluna)
    delimiter_stack: Vec<(char, usize, usize)>,
    /// Diretivas encontradas, com o índice do token a partir do qual valem.
    directives: Vec<(usize, Directive)>,
    /// Posição (em bytes) do início do token sendo reconhecido; capturada antes de consumir o primeiro char.
    pub(crate) token_start: usize,
}

impl Scanner {
    /// Cria um novo `Scanner` a partir de um `SourceFile`, com listas de tokens e diagnósticos vazias.
    pub fn new(src: SourceFile) -> Self {
        Self {
            src,
            tokens: Vec::new(),
            diagnostics: Vec::new(),
            builtins: BuiltinsLibs::default(),
            delimiter_stack: Vec::new(),
            directives: Vec::new(),
            token_start: 0,
        }
    }

    /// Executa o scanner até o fim do arquivo, populando `tokens` e `diagnostics`, e retorna os tokens produzidos.
    pub fn scan(&mut self) -> &[Token] {
        self.preprocess_builtin_includes();

        while !self.src.is_at_end() {
            self.skip_whitespaces_and_comments();
            if self.src.is_at_end() {
                break;
            }
            self.next_token();
        }

        // Delimitadores abertos sem fechamento → um diagnóstico por abertura
        let unclosed: Vec<(char, usize, usize)> = std::mem::take(&mut self.delimiter_stack);
        for (c, line, col) in unclosed {
            self.diagnostics.push(CompilerError::Lexical(LexicalError {
                span: Span {
                    line,
                    end_line: line,
                    column_start: col,
                    column_end: col + 1,
                },
                kind: LexicalErrorKind::UnclosedDelimiter(c),
            }));
        }

        // Sempre termina com EOF para o parser saber que acabou
        self.token_start = self.src.pos;
        self.emit_at(TokenKind::Eof, self.src.line(), self.src.col());
        let directives = std::mem::take(&mut self.directives);
        let tokens = std::mem::take(&mut self.tokens);
        self.tokens = expand(tokens, directives, &mut self.diagnostics);
        &self.tokens
    }

    /// Troca cada `#include <...>` conhecido pelo texto equivalente, linha a linha.
    fn preprocess_builtin_includes(&mut self) {
        let source = self.src.source.as_str();
        if !source.contains("#") {
            return;
        }

        let mut rewritten = String::with_capacity(source.len());
        let mut builtins = self.builtins;
        let mut headers: Vec<String> = Vec::new();
        for line in source.lines() {
            let header = included_header(line);
            let prelude = header
                .filter(|name| !headers.iter().any(|seen| seen == name))
                .and_then(|name| header_prelude(name, &mut builtins));
            match (header, prelude) {
                (Some(name), Some(text)) => {
                    rewritten.push_str(text);
                    headers.push(name.to_string());
                }
                (Some(_), None) => {}
                (None, _) => rewritten.push_str(line),
            }
            rewritten.push('\n');
        }

        self.builtins = builtins;
        for header in &headers {
            for (name, body) in header_macros(header) {
                let definition = Macro {
                    params: None,
                    body: lex_fragment(body, 1, &mut self.diagnostics),
                };
                self.directives
                    .push((0, Directive::Define(name.to_string(), definition)));
            }
        }

        let old_path = self.src.path.clone();
        self.src = SourceFile::from_string(rewritten);
        self.src.path = old_path;
    }

    /// Consome uma linha `#...` (com continuação por `\`) e registra a diretiva.
    fn lex_directive(&mut self) {
        let line = self.src.line();
        let col = self.src.col();
        let mut text = String::new();
        while let Some(c) = self.src.peek() {
            if c == '\n' {
                break;
            }
            self.src.advance();
            if c == '\\' && self.src.peek() == Some('\n') {
                self.src.advance();
                text.push(' ');
            } else {
                text.push(c);
            }
        }

        let text = text.trim_start_matches('#').trim_start();
        let word_len = text
            .find(|c: char| !c.is_alphabetic())
            .unwrap_or(text.len());
        let (word, rest) = text.split_at(word_len);
        match word {
            "define" => self.lex_define(rest.trim_start(), line),
            "undef" => self
                .directives
                .push((self.tokens.len(), Directive::Undef(rest.trim().to_string()))),
            "include" | "pragma" | "line" | "" => {}
            other => self.diagnostics.push(CompilerError::Lexical(LexicalError {
                span: Span {
                    line,
                    end_line: line,
                    column_start: col,
                    column_end: col + other.len() + 1,
                },
                kind: LexicalErrorKind::UnsupportedDirective(other.to_string()),
            })),
        }
    }

    fn lex_define(&mut self, text: &str, line: usize) {
        let name_len = text
            .find(|c: char| !is_ident_continue(c))
            .unwrap_or(text.len());
        let (name, rest) = text.split_at(name_len);
        // Só é macro de função se o `(` vier colado ao nome.
        let (params, body) = match rest.strip_prefix('(').and_then(|r| r.split_once(')')) {
            Some((list, body)) => {
                let params = list
                    .split(',')
                    .map(|p| p.trim().to_string())
                    .filter(|p| !p.is_empty())
                    .collect();
                (Some(params), body)
            }
            None => (None, rest),
        };
        let body = lex_fragment(body, line, &mut self.diagnostics);
        self.directives.push((
            self.tokens.len(),
            Directive::Define(name.to_string(), Macro { params, body }),
        ));
    }

    /// Lê o próximo char e despacha para o método de lexing correto conforme o caractere.
    fn next_token(&mut self) {
        let line = self.src.line();
        let col = self.src.col();
        self.token_start = self.src.pos;

        let c = match self.src.advance() {
            Some(c) => c,
            None => return,
        };

        match c {
            '0'..='9' => self.lex_number(c, line, col),
            '"' => self.lex_string(line, col),
            '\'' => self.lex_char(line, col),
            c if is_ident_start(c) => self.lex_identifier(c, line, col),

            // Delimitadores de abertura — empilha para rastrear fechamento
            '(' => {
                self.delimiter_stack.push(('(', line, col));
                self.emit_at(TokenKind::LeftParen, line, col);
            }
            '[' => {
                self.delimiter_stack.push(('[', line, col));
                self.emit_at(TokenKind::LeftBracket, line, col);
            }
            '{' => {
                self.delimiter_stack.push(('{', line, col));
                self.emit_at(TokenKind::LeftBrace, line, col);
            }

            // Delimitadores de fechamento — desempilha o par ou reporta mismatch/inesperado
            ')' => {
                if matches!(self.delimiter_stack.last(), Some(('(', _, _))) {
                    self.delimiter_stack.pop();
                } else {
                    self.emit_unexpected_delimiter(')', line, col);
                }
                self.emit_at(TokenKind::RightParen, line, col);
            }
            ']' => {
                if matches!(self.delimiter_stack.last(), Some(('[', _, _))) {
                    self.delimiter_stack.pop();
                } else {
                    self.emit_unexpected_delimiter(']', line, col);
                }
                self.emit_at(TokenKind::RightBracket, line, col);
            }
            '}' => {
                if matches!(self.delimiter_stack.last(), Some(('{', _, _))) {
                    self.delimiter_stack.pop();
                } else {
                    self.emit_unexpected_delimiter('}', line, col);
                }
                self.emit_at(TokenKind::RightBrace, line, col);
            }

            // Pontuação simples sem lookahead
            '~' => self.emit_at(TokenKind::Tilde, line, col),
            '.' => self.emit_at(TokenKind::Dot, line, col),
            ';' => self.emit_at(TokenKind::Semicolon, line, col),
            ',' => self.emit_at(TokenKind::Comma, line, col),
            ':' => self.emit_at(TokenKind::Colon, line, col),
            '?' => self.emit_at(TokenKind::Question, line, col),

            // Operadores (simples e compostos) — delega para operators.rs
            '+' | '-' | '*' | '/' | '%' | '=' | '!' | '<' | '>' | '&' | '|' | '^' => {
                self.lex_operator(c, line, col)
            }

            c => self.emit_unknown(c, line, col),
        }
    }

    /// Adiciona um token com `kind` e posição explícita à lista de tokens produzidos.
    /// O span do token vai de `token_start` (capturado antes de consumir o primeiro char) até `src.pos`.
    pub fn emit_at(&mut self, kind: TokenKind, line: usize, col: usize) {
        use crate::common::input::span::ByteSpan;
        self.tokens.push(Token {
            kind,
            span: ByteSpan {
                start: self.token_start,
                end: self.src.pos,
            },
            line,
            col,
        });
    }

    /// Ignora espaços em branco, comentários de linha (`//`), de bloco (`/* */`) e diretivas `#`.
    fn skip_whitespaces_and_comments(&mut self) {
        loop {
            // Pula whitespace
            while matches!(
                self.src.peek(),
                Some(' ') | Some('\t') | Some('\r') | Some('\n')
            ) {
                self.src.advance();
            }

            // Comentário de linha: //
            if self.src.peek() == Some('/') && self.src.peek_ahead() == Some('/') {
                while !matches!(self.src.peek(), Some('\n') | None) {
                    self.src.advance();
                }
                continue;
            }

            // Comentário de bloco: /* ... */
            if self.src.peek() == Some('/') && self.src.peek_ahead() == Some('*') {
                let comment_line = self.src.line();
                let comment_col = self.src.col();
                self.src.advance(); // '/'
                self.src.advance(); // '*'

                let mut closed = false;
                loop {
                    match self.src.advance() {
                        None => {
                            self.diagnostics.push(CompilerError::Lexical(LexicalError {
                                span: Span {
                                    line: comment_line,
                                    end_line: comment_line,
                                    column_start: comment_col,
                                    column_end: comment_col + 2,
                                },
                                kind: LexicalErrorKind::UnclosedBlockComment,
                            }));
                            break;
                        }
                        Some('*') if self.src.peek() == Some('/') => {
                            self.src.advance(); // '/'
                            closed = true;
                            break;
                        }
                        _ => {}
                    }
                }
                if closed {
                    continue;
                } else {
                    break;
                }
            }

            // Diretivas de pré-processador: #include, #define, etc.
            if self.src.peek() == Some('#') {
                self.lex_directive();
                continue;
            }

            break;
        }
    }

    /// Emite um token `Unknown` e registra um diagnóstico de caractere inválido para o char `c`.
    pub fn emit_unknown(&mut self, c: char, line: usize, col: usize) {
        self.diagnostics.push(CompilerError::Lexical(LexicalError {
            span: Span {
                line,
                end_line: line,
                column_start: col,
                column_end: col + 1,
            },
            kind: LexicalErrorKind::InvalidChar(c),
        }));
        self.emit_at(TokenKind::Unknown(c), line, col);
    }

    /// Registra um diagnóstico de delimitador de fechamento sem par de abertura correspondente.
    fn emit_unexpected_delimiter(&mut self, c: char, line: usize, col: usize) {
        self.diagnostics.push(CompilerError::Lexical(LexicalError {
            span: Span {
                line,
                end_line: line,
                column_start: col,
                column_end: col + 1,
            },
            kind: LexicalErrorKind::UnexpectedClosingDelimiter(c),
        }));
    }

    /// Registra um diagnóstico de literal não terminada (string ou char sem fechamento).
    pub fn emit_unterminated_literal(
        &mut self,
        lit: &str,
        line: usize,
        col_start: usize,
        col_end: usize,
    ) {
        self.diagnostics.push(CompilerError::Lexical(LexicalError {
            span: Span {
                line,
                end_line: line,
                column_start: col_start,
                column_end: col_end,
            },
            kind: LexicalErrorKind::UnterminatedLiteral(lit.to_string()),
        }));
    }
}

/// Nome do cabeçalho em `#include <nome>`, ou `None` se a linha não for um include.
fn included_header(line: &str) -> Option<&str> {
    line.trim()
        .strip_prefix('#')?
        .trim_start()
        .strip_prefix("include")?
        .trim()
        .strip_prefix('<')?
        .split_once('>')
        .map(|(name, _)| name.trim())
}

/// Tokeniza o corpo de uma macro. Delimitadores soltos são permitidos ali.
fn lex_fragment(text: &str, line: usize, diagnostics: &mut Vec<CompilerError>) -> Vec<Token> {
    let mut scanner = Scanner::new(SourceFile::from_string(text));
    scanner.src.set_line(line);
    scanner.scan();
    scanner.tokens.pop();
    diagnostics.extend(scanner.diagnostics.into_iter().filter(|d| {
        !matches!(
            d,
            CompilerError::Lexical(LexicalError {
                kind: LexicalErrorKind::UnclosedDelimiter(_)
                    | LexicalErrorKind::UnexpectedClosingDelimiter(_),
                ..
            })
        )
    }));
    scanner.tokens
}
