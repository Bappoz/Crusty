use crate::common::ast::ast::Program;
use crate::common::ast::expr::{BinOp, Expr, Literal, UnOp};
use crate::common::ast::stmt::Stmt;
use crate::common::errors::error_data::Span;
use crate::common::errors::types::{CompilerError, SyntaxError};
use crate::common::utils::char_utils::char_value;
use crate::lexer::tokens::token::Token;
use crate::lexer::tokens::token_kind::TokenKind;
use crate::parser::rules::expressions::{infix, postfix, prefix};
use std::collections::{HashMap, HashSet};

type Diagnostic = CompilerError;

pub struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    pub(crate) diagnostics: Vec<CompilerError>,
    type_names: HashSet<String>,
    /// Constantes de `enum` já declaradas, para uso em tamanhos de array.
    enum_constants: HashMap<String, i64>,
}

impl Parser {
    pub fn new(tokens: Vec<Token>) -> Self {
        Self {
            tokens,
            pos: 0,
            diagnostics: Vec::new(),
            type_names: HashSet::new(),
            enum_constants: HashMap::new(),
        }
    }

    pub(crate) fn register_type_name(&mut self, name: String) {
        self.type_names.insert(name);
    }

    pub(crate) fn is_type_name(&self, name: &str) -> bool {
        self.type_names.contains(name)
    }

    pub(crate) fn register_enum_constant(&mut self, name: String, value: i64) {
        self.enum_constants.insert(name, value);
    }

    /// Avalia uma expressão inteira constante; `None` se depender da execução.
    pub(crate) fn const_int(&self, expr: &Expr) -> Option<i64> {
        let value = match expr {
            Expr::Literal(Literal::Int(value), _) => *value,
            Expr::Literal(Literal::Char(c), _) => char_value(*c),
            Expr::Ident(name, _) => *self.enum_constants.get(name)?,
            Expr::Cast(_, inner, _) => self.const_int(inner)?,
            Expr::Unary(op, inner, _) => {
                let value = self.const_int(inner)?;
                match op {
                    UnOp::Neg => value.wrapping_neg(),
                    UnOp::Not => (value == 0) as i64,
                    UnOp::BitNot => !value,
                    UnOp::Deref | UnOp::AddrOf => return None,
                }
            }
            Expr::Binary(lhs, op, rhs, _) => {
                let (a, b) = (self.const_int(lhs)?, self.const_int(rhs)?);
                match op {
                    BinOp::Add => a.checked_add(b)?,
                    BinOp::Sub => a.checked_sub(b)?,
                    BinOp::Mul => a.checked_mul(b)?,
                    BinOp::Div => a.checked_div(b)?,
                    BinOp::Mod => a.checked_rem(b)?,
                    BinOp::Shl => a.checked_shl(b.try_into().ok()?)?,
                    BinOp::Shr => a.checked_shr(b.try_into().ok()?)?,
                    BinOp::BitAnd => a & b,
                    BinOp::BitOr => a | b,
                    BinOp::BitXor => a ^ b,
                    BinOp::Eq => (a == b) as i64,
                    BinOp::Neq => (a != b) as i64,
                    BinOp::Less => (a < b) as i64,
                    BinOp::Greater => (a > b) as i64,
                    BinOp::Leq => (a <= b) as i64,
                    BinOp::Geq => (a >= b) as i64,
                    BinOp::And => (a != 0 && b != 0) as i64,
                    BinOp::Or => (a != 0 || b != 0) as i64,
                }
            }
            Expr::Ternary(cond, then, other, _) => {
                if self.const_int(cond)? != 0 {
                    self.const_int(then)?
                } else {
                    self.const_int(other)?
                }
            }
            _ => return None,
        };
        Some(value)
    }

    /// Expressão completa, incluindo o operador vírgula. Listas de argumentos e
    /// de inicialização usam [`Parser::parse_expr`], onde a vírgula separa itens.
    pub fn parse_full_expr(&mut self) -> Result<Expr, Diagnostic> {
        let mut expr = self.parse_expr(0)?;
        while self.match_kind(&TokenKind::Comma) {
            let next = self.parse_expr(0)?;
            let span = self.join_span(expr.span(), next.span());
            expr = Expr::Comma(Box::new(expr), Box::new(next), span);
        }
        Ok(expr)
    }

    pub(crate) fn peek_next(&self) -> &Token {
        let next = (self.pos + 1).min(self.tokens.len() - 1);
        &self.tokens[next]
    }

    pub(crate) fn peek_at(&self, offset: usize) -> &Token {
        let idx = (self.pos + offset).min(self.tokens.len() - 1);
        &self.tokens[idx]
    }

    /// Parseia uma expressão com precedência mínima `min_bp` usando o algoritmo Pratt (top-down operator precedence).
    /// Retorna a expressão construída ou um `Diagnostic` de erro sintático.
    pub fn parse_expr(&mut self, min_bp: u8) -> Result<Expr, Diagnostic> {
        let mut lhs = prefix::parse_prefix_expr(self)?;

        loop {
            // Primeiro tratamos todos os postfix, pois têm maior precedência efetiva.
            // `try_parse_postfix` toma `lhs` por valor e devolve o novo nó (ou o mesmo
            // `lhs` intocado quando não há postfix), evitando clones O(n²) em cadeias.
            let (next_lhs, consumed) = postfix::try_parse_postfix(self, lhs)?;
            lhs = next_lhs;
            if consumed {
                continue;
            }

            let op = self.peek_kind().clone();
            let Some((lbp, rbp, ternary)) = crate::parser::precedence::infix_binding_power(&op)
            else {
                break;
            };

            if lbp < min_bp {
                break;
            }

            let op_token = self.advance().clone();

            if ternary {
                lhs = infix::parse_ternary(self, lhs, rbp)?;
                continue;
            }

            let rhs = self.parse_expr(rbp)?;
            let span = self.join_span(lhs.span(), rhs.span());

            if op == TokenKind::Equal {
                lhs = Expr::Assign(Box::new(lhs), Box::new(rhs), span);
            } else if matches!(
                op,
                TokenKind::PlusEqual
                    | TokenKind::MinusEqual
                    | TokenKind::StarEqual
                    | TokenKind::SlashEqual
                    | TokenKind::PercentEqual
                    | TokenKind::AmpersandEqual
                    | TokenKind::PipeEqual
                    | TokenKind::CaretEqual
                    | TokenKind::LessLessEqual
                    | TokenKind::GreaterGreaterEqual
            ) {
                let bin_op = infix::token_to_compound_bin_op(self, &op, &op_token)?;
                lhs = Expr::CompoundAssign(bin_op, Box::new(lhs), Box::new(rhs), span);
            } else {
                let bin = infix::token_to_bin_op(self, &op, &op_token)?;
                lhs = Expr::Binary(Box::new(lhs), bin, Box::new(rhs), span);
            }
        }

        Ok(lhs)
    }

    /// Dispatcher de statements: delega para o parser completo de statements.
    pub fn parse_stmt(&mut self) -> Result<Stmt, Diagnostic> {
        crate::parser::rules::statements::parse_stmt(self)
    }

    /// Parseia um programa C completo: declarações globais até EOF.
    /// Retorna `Ok(Program)` se sem erros, ou `Err(Vec<CompilerError>)` com todos os erros acumulados.
    pub fn parse_program(&mut self) -> Result<Program, Vec<CompilerError>> {
        crate::parser::rules::declarations::parse_program(self)
    }

    /// Avança tokens até o próximo ponto de sincronização (`;`, `}` ou EOF), consumindo o delimitador.
    pub(crate) fn synchronize(&mut self) {
        while !self.is_at_end() {
            match self.peek_kind() {
                TokenKind::Semicolon | TokenKind::RightBrace => {
                    self.advance();
                    return;
                }
                _ => {
                    self.advance();
                }
            }
        }
    }

    /// Retorna o token atual sem avançar a posição.
    pub(crate) fn peek(&self) -> &Token {
        &self.tokens[self.pos]
    }

    /// Retorna o `TokenKind` do token atual sem avançar a posição.
    pub(crate) fn peek_kind(&self) -> &TokenKind {
        &self.peek().kind
    }

    /// Consome e retorna o token atual, avançando a posição (sem ultrapassar EOF).
    pub(crate) fn advance(&mut self) -> &Token {
        let token = &self.tokens[self.pos];
        if !self.is_at_end() {
            self.pos += 1;
        }
        token
    }

    /// Retorna `true` se o token atual é `Eof`, indicando fim do stream de tokens.
    pub(crate) fn is_at_end(&self) -> bool {
        matches!(self.peek_kind(), TokenKind::Eof)
    }

    /// Verifica se o token atual tem o mesmo discriminante de `kind`, ignorando valores internos.
    pub(crate) fn check(&self, kind: &TokenKind) -> bool {
        // O parser usa essa verificação apenas para tokens sem payload, como ')', ',', ']'.
        // Comparar discriminante evita depender do valor interno de literais/identificadores.
        std::mem::discriminant(self.peek_kind()) == std::mem::discriminant(kind)
    }

    /// Avança e retorna `true` se o token atual corresponde a `kind`; não avança caso contrário.
    pub(crate) fn match_kind(&mut self, kind: &TokenKind) -> bool {
        if self.check(kind) {
            self.advance();
            return true;
        }
        false
    }

    /// Consome o token atual se corresponder a `kind`; retorna erro sintático com `expected` caso contrário.
    pub(crate) fn expect(
        &mut self,
        kind: &TokenKind,
        expected: &str,
    ) -> Result<&Token, CompilerError> {
        if self.check(kind) {
            return Ok(self.advance());
        }
        let found = self.peek().clone();
        Err(self.syntax_error(&found, expected, &format!("{:?}", found.kind)))
    }

    /// Converte um `Token` em `Span` de diagnóstico, usando a largura em bytes como extensão da coluna.
    pub(crate) fn span_of(&self, token: &Token) -> Span {
        let width = token.span.end.saturating_sub(token.span.start).max(1);
        Span {
            line: token.line,
            end_line: token.line,
            column_start: token.col,
            column_end: token.col + width,
        }
    }

    /// Une dois spans em um único span que vai do início de `start` até o fim de `end`.
    pub(crate) fn join_span(&self, start: Span, end: Span) -> Span {
        Span {
            line: start.line,
            end_line: end.end_line,
            column_start: start.column_start,
            column_end: end.column_end,
        }
    }

    /// Constrói um `CompilerError::Syntax` com o span do token, o que era esperado e o que foi encontrado.
    pub(crate) fn syntax_error(&self, token: &Token, expected: &str, found: &str) -> CompilerError {
        CompilerError::Syntax(SyntaxError {
            span: self.span_of(token),
            expected: expected.to_string(),
            found: found.to_string(),
        })
    }

    /// Constrói um `CompilerError::Syntax` a partir de um `Span` já calculado (sem token direto).
    pub(crate) fn syntax_error_from_span(
        &self,
        span: Span,
        expected: &str,
        found: &str,
    ) -> CompilerError {
        CompilerError::Syntax(SyntaxError {
            span,
            expected: expected.to_string(),
            found: found.to_string(),
        })
    }
}
