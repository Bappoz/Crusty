//! Funções da biblioteca padrão que um programa pode chamar.
//!
//! A análise semântica confere as chamadas por esta tabela, o lowering tira dela
//! os tipos para as conversões e o interpretador implementa cada entrada. No
//! executável nativo, quem as resolve é a libc do sistema.

use crate::common::ast::ast::{QualifierType, Type};
use crate::common::builtins::BuiltinsLibs;

pub struct LibFunction {
    pub header: &'static str,
    pub ret: QualifierType,
    pub params: Vec<QualifierType>,
    pub variadic: bool,
}

fn plain(ty: Type) -> QualifierType {
    QualifierType {
        ty,
        is_const: false,
        is_unsigned: false,
    }
}

fn pointer(ty: Type) -> QualifierType {
    plain(Type::Pointer(Box::new(ty)))
}

fn size() -> QualifierType {
    QualifierType {
        is_unsigned: true,
        ..plain(Type::Long)
    }
}

/// Assinatura de `name`, ou `None` se a função não for suportada.
pub fn lookup(name: &str) -> Option<LibFunction> {
    let text = || pointer(Type::Char);
    let any = || pointer(Type::Void);
    let int = || plain(Type::Int);
    let double = || plain(Type::Double);

    let (header, ret, params) = match name {
        "printf" => ("stdio.h", int(), vec![text()]),
        "puts" => ("stdio.h", int(), vec![text()]),
        "putchar" => ("stdio.h", int(), vec![int()]),

        "malloc" => ("stdlib.h", any(), vec![size()]),
        "calloc" => ("stdlib.h", any(), vec![size(), size()]),
        "realloc" => ("stdlib.h", any(), vec![any(), size()]),
        "free" => ("stdlib.h", plain(Type::Void), vec![any()]),
        "exit" => ("stdlib.h", plain(Type::Void), vec![int()]),
        "abs" => ("stdlib.h", int(), vec![int()]),
        "labs" => ("stdlib.h", plain(Type::Long), vec![plain(Type::Long)]),
        "atoi" => ("stdlib.h", int(), vec![text()]),

        "strlen" => ("string.h", size(), vec![text()]),
        "strcmp" => ("string.h", int(), vec![text(), text()]),
        "strncmp" => ("string.h", int(), vec![text(), text(), size()]),
        "strcpy" => ("string.h", text(), vec![text(), text()]),
        "strncpy" => ("string.h", text(), vec![text(), text(), size()]),
        "strcat" => ("string.h", text(), vec![text(), text()]),
        "memset" => ("string.h", any(), vec![any(), int(), size()]),
        "memcpy" | "memmove" => ("string.h", any(), vec![any(), any(), size()]),
        "memcmp" => ("string.h", int(), vec![any(), any(), size()]),

        "sqrt" | "fabs" | "floor" | "ceil" | "sin" | "cos" | "tan" | "atan" | "exp" | "log" => {
            ("math.h", double(), vec![double()])
        }
        "pow" | "fmod" | "atan2" => ("math.h", double(), vec![double(), double()]),
        _ => return None,
    };
    Some(LibFunction {
        header,
        ret,
        params,
        variadic: name == "printf",
    })
}

impl BuiltinsLibs {
    pub fn includes(&self, header: &str) -> bool {
        match header {
            "stdio.h" => self.stdio,
            "stdlib.h" => self.stdlib,
            "string.h" => self.string,
            "math.h" => self.math,
            "stdbool.h" => self.stdbool,
            _ => false,
        }
    }
}

/// Uma conversão de uma string de formato do `printf`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatSpec {
    pub minus: bool,
    pub plus: bool,
    pub space: bool,
    pub alt: bool,
    pub zero: bool,
    pub width: Count,
    pub precision: Count,
    /// `0` para `int`, `1` para `long`; negativo para `h` (-1) e `hh` (-2).
    pub length: i8,
    pub conversion: u8,
}

/// Largura ou precisão: ausente, escrita no formato, ou `*` (vem de um argumento).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Count {
    None,
    Fixed(usize),
    Argument,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormatPiece {
    Text(Vec<u8>),
    Spec(FormatSpec),
}

/// Divide um formato em texto e conversões. O analisador (que confere os
/// argumentos) e o interpretador (que imprime) usam esta mesma leitura.
/// `Err` traz o caractere de conversão desconhecido.
pub fn parse_format(format: &[u8]) -> Result<Vec<FormatPiece>, char> {
    let mut pieces = Vec::new();
    let mut text = Vec::new();
    let mut bytes = format.iter().copied().peekable();
    while let Some(byte) = bytes.next() {
        if byte != b'%' {
            text.push(byte);
            continue;
        }
        if bytes.next_if_eq(&b'%').is_some() {
            text.push(b'%');
            continue;
        }

        let mut spec = FormatSpec {
            minus: false,
            plus: false,
            space: false,
            alt: false,
            zero: false,
            width: Count::None,
            precision: Count::None,
            length: 0,
            conversion: 0,
        };
        while let Some(flag) = bytes.next_if(|b| b"-+ #0".contains(b)) {
            match flag {
                b'-' => spec.minus = true,
                b'+' => spec.plus = true,
                b' ' => spec.space = true,
                b'#' => spec.alt = true,
                _ => spec.zero = true,
            }
        }
        spec.width = parse_count(&mut bytes);
        if bytes.next_if_eq(&b'.').is_some() {
            spec.precision = match parse_count(&mut bytes) {
                Count::None => Count::Fixed(0),
                other => other,
            };
        }
        while let Some(length) = bytes.next_if(|b| b"hlzjt".contains(b)) {
            spec.length = match length {
                b'h' => spec.length - 1,
                _ => 1,
            };
        }
        spec.conversion = bytes.next().unwrap_or(b'%');
        if !b"diuxXocspfFeEgG".contains(&spec.conversion) {
            return Err(spec.conversion as char);
        }
        if !text.is_empty() {
            pieces.push(FormatPiece::Text(std::mem::take(&mut text)));
        }
        pieces.push(FormatPiece::Spec(spec));
    }
    if !text.is_empty() {
        pieces.push(FormatPiece::Text(text));
    }
    Ok(pieces)
}

fn parse_count(bytes: &mut std::iter::Peekable<impl Iterator<Item = u8>>) -> Count {
    if bytes.next_if_eq(&b'*').is_some() {
        return Count::Argument;
    }
    let mut value = None;
    while let Some(digit) = bytes.next_if(u8::is_ascii_digit) {
        let digit = (digit - b'0') as usize;
        value = Some((value.unwrap_or(0) * 10 + digit).min(1 << 16));
    }
    value.map_or(Count::None, Count::Fixed)
}
