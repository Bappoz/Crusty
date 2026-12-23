//! Tira do laço o que dá o mesmo resultado em toda volta.

use std::collections::{HashMap, HashSet};

use super::{each_function, OptPass};
use crate::codegen::inter::flow::{count_defs, dominators, VReg};
use crate::common::ast::expr::BinOp;
use crate::ir::cfg::{build_cfg, Cfg};
use crate::ir::tac::{ConstValue, LabelId, Operand, TacFunction, TacInstr, TacProgram};

pub struct LoopInvariantCodeMotionPass;

impl OptPass for LoopInvariantCodeMotionPass {
    fn name(&self) -> &'static str {
        "loop-invariant-code-motion"
    }

    fn run(&self, program: &mut TacProgram) -> bool {
        each_function(program, |func| {
            let mut changed = false;
            // Cada volta altera os blocos, então o grafo é refeito. O que sai de
            // um laço interno pode sair do externo na volta seguinte.
            for _ in 0..func.instrs.len() {
                if !hoist_once(func) {
                    break;
                }
                changed = true;
            }
            changed
        })
    }
}

/// Um laço natural: a entrada, os blocos dele e quem volta para a entrada.
struct Loop {
    header: usize,
    body: HashSet<usize>,
}

fn find_loops(cfg: &Cfg) -> Vec<Loop> {
    let dom = dominators(cfg);
    let mut loops: HashMap<usize, HashSet<usize>> = HashMap::new();
    for block in &cfg.blocks {
        let from = block.id.0 as usize;
        for header in block.succs.iter().map(|b| b.0 as usize) {
            if !dom[from].contains(header) {
                continue;
            }
            let body = loops
                .entry(header)
                .or_insert_with(|| HashSet::from([header]));
            let mut pending = vec![from];
            while let Some(node) = pending.pop() {
                if body.insert(node) {
                    pending.extend(cfg.blocks[node].preds.iter().map(|b| b.0 as usize));
                }
            }
        }
    }
    let mut loops: Vec<Loop> = loops
        .into_iter()
        .map(|(header, body)| Loop { header, body })
        .collect();
    // Os menores primeiro: de dentro para fora.
    loops.sort_by_key(|l| (l.body.len(), l.header));
    loops
}

fn hoist_once(func: &mut TacFunction) -> bool {
    let mut cfg = build_cfg(func);
    let defs = count_defs(func);
    for l in find_loops(&cfg) {
        let hoisted = take_invariants(&mut cfg, &l, &defs);
        if !hoisted.is_empty() {
            insert_preheader(&mut cfg, &l, hoisted, next_label(func));
            func.instrs = cfg.into_instrs();
            return true;
        }
    }
    false
}

fn take_invariants(cfg: &mut Cfg, l: &Loop, defs: &HashMap<VReg, usize>) -> Vec<TacInstr> {
    let mut changing: HashSet<VReg> = HashSet::new();
    let mut writes_memory = false;
    for block in &l.body {
        for instr in &cfg.blocks[*block].instrs {
            changing.extend(instr.def().as_ref().and_then(VReg::of));
            writes_memory |= matches!(
                instr,
                TacInstr::Store { .. }
                    | TacInstr::Call { .. }
                    | TacInstr::CopyBlock { .. }
                    | TacInstr::ZeroBlock { .. }
            );
        }
    }

    let mut order: Vec<usize> = l.body.iter().copied().collect();
    order.sort_unstable();
    let mut hoisted = Vec::new();
    let mut progress = true;
    while progress {
        progress = false;
        for block in &order {
            let instrs = std::mem::take(&mut cfg.blocks[*block].instrs);
            for instr in instrs {
                let single = instr
                    .def()
                    .as_ref()
                    .and_then(VReg::of)
                    .filter(|reg| matches!(reg, VReg::Temp(_)) && defs[reg] == 1);
                let stable = instr
                    .uses()
                    .into_iter()
                    .filter_map(VReg::of)
                    .all(|reg| !changing.contains(&reg));
                match single {
                    Some(reg) if stable && can_run_early(&instr, writes_memory) => {
                        changing.remove(&reg);
                        hoisted.push(instr);
                        progress = true;
                    }
                    _ => cfg.blocks[*block].instrs.push(instr),
                }
            }
        }
    }
    hoisted
}

/// A instrução pode rodar mesmo se o laço não a executaria? Só se não falhar.
fn can_run_early(instr: &TacInstr, writes_memory: bool) -> bool {
    match instr {
        TacInstr::BinOp {
            op: BinOp::Div | BinOp::Mod,
            rhs,
            ty,
            ..
        } => {
            ty.is_float()
                || matches!(rhs, Operand::Const(ConstValue::Int(value)) if *value != 0 && *value != -1)
        }
        TacInstr::BinOp { .. } | TacInstr::UnOp { .. } | TacInstr::Cast { .. } => true,
        TacInstr::Load { addr, .. } => {
            !writes_memory && matches!(addr, Operand::Addr(_) | Operand::Global(_))
        }
        _ => false,
    }
}

fn next_label(func: &TacFunction) -> LabelId {
    let last = func.instrs.iter().filter_map(|instr| match instr {
        TacInstr::Label(label) => Some(label.0),
        _ => None,
    });
    LabelId(last.max().map_or(0, |label| label + 1))
}

/// Cria, logo antes da entrada do laço, um bloco por onde só passa quem chega
/// de fora.
fn insert_preheader(cfg: &mut Cfg, l: &Loop, hoisted: Vec<TacInstr>, fresh: LabelId) {
    let Some(TacInstr::Label(header)) = cfg.blocks[l.header].instrs.first().cloned() else {
        // Sem rótulo só se chega à entrada caindo nela, e aí não há volta.
        unreachable!("a entrada de um laço sempre tem rótulo");
    };
    for block in 0..cfg.blocks.len() {
        if l.body.contains(&block) {
            continue;
        }
        match cfg.blocks[block].instrs.last_mut() {
            Some(TacInstr::Jump { label }) if *label == header => *label = fresh,
            Some(TacInstr::CondJump {
                then_label,
                else_label,
                ..
            }) => {
                for label in [then_label, else_label] {
                    if *label == header {
                        *label = fresh;
                    }
                }
            }
            _ => {}
        }
    }
    // Quem está no laço e cairia na entrada passaria pelo bloco novo.
    if l.header > 0 && l.body.contains(&(l.header - 1)) {
        let previous = &mut cfg.blocks[l.header - 1].instrs;
        if !previous.last().is_some_and(TacInstr::is_terminator) {
            previous.push(TacInstr::Jump { label: header });
        }
    }
    let mut instrs = vec![TacInstr::Label(fresh)];
    instrs.extend(hoisted);
    instrs.append(&mut cfg.blocks[l.header].instrs);
    cfg.blocks[l.header].instrs = instrs;
}
