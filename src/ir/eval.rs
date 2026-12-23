//! Aritmética da IR, em um lugar só.
//!
//! O lowering (para inicializadores estáticos), o constant folding e o
//! interpretador usam estas funções. Se cada um tivesse a sua versão, uma
//! divergência apareceria como um programa que muda de resultado com `-O1`.
//!
//! `None` quer dizer "não dá para calcular aqui": divisão por zero, estouro de
//! divisão ou conversão fora da faixa, que em C são comportamento indefinido.

use crate::common::ast::expr::{BinOp, UnOp};
use crate::ir::tac::Ty;

pub fn is_comparison(op: &BinOp) -> bool {
    matches!(
        op,
        BinOp::Eq | BinOp::Neq | BinOp::Less | BinOp::Greater | BinOp::Leq | BinOp::Geq
    )
}

pub fn int_binop(op: &BinOp, ty: Ty, a: i64, b: i64) -> Option<i64> {
    let compare =
        |signed: bool, unsigned: bool| Some(if ty.is_signed() { signed } else { unsigned } as i64);
    let (ua, ub) = (a as u64, b as u64);
    let bits = ty.size() * 8;
    let value = match op {
        BinOp::Add => a.wrapping_add(b),
        BinOp::Sub => a.wrapping_sub(b),
        BinOp::Mul => a.wrapping_mul(b),
        BinOp::Div if ty.is_signed() => {
            let quotient = a.checked_div(b)?;
            // INT_MIN / -1 cabe em i64, mas não no tipo.
            if ty.wrap(quotient) != quotient {
                return None;
            }
            quotient
        }
        BinOp::Div => ua.checked_div(ub)? as i64,
        BinOp::Mod if ty.is_signed() => {
            int_binop(&BinOp::Div, ty, a, b)?;
            a.wrapping_rem(b)
        }
        BinOp::Mod => ua.checked_rem(ub)? as i64,
        BinOp::BitAnd => a & b,
        BinOp::BitOr => a | b,
        BinOp::BitXor => a ^ b,
        BinOp::Shl | BinOp::Shr if !(0..bits).contains(&b) => return None,
        BinOp::Shl => a.wrapping_shl(b as u32),
        BinOp::Shr if ty.is_signed() => a >> b,
        BinOp::Shr => (ua >> b) as i64,
        BinOp::Eq => return Some((a == b) as i64),
        BinOp::Neq => return Some((a != b) as i64),
        BinOp::Less => return compare(a < b, ua < ub),
        BinOp::Greater => return compare(a > b, ua > ub),
        BinOp::Leq => return compare(a <= b, ua <= ub),
        BinOp::Geq => return compare(a >= b, ua >= ub),
        BinOp::And => return Some((a != 0 && b != 0) as i64),
        BinOp::Or => return Some((a != 0 || b != 0) as i64),
    };
    Some(ty.wrap(value))
}

/// Resultado de uma operação de ponto flutuante: número ou comparação.
pub enum FloatResult {
    Number(f64),
    Truth(bool),
}

pub fn float_binop(op: &BinOp, ty: Ty, a: f64, b: f64) -> Option<FloatResult> {
    // Em precisão simples cada operação arredonda para f32.
    let round = |value: f64| {
        FloatResult::Number(if ty == Ty::F32 {
            value as f32 as f64
        } else {
            value
        })
    };
    Some(match op {
        BinOp::Add => round(a + b),
        BinOp::Sub => round(a - b),
        BinOp::Mul => round(a * b),
        BinOp::Div => round(a / b),
        BinOp::Eq => FloatResult::Truth(a == b),
        BinOp::Neq => FloatResult::Truth(a != b),
        BinOp::Less => FloatResult::Truth(a < b),
        BinOp::Greater => FloatResult::Truth(a > b),
        BinOp::Leq => FloatResult::Truth(a <= b),
        BinOp::Geq => FloatResult::Truth(a >= b),
        _ => return None,
    })
}

pub fn int_unop(op: &UnOp, ty: Ty, value: i64) -> Option<i64> {
    match op {
        UnOp::Neg => Some(ty.wrap(value.wrapping_neg())),
        UnOp::BitNot => Some(ty.wrap(!value)),
        UnOp::Not => Some((value == 0) as i64),
        UnOp::Deref | UnOp::AddrOf => None,
    }
}

pub fn int_to_float(value: i64, from: Ty, to: Ty) -> f64 {
    match (from, to) {
        (Ty::U64, Ty::F32) => value as u64 as f32 as f64,
        (Ty::U64, _) => value as u64 as f64,
        (_, Ty::F32) => value as f32 as f64,
        _ => value as f64,
    }
}

pub fn float_to_int(value: f64, to: Ty) -> Option<i64> {
    let truncated = value.trunc();
    if to == Ty::U64 {
        let in_range = (0.0..18446744073709551616.0).contains(&truncated);
        return in_range.then_some(truncated as u64 as i64);
    }
    if !(-9223372036854775808.0..9223372036854775808.0).contains(&truncated) {
        return None;
    }
    let value = truncated as i64;
    (to.wrap(value) == value).then_some(value)
}
