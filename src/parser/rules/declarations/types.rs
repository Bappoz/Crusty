use crate::common::ast::ast::{QualifierType, Type};
use crate::common::errors::types::CompilerError;
use crate::lexer::tokens::token_kind::TokenKind;
use crate::parser::parser::Parser;

/// Consome sufixos `[expr?]` após o nome de uma variável e envolve o tipo em `Type::Array`.
/// Suporta múltiplas dimensões: `int arr[3][4]` → `Array(Array(Int, Some(4)), Some(3))`.
pub fn parse_array_suffix(
    parser: &mut Parser,
    mut qty: QualifierType,
) -> Result<QualifierType, CompilerError> {
    let mut dimensions = Vec::new();

    while parser.check(&TokenKind::LeftBracket) {
        parser.advance();

        let size = if parser.check(&TokenKind::RightBracket) {
            None
        } else {
            let size = parser.parse_expr(0)?;
            parser
                .const_int(&size)
                .and_then(|v| usize::try_from(v).ok())
        };

        parser.expect(&TokenKind::RightBracket, "']' ao fim do tamanho do array")?;
        dimensions.push(size);
    }

    for size in dimensions.into_iter().rev() {
        qty.ty = Type::Array(Box::new(qty.ty), size);
    }

    Ok(qty)
}

// Retorna `true` se o token inicia uma declaração de tipo
pub fn starts_type(parser: &Parser) -> bool {
    starts_type_kind(parser, parser.peek_kind())
}

pub fn starts_type_kind(parser: &Parser, kind: &TokenKind) -> bool {
    match kind {
        TokenKind::Const
        | TokenKind::Volatile
        | TokenKind::Register
        | TokenKind::Auto
        | TokenKind::Inline
        | TokenKind::Static
        | TokenKind::Signed
        | TokenKind::Bool
        | TokenKind::Unsigned
        | TokenKind::Int
        | TokenKind::Long
        | TokenKind::Short
        | TokenKind::Float
        | TokenKind::Double
        | TokenKind::Struct
        | TokenKind::Void
        | TokenKind::Char
        | TokenKind::Enum => true,
        TokenKind::Identifier(name) => parser.is_type_name(name),
        _ => false,
    }
}

/// Parseia um tipo C completo: especificadores em qualquer ordem e `*...`.
pub fn parse_type(parser: &mut Parser) -> Result<QualifierType, CompilerError> {
    let mut qty = parse_specifiers(parser)?;
    qty.ty = parse_pointers(parser, qty.ty);
    Ok(qty)
}

/// Consome os `*` de um declarador. `const` após `*` é aceito e ignorado.
pub fn parse_pointers(parser: &mut Parser, mut ty: Type) -> Type {
    while parser.match_kind(&TokenKind::Star) {
        ty = Type::Pointer(Box::new(ty));
        while parser.match_kind(&TokenKind::Const) || parser.match_kind(&TokenKind::Volatile) {}
    }
    ty
}

/// Parseia só os especificadores (`unsigned long int`, `struct P`, `const T`),
/// que valem para todos os declaradores de uma mesma declaração.
pub fn parse_specifiers(parser: &mut Parser) -> Result<QualifierType, CompilerError> {
    let mut is_const = false;
    let mut is_unsigned = false;
    let mut is_signed = false;
    let mut is_short = false;
    let mut longs = 0;
    let mut base: Option<Type> = None;

    loop {
        let has_specifier = base.is_some() || is_unsigned || is_signed || is_short || longs > 0;
        let named = match parser.peek_kind() {
            TokenKind::Const => {
                is_const = true;
                None
            }
            TokenKind::Volatile | TokenKind::Register | TokenKind::Auto | TokenKind::Inline => None,
            TokenKind::Unsigned => {
                is_unsigned = true;
                None
            }
            TokenKind::Signed => {
                is_signed = true;
                None
            }
            TokenKind::Short => {
                is_short = true;
                None
            }
            TokenKind::Long => {
                longs += 1;
                None
            }
            TokenKind::Int => Some(Type::Int),
            TokenKind::Char => Some(Type::Char),
            TokenKind::Float => Some(Type::Float),
            TokenKind::Double => Some(Type::Double),
            TokenKind::Void => Some(Type::Void),
            TokenKind::Bool => Some(Type::Bool),
            TokenKind::Struct | TokenKind::Enum if !has_specifier => {
                let is_struct = parser.check(&TokenKind::Struct);
                parser.advance();
                let token = parser.peek().clone();
                let TokenKind::Identifier(name) = token.kind else {
                    let what = if is_struct {
                        "nome de struct"
                    } else {
                        "nome de enum"
                    };
                    return Err(parser.syntax_error(&token, what, &format!("{:?}", token.kind)));
                };
                Some(if is_struct {
                    Type::Struct(name)
                } else {
                    Type::Enum(name)
                })
            }
            TokenKind::Identifier(name) if !has_specifier && parser.is_type_name(name) => {
                Some(Type::Alias(name.clone()))
            }
            _ => break,
        };
        if named.is_some() && base.is_some() {
            break;
        }
        base = base.or(named);
        parser.advance();
    }

    let found = parser.peek().clone();
    let ty = match (base, is_short, longs) {
        (None | Some(Type::Int), true, 0) => Type::Short,
        (None | Some(Type::Int), false, 1..=2) => Type::Long,
        (None, false, 0) if is_unsigned || is_signed => Type::Int,
        (Some(ty @ (Type::Int | Type::Char)), false, 0) => ty,
        (Some(ty), false, 0) if !is_unsigned && !is_signed => ty,
        (None, false, 0) => {
            return Err(parser.syntax_error(&found, "tipo", &format!("{:?}", found.kind)))
        }
        _ => {
            return Err(parser.syntax_error(
                &found,
                "combinação de tipo suportada",
                "especificadores incompatíveis (como `long double`)",
            ))
        }
    };

    Ok(QualifierType {
        ty,
        is_const,
        is_unsigned,
    })
}
