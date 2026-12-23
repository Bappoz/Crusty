// Possivel reutilizacao de funcoes
// Todos sao #[inline] => faz o compilador colocar o codigo no lugar da chamada
// ZERO OVERHEAD, mas pode aumentar o tamanho do binário

/// Retorna true se o char pode INICIAR um identificador (letra ou _)
#[inline]
pub fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

/// Retorna true se o char pode CONTINUAR um identificador (letra, dígito ou _)
#[inline]
pub fn is_ident_continue(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Retorna true se o char é dígito decimal (0–9)
#[inline]
pub fn is_decimal_digit(c: char) -> bool {
    c.is_ascii_digit()
}

/// Retorna true se o char é dígito hexadecimal (0–9, a–f, A–F)
#[inline]
pub fn is_hex_digit(c: char) -> bool {
    c.is_ascii_hexdigit()
}

/// Retorna true se o char é dígito octal (0–7)
#[inline]
pub fn is_octal_digit(c: char) -> bool {
    matches!(c, '0'..='7')
}

/// Retorna true se o char é whitespace
#[inline]
pub fn is_whitespace(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

/// Resolve uma sequência de escape: recebe o char APÓS a \ e retorna o resultado.
pub fn resolve_escape(c: char) -> Option<char> {
    match c {
        'n' => Some('\n'),
        'a' => Some('\x07'),
        'b' => Some('\x08'),
        'f' => Some('\x0c'),
        'v' => Some('\x0b'),
        't' => Some('\t'),
        'r' => Some('\r'),
        '\\' => Some('\\'),
        '"' => Some('"'),
        '\'' => Some('\''),
        '0' => Some('\0'),
        _ => None,
    }
}

/// Base da faixa de uso privado onde ficam os bytes `0x80..=0xff` escritos por
/// escape (`\xff`). Literais são guardados como `String`, e nela esses bytes
/// soltos não seriam UTF-8 válido.
const RAW_BYTE_BASE: u32 = 0xF700;

/// Representa um byte vindo de escape como `char`; o inverso é [`c_bytes`].
pub fn byte_to_char(byte: u8) -> char {
    if byte < 0x80 {
        byte as char
    } else {
        char::from_u32(RAW_BYTE_BASE + byte as u32).unwrap_or('\0')
    }
}

/// Valor de `'c'` em C: `char` tem sinal em x86-64.
pub fn char_value(c: char) -> i64 {
    match c as u32 {
        code @ 0xF780..=0xF7FF => (code - RAW_BYTE_BASE) as u8 as i8 as i64,
        code => code as i64,
    }
}

/// Bytes que a string ocupa na memória do programa C, sem o terminador.
pub fn c_bytes(text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(text.len());
    for c in text.chars() {
        match c as u32 {
            code @ 0xF780..=0xF7FF => bytes.push((code - RAW_BYTE_BASE) as u8),
            _ => bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
        }
    }
    bytes
}
