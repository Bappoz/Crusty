//! Substitui chamadas a funções pequenas pelo corpo delas.

use std::collections::HashMap;

use super::OptPass;
use crate::ir::tac::{LabelId, Operand, TacFunction, TacInstr, TacProgram, TempId};

pub struct InliningPass;

/// Corpo máximo, em instruções, de uma função que vale a pena copiar.
const MAX_CALLEE: usize = 40;
/// Tamanho a partir do qual uma função para de receber cópias.
const MAX_CALLER: usize = 2000;

impl OptPass for InliningPass {
    fn name(&self) -> &'static str {
        "inlining"
    }

    fn run(&self, program: &mut TacProgram) -> bool {
        // Só funções-folha: o corpo copiado nunca traz uma nova chamada, então a
        // recursão fica de fora e o processo termina.
        let leaves: HashMap<String, TacFunction> = program
            .functions
            .iter()
            .filter(|func| func.name != "main" && func.instrs.len() <= MAX_CALLEE)
            .filter(|func| {
                !func.instrs.iter().any(|instr| match instr {
                    TacInstr::Call { fn_name, .. } => is_defined(program, fn_name),
                    _ => false,
                })
            })
            .map(|func| (func.name.clone(), func.clone()))
            .collect();

        let mut changed = false;
        for caller in &mut program.functions {
            changed |= inline_calls(caller, &leaves);
        }
        changed
    }
}

fn is_defined(program: &TacProgram, name: &str) -> bool {
    program.functions.iter().any(|func| func.name == name)
}

/// Renomeia tudo o que é local ao corpo copiado.
struct Renamer {
    temps: u32,
    labels: u32,
    suffix: String,
}

impl Renamer {
    fn name(&self, name: &str) -> String {
        format!("{name}{}", self.suffix)
    }

    fn operand(&self, operand: &mut Operand) {
        match operand {
            Operand::Temp(id) => id.0 += self.temps,
            Operand::Var(name) | Operand::Addr(name) => *name = self.name(name),
            Operand::Global(_) | Operand::Const(_) => {}
        }
    }

    fn instr(&self, instr: &mut TacInstr) {
        instr.uses_mut().into_iter().for_each(|o| self.operand(o));
        match instr {
            TacInstr::BinOp { dst, .. }
            | TacInstr::UnOp { dst, .. }
            | TacInstr::Cast { dst, .. }
            | TacInstr::Load { dst, .. }
            | TacInstr::Call { dst: Some(dst), .. } => dst.0 += self.temps,
            TacInstr::Copy { dst, .. } => self.operand(dst),
            TacInstr::Jump { label } | TacInstr::Label(label) => label.0 += self.labels,
            TacInstr::CondJump {
                then_label,
                else_label,
                ..
            } => {
                then_label.0 += self.labels;
                else_label.0 += self.labels;
            }
            _ => {}
        }
    }
}

fn next_ids(func: &TacFunction) -> (u32, u32) {
    let (mut temps, mut labels) = (0, 0);
    for instr in &func.instrs {
        if let TacInstr::Label(label) = instr {
            labels = labels.max(label.0 + 1);
        }
        let def = instr.def();
        for operand in instr.uses().into_iter().chain(def.as_ref()) {
            if let Operand::Temp(id) = operand {
                temps = temps.max(id.0 + 1);
            }
        }
    }
    (temps, labels)
}

fn inline_calls(caller: &mut TacFunction, leaves: &HashMap<String, TacFunction>) -> bool {
    let mut changed = false;
    let (mut temps, mut labels) = next_ids(caller);
    let mut copies = 0;
    let mut out = Vec::with_capacity(caller.instrs.len());
    let instrs = std::mem::take(&mut caller.instrs);
    let total = instrs.len();

    for (position, instr) in instrs.into_iter().enumerate() {
        let callee = match &instr {
            TacInstr::Call { fn_name, args, .. } if *fn_name != caller.name => leaves
                .get(fn_name)
                .filter(|callee| callee.params.len() == args.len()),
            _ => None,
        };
        let (Some(callee), TacInstr::Call { dst, args, .. }) = (callee, &instr) else {
            out.push(instr);
            continue;
        };
        if out.len() + (total - position) + callee.instrs.len() > MAX_CALLER {
            out.push(instr);
            continue;
        }

        // O sufixo usa os contadores: eles só crescem, mesmo entre execuções.
        let renamer = Renamer {
            temps,
            labels,
            suffix: format!("@{}.{temps}.{labels}.{copies}", callee.name),
        };
        let (callee_temps, callee_labels) = next_ids(callee);
        temps += callee_temps;
        labels += callee_labels + 1;
        copies += 1;
        let end = LabelId(labels - 1);

        for ((param, ty), arg) in callee.params.iter().zip(&callee.param_tys).zip(args) {
            out.push(TacInstr::Copy {
                dst: Operand::Var(renamer.name(param)),
                src: arg.clone(),
                ty: *ty,
            });
        }
        for (name, slot) in &callee.slots {
            caller.slots.insert(renamer.name(name), *slot);
        }
        for body in &callee.instrs {
            let mut body = body.clone();
            renamer.instr(&mut body);
            match body {
                TacInstr::Return { val, ty } => {
                    if let (Some(dst), Some(src), Some(ty)) = (dst, val, ty) {
                        out.push(TacInstr::Copy {
                            dst: Operand::Temp(TempId(dst.0)),
                            src,
                            ty,
                        });
                    }
                    out.push(TacInstr::Jump { label: end });
                }
                other => out.push(other),
            }
        }
        out.push(TacInstr::Label(end));
        changed = true;
    }
    caller.instrs = out;
    changed
}
