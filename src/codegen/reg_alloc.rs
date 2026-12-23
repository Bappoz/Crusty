//! Alocação de registradores por varredura linear (linear scan).

use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Register {
    Rax,
    Rbx,
    Rcx,
    Rdx,
    Rsi,
    Rdi,
    R8,
    R9,
    R10,
    R11,
    R12,
    R13,
    R14,
    R15,
}

impl Register {
    /// Nome no assembly para uma largura de 1, 2, 4 ou 8 bytes.
    pub fn name(self, size: i64) -> &'static str {
        let [quad, long, word, byte] = match self {
            Register::Rax => ["%rax", "%eax", "%ax", "%al"],
            Register::Rbx => ["%rbx", "%ebx", "%bx", "%bl"],
            Register::Rcx => ["%rcx", "%ecx", "%cx", "%cl"],
            Register::Rdx => ["%rdx", "%edx", "%dx", "%dl"],
            Register::Rsi => ["%rsi", "%esi", "%si", "%sil"],
            Register::Rdi => ["%rdi", "%edi", "%di", "%dil"],
            Register::R8 => ["%r8", "%r8d", "%r8w", "%r8b"],
            Register::R9 => ["%r9", "%r9d", "%r9w", "%r9b"],
            Register::R10 => ["%r10", "%r10d", "%r10w", "%r10b"],
            Register::R11 => ["%r11", "%r11d", "%r11w", "%r11b"],
            Register::R12 => ["%r12", "%r12d", "%r12w", "%r12b"],
            Register::R13 => ["%r13", "%r13d", "%r13w", "%r13b"],
            Register::R14 => ["%r14", "%r14d", "%r14w", "%r14b"],
            Register::R15 => ["%r15", "%r15d", "%r15w", "%r15b"],
        };
        match size {
            1 => byte,
            2 => word,
            4 => long,
            _ => quad,
        }
    }
}

pub type TempId = usize;

/// Trecho do programa em que um valor precisa existir, do início ao fim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveInterval {
    pub temp: TempId,
    pub start: usize,
    pub end: usize,
}

/// Percorre os intervalos em ordem, dando um registrador livre a cada um. Sem
/// registrador livre, alguém vai para a pilha: quem tem o menor peso ou, com
/// pesos iguais, quem ainda vive por mais tempo.
pub struct LinearScan<R = Register> {
    free: Vec<R>,
    active: Vec<LiveInterval>,
    weights: HashMap<TempId, u64>,
    pub reg_map: HashMap<TempId, R>,
    pub stack_map: HashMap<TempId, usize>,
    next_stack_offset: usize,
}

impl Default for LinearScan<Register> {
    fn default() -> Self {
        Self::new()
    }
}

impl LinearScan<Register> {
    pub fn new() -> Self {
        Self::with_registers(vec![
            Register::Rax,
            Register::Rbx,
            Register::Rcx,
            Register::Rdx,
        ])
    }
}

impl<R: Copy> LinearScan<R> {
    pub fn with_registers(registers: Vec<R>) -> Self {
        Self {
            free: registers,
            active: Vec::new(),
            weights: HashMap::new(),
            reg_map: HashMap::new(),
            stack_map: HashMap::new(),
            next_stack_offset: 8,
        }
    }

    /// Peso de cada valor: quantas leituras e escritas ele tem, contando mais as
    /// que estão dentro de laços.
    pub fn with_weights(mut self, weights: HashMap<TempId, u64>) -> Self {
        self.weights = weights;
        self
    }

    pub fn allocate_register(&mut self, mut intervals: Vec<LiveInterval>) {
        intervals.sort_by_key(|i| (i.start, i.temp));
        for interval in intervals {
            self.expire_before(interval.start);
            match self.free.pop() {
                Some(register) => {
                    self.reg_map.insert(interval.temp, register);
                    self.active.push(interval);
                }
                None => self.spill_for(interval),
            }
        }
    }

    fn expire_before(&mut self, start: usize) {
        let reg_map = &self.reg_map;
        let free = &mut self.free;
        self.active.retain(|old| {
            let alive = old.end >= start;
            if !alive {
                free.extend(reg_map.get(&old.temp).copied());
            }
            alive
        });
    }

    fn spill_for(&mut self, interval: LiveInterval) {
        let cost = |i: &LiveInterval| {
            let weight = self.weights.get(&i.temp).copied().unwrap_or(0);
            (weight, std::cmp::Reverse(i.end))
        };
        let cheapest = (0..self.active.len()).min_by_key(|index| cost(&self.active[*index]));
        let victim = match cheapest {
            Some(index) if cost(&self.active[index]) < cost(&interval) => {
                std::mem::replace(&mut self.active[index], interval.clone())
            }
            _ => interval.clone(),
        };
        if victim.temp != interval.temp {
            if let Some(register) = self.reg_map.remove(&victim.temp) {
                self.reg_map.insert(interval.temp, register);
            }
        }
        self.stack_map.insert(victim.temp, self.next_stack_offset);
        self.next_stack_offset += 8;
    }
}
