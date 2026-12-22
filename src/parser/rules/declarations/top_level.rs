use crate::common::ast::ast::{Program, QualifierType, Type};
use crate::common::ast::decl::Decl;
use crate::common::ast::expr::Expr;
use crate::common::ast::stmt::Stmt;
use crate::common::errors::error_data::Span;
use crate::common::errors::types::CompilerError;
use crate::lexer::tokens::token::Token;
use crate::lexer::tokens::token_kind::TokenKind;
use crate::parser::parser::Parser;
use crate::parser::rules::declarations::types::{
    parse_array_suffix, parse_pointers, parse_specifiers, parse_type,
};
use crate::parser::rules::declarations::var_decl::{
    parse_declarator, parse_declarator_tail, parse_name,
};

/// Parseia um programa C completo: sequência de declarações globais até EOF.
/// Ao encontrar erro, sincroniza no próximo `;` ou `}` e continua, acumulando todos os erros.
pub fn parse_program(parser: &mut Parser) -> Result<Program, Vec<CompilerError>> {
    let mut decls = Vec::new();
    while !parser.is_at_end() {
        match parse_global_item(parser) {
            Ok(items) => decls.extend(items),
            Err(e) => {
                parser.diagnostics.push(e);
                parser.synchronize();
            }
        }
    }
    if parser.diagnostics.is_empty() {
        Ok(Program { decls })
    } else {
        Err(std::mem::take(&mut parser.diagnostics))
    }
}

/// Dispatcher do escopo global: tipo + lookahead para distinguir função de variável global.
/// Um item pode render várias declarações: `int a, b;` ou `typedef struct { ... } T;`.
fn parse_global_item(parser: &mut Parser) -> Result<Vec<Decl>, CompilerError> {
    let start = parser.peek().clone();

    if parser.check(&TokenKind::Typedef) {
        return parse_typedef_decl(parser);
    }

    // `static` no nível de arquivo só restringe a ligação entre unidades de
    // tradução, e aqui existe uma só.
    parser.match_kind(&TokenKind::Static);

    let mut decls = Vec::new();
    let base = match parse_type_definition(parser)? {
        Some((definition, base)) => {
            decls.push(definition);
            if parser.match_kind(&TokenKind::Semicolon) {
                return Ok(decls);
            }
            base
        }
        None => parse_specifiers(parser)?,
    };

    let mut qty = base.clone();
    qty.ty = parse_pointers(parser, qty.ty);
    let name = parse_name(parser, "identificador")?;

    if parser.check(&TokenKind::LeftParen) {
        decls.push(parse_function_decl(parser, qty, name, start)?);
        return Ok(decls);
    }

    let mut declarators = vec![parse_declarator_tail(parser, qty, name)?];
    while parser.match_kind(&TokenKind::Comma) {
        declarators.push(parse_declarator(parser, &base)?);
    }
    let semi = parser
        .expect(&TokenKind::Semicolon, "';' ao fim da declaração global")?
        .clone();
    let span = parser.join_span(parser.span_of(&start), parser.span_of(&semi));
    decls.extend(
        declarators
            .into_iter()
            .map(|d| Decl::GlobalVar(d.qty, d.name, d.init, span.clone())),
    );
    Ok(decls)
}

/// Se houver aqui uma definição `struct T { ... }` ou `enum T { ... }`, consome-a
/// até o `}` e devolve a declaração junto do tipo que ela nomeia.
fn parse_type_definition(
    parser: &mut Parser,
) -> Result<Option<(Decl, QualifierType)>, CompilerError> {
    let is_struct = parser.check(&TokenKind::Struct);
    if !is_struct && !parser.check(&TokenKind::Enum) {
        return Ok(None);
    }
    let named = matches!(parser.peek_at(1).kind, TokenKind::Identifier(_));
    if parser.peek_at(1 + named as usize).kind != TokenKind::LeftBrace {
        return Ok(None);
    }

    let start = parser.advance().clone();
    let name = if named {
        parse_name(parser, "nome do tipo")?
    } else {
        format!("<anônimo:{}:{}>", start.line, start.col)
    };
    let (decl, ty) = if is_struct {
        let (fields, end) = parse_struct_fields(parser)?;
        let span = parser.join_span(parser.span_of(&start), end);
        (
            Decl::StructDecl(name.clone(), fields, span),
            Type::Struct(name),
        )
    } else {
        let (variants, end) = parse_enum_variants(parser)?;
        let span = parser.join_span(parser.span_of(&start), end);
        (
            Decl::EnumDecl(name.clone(), variants, span),
            Type::Enum(name),
        )
    };
    let qty = QualifierType {
        ty,
        is_const: false,
        is_unsigned: false,
    };
    Ok(Some((decl, qty)))
}

/// Continua o parsing de uma função após tipo e nome: `( params ) block` ou `( params );`.
pub(crate) fn parse_function_decl(
    parser: &mut Parser,
    return_type: QualifierType,
    name: String,
    start: Token,
) -> Result<Decl, CompilerError> {
    parser.expect(&TokenKind::LeftParen, "'(' após nome da função")?;

    let params = parse_params(parser)?;

    parser.expect(&TokenKind::RightParen, "')' após parâmetros")?;

    // Protótipo: `tipo nome(params);`
    if parser.match_kind(&TokenKind::Semicolon) {
        let span = parser.join_span(parser.span_of(&start), parser.span_of(&start));
        return Ok(Decl::Prototype(return_type, name, params, span));
    }

    // Definição completa: `tipo nome(params) { ... }`
    let block = crate::parser::rules::statements::parse_block(parser)?;

    let span = parser.join_span(parser.span_of(&start), block.span());
    let Stmt::Block(stmts, _) = block else {
        unreachable!("parse_block sempre retorna Stmt::Block");
    };

    Ok(Decl::Function(return_type, name, params, stmts, span))
}

/// Parseia a lista de parâmetros: `void` | `(tipo ident (, tipo ident)*)?`.
fn parse_params(parser: &mut Parser) -> Result<Vec<(QualifierType, String)>, CompilerError> {
    if parser.check(&TokenKind::Void) && parser.peek_next().kind == TokenKind::RightParen {
        parser.advance();
        return Ok(Vec::new());
    }

    if parser.check(&TokenKind::RightParen) {
        return Ok(Vec::new());
    }

    let mut params = Vec::new();
    params.push(parse_param(parser)?);

    while parser.match_kind(&TokenKind::Comma) {
        params.push(parse_param(parser)?);
    }

    Ok(params)
}

/// Parseia um parâmetro: `tipo nome? ([N])*`. O nome só pode faltar em protótipos.
/// Um parâmetro array é, em C, um ponteiro para o primeiro elemento.
fn parse_param(parser: &mut Parser) -> Result<(QualifierType, String), CompilerError> {
    let qty = parse_type(parser)?;
    let unnamed = matches!(
        parser.peek_kind(),
        TokenKind::Comma | TokenKind::RightParen | TokenKind::LeftBracket
    );
    let name = if unnamed {
        String::new()
    } else {
        parse_name(parser, "nome do parâmetro")?
    };
    let mut qty = parse_array_suffix(parser, qty)?;
    if let Type::Array(inner, _) = qty.ty {
        qty.ty = Type::Pointer(inner);
    }
    Ok((qty, name))
}

type Fields = Vec<(QualifierType, String)>;
type Variants = Vec<(String, Option<Expr>)>;

/// Parseia `{ tipo campo, *campo, campo[N]; ... }` e devolve o span do `}`.
fn parse_struct_fields(parser: &mut Parser) -> Result<(Fields, Span), CompilerError> {
    parser.expect(&TokenKind::LeftBrace, "'{' após nome da struct")?;

    let mut fields = Vec::new();
    while !parser.check(&TokenKind::RightBrace) && !parser.is_at_end() {
        let base = parse_specifiers(parser)?;
        loop {
            let mut qty = base.clone();
            qty.ty = parse_pointers(parser, qty.ty);
            let name = parse_name(parser, "nome do campo")?;
            fields.push((parse_array_suffix(parser, qty)?, name));
            if !parser.match_kind(&TokenKind::Comma) {
                break;
            }
        }
        parser.expect(&TokenKind::Semicolon, "';' após campo da struct")?;
    }

    let end = parser
        .expect(&TokenKind::RightBrace, "'}' ao fim da struct")?
        .clone();
    Ok((fields, parser.span_of(&end)))
}

/// Parseia `{ VAR (= expr)?, ... }`, registrando o valor de cada constante.
fn parse_enum_variants(parser: &mut Parser) -> Result<(Variants, Span), CompilerError> {
    parser.expect(&TokenKind::LeftBrace, "'{' após nome do enum")?;

    let mut variants = Vec::new();
    let mut next = Some(0i64);
    while !parser.check(&TokenKind::RightBrace) && !parser.is_at_end() {
        let name = parse_name(parser, "nome do variant")?;
        let value = if parser.match_kind(&TokenKind::Equal) {
            let expr = parser.parse_expr(0)?;
            next = parser.const_int(&expr);
            Some(expr)
        } else {
            None
        };
        if let Some(number) = next {
            parser.register_enum_constant(name.clone(), number);
            next = number.checked_add(1);
        }
        variants.push((name, value));

        if !parser.match_kind(&TokenKind::Comma) {
            break;
        }
    }

    let end = parser
        .expect(&TokenKind::RightBrace, "'}' ao fim do enum")?
        .clone();
    Ok((variants, parser.span_of(&end)))
}

/// Parseia `typedef <tipo> <alias>;`, em que o tipo pode ser uma `struct` ou
/// `enum` definida ali mesmo.
fn parse_typedef_decl(parser: &mut Parser) -> Result<Vec<Decl>, CompilerError> {
    let start = parser.expect(&TokenKind::Typedef, "'typedef'")?.clone();

    let mut decls = Vec::new();
    let base = match parse_type_definition(parser)? {
        Some((definition, base)) => {
            decls.push(definition);
            base
        }
        None => parse_specifiers(parser)?,
    };

    loop {
        let mut qty = base.clone();
        qty.ty = parse_pointers(parser, qty.ty);
        let alias = parse_name(parser, "nome do alias")?;
        let qty = parse_array_suffix(parser, qty)?;
        parser.register_type_name(alias.clone());
        let span = parser.join_span(parser.span_of(&start), parser.span_of(&start));
        decls.push(Decl::Typedef(qty, alias, span));
        if !parser.match_kind(&TokenKind::Comma) {
            break;
        }
    }
    parser.expect(&TokenKind::Semicolon, "';' após typedef")?;
    Ok(decls)
}
