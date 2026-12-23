use crate::common::ast::ast::{QualifierType, Type};
use crate::common::ast::expr::{Expr, Literal, PrefixOp, UnOp};
use crate::common::errors::error_data::Span;
use crate::common::errors::types::CompilerError;
use crate::lexer::tokens::token_kind::TokenKind;
use crate::parser::parser::Parser;
use crate::parser::rules::declarations::{parse_array_suffix, parse_type, starts_type_kind};

/// Parseia uma expressão prefix: operadores unários, literais, identificadores, agrupamentos e casts.
/// É o ponto de entrada principal do lado esquerdo no algoritmo Pratt.
pub fn parse_prefix_expr(parser: &mut Parser) -> Result<Expr, CompilerError> {
    let token = parser.peek().clone();
    let kind = parser.peek_kind().clone();

    // Tratamento necessário de lookahead do Token Sizeof impedindo colisão com type cast Ex: sizeof(int)
    if kind == TokenKind::Sizeof {
        let sizeof_token = parser.advance().clone();

        if parser.check(&TokenKind::LeftParen) && starts_type_kind(parser, &parser.peek_next().kind)
        {
            parser.expect(&TokenKind::LeftParen, "'(' após sizeof")?; // verifica se é um ( se for consome e passa pro próximo token

            let ty = parse_type(parser)?;
            let ty = parse_array_suffix(parser, ty)?; // vai guardar tudo que faz parte do entendimento do tipo (*int), (unsiged int),...

            let rpar = parser
                .expect(&TokenKind::RightParen, "')' após tipo do siezeof")?
                .clone();
            let span = parser.join_span(parser.span_of(&sizeof_token), parser.span_of(&rpar)); // pega a localização da posção do siezof até o parêntese da direita

            return Ok(Expr::SizeofType(ty, span));
        } else {
            let bp = crate::parser::precedence::prefix_binding_power(&sizeof_token.kind)
                .ok_or_else(|| {
                    parser.syntax_error(
                        &sizeof_token,
                        "operador fixo",
                        &format!("{:?}", sizeof_token.kind),
                    )
                })?;

            let rhs = parser.parse_expr(bp)?; // chamada recuriva pros bagulhos da direita
            let span = parser.join_span(parser.span_of(&sizeof_token), rhs.span());

            return Ok(Expr::Sizeof(Box::new(rhs), span));
        }
    }

    if looks_like_cast(parser) {
        return parse_cast_expr(parser);
    }

    match kind {
        TokenKind::Bang
        | TokenKind::Tilde
        | TokenKind::Plus
        | TokenKind::Minus
        | TokenKind::PlusPlus
        | TokenKind::MinusMinus
        | TokenKind::Star
        | TokenKind::Ampersand => {
            let op = parser.advance().clone();
            let bp =
                crate::parser::precedence::prefix_binding_power(&op.kind).ok_or_else(|| {
                    parser.syntax_error(&op, "operador prefixo", &format!("{:?}", op.kind))
                })?;
            let rhs = parser.parse_expr(bp)?;
            let span = parser.join_span(parser.span_of(&op), rhs.span());
            build_prefix_expr(parser, op.kind, rhs, span)
        }
        TokenKind::LeftParen => {
            parser.advance();
            let expr = parser.parse_full_expr()?;
            parser.expect(&TokenKind::RightParen, "')' para fechar agrupamento")?;
            Ok(expr)
        }
        TokenKind::IntLiteral(v) => {
            parser.advance();
            Ok(Expr::Literal(Literal::Int(v), parser.span_of(&token)))
        }
        TokenKind::FloatLiteral(v) => {
            parser.advance();
            Ok(Expr::Literal(Literal::Double(v), parser.span_of(&token)))
        }
        TokenKind::TypedIntLiteral {
            value,
            unsigned,
            long,
        } => {
            parser.advance();
            let span = parser.span_of(&token);
            let ty = if long { Type::Long } else { Type::Int };
            Ok(typed_literal(ty, unsigned, Literal::Int(value), span))
        }
        TokenKind::SingleLiteral(v) => {
            parser.advance();
            let span = parser.span_of(&token);
            Ok(typed_literal(Type::Float, false, Literal::Double(v), span))
        }
        TokenKind::StringLiteral(mut v) => {
            parser.advance();
            let mut span = parser.span_of(&token);
            // Literais vizinhos se juntam: "abc" "def" == "abcdef".
            while let TokenKind::StringLiteral(next) = parser.peek_kind().clone() {
                let next_token = parser.advance().clone();
                v.push_str(&next);
                span = parser.join_span(span, parser.span_of(&next_token));
            }
            Ok(Expr::Literal(Literal::String(v), span))
        }
        TokenKind::CharLiteral(v) => {
            parser.advance();
            Ok(Expr::Literal(Literal::Char(v), parser.span_of(&token)))
        }
        TokenKind::Identifier(name) => {
            parser.advance();
            Ok(Expr::Ident(name, parser.span_of(&token)))
        }
        _ => Err(parser.syntax_error(&token, "expressão", &format!("{:?}", token.kind))),
    }
}

/// Parseia uma expressão de cast do tipo `(tipo) expr`, consumindo os parênteses e o tipo.
pub fn parse_cast_expr(parser: &mut Parser) -> Result<Expr, CompilerError> {
    let lpar = parser
        .expect(&TokenKind::LeftParen, "'(' para iniciar cast")?
        .clone();
    let ty = parse_type(parser)?;
    parser.expect(&TokenKind::RightParen, "')' após tipo no cast")?;
    let expr = parser.parse_expr(30)?;
    let span = parser.join_span(parser.span_of(&lpar), expr.span());
    Ok(Expr::Cast(ty, Box::new(expr), span))
}

/// Retorna `true` se o token atual parece ser o início de um cast `(tipo)`, usando lookahead de 1.
pub fn looks_like_cast(parser: &Parser) -> bool {
    if !parser.check(&TokenKind::LeftParen) {
        return false;
    }

    let next = parser.peek_next();
    starts_type_kind(parser, &next.kind)
}

/// Constrói o nó de expressão prefix correto para o operador `op` aplicado sobre `rhs`.
pub fn build_prefix_expr(
    parser: &Parser,
    op: TokenKind,
    rhs: Expr,
    span: Span,
) -> Result<Expr, CompilerError> {
    let expr = match op {
        TokenKind::Bang => Expr::Unary(UnOp::Not, Box::new(rhs), span),
        // `+x` só aplica a promoção inteira, que toda operação já faz.
        TokenKind::Plus => rhs,
        TokenKind::Minus => Expr::Unary(UnOp::Neg, Box::new(rhs), span),
        TokenKind::Star => Expr::Unary(UnOp::Deref, Box::new(rhs), span),
        TokenKind::Ampersand => Expr::Unary(UnOp::AddrOf, Box::new(rhs), span),
        TokenKind::Tilde => Expr::Unary(UnOp::BitNot, Box::new(rhs), span),
        TokenKind::Sizeof => Expr::Sizeof(Box::new(rhs), span),
        TokenKind::PlusPlus => Expr::Prefix(PrefixOp::Inc, Box::new(rhs), span),
        TokenKind::MinusMinus => Expr::Prefix(PrefixOp::Dec, Box::new(rhs), span),
        _ => {
            return Err(parser.syntax_error_from_span(
                span,
                "operador prefixo suportado",
                &format!("{:?}", op),
            ));
        }
    };

    Ok(expr)
}

/// Literal cujo tipo não é o padrão, representado como um cast do valor.
fn typed_literal(ty: Type, is_unsigned: bool, value: Literal, span: Span) -> Expr {
    let qty = QualifierType {
        ty,
        is_const: false,
        is_unsigned,
    };
    Expr::Cast(qty, Box::new(Expr::Literal(value, span.clone())), span)
}
