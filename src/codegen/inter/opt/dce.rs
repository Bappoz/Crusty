//! Remove o que não pode afetar o resultado: blocos inalcançáveis, desvios
//! redundantes, cálculos que ninguém lê e variáveis só escritas.

use std::collections::{HashMap, HashSet};

use super::{each_function, OptPass};
use crate::codegen::inter::flow::{live_out, number_registers, step_backwards, VReg};
use crate::ir::cfg::build_cfg;
use crate::ir::tac::{LabelId, Operand, TacFunction, TacInstr, TacProgram};

pub struct DeadCodeElimPass;

impl OptPass for DeadCodeElimPass {
    fn name(&self) -> &'static str {
        "dead-code-elimination"
    }

    fn run(&self, program: &mut TacProgram) -> bool {
        each_function(program, |func| {
            let mut changed = simplify_jumps(func);
            changed |= remove_unreachable(func);
            changed |= remove_dead_values(func);
            changed |= remove_unread_slots(func);
            changed
        })
    }
}

/// Encurta desvios para desvios e apaga desvios para a linha seguinte e rótulos
/// sem uso.
fn simplify_jumps(func: &mut TacFunction) -> bool {
    let before = func.instrs.len();
    let mut target: HashMap<LabelId, LabelId> = HashMap::new();
    for pair in func.instrs.windows(2) {
        match pair {
            [TacInstr::Label(from), TacInstr::Jump { label: to } | TacInstr::Label(to)]
                if from != to =>
            {
                target.insert(*from, *to);
            }
            _ => {}
        }
    }
    let resolve = |label: LabelId| {
        let mut current = label;
        // O limite evita girar para sempre em um laço vazio (`L: goto L`).
        for _ in 0..target.len() {
            match target.get(&current) {
                Some(next) if *next != label => current = *next,
                _ => break,
            }
        }
        current
    };

    let mut changed = false;
    for instr in &mut func.instrs {
        let labels = match instr {
            TacInstr::Jump { label } => vec![label],
            TacInstr::CondJump {
                then_label,
                else_label,
                ..
            } => vec![then_label, else_label],
            _ => continue,
        };
        for label in labels {
            let direct = resolve(*label);
            changed |= direct != *label;
            *label = direct;
        }
    }

    let mut kept: Vec<TacInstr> = Vec::with_capacity(before);
    let mut instrs = std::mem::take(&mut func.instrs).into_iter().peekable();
    while let Some(instr) = instrs.next() {
        if let (TacInstr::Jump { label }, Some(TacInstr::Label(next))) = (&instr, instrs.peek()) {
            if label == next {
                continue;
            }
        }
        kept.push(instr);
    }

    let mut used: HashSet<LabelId> = HashSet::new();
    for instr in &kept {
        match instr {
            TacInstr::Jump { label } => {
                used.insert(*label);
            }
            TacInstr::CondJump {
                then_label,
                else_label,
                ..
            } => used.extend([*then_label, *else_label]),
            _ => {}
        }
    }
    kept.retain(|instr| !matches!(instr, TacInstr::Label(label) if !used.contains(label)));
    func.instrs = kept;
    changed || func.instrs.len() != before
}

fn remove_unreachable(func: &mut TacFunction) -> bool {
    let mut cfg = build_cfg(func);
    let mut reached = vec![false; cfg.blocks.len()];
    let mut pending = vec![0usize];
    while let Some(block) = pending.pop() {
        if !std::mem::replace(&mut reached[block], true) {
            pending.extend(cfg.blocks[block].succs.iter().map(|b| b.0 as usize));
        }
    }
    for (block, reached) in cfg.blocks.iter_mut().zip(&reached) {
        if !reached {
            block.instrs.clear();
        }
    }
    let before = func.instrs.len();
    func.instrs = cfg.into_instrs();
    func.instrs.len() != before
}

fn remove_dead_values(func: &mut TacFunction) -> bool {
    let index = number_registers(func);
    let mut cfg = build_cfg(func);
    let out = live_out(&cfg, &index);
    for (block, mut live) in cfg.blocks.iter_mut().zip(out) {
        let mut kept = Vec::with_capacity(block.instrs.len());
        for mut instr in std::mem::take(&mut block.instrs).into_iter().rev() {
            let dead = instr
                .def()
                .as_ref()
                .and_then(VReg::of)
                .is_some_and(|reg| !live.contains(index[&reg]));
            match &mut instr {
                // A chamada fica pelo efeito; só o resultado é descartado.
                TacInstr::Call { dst, .. } if dead => *dst = None,
                TacInstr::Copy { dst, src, .. } if dst == src => continue,
                _ if dead => continue,
                _ => {}
            }
            step_backwards(&instr, &index, &mut live, None);
            kept.push(instr);
        }
        kept.reverse();
        block.instrs = kept;
    }
    let instrs = cfg.into_instrs();
    let changed = instrs != func.instrs;
    func.instrs = instrs;
    changed
}

/// Um espaço cujo endereço só serve para gravar nele nunca é observado.
fn remove_unread_slots(func: &mut TacFunction) -> bool {
    let mut observed: HashSet<String> = HashSet::new();
    let mut touched: HashSet<String> = HashSet::new();
    for instr in &func.instrs {
        let writes_to = match instr {
            TacInstr::Store { addr, .. } | TacInstr::ZeroBlock { addr, .. } => Some(addr),
            TacInstr::CopyBlock { dst, .. } => Some(dst),
            _ => None,
        };
        for operand in instr.uses() {
            if let Operand::Addr(name) = operand {
                touched.insert(name.clone());
                if !writes_to.is_some_and(|target| std::ptr::eq(target, operand)) {
                    observed.insert(name.clone());
                }
            }
        }
    }
    let before = (func.instrs.len(), func.slots.len());
    func.instrs.retain(|instr| match instr {
        TacInstr::Store {
            addr: Operand::Addr(name),
            ..
        }
        | TacInstr::ZeroBlock {
            addr: Operand::Addr(name),
            ..
        }
        | TacInstr::CopyBlock {
            dst: Operand::Addr(name),
            ..
        } => observed.contains(name),
        _ => true,
    });
    func.slots
        .retain(|name, _| touched.contains(name) && observed.contains(name));
    before != (func.instrs.len(), func.slots.len())
}
