//! Análises de fluxo usadas pelos passes e pelo alocador de registradores.

use std::collections::HashMap;

use crate::ir::cfg::Cfg;
use crate::ir::tac::{Operand, TacFunction, TacInstr, TempId};

/// Registrador virtual: tudo que uma instrução pode definir.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum VReg {
    Temp(TempId),
    Var(String),
}

impl VReg {
    pub fn of(operand: &Operand) -> Option<VReg> {
        match operand {
            Operand::Temp(id) => Some(VReg::Temp(*id)),
            Operand::Var(name) => Some(VReg::Var(name.clone())),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitSet(Vec<u64>);

impl BitSet {
    pub fn new(len: usize) -> Self {
        BitSet(vec![0; len.div_ceil(64)])
    }

    pub fn insert(&mut self, index: usize) {
        self.0[index / 64] |= 1 << (index % 64);
    }

    pub fn remove(&mut self, index: usize) {
        self.0[index / 64] &= !(1 << (index % 64));
    }

    pub fn contains(&self, index: usize) -> bool {
        self.0[index / 64] >> (index % 64) & 1 == 1
    }

    /// Une `other` a este conjunto; `true` se algo entrou.
    pub fn union(&mut self, other: &BitSet) -> bool {
        let mut changed = false;
        for (word, extra) in self.0.iter_mut().zip(&other.0) {
            changed |= extra & !*word != 0;
            *word |= extra;
        }
        changed
    }

    /// Mantém só o que também está em `other`.
    pub fn intersect(&mut self, other: &BitSet) {
        for (word, keep) in self.0.iter_mut().zip(&other.0) {
            *word &= keep;
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.0.len() * 64).filter(|index| self.contains(*index))
    }
}

/// Numera cada registrador virtual da função.
pub fn number_registers(func: &TacFunction) -> HashMap<VReg, usize> {
    let mut index = HashMap::new();
    let mut add = |reg: VReg| {
        let next = index.len();
        index.entry(reg).or_insert(next);
    };
    for name in &func.params {
        add(VReg::Var(name.clone()));
    }
    for instr in &func.instrs {
        instr
            .uses()
            .into_iter()
            .filter_map(VReg::of)
            .for_each(&mut add);
        if let Some(reg) = instr.def().as_ref().and_then(VReg::of) {
            add(reg);
        }
    }
    index
}

/// Registradores vivos na saída de cada bloco.
pub fn live_out(cfg: &Cfg, index: &HashMap<VReg, usize>) -> Vec<BitSet> {
    let count = cfg.blocks.len();
    let empty = BitSet::new(index.len());
    let mut used = vec![empty.clone(); count];
    let mut defined = vec![empty.clone(); count];
    for (block, (used, defined)) in cfg.blocks.iter().zip(used.iter_mut().zip(&mut defined)) {
        for instr in block.instrs.iter().rev() {
            step_backwards(instr, index, used, Some(defined));
        }
    }

    let mut live_in = used;
    let mut out = vec![empty; count];
    let mut changed = true;
    while changed {
        changed = false;
        for block in (0..count).rev() {
            for succ in cfg.blocks[block].succs.clone() {
                out[block].union(&live_in[succ.0 as usize]);
            }
            let mut incoming = out[block].clone();
            defined[block].iter().for_each(|reg| incoming.remove(reg));
            changed |= live_in[block].union(&incoming);
        }
    }
    out
}

/// Atualiza `live` de "depois da instrução" para "antes da instrução".
pub fn step_backwards(
    instr: &TacInstr,
    index: &HashMap<VReg, usize>,
    live: &mut BitSet,
    defined: Option<&mut BitSet>,
) {
    if let Some(reg) = instr.def().as_ref().and_then(VReg::of) {
        live.remove(index[&reg]);
        if let Some(defined) = defined {
            defined.insert(index[&reg]);
        }
    }
    for reg in instr.uses().into_iter().filter_map(VReg::of) {
        live.insert(index[&reg]);
    }
}

/// Quantas vezes cada registrador é escrito; parâmetros contam a chegada.
pub fn count_defs(func: &TacFunction) -> HashMap<VReg, usize> {
    let mut defs = HashMap::new();
    for name in &func.params {
        *defs.entry(VReg::Var(name.clone())).or_insert(0) += 1;
    }
    for instr in &func.instrs {
        if let Some(reg) = instr.def().as_ref().and_then(VReg::of) {
            *defs.entry(reg).or_insert(0) += 1;
        }
    }
    defs
}

/// `dominators[b]` tem todo bloco por onde se passa obrigatoriamente até `b`.
pub fn dominators(cfg: &Cfg) -> Vec<BitSet> {
    let count = cfg.blocks.len();
    let mut all = BitSet::new(count);
    (0..count).for_each(|block| all.insert(block));
    let mut entry = BitSet::new(count);
    entry.insert(0);
    let mut dom = vec![all; count];
    dom[0] = entry;

    let mut changed = true;
    while changed {
        changed = false;
        for block in 1..count {
            let mut next = dom[block].clone();
            for pred in &cfg.blocks[block].preds {
                next.intersect(&dom[pred.0 as usize]);
            }
            next.insert(block);
            if next != dom[block] {
                dom[block] = next;
                changed = true;
            }
        }
    }
    dom
}
