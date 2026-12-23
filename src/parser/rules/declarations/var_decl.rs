use crate::common::ast::ast::{QualifierType, Type};
use crate::common::ast::expr::{Expr, Literal};
use crate::common::ast::stmt::Stmt;
use crate::common::errors::types::CompilerError;
use crate::common::utils::char_utils::c_bytes;
use crate::lexer::tokens::token_kind::TokenKind;
use crate::parser::parser::Parser;
use crate::parser::rules::declarations::types::{
    parse_array_suffix, parse_pointers, parse_specifiers,
};

/// Um item de `int a = 1, *b, c[3];`.
pub struct Declarator {
    pub qty: QualifierType,
    pub name: String,
    pub init: Option<Expr>,
}

/// Parseia uma declaração local: `static? tipo declarador (, declarador)* ;`.
/// Uma só variável vira `Stmt::VarDecl`; várias viram `Stmt::DeclList`.
pub fn parse_var_decl(parser: &mut Parser) -> Result<Stmt, CompilerError> {
    let start = parser.peek().clone();
    let is_static = parser.match_kind(&TokenKind::Static);
    let base = parse_specifiers(parser)?;

    let mut declarators = vec![parse_declarator(parser, &base)?];
    while parser.match_kind(&TokenKind::Comma) {
        declarators.push(parse_declarator(parser, &base)?);
    }

    let semi = parser
        .expect(&TokenKind::Semicolon, "';' ao fim da declaração")?
        .clone();
    let span = parser.join_span(parser.span_of(&start), parser.span_of(&semi));

    let mut decls: Vec<Stmt> = declarators
        .into_iter()
        .map(|d| {
            let decl = Stmt::VarDecl(d.qty, d.name, d.init, span.clone());
            if is_static {
                Stmt::StaticDecl(Box::new(decl), span.clone())
            } else {
                decl
            }
        })
        .collect();
    Ok(if decls.len() == 1 {
        decls.remove(0)
    } else {
        Stmt::DeclList(decls, span)
    })
}

/// Parseia `*... nome [N]... (= inicializador)?` sobre o tipo-base já lido.
pub fn parse_declarator(
    parser: &mut Parser,
    base: &QualifierType,
) -> Result<Declarator, CompilerError> {
    let mut qty = base.clone();
    qty.ty = parse_pointers(parser, qty.ty);
    let name = parse_name(parser, "identificador")?;
    parse_declarator_tail(parser, qty, name)
}

/// Continua um declarador a partir dos colchetes, com tipo e nome já lidos.
pub fn parse_declarator_tail(
    parser: &mut Parser,
    qty: QualifierType,
    name: String,
) -> Result<Declarator, CompilerError> {
    let mut qty = parse_array_suffix(parser, qty)?;
    let init = if parser.match_kind(&TokenKind::Equal) {
        Some(parse_initializer(parser)?)
    } else {
        None
    };
    if let Some(init) = &init {
        infer_array_size(&mut qty.ty, init);
    }
    Ok(Declarator { qty, name, init })
}

pub fn parse_name(parser: &mut Parser, expected: &str) -> Result<String, CompilerError> {
    let token = parser.advance().clone();
    match token.kind {
        TokenKind::Identifier(name) => Ok(name),
        ref kind => Err(parser.syntax_error(&token, expected, &format!("{kind:?}"))),
    }
}

/// Inicializador: uma expressão ou `{ item, item, ... }`, com listas aninhadas.
fn parse_initializer(parser: &mut Parser) -> Result<Expr, CompilerError> {
    if !parser.check(&TokenKind::LeftBrace) {
        return parser.parse_expr(0);
    }
    let open = parser.advance().clone();
    let mut items = Vec::new();
    while !parser.check(&TokenKind::RightBrace) {
        items.push(parse_initializer(parser)?);
        if !parser.match_kind(&TokenKind::Comma) {
            break;
        }
    }
    let close = parser
        .expect(
            &TokenKind::RightBrace,
            "'}' ao fim da lista de inicialização",
        )?
        .clone();
    let span = parser.join_span(parser.span_of(&open), parser.span_of(&close));
    Ok(Expr::InitList(items, span))
}

/// `int v[] = {1, 2, 3}` e `char s[] = "abc"`: o tamanho vem do inicializador.
fn infer_array_size(ty: &mut Type, init: &Expr) {
    if let Type::Array(_, size @ None) = ty {
        *size = match init {
            Expr::InitList(items, _) => Some(items.len()),
            Expr::Literal(Literal::String(text), _) => Some(c_bytes(text).len() + 1),
            _ => None,
        };
    }
}
