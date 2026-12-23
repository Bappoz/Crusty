//! Calcula em compilação o que não depende da execução.

use super::{each_function, OptPass};
use crate::common::ast::expr::BinOp;
use crate::ir::lower::{fold_binop, fold_cast, fold_unop};
use crate::ir::tac::{ConstValue, Operand, TacInstr, TacProgram, Ty};

pub struct ConstantFoldPass;

impl OptPass for ConstantFoldPass {
    fn name(&self) -> &'static str {
        "constant-fold"
    }

    fn run(&self, program: &mut TacProgram) -> bool {
        each_function(program, |func| {
            let mut changed = false;
            for instr in &mut func.instrs {
                if let Some(simpler) = simplify(instr) {
                    *instr = simpler;
                    changed = true;
                }
            }
            changed
        })
    }
}

fn simplify(instr: &TacInstr) -> Option<TacInstr> {
    match instr {
        TacInstr::BinOp {
            dst,
            op,
            lhs,
            rhs,
            ty,
        } => {
            let result_ty = if crate::ir::eval::is_comparison(op) {
                Ty::I32
            } else {
                *ty
            };
            let copy = |src: Operand| TacInstr::Copy {
                dst: Operand::Temp(*dst),
                src,
                ty: result_ty,
            };
            if let Some(value) = fold_binop(op, lhs, rhs, *ty) {
                return Some(copy(Operand::Const(value)));
            }
            if ty.is_float() {
                // Nem `x + 0.0` nem `x * 0.0` são identidades em ponto flutuante.
                return None;
            }
            if let Some(src) = identity(op, lhs, rhs) {
                return Some(copy(src));
            }
            let (op, amount) = strength_reduce(op, rhs, *ty)?;
            Some(TacInstr::BinOp {
                dst: *dst,
                op,
                lhs: lhs.clone(),
                rhs: Operand::Const(ConstValue::Int(amount)),
                ty: *ty,
            })
        }
        TacInstr::UnOp { dst, op, src, ty } => Some(TacInstr::Copy {
            dst: Operand::Temp(*dst),
            src: Operand::Const(fold_unop(op, src, *ty)?),
            ty: *ty,
        }),
        TacInstr::Cast { dst, src, from, to } => {
            let Operand::Const(value) = src else {
                return None;
            };
            Some(TacInstr::Copy {
                dst: Operand::Temp(*dst),
                src: Operand::Const(fold_cast(value, *from, *to)?),
                ty: *to,
            })
        }
        TacInstr::CondJump {
            cond,
            then_label,
            else_label,
        } => {
            let label = match cond {
                _ if then_label == else_label => *then_label,
                Operand::Const(ConstValue::Int(0)) => *else_label,
                Operand::Const(ConstValue::Int(_)) => *then_label,
                _ => return None,
            };
            Some(TacInstr::Jump { label })
        }
        _ => None,
    }
}

/// Operações inteiras cujo resultado é um dos operandos ou zero.
fn identity(op: &BinOp, lhs: &Operand, rhs: &Operand) -> Option<Operand> {
    let zero = Operand::Const(ConstValue::Int(0));
    let one = Operand::Const(ConstValue::Int(1));
    Some(match op {
        BinOp::Add | BinOp::BitOr | BinOp::BitXor if *rhs == zero => lhs.clone(),
        BinOp::Add | BinOp::BitOr | BinOp::BitXor if *lhs == zero => rhs.clone(),
        BinOp::Sub | BinOp::Shl | BinOp::Shr if *rhs == zero => lhs.clone(),
        BinOp::Sub | BinOp::BitXor if lhs == rhs => zero,
        BinOp::Mul | BinOp::Div if *rhs == one => lhs.clone(),
        BinOp::Mul if *lhs == one => rhs.clone(),
        BinOp::Mul | BinOp::BitAnd if *lhs == zero || *rhs == zero => zero,
        _ => return None,
    })
}

/// Troca multiplicação, divisão e resto por potência de dois por deslocamentos
/// e máscaras. Divisão com sinal arredonda para zero, então fica como está.
fn strength_reduce(op: &BinOp, rhs: &Operand, ty: Ty) -> Option<(BinOp, i64)> {
    let Operand::Const(ConstValue::Int(value)) = rhs else {
        return None;
    };
    if *value < 2 || !(*value as u64).is_power_of_two() {
        return None;
    }
    let shift = value.trailing_zeros() as i64;
    match op {
        BinOp::Mul => Some((BinOp::Shl, shift)),
        BinOp::Div if !ty.is_signed() => Some((BinOp::Shr, shift)),
        BinOp::Mod if !ty.is_signed() => Some((BinOp::BitAnd, value - 1)),
        _ => None,
    }
}
