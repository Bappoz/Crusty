//! Interpretador da TAC.
//!
//! Executa um programa sem montador nem sistema operacional: é o que roda no
//! playground (WebAssembly) e, nos testes, a segunda opinião sobre o código
//! nativo. A memória é um vetor de bytes com endereços a partir de [`BASE`]; os
//! acessos são conferidos, então um ponteiro nulo vira erro em vez de lixo.

use std::collections::{BTreeMap, HashMap};

use crate::codegen::inter::flow::{number_registers, VReg};
use crate::common::ast::expr::{BinOp, UnOp};
use crate::common::libc::{parse_format, Count, FormatPiece, FormatSpec};
use crate::common::utils::char_utils::c_bytes;
use crate::ir::eval::{self, FloatResult};
use crate::ir::tac::{ConstValue, LabelId, Operand, StaticRef, TacInstr, TacProgram, Ty};
use crate::ir::types::align_up;

/// Primeiro endereço válido. Tudo abaixo é a região do ponteiro nulo.
const BASE: u64 = 0x1000;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub steps: u64,
    pub stack: usize,
    pub heap: usize,
    pub output: usize,
    pub depth: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            steps: 500_000_000,
            stack: 1 << 20,
            heap: 64 << 20,
            output: 1 << 20,
            depth: 20_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Execution {
    pub output: Vec<u8>,
    /// Código de saída, ou a descrição da falha que parou o programa.
    pub result: Result<u8, String>,
    /// Instruções da TAC executadas.
    pub steps: u64,
}

/// Fonte de um valor, já resolvida.
#[derive(Debug, Clone, Copy)]
enum Src {
    Reg(usize),
    /// Padrão de bits: inteiro estendido, ou os bits do `f64`.
    Imm(u64),
    /// Deslocamento dentro do frame da função.
    Frame(u64),
}

#[derive(Debug, Clone)]
enum Code {
    IntOp(usize, BinOp, Src, Src, Ty),
    FloatOp(usize, BinOp, Src, Src, Ty),
    IntUn(usize, UnOp, Src, Ty),
    FloatNeg(usize, Src),
    Copy(usize, Src),
    Cast(usize, Src, Ty, Ty),
    Load(usize, Src, Ty),
    Store(Src, Src, Ty),
    CopyBlock(Src, Src, usize),
    Zero(Src, usize),
    Jump(usize),
    Branch(Src, usize, usize),
    Call(Option<usize>, usize, Vec<Src>),
    Library(Option<usize>, String, Vec<Src>, Vec<Ty>),
    Return(Option<Src>),
}

struct Function {
    code: Vec<Code>,
    registers: usize,
    params: Vec<usize>,
    frame: u64,
}

/// O que interrompe a execução: `exit` ou uma falha.
enum Stop {
    Exit(u8),
    Fault(String),
}

type Step<T = ()> = Result<T, Stop>;

fn fault<T>(message: impl Into<String>) -> Step<T> {
    Err(Stop::Fault(message.into()))
}

struct Frame {
    function: usize,
    pc: usize,
    registers: usize,
    base: u64,
    result: Option<usize>,
}

struct Machine {
    memory: Vec<u8>,
    stack_limit: u64,
    heap_start: u64,
    /// Blocos em uso, por endereço, com o tamanho.
    blocks: BTreeMap<u64, u64>,
    /// Blocos devolvidos, por tamanho.
    freed: BTreeMap<u64, Vec<u64>>,
    output: Vec<u8>,
    limits: Limits,
}

pub fn run(program: &TacProgram, limits: Limits) -> Execution {
    let mut steps = 0;
    let mut output = Vec::new();
    let result = match execute(program, limits, &mut steps, &mut output) {
        Ok(code) | Err(Stop::Exit(code)) => Ok(code),
        Err(Stop::Fault(message)) => Err(message),
    };
    Execution {
        output,
        result,
        steps,
    }
}

fn execute(
    program: &TacProgram,
    limits: Limits,
    steps: &mut u64,
    output: &mut Vec<u8>,
) -> Step<u8> {
    let mut image = Image::default();
    for global in &program.globals {
        let address = image.reserve(global.size.max(1) as usize, global.align.max(1));
        image.globals.insert(global.name.clone(), address);
        let start = (address - BASE) as usize;
        image.bytes[start..start + global.data.len()].copy_from_slice(&global.data);
    }
    // Só agora todo global tem endereço: preenche os ponteiros estáticos.
    for global in &program.globals {
        for (offset, target) in &global.refs {
            let value = match target {
                StaticRef::Global(name, add) => image.global(name)?.wrapping_add_signed(*add),
                StaticRef::String(text, add) => image.string(text).wrapping_add_signed(*add),
            };
            let at = (image.global(&global.name)? - BASE) as usize + offset;
            image.bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
        }
    }

    let index: HashMap<&str, usize> = program
        .functions
        .iter()
        .enumerate()
        .map(|(id, func)| (func.name.as_str(), id))
        .collect();
    let mut functions = Vec::with_capacity(program.functions.len());
    for func in &program.functions {
        functions.push(translate(func, &index, &mut image)?);
    }
    let Some(main) = index.get("main") else {
        return fault("o programa nao tem main");
    };

    let stack_base = align_up(image.bytes.len() as i64, 16) as usize;
    let stack_limit = BASE + (stack_base + limits.stack) as u64;
    let mut memory = image.bytes;
    memory.resize(stack_base + limits.stack, 0);
    let mut machine = Machine {
        memory,
        stack_limit,
        heap_start: stack_limit,
        blocks: BTreeMap::new(),
        freed: BTreeMap::new(),
        output: std::mem::take(output),
        limits,
    };
    let result = machine.interpret(&functions, *main, BASE + stack_base as u64, steps);
    *output = machine.output;
    result
}

/// Memória estática em construção.
#[derive(Default)]
struct Image {
    bytes: Vec<u8>,
    globals: HashMap<String, u64>,
    strings: HashMap<String, u64>,
}

impl Image {
    fn reserve(&mut self, size: usize, align: i64) -> u64 {
        let start = align_up(self.bytes.len() as i64, align) as usize;
        self.bytes.resize(start + size, 0);
        BASE + start as u64
    }

    fn global(&self, name: &str) -> Step<u64> {
        match self.globals.get(name) {
            Some(address) => Ok(*address),
            None => fault(format!("variavel global '{name}' desconhecida")),
        }
    }

    fn string(&mut self, text: &str) -> u64 {
        if let Some(address) = self.strings.get(text) {
            return *address;
        }
        let bytes = c_bytes(text);
        let address = self.reserve(bytes.len() + 1, 1);
        let start = (address - BASE) as usize;
        self.bytes[start..start + bytes.len()].copy_from_slice(&bytes);
        self.strings.insert(text.to_string(), address);
        address
    }
}

/// Troca nomes e rótulos por índices, para o laço principal não procurar nada.
fn translate(
    func: &crate::ir::tac::TacFunction,
    functions: &HashMap<&str, usize>,
    image: &mut Image,
) -> Step<Function> {
    let mut slots: HashMap<&str, u64> = HashMap::new();
    let mut frame = 0;
    for (name, slot) in &func.slots {
        frame = align_up(frame, slot.align.max(1));
        slots.insert(name, frame as u64);
        frame += slot.size;
    }

    let registers = number_registers(func);
    let reg = |operand: &Operand| VReg::of(operand).and_then(|r| registers.get(&r).copied());

    // Rótulos não geram código: cada um vale a posição da próxima instrução.
    let mut labels: HashMap<LabelId, usize> = HashMap::new();
    let mut position = 0;
    for instr in &func.instrs {
        match instr {
            TacInstr::Label(label) => {
                labels.insert(*label, position);
            }
            _ => position += 1,
        }
    }
    let target = |label: &LabelId| match labels.get(label) {
        Some(position) => Ok(*position),
        None => fault(format!("rotulo {label} nao existe")),
    };

    let mut source = |operand: &Operand| -> Step<Src> {
        Ok(match operand {
            Operand::Temp(_) | Operand::Var(_) => Src::Reg(reg(operand).unwrap_or(0)),
            Operand::Addr(name) => match slots.get(name.as_str()) {
                Some(offset) => Src::Frame(*offset),
                None => return fault(format!("variavel '{name}' sem espaco")),
            },
            Operand::Global(name) => Src::Imm(image.global(name)?),
            Operand::Const(ConstValue::Int(value)) => Src::Imm(*value as u64),
            Operand::Const(ConstValue::Double(value)) => Src::Imm(value.to_bits()),
            Operand::Const(ConstValue::String(text)) => Src::Imm(image.string(text)),
        })
    };
    let temp = |id: &crate::ir::tac::TempId| reg(&Operand::Temp(*id)).unwrap_or(0);

    let mut code = Vec::with_capacity(position + 1);
    for instr in &func.instrs {
        code.push(match instr {
            TacInstr::Label(_) => continue,
            TacInstr::BinOp {
                dst,
                op,
                lhs,
                rhs,
                ty,
            } => {
                let (dst, lhs, rhs) = (temp(dst), source(lhs)?, source(rhs)?);
                if ty.is_float() {
                    Code::FloatOp(dst, op.clone(), lhs, rhs, *ty)
                } else {
                    Code::IntOp(dst, op.clone(), lhs, rhs, *ty)
                }
            }
            TacInstr::UnOp { dst, src, ty, .. } if ty.is_float() => {
                Code::FloatNeg(temp(dst), source(src)?)
            }
            TacInstr::UnOp { dst, op, src, ty } => {
                Code::IntUn(temp(dst), op.clone(), source(src)?, *ty)
            }
            TacInstr::Copy { dst, src, .. } => Code::Copy(reg(dst).unwrap_or(0), source(src)?),
            TacInstr::Cast { dst, src, from, to } => {
                Code::Cast(temp(dst), source(src)?, *from, *to)
            }
            TacInstr::Load { dst, addr, ty } => Code::Load(temp(dst), source(addr)?, *ty),
            TacInstr::Store { addr, src, ty } => Code::Store(source(addr)?, source(src)?, *ty),
            TacInstr::CopyBlock { dst, src, size } => {
                Code::CopyBlock(source(dst)?, source(src)?, *size as usize)
            }
            TacInstr::ZeroBlock { addr, size } => Code::Zero(source(addr)?, *size as usize),
            TacInstr::Jump { label } => Code::Jump(target(label)?),
            TacInstr::CondJump {
                cond,
                then_label,
                else_label,
            } => Code::Branch(source(cond)?, target(then_label)?, target(else_label)?),
            TacInstr::Call {
                dst,
                fn_name,
                args,
                arg_tys,
                ..
            } => {
                let dst = dst.as_ref().map(temp);
                let args = args.iter().map(&mut source).collect::<Step<Vec<_>>>()?;
                match functions.get(fn_name.as_str()) {
                    Some(id) => Code::Call(dst, *id, args),
                    None => Code::Library(dst, fn_name.clone(), args, arg_tys.clone()),
                }
            }
            TacInstr::Return { val, .. } => {
                Code::Return(val.as_ref().map(&mut source).transpose()?)
            }
        });
    }
    // Um rótulo no fim da função aponta para cá.
    code.push(Code::Return(None));

    Ok(Function {
        code,
        registers: registers.len().max(1),
        params: func
            .params
            .iter()
            .map(|name| reg(&Operand::Var(name.clone())).unwrap_or(0))
            .collect(),
        frame: align_up(frame, 16) as u64,
    })
}

impl Machine {
    fn interpret(
        &mut self,
        functions: &[Function],
        main: usize,
        stack: u64,
        steps: &mut u64,
    ) -> Step<u8> {
        let mut registers = vec![0u64; functions[main].registers];
        let mut frames = vec![Frame {
            function: main,
            pc: 0,
            registers: 0,
            base: stack,
            result: None,
        }];
        let mut current = Frame {
            function: main,
            pc: 0,
            registers: 0,
            base: stack,
            result: None,
        };
        self.check_stack(stack + functions[main].frame)?;

        loop {
            if *steps >= self.limits.steps {
                return fault("limite de instrucoes atingido (laco infinito?)");
            }
            *steps += 1;
            let code = &functions[current.function].code[current.pc];
            current.pc += 1;
            let at = current.registers;
            macro_rules! get {
                ($src:expr) => {
                    match $src {
                        Src::Reg(id) => registers[at + id],
                        Src::Imm(bits) => *bits,
                        Src::Frame(offset) => current.base + offset,
                    }
                };
            }
            match code {
                Code::IntOp(dst, op, a, b, ty) => {
                    let (a, b) = (get!(a) as i64, get!(b) as i64);
                    let value = match eval::int_binop(op, *ty, a, b) {
                        Some(value) => value,
                        // x86-64 usa só os bits baixos da quantidade.
                        None if matches!(op, BinOp::Shl | BinOp::Shr) => {
                            let amount = b & (ty.size() * 8 - 1).max(31);
                            eval::int_binop(op, *ty, a, amount).unwrap_or(0)
                        }
                        None => return fault("divisao por zero ou com estouro"),
                    };
                    registers[at + dst] = value as u64;
                }
                Code::FloatOp(dst, op, a, b, ty) => {
                    let (a, b) = (f64::from_bits(get!(a)), f64::from_bits(get!(b)));
                    registers[at + dst] = match eval::float_binop(op, *ty, a, b) {
                        Some(FloatResult::Number(value)) => value.to_bits(),
                        Some(FloatResult::Truth(value)) => value as u64,
                        None => return fault("operacao invalida em ponto flutuante"),
                    };
                }
                Code::IntUn(dst, op, src, ty) => {
                    let value = eval::int_unop(op, *ty, get!(src) as i64).unwrap_or(0);
                    registers[at + dst] = value as u64;
                }
                Code::FloatNeg(dst, src) => {
                    registers[at + dst] = (-f64::from_bits(get!(src))).to_bits();
                }
                Code::Copy(dst, src) => registers[at + dst] = get!(src),
                Code::Cast(dst, src, from, to) => {
                    registers[at + dst] = cast(get!(src), *from, *to);
                }
                Code::Load(dst, address, ty) => {
                    let value = self.load(get!(address), *ty)?;
                    registers[at + dst] = value;
                }
                Code::Store(address, src, ty) => self.store(get!(address), get!(src), *ty)?,
                Code::CopyBlock(dst, src, size) => {
                    let to = self.range(get!(dst), *size)?;
                    let from = self.range(get!(src), *size)?;
                    self.memory.copy_within(from..from + size, to);
                }
                Code::Zero(address, size) => {
                    let start = self.range(get!(address), *size)?;
                    self.memory[start..start + size].fill(0);
                }
                Code::Jump(target) => current.pc = *target,
                Code::Branch(cond, then, other) => {
                    let taken = get!(cond) as u32 != 0;
                    current.pc = if taken { *then } else { *other };
                }
                Code::Call(dst, callee, args) => {
                    if frames.len() >= self.limits.depth {
                        return fault("recursao profunda demais");
                    }
                    let callee_id = *callee;
                    let callee = &functions[callee_id];
                    let base = current.base + functions[current.function].frame;
                    self.check_stack(base + callee.frame)?;
                    let first = registers.len();
                    registers.resize(first + callee.registers, 0);
                    for (param, arg) in callee.params.iter().zip(args) {
                        registers[first + param] = get!(arg);
                    }
                    let caller = std::mem::replace(
                        &mut current,
                        Frame {
                            function: callee_id,
                            pc: 0,
                            registers: first,
                            base,
                            result: *dst,
                        },
                    );
                    frames.push(caller);
                }
                Code::Library(dst, name, args, tys) => {
                    let args: Vec<u64> = args.iter().map(|arg| get!(arg)).collect();
                    let value = self.library(name, &args, tys)?;
                    if let Some(dst) = dst {
                        registers[at + dst] = value;
                    }
                }
                Code::Return(value) => {
                    let value = value.as_ref().map(|src| get!(src));
                    registers.truncate(at);
                    let result = current.result;
                    match frames.pop() {
                        Some(caller) if !frames.is_empty() => {
                            current = caller;
                            if let Some(dst) = result {
                                registers[current.registers + dst] = value.unwrap_or(0);
                            }
                        }
                        _ => return Ok(value.unwrap_or(0) as u8),
                    }
                }
            }
        }
    }

    fn check_stack(&self, top: u64) -> Step {
        if top > self.stack_limit {
            return fault("a pilha acabou (recursao sem fim?)");
        }
        Ok(())
    }

    // ── Memória ─────────────────────────────────────────────────────────────

    /// Posição em `memory` de `size` bytes a partir de `address`.
    fn range(&self, address: u64, size: usize) -> Step<usize> {
        if address < BASE {
            return fault(if address == 0 {
                "acesso a um ponteiro nulo".to_string()
            } else {
                format!("acesso ao endereco invalido {address:#x}")
            });
        }
        let start = (address - BASE) as usize;
        if start
            .checked_add(size)
            .is_none_or(|end| end > self.memory.len())
        {
            return fault(format!("acesso fora da memoria do programa ({address:#x})"));
        }
        Ok(start)
    }

    fn load(&self, address: u64, ty: Ty) -> Step<u64> {
        let size = ty.size() as usize;
        let start = self.range(address, size)?;
        let mut bytes = [0; 8];
        bytes[..size].copy_from_slice(&self.memory[start..start + size]);
        let bits = u64::from_le_bytes(bytes);
        Ok(match ty {
            Ty::F32 => (f32::from_bits(bits as u32) as f64).to_bits(),
            Ty::F64 => bits,
            _ => ty.wrap(bits as i64) as u64,
        })
    }

    fn store(&mut self, address: u64, value: u64, ty: Ty) -> Step {
        let bits = if ty == Ty::F32 {
            (f64::from_bits(value) as f32).to_bits() as u64
        } else {
            value
        };
        let size = ty.size() as usize;
        let start = self.range(address, size)?;
        self.memory[start..start + size].copy_from_slice(&bits.to_le_bytes()[..size]);
        Ok(())
    }

    fn c_string(&self, address: u64) -> Step<Vec<u8>> {
        let start = self.range(address, 1)?;
        match self.memory[start..].iter().position(|byte| *byte == 0) {
            Some(length) => Ok(self.memory[start..start + length].to_vec()),
            None => fault("string sem terminador"),
        }
    }

    fn write_bytes(&mut self, address: u64, bytes: &[u8]) -> Step {
        let start = self.range(address, bytes.len())?;
        self.memory[start..start + bytes.len()].copy_from_slice(bytes);
        Ok(())
    }

    fn allocate(&mut self, size: u64) -> u64 {
        let Some(size) = size.max(1).checked_next_multiple_of(16) else {
            return 0;
        };
        // Reaproveita o menor bloco devolvido em que o pedido cabe.
        let reused = self.freed.range(size..).next().map(|(size, _)| *size);
        if let Some(found) = reused {
            let address = self.freed.get_mut(&found).and_then(Vec::pop);
            if self.freed.get(&found).is_some_and(Vec::is_empty) {
                self.freed.remove(&found);
            }
            if let Some(address) = address {
                self.blocks.insert(address, found);
                return address;
            }
        }
        let address = BASE + self.memory.len() as u64;
        let used = address - self.heap_start;
        if used.saturating_add(size) > self.limits.heap as u64 {
            return 0;
        }
        self.memory.resize(self.memory.len() + size as usize, 0);
        self.blocks.insert(address, size);
        address
    }

    fn release(&mut self, address: u64) -> Step {
        if address == 0 {
            return Ok(());
        }
        match self.blocks.remove(&address) {
            Some(size) => {
                self.freed.entry(size).or_default().push(address);
                Ok(())
            }
            None => fault("free de um ponteiro que nao veio de malloc, ou ja liberado"),
        }
    }

    // ── Biblioteca ──────────────────────────────────────────────────────────

    fn print(&mut self, bytes: &[u8]) -> Step {
        let room = self.limits.output.saturating_sub(self.output.len());
        self.output
            .extend_from_slice(&bytes[..bytes.len().min(room)]);
        if bytes.len() > room {
            return fault("saida longa demais");
        }
        Ok(())
    }

    fn library(&mut self, name: &str, args: &[u64], tys: &[Ty]) -> Step<u64> {
        let arg = |index: usize| args.get(index).copied().unwrap_or(0);
        let float = |index: usize| f64::from_bits(arg(index));
        let int = |value: i32| value as i64 as u64;
        let math = |value: f64| Ok(value.to_bits());
        match name {
            "printf" => {
                let format = self.c_string(arg(0))?;
                let text = self.format(&format, &args[1..], &tys[1..])?;
                self.print(&text)?;
                Ok(text.len() as u64)
            }
            "puts" => {
                let mut text = self.c_string(arg(0))?;
                text.push(b'\n');
                self.print(&text)?;
                Ok(text.len() as u64)
            }
            "putchar" => {
                let byte = arg(0) as u8;
                self.print(&[byte])?;
                Ok(byte as u64)
            }
            "exit" => Err(Stop::Exit(arg(0) as u8)),
            "abs" => Ok(int((arg(0) as i32).wrapping_abs())),
            "labs" => Ok((arg(0) as i64).wrapping_abs() as u64),
            "atoi" => {
                let text = self.c_string(arg(0))?;
                let text = String::from_utf8_lossy(&text);
                let text = text.trim_start();
                let digits = text
                    .char_indices()
                    .find(|(i, c)| !(c.is_ascii_digit() || *i == 0 && matches!(c, '-' | '+')))
                    .map_or(text.len(), |(i, _)| i);
                Ok(text[..digits].parse::<i64>().map_or(0, |v| int(v as i32)))
            }

            "malloc" => Ok(self.allocate(arg(0))),
            "calloc" => {
                let Some(size) = arg(0).checked_mul(arg(1)) else {
                    return Ok(0);
                };
                let address = self.allocate(size);
                if address != 0 {
                    let start = self.range(address, size as usize)?;
                    self.memory[start..start + size as usize].fill(0);
                }
                Ok(address)
            }
            "realloc" => {
                let old = arg(0);
                let Some(kept) = (if old == 0 {
                    Some(0)
                } else {
                    self.blocks.get(&old).copied()
                }) else {
                    return fault("realloc de um ponteiro que nao veio de malloc");
                };
                let address = self.allocate(arg(1));
                if address != 0 {
                    let size = kept.min(arg(1)) as usize;
                    if size > 0 {
                        let (from, to) = (self.range(old, size)?, self.range(address, size)?);
                        self.memory.copy_within(from..from + size, to);
                    }
                    self.release(old)?;
                }
                Ok(address)
            }
            "free" => self.release(arg(0)).map(|_| 0),

            "strlen" => Ok(self.c_string(arg(0))?.len() as u64),
            "strcmp" | "strncmp" => {
                let mut a = self.c_string(arg(0))?;
                let mut b = self.c_string(arg(1))?;
                if name == "strncmp" {
                    a.truncate(arg(2) as usize);
                    b.truncate(arg(2) as usize);
                }
                Ok(int(a.cmp(&b) as i32))
            }
            "strcpy" | "strcat" => {
                let mut text = self.c_string(arg(1))?;
                text.push(0);
                let skip = if name == "strcat" {
                    self.c_string(arg(0))?.len() as u64
                } else {
                    0
                };
                self.write_bytes(arg(0) + skip, &text)?;
                Ok(arg(0))
            }
            "strncpy" => {
                let size = arg(2) as usize;
                self.range(arg(0), size)?;
                let mut text = self.c_string(arg(1))?;
                text.resize(size, 0);
                self.write_bytes(arg(0), &text)?;
                Ok(arg(0))
            }
            "memset" => {
                let size = arg(2) as usize;
                let start = self.range(arg(0), size)?;
                self.memory[start..start + size].fill(arg(1) as u8);
                Ok(arg(0))
            }
            "memcpy" | "memmove" => {
                let size = arg(2) as usize;
                let (to, from) = (self.range(arg(0), size)?, self.range(arg(1), size)?);
                self.memory.copy_within(from..from + size, to);
                Ok(arg(0))
            }
            "memcmp" => {
                let size = arg(2) as usize;
                let (a, b) = (self.range(arg(0), size)?, self.range(arg(1), size)?);
                let order = self.memory[a..a + size].cmp(&self.memory[b..b + size]);
                Ok(int(order as i32))
            }

            "sqrt" => math(float(0).sqrt()),
            "fabs" => math(float(0).abs()),
            "floor" => math(float(0).floor()),
            "ceil" => math(float(0).ceil()),
            "sin" => math(float(0).sin()),
            "cos" => math(float(0).cos()),
            "tan" => math(float(0).tan()),
            "atan" => math(float(0).atan()),
            "exp" => math(float(0).exp()),
            "log" => math(float(0).ln()),
            "pow" => math(float(0).powf(float(1))),
            "fmod" => math(float(0) % float(1)),
            "atan2" => math(float(0).atan2(float(1))),
            _ => fault(format!("a funcao '{name}' nao existe aqui")),
        }
    }

    fn format(&self, format: &[u8], args: &[u64], tys: &[Ty]) -> Step<Vec<u8>> {
        let pieces = match parse_format(format) {
            Ok(pieces) => pieces,
            Err(conversion) => return fault(format!("conversao %{conversion} desconhecida")),
        };
        let mut args = args.iter().copied().zip(tys.iter().copied());
        let mut next = || match args.next() {
            Some(arg) => Ok(arg),
            None => fault("printf com menos argumentos do que o formato pede"),
        };
        let mut out = Vec::new();
        for piece in pieces {
            let mut spec = match piece {
                FormatPiece::Text(text) => {
                    out.extend(text);
                    continue;
                }
                FormatPiece::Spec(spec) => spec,
            };
            if spec.width == Count::Argument {
                let width = next()?.0 as i32;
                spec.minus |= width < 0;
                spec.width = Count::Fixed(width.unsigned_abs().min(1 << 16) as usize);
            }
            if spec.precision == Count::Argument {
                let precision = next()?.0 as i32;
                spec.precision = match usize::try_from(precision) {
                    Ok(precision) => Count::Fixed(precision.min(1 << 16)),
                    Err(_) => Count::None,
                };
            }
            let (value, ty) = next()?;
            let float = b"fFeEgG".contains(&spec.conversion);
            if float != ty.is_float() {
                return fault("printf: o argumento nao combina com a conversao");
            }
            let text = match spec.conversion {
                b's' => {
                    let mut text = self.c_string(value)?;
                    if let Count::Fixed(limit) = spec.precision {
                        text.truncate(limit);
                    }
                    pad(&spec, Vec::new(), text, false)
                }
                b'c' => pad(&spec, Vec::new(), vec![value as u8], false),
                b'p' if value == 0 => pad(&spec, Vec::new(), b"(nil)".to_vec(), false),
                b'p' => pad(&spec, b"0x".to_vec(), format!("{value:x}").into(), false),
                _ if float => format_float(&spec, f64::from_bits(value)),
                _ => format_int(&spec, value),
            };
            out.extend(text);
        }
        Ok(out)
    }
}

fn cast(bits: u64, from: Ty, to: Ty) -> u64 {
    match (from.is_float(), to.is_float()) {
        (true, true) if to == Ty::F32 => (f64::from_bits(bits) as f32 as f64).to_bits(),
        (true, true) => bits,
        (false, true) => eval::int_to_float(bits as i64, from, to).to_bits(),
        (false, false) => to.wrap(bits as i64) as u64,
        (true, false) => match eval::float_to_int(f64::from_bits(bits), to) {
            Some(value) => value as u64,
            // Fora da faixa: o mesmo "inteiro indefinido" do `cvttsd2si`.
            None if to.size() == 8 || to == Ty::U32 => to.wrap(i64::MIN) as u64,
            None => to.wrap(i32::MIN as i64) as u64,
        },
    }
}

// ── printf ──────────────────────────────────────────────────────────────────

/// Completa até a largura: espaços fora, ou zeros entre o sinal e os dígitos.
fn pad(spec: &FormatSpec, sign: Vec<u8>, body: Vec<u8>, zeros_allowed: bool) -> Vec<u8> {
    let width = match spec.width {
        Count::Fixed(width) => width,
        _ => 0,
    };
    let missing = width.saturating_sub(sign.len() + body.len());
    let mut out = Vec::with_capacity(width.max(sign.len() + body.len()));
    if !spec.minus && !(spec.zero && zeros_allowed) {
        out.resize(missing, b' ');
    }
    out.extend(sign);
    if !spec.minus && spec.zero && zeros_allowed {
        out.resize(out.len() + missing, b'0');
    }
    out.extend(body);
    if spec.minus {
        out.resize(out.len() + missing, b' ');
    }
    out
}

fn sign_of(spec: &FormatSpec, negative: bool) -> Vec<u8> {
    match (negative, spec.plus, spec.space) {
        (true, ..) => b"-".to_vec(),
        (_, true, _) => b"+".to_vec(),
        (_, _, true) => b" ".to_vec(),
        _ => Vec::new(),
    }
}

fn format_int(spec: &FormatSpec, value: u64) -> Vec<u8> {
    let signed = matches!(spec.conversion, b'd' | b'i');
    let ty = match (spec.length, signed) {
        (..=-2, true) => Ty::I8,
        (..=-2, false) => Ty::U8,
        (-1, true) => Ty::I16,
        (-1, false) => Ty::U16,
        (0, true) => Ty::I32,
        (0, false) => Ty::U32,
        _ => Ty::I64,
    };
    let value = ty.wrap(value as i64);
    let (magnitude, mut prefix) = if signed {
        (value.unsigned_abs(), sign_of(spec, value < 0))
    } else {
        (value as u64, Vec::new())
    };
    let mut digits = match spec.conversion {
        b'x' => format!("{magnitude:x}"),
        b'X' => format!("{magnitude:X}"),
        b'o' => format!("{magnitude:o}"),
        _ => magnitude.to_string(),
    };
    if let Count::Fixed(precision) = spec.precision {
        if precision == 0 && magnitude == 0 {
            digits.clear();
        }
        digits = format!("{digits:0>precision$}");
    }
    if spec.alt && magnitude != 0 {
        match spec.conversion {
            b'x' => prefix = b"0x".to_vec(),
            b'X' => prefix = b"0X".to_vec(),
            b'o' if !digits.starts_with('0') => digits.insert(0, '0'),
            _ => {}
        }
    }
    pad(spec, prefix, digits.into(), spec.precision == Count::None)
}

fn format_float(spec: &FormatSpec, value: f64) -> Vec<u8> {
    let sign = sign_of(spec, value.is_sign_negative());
    let upper = spec.conversion.is_ascii_uppercase();
    let magnitude = value.abs();
    if !magnitude.is_finite() {
        let text = if magnitude.is_nan() { "nan" } else { "inf" };
        let text = if upper {
            text.to_uppercase()
        } else {
            text.to_string()
        };
        return pad(spec, sign, text.into(), false);
    }
    let precision = match spec.precision {
        Count::Fixed(precision) => precision,
        _ => 6,
    };
    let mut text = match spec.conversion.to_ascii_lowercase() {
        b'f' => format!("{magnitude:.precision$}"),
        b'e' => exponential(magnitude, precision),
        _ => {
            // %g: escolhe a notação pelo expoente que o valor tem já arredondado.
            let significant = precision.max(1);
            let probe = exponential(magnitude, significant - 1);
            let exponent: i32 = probe
                .split_once('e')
                .and_then(|(_, e)| e.parse().ok())
                .unwrap_or(0);
            let scientific = exponent < -4 || exponent >= significant as i32;
            let text = if scientific {
                probe
            } else {
                let decimals = (significant as i32 - 1 - exponent) as usize;
                format!("{magnitude:.decimals$}")
            };
            if spec.alt {
                text
            } else {
                trim_zeros(&text)
            }
        }
    };
    if spec.alt && !text.contains('.') {
        let at = text.find('e').unwrap_or(text.len());
        text.insert(at, '.');
    }
    if upper {
        text = text.to_uppercase();
    }
    pad(spec, sign, text.into(), true)
}

/// Notação científica como em C: expoente com sinal e ao menos dois dígitos.
fn exponential(value: f64, precision: usize) -> String {
    let text = format!("{value:.precision$e}");
    let (mantissa, exponent) = text.split_once('e').unwrap_or((&text, "0"));
    let (sign, digits) = match exponent.strip_prefix('-') {
        Some(digits) => ('-', digits),
        None => ('+', exponent),
    };
    format!("{mantissa}e{sign}{digits:0>2}")
}

fn trim_zeros(text: &str) -> String {
    let (mantissa, exponent) = match text.find('e') {
        Some(at) => text.split_at(at),
        None => (text, ""),
    };
    let mantissa = if mantissa.contains('.') {
        mantissa.trim_end_matches('0').trim_end_matches('.')
    } else {
        mantissa
    };
    format!("{mantissa}{exponent}")
}
