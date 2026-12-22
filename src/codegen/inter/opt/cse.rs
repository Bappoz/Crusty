//! Reaproveita, dentro de um bloco, expressões e leituras já calculadas.

use super::{each_function, OptPass};
use crate::ir::cfg::build_cfg;
use crate::ir::tac::{Operand, TacInstr, TacProgram, Ty};

pub struct CsePass;

impl OptPass for CsePass {
    fn name(&self) -> &'static str {
        "common-subexpression-elimination"
    }

    fn run(&self, program: &mut TacProgram) -> bool {
        each_function(program, |func| {
            let mut cfg = build_cfg(func);
            let mut changed = false;
            for block in &mut cfg.blocks {
                changed |= eliminate(&mut block.instrs);
            }
            func.instrs = cfg.into_instrs();
            changed
        })
    }
}

/// Um valor que ainda está em `result` se nada do que ele leu mudou.
struct Available {
    /// Para uma leitura, `Load` com destino neutro; senão a própria operação.
    expr: TacInstr,
    result: Operand,
}

fn eliminate(instrs: &mut [TacInstr]) -> bool {
    let mut available: Vec<Available> = Vec::new();
    let mut changed = false;

    for instr in instrs {
        let expr = expression(instr);
        let found = expr
            .as_ref()
            .and_then(|(expr, _)| available.iter().find(|known| known.expr == *expr));
        let reused = found.map(|known| known.result.clone());
        if let (Some(src), Some(dst), Some((_, ty))) = (&reused, instr.def(), &expr) {
            *instr = TacInstr::Copy {
                dst,
                src: src.clone(),
                ty: *ty,
            };
            changed = true;
        }

        match instr {
            TacInstr::Store { addr, .. } => {
                let addr = addr.clone();
                available.retain(|known| !may_clobber(&addr, &known.expr));
            }
            TacInstr::Call { .. } | TacInstr::CopyBlock { .. } | TacInstr::ZeroBlock { .. } => {
                available.retain(|known| !matches!(known.expr, TacInstr::Load { .. }));
            }
            _ => {}
        }
        if let Some(written) = instr.def() {
            available
                .retain(|known| known.result != written && !known.expr.uses().contains(&&written));
        }

        if reused.is_some() {
            continue;
        }
        if let (Some((expr, _)), Some(result)) = (expr, instr.def()) {
            // `t = t + 1` não deixa `t + 1` disponível: `t` já é outro.
            if !expr.uses().contains(&&result) {
                available.push(Available { expr, result });
            }
        }
        // O que acabou de ser gravado não precisa ser lido de volta.
        if let TacInstr::Store { addr, src, ty } = instr {
            available.push(Available {
                expr: load(addr.clone(), *ty),
                result: src.clone(),
            });
        }
    }
    changed
}

fn load(addr: Operand, ty: Ty) -> TacInstr {
    TacInstr::Load {
        dst: crate::ir::tac::TempId(0),
        addr,
        ty,
    }
}

/// Forma canônica do cálculo de `instr`, sem o destino, e o tipo do resultado.
fn expression(instr: &TacInstr) -> Option<(TacInstr, Ty)> {
    let mut expr = instr.clone();
    let ty = match &mut expr {
        TacInstr::BinOp { dst, op, ty, .. } => {
            dst.0 = 0;
            if crate::ir::eval::is_comparison(op) {
                Ty::I32
            } else {
                *ty
            }
        }
        TacInstr::UnOp { dst, ty, .. } | TacInstr::Load { dst, ty, .. } => {
            dst.0 = 0;
            *ty
        }
        TacInstr::Cast { dst, to, .. } => {
            dst.0 = 0;
            *to
        }
        _ => return None,
    };
    Some((expr, ty))
}

/// Gravar em `addr` pode mudar o que `expr` leu? Só dois objetos com nomes
/// diferentes são certamente distintos; um ponteiro pode apontar para qualquer um.
fn may_clobber(addr: &Operand, expr: &TacInstr) -> bool {
    let TacInstr::Load { addr: read, .. } = expr else {
        return false;
    };
    let named = |operand: &Operand| matches!(operand, Operand::Addr(_) | Operand::Global(_));
    !(named(addr) && named(read) && addr != read)
}
