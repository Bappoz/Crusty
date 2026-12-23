//! Troca o uso de uma cópia pelo valor original.

use std::collections::HashMap;

use super::{each_function, OptPass};
use crate::codegen::inter::flow::{count_defs, VReg};
use crate::ir::cfg::build_cfg;
use crate::ir::tac::{Operand, TacFunction, TacInstr, TacProgram};

pub struct CopyPropagationPass;

impl OptPass for CopyPropagationPass {
    fn name(&self) -> &'static str {
        "copy-propagation"
    }

    fn run(&self, program: &mut TacProgram) -> bool {
        each_function(program, |func| {
            let global = propagate_single_defs(func);
            propagate_in_blocks(func) || global
        })
    }
}

/// Cópias que valem na função inteira.
///
/// Uma constante pode substituir qualquer registrador escrito uma única vez: um
/// uso anterior à escrita leria uma variável não inicializada. Para copiar outro
/// registrador isso não basta, porque ele pode mudar entre uma volta e outra de
/// um laço. Exige-se então que o destino seja um temporário (o lowering garante
/// que a definição domina todo uso) e que a origem também só tenha uma escrita.
fn propagate_single_defs(func: &mut TacFunction) -> bool {
    let defs = count_defs(func);
    let mut copies: HashMap<VReg, Operand> = HashMap::new();
    for instr in &func.instrs {
        let TacInstr::Copy { dst, src, .. } = instr else {
            continue;
        };
        let Some(reg) = VReg::of(dst).filter(|reg| defs[reg] == 1) else {
            continue;
        };
        let stable = match (VReg::of(src), &reg) {
            (None, _) => true,
            (Some(src), VReg::Temp(_)) => match &src {
                VReg::Temp(_) => defs[&src] == 1,
                VReg::Var(name) => func.params.contains(name) && defs[&src] == 1,
            },
            _ => false,
        };
        if stable {
            copies.insert(reg, src.clone());
        }
    }
    let mut changed = false;
    for instr in &mut func.instrs {
        changed |= replace_uses(instr, &copies);
    }
    changed
}

/// Cópias que valem do ponto em que são feitas até o fim do bloco.
fn propagate_in_blocks(func: &mut TacFunction) -> bool {
    let mut cfg = build_cfg(func);
    let mut changed = false;
    for block in &mut cfg.blocks {
        let mut copies: HashMap<VReg, Operand> = HashMap::new();
        for instr in &mut block.instrs {
            changed |= replace_uses(instr, &copies);
            let Some(written) = instr.def() else {
                continue;
            };
            copies.retain(|_, src| *src != written);
            if let Some(reg) = VReg::of(&written) {
                copies.remove(&reg);
                if let TacInstr::Copy { src, .. } = instr {
                    if *src != written {
                        copies.insert(reg, src.clone());
                    }
                }
            }
        }
    }
    func.instrs = cfg.into_instrs();
    changed
}

fn replace_uses(instr: &mut TacInstr, copies: &HashMap<VReg, Operand>) -> bool {
    let mut changed = false;
    for operand in instr.uses_mut() {
        if let Some(value) = VReg::of(operand).and_then(|reg| copies.get(&reg)) {
            *operand = value.clone();
            changed = true;
        }
    }
    changed
}
