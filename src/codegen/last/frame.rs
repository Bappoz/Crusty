//! Onde cada valor de uma função mora: registrador ou frame.
//!
//! Layout do frame, a partir de `%rbp`:
//!
//! ```text
//!   alto  +-------------+
//!         | arg stack   |  argumentos que não couberam em registradores
//!         | ret addr    |
//!         | saved rbp   | <- %rbp
//!         | callee-saved|  registradores a devolver intactos
//!         | variáveis   |  arrays, structs e o que tem endereço
//!         | derramados  |  valores sem registrador, 8 bytes cada
//!   baixo +-------------+ <- %rsp, múltiplo de 16
//! ```
//!
//! `%rax`, `%rcx`, `%rdx`, `%r11`, `%xmm0` e `%xmm1` nunca são alocados: são o
//! rascunho da seleção de instruções.

use std::collections::{BTreeSet, HashMap, HashSet};

use crate::codegen::inter::flow::{live_out, number_registers, step_backwards, VReg};
use crate::codegen::reg_alloc::{LinearScan, LiveInterval, Register};
use crate::ir::cfg::build_cfg;
use crate::ir::tac::{Operand, TacFunction, TacInstr, Ty};
use crate::ir::types::align_up;

/// Preservados pela função chamada: servem para o que atravessa uma chamada.
const CALLEE_SAVED: [Register; 5] = [
    Register::R15,
    Register::R14,
    Register::R13,
    Register::R12,
    Register::Rbx,
];

/// Livres para usar, mas qualquer chamada pode destruí-los.
const CALLER_SAVED: [Register; 5] = [
    Register::R10,
    Register::R9,
    Register::R8,
    Register::Rdi,
    Register::Rsi,
];

/// Os oito `xmm` que não trazem argumentos. Nenhum sobrevive a uma chamada.
const FLOAT_REGISTERS: std::ops::Range<u8> = 8..16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Location {
    Int(Register),
    Float(u8),
    /// Deslocamento a partir de `%rbp`.
    Stack(i64),
}

#[derive(Debug, Clone, Default)]
pub struct Frame {
    locations: HashMap<VReg, Location>,
    slots: HashMap<String, i64>,
    /// Registradores a salvar na entrada, com o lugar de cada um.
    pub saved: Vec<(Register, i64)>,
    pub size: i64,
}

impl Frame {
    /// Com `registers` desligado, todo valor vai para a pilha.
    pub fn build(func: &TacFunction, registers: bool) -> Self {
        let index = number_registers(func);
        let mut frame = Frame::default();
        if registers {
            frame.assign_registers(func, &index);
        }

        let used: BTreeSet<&str> = frame
            .locations
            .values()
            .filter_map(|location| match location {
                Location::Int(register) => Some(register.name(8)),
                _ => None,
            })
            .collect();
        let mut top = 0;
        for register in CALLEE_SAVED {
            if used.contains(register.name(8)) {
                top += 8;
                frame.saved.push((register, -top));
            }
        }
        for (name, slot) in &func.slots {
            top = align_up(top + slot.size.max(1), slot.align.max(1));
            frame.slots.insert(name.clone(), -top);
        }
        top = align_up(top, 8);
        let mut spilled: Vec<(usize, VReg)> = index
            .into_iter()
            .filter(|(reg, _)| !frame.locations.contains_key(reg))
            .map(|(reg, id)| (id, reg))
            .collect();
        spilled.sort();
        for (_, reg) in spilled {
            top += 8;
            frame.locations.insert(reg, Location::Stack(-top));
        }
        frame.size = align_up(top, 16);
        frame
    }

    pub fn slot(&self, name: &str) -> Option<i64> {
        self.slots.get(name).copied()
    }

    pub fn location(&self, operand: &Operand) -> Option<Location> {
        VReg::of(operand).and_then(|reg| self.locations.get(&reg).copied())
    }

    fn assign_registers(&mut self, func: &TacFunction, index: &HashMap<VReg, usize>) {
        let ranges = Ranges::compute(func, index);
        let interval = |id: usize| {
            ranges.span[id].map(|(start, end)| LiveInterval {
                temp: id,
                start,
                end,
            })
        };
        let scan = |ids: Vec<usize>, registers: Vec<Register>| {
            let mut scan = LinearScan::with_registers(registers).with_weights(ranges.weights());
            scan.allocate_register(ids.into_iter().filter_map(interval).collect());
            scan
        };

        // Primeiro quem não atravessa chamadas; quem sobrar disputa os
        // preservados com quem atravessa.
        let (mut durable, brief): (Vec<usize>, Vec<usize>) = (0..index.len())
            .filter(|id| !ranges.floats.contains(id))
            .partition(|id| ranges.pinned.contains(id));
        let brief = scan(brief, CALLER_SAVED.to_vec());
        durable.extend(brief.stack_map.keys());
        let durable = scan(durable, CALLEE_SAVED.to_vec());

        let mut floats =
            LinearScan::with_registers(FLOAT_REGISTERS.collect()).with_weights(ranges.weights());
        floats.allocate_register(
            (0..index.len())
                .filter(|id| ranges.floats.contains(id) && !ranges.crossing.contains(id))
                .filter_map(interval)
                .collect(),
        );

        for (reg, id) in index {
            let location = brief
                .reg_map
                .get(id)
                .or(durable.reg_map.get(id))
                .map(|register| Location::Int(*register))
                .or(floats.reg_map.get(id).map(|xmm| Location::Float(*xmm)));
            if let Some(location) = location {
                self.locations.insert(reg.clone(), location);
            }
        }
    }
}

/// O que o alocador precisa saber de cada registrador virtual.
struct Ranges {
    span: Vec<Option<(usize, usize)>>,
    weight: Vec<u64>,
    floats: HashSet<usize>,
    /// Vivos durante uma chamada, inclusive como argumento dela.
    crossing: HashSet<usize>,
    /// `crossing` mais os parâmetros, que chegam nos registradores voláteis.
    pinned: HashSet<usize>,
}

impl Ranges {
    fn weights(&self) -> HashMap<usize, u64> {
        self.weight.iter().copied().enumerate().collect()
    }

    /// Cada instrução ocupa duas posições: lê na par e escreve na ímpar. Assim o
    /// destino pode reaproveitar o registrador de um operando que morre ali.
    fn compute(func: &TacFunction, index: &HashMap<VReg, usize>) -> Self {
        let mut ranges = Ranges {
            span: vec![None; index.len()],
            weight: vec![0; index.len()],
            floats: HashSet::new(),
            crossing: HashSet::new(),
            pinned: HashSet::new(),
        };
        for (name, ty) in func.params.iter().zip(&func.param_tys) {
            let id = index[&VReg::Var(name.clone())];
            ranges.extend(id, 1);
            ranges.pinned.insert(id);
            if ty.is_float() {
                ranges.floats.insert(id);
            }
        }

        let cfg = build_cfg(func);
        let depth = loop_depths(func);
        let mut calls = Vec::new();
        let mut position = 0;
        for (block, out) in cfg.blocks.iter().zip(live_out(&cfg, index)) {
            let first = position;
            let last = first + block.instrs.len();
            for id in out.iter().take_while(|id| *id < index.len()) {
                ranges.extend(id, 2 * last + 1);
            }
            let mut live = out;
            for (offset, instr) in block.instrs.iter().enumerate().rev() {
                let at = first + offset;
                let read = 2 * at + 2;
                let cost = 10u64.pow(depth[at].min(6));
                if let Some(id) = instr.def().as_ref().and_then(VReg::of).map(|r| index[&r]) {
                    ranges.extend(id, read + 1);
                    ranges.weight[id] += cost;
                    if defines_float(instr) {
                        ranges.floats.insert(id);
                    }
                }
                for id in instr
                    .uses()
                    .into_iter()
                    .filter_map(VReg::of)
                    .map(|r| index[&r])
                {
                    ranges.extend(id, read);
                    ranges.weight[id] += cost;
                }
                if matches!(
                    instr,
                    TacInstr::Call { .. } | TacInstr::CopyBlock { .. } | TacInstr::ZeroBlock { .. }
                ) {
                    calls.push(read);
                }
                step_backwards(instr, index, &mut live, None);
            }
            for id in live.iter().take_while(|id| *id < index.len()) {
                ranges.extend(id, 2 * first + 1);
            }
            position = last;
        }

        for (id, span) in ranges.span.iter().enumerate() {
            if let Some((start, end)) = span {
                if calls.iter().any(|call| start < call && call <= end) {
                    ranges.crossing.insert(id);
                }
            }
        }
        ranges.pinned.extend(ranges.crossing.iter().copied());
        ranges
    }

    fn extend(&mut self, id: usize, position: usize) {
        let span = self.span[id].get_or_insert((position, position));
        span.0 = span.0.min(position);
        span.1 = span.1.max(position);
    }
}

fn defines_float(instr: &TacInstr) -> bool {
    match instr {
        TacInstr::BinOp { op, ty, .. } => ty.is_float() && !crate::ir::eval::is_comparison(op),
        TacInstr::UnOp { ty, .. } | TacInstr::Copy { ty, .. } | TacInstr::Load { ty, .. } => {
            ty.is_float()
        }
        TacInstr::Cast { to, .. } => to.is_float(),
        TacInstr::Call { ret, .. } => ret.is_some_and(Ty::is_float),
        _ => false,
    }
}

/// Profundidade de laço de cada instrução, estimada pelos desvios para trás.
fn loop_depths(func: &TacFunction) -> Vec<u32> {
    let mut labels = HashMap::new();
    for (at, instr) in func.instrs.iter().enumerate() {
        if let TacInstr::Label(label) = instr {
            labels.insert(*label, at);
        }
    }
    let mut depth = vec![0u32; func.instrs.len()];
    let mut seen = HashSet::new();
    for (at, instr) in func.instrs.iter().enumerate().rev() {
        let targets = match instr {
            TacInstr::Jump { label } => vec![label],
            TacInstr::CondJump {
                then_label,
                else_label,
                ..
            } => vec![then_label, else_label],
            _ => continue,
        };
        for start in targets.into_iter().filter_map(|label| labels.get(label)) {
            if *start <= at && seen.insert(*start) {
                depth[*start..=at].iter_mut().for_each(|d| *d += 1);
            }
        }
    }
    depth
}
