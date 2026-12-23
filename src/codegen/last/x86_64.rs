//! Seleção de instruções x86-64 (sintaxe AT&T, System V ABI) a partir da TAC.
//!
//! Convenção interna: um valor de até 32 bits ocupa os 32 bits baixos do seu
//! lugar, já estendido se for menor que isso, e os 32 altos são lixo. Só uma
//! conversão explícita para 64 bits os preenche.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;

use crate::codegen::last::abi::{stack_arg_offset, ARG_REGISTERS, MAX_REG_ARGS};
use crate::codegen::last::frame::{Frame, Location};
use crate::codegen::last::peephole::PeepholePass;
use crate::codegen::reg_alloc::Register;
use crate::common::ast::expr::{BinOp, UnOp};
use crate::common::errors::types::CodegenError;
use crate::common::utils::char_utils::c_bytes;
use crate::ir::eval::is_comparison;
use crate::ir::tac::{
    ConstValue, LabelId, Operand, StaticRef, TacFunction, TacGlobal, TacInstr, TacProgram, Ty,
};
use crate::ir::types::codegen_error;

type EmitResult<T = ()> = Result<T, CodegenError>;

const MAX_FLOAT_ARGS: usize = 8;
/// Até aqui, copiar ou zerar um bloco sai mais barato com `mov` do que com `rep`.
const INLINE_BLOCK: i64 = 64;

/// Emite o programa com todos os valores na pilha (`-O0`).
pub fn emit_program(program: &TacProgram) -> EmitResult<String> {
    emit(program, false)
}

/// Emite o programa usando o alocador de registradores (`-O1` em diante).
pub fn emit_program_with_registers(program: &TacProgram) -> EmitResult<String> {
    emit(program, true)
}

fn emit(program: &TacProgram, registers: bool) -> EmitResult<String> {
    let mut module = Module {
        defined: program.functions.iter().map(|f| f.name.as_str()).collect(),
        strings: Interned::default(),
        floats: Interned::default(),
    };

    let mut text = String::from("    .text\n");
    for func in &program.functions {
        let mut emitter = FunctionEmitter {
            module: &mut module,
            func,
            frame: Frame::build(func, registers),
            lines: Vec::new(),
        };
        emitter.function()?;
        let mut lines = emitter.lines;
        PeepholePass::new().run(&mut lines);
        text.push('\n');
        for line in lines {
            text.push_str(&line);
            text.push('\n');
        }
    }

    let mut data = String::new();
    for global in &program.globals {
        emit_global(&mut data, global, &mut module);
    }

    let mut out = text;
    if !data.is_empty() {
        let _ = write!(out, "\n    .data\n{data}");
    }
    if !module.strings.order.is_empty() || !module.floats.order.is_empty() {
        out.push_str("\n    .section .rodata\n");
        for (id, bits) in module.floats.order.iter().enumerate() {
            let _ = writeln!(out, "    .align 16\n.LF{id}:\n    .quad {bits:#x}, 0");
        }
        for (id, string) in module.strings.order.iter().enumerate() {
            let _ = writeln!(out, ".LS{id}:\n    .string \"{}\"", escape(string));
        }
    }
    out.push_str("\n    .section .note.GNU-stack,\"\",@progbits\n");
    Ok(out)
}

fn emit_global(out: &mut String, global: &TacGlobal, module: &mut Module) {
    // Um `static` local tem ponto no nome e não é visível de fora.
    if !global.name.contains('.') {
        let _ = writeln!(out, "    .globl {}", global.name);
    }
    let _ = writeln!(out, "    .align {}\n{}:", global.align.max(1), global.name);
    if global.data.is_empty() {
        let _ = writeln!(out, "    .zero {}", global.size.max(1));
        return;
    }
    let mut at = 0;
    while at < global.data.len() {
        if let Some((_, target)) = global.refs.iter().find(|(offset, _)| *offset == at) {
            let (symbol, offset) = match target {
                StaticRef::Global(name, offset) => (name.clone(), offset),
                StaticRef::String(text, offset) => {
                    (format!(".LS{}", module.strings.id(text.clone())), offset)
                }
            };
            let _ = writeln!(out, "    .quad {symbol}+{offset}");
            at += 8;
            continue;
        }
        let limit = global.refs.iter().map(|(offset, _)| *offset);
        let limit = limit.filter(|offset| *offset > at).min();
        let end = (at + 16).min(limit.unwrap_or(global.data.len()));
        let bytes: Vec<String> = global.data[at..end.min(global.data.len())]
            .iter()
            .map(u8::to_string)
            .collect();
        let _ = writeln!(out, "    .byte {}", bytes.join(","));
        at = end;
    }
}

fn escape(text: &str) -> String {
    let mut out = String::new();
    for byte in c_bytes(text) {
        match byte {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            b' '..=b'~' => out.push(byte as char),
            _ => {
                let _ = write!(out, "\\{byte:03o}");
            }
        }
    }
    out
}

/// Constantes compartilhadas por todas as funções, numeradas na ordem de uso.
struct Interned<T> {
    ids: HashMap<T, usize>,
    order: Vec<T>,
}

impl<T> Default for Interned<T> {
    fn default() -> Self {
        Interned {
            ids: HashMap::new(),
            order: Vec::new(),
        }
    }
}

impl<T: Clone + Eq + std::hash::Hash> Interned<T> {
    fn id(&mut self, value: T) -> usize {
        if let Some(id) = self.ids.get(&value) {
            return *id;
        }
        let id = self.order.len();
        self.ids.insert(value.clone(), id);
        self.order.push(value);
        id
    }
}

struct Module<'a> {
    defined: HashSet<&'a str>,
    strings: Interned<String>,
    floats: Interned<u64>,
}

struct FunctionEmitter<'a, 'm> {
    module: &'m mut Module<'a>,
    func: &'a TacFunction,
    frame: Frame,
    lines: Vec<String>,
}

fn suffix(size: i64) -> char {
    match size {
        1 => 'b',
        2 => 'w',
        4 => 'l',
        _ => 'q',
    }
}

/// `movsd`, `addss`...: sufixo das instruções de ponto flutuante.
fn float_suffix(ty: Ty) -> &'static str {
    if ty == Ty::F32 {
        "ss"
    } else {
        "sd"
    }
}

/// Condição do `jcc`/`setcc` para uma comparação de inteiros.
fn condition(op: &BinOp, signed: bool) -> &'static str {
    match (op, signed) {
        (BinOp::Eq, _) => "e",
        (BinOp::Neq, _) => "ne",
        (BinOp::Less, true) => "l",
        (BinOp::Less, false) => "b",
        (BinOp::Greater, true) => "g",
        (BinOp::Greater, false) => "a",
        (BinOp::Leq, true) => "le",
        (BinOp::Leq, false) => "be",
        (_, true) => "ge",
        (_, false) => "ae",
    }
}

fn negate(condition: &str) -> &'static str {
    match condition {
        "e" => "ne",
        "ne" => "e",
        "l" => "ge",
        "ge" => "l",
        "g" => "le",
        "le" => "g",
        "b" => "ae",
        "ae" => "b",
        "a" => "be",
        _ => "a",
    }
}

impl FunctionEmitter<'_, '_> {
    fn line(&mut self, text: impl AsRef<str>) {
        self.lines.push(format!("    {}", text.as_ref()));
    }

    fn label(&self, label: LabelId) -> String {
        format!(".L_{}_{label}", self.func.name)
    }

    // ── Operandos ───────────────────────────────────────────────────────────

    /// Texto de um inteiro que pode ser usado direto como fonte: registrador,
    /// memória do frame ou imediato de 32 bits.
    fn int_source(&self, operand: &Operand, size: i64) -> Option<String> {
        match operand {
            Operand::Const(ConstValue::Int(value)) => {
                let value = if size == 4 {
                    *value as i32 as i64
                } else {
                    *value
                };
                i32::try_from(value).ok().map(|value| format!("${value}"))
            }
            Operand::Temp(_) | Operand::Var(_) => match self.frame.location(operand)? {
                Location::Int(register) => Some(register.name(size).to_string()),
                Location::Stack(offset) => Some(format!("{offset}(%rbp)")),
                Location::Float(_) => None,
            },
            _ => None,
        }
    }

    fn int_register(&self, operand: &Operand) -> Option<Register> {
        match self.frame.location(operand) {
            Some(Location::Int(register)) => Some(register),
            _ => None,
        }
    }

    /// Endereço de um objeto com nome, no formato de operando de memória.
    fn named_address(&mut self, operand: &Operand) -> EmitResult<Option<String>> {
        Ok(match operand {
            Operand::Addr(name) => {
                let offset = self.frame.slot(name).ok_or_else(|| {
                    codegen_error(format!("variavel '{name}' sem espaco no frame"), "frame")
                })?;
                Some(format!("{offset}(%rbp)"))
            }
            Operand::Global(name) => Some(format!("{name}(%rip)")),
            Operand::Const(ConstValue::String(text)) => {
                Some(format!(".LS{}(%rip)", self.module.strings.id(text.clone())))
            }
            _ => None,
        })
    }

    fn load_int(&mut self, operand: &Operand, to: Register, size: i64) -> EmitResult {
        if let Some(address) = self.named_address(operand)? {
            self.line(format!("leaq {address}, {}", to.name(8)));
            return Ok(());
        }
        if let Operand::Const(ConstValue::Int(0)) = operand {
            self.line(format!("xorl {0}, {0}", to.name(4)));
            return Ok(());
        }
        if let Some(source) = self.int_source(operand, size) {
            if source != to.name(size) {
                self.line(format!("mov{} {source}, {}", suffix(size), to.name(size)));
            }
            return Ok(());
        }
        match operand {
            Operand::Const(ConstValue::Int(value)) => {
                self.line(format!("movabsq ${value}, {}", to.name(8)));
                Ok(())
            }
            _ => Err(codegen_error(format!("{operand} nao e um inteiro"), "mov")),
        }
    }

    fn store_int(&mut self, from: Register, dst: &Operand, size: i64) -> EmitResult {
        match self.frame.location(dst) {
            Some(Location::Int(register)) if register == from => {}
            Some(Location::Int(register)) => self.line(format!(
                "mov{} {}, {}",
                suffix(size),
                from.name(size),
                register.name(size)
            )),
            Some(Location::Stack(offset)) => {
                self.line(format!(
                    "mov{} {}, {offset}(%rbp)",
                    suffix(size),
                    from.name(size)
                ));
            }
            _ => {
                return Err(codegen_error(
                    format!("{dst} sem lugar para inteiro"),
                    "mov",
                ))
            }
        }
        Ok(())
    }

    /// Texto de um valor de ponto flutuante usável como fonte.
    fn float_source(&mut self, operand: &Operand, ty: Ty) -> EmitResult<String> {
        if let Operand::Const(ConstValue::Double(value)) = operand {
            let bits = if ty == Ty::F32 {
                (*value as f32).to_bits() as u64
            } else {
                value.to_bits()
            };
            return Ok(format!(".LF{}(%rip)", self.module.floats.id(bits)));
        }
        match self.frame.location(operand) {
            Some(Location::Float(xmm)) => Ok(format!("%xmm{xmm}")),
            Some(Location::Stack(offset)) => Ok(format!("{offset}(%rbp)")),
            _ => Err(codegen_error(
                format!("{operand} nao e ponto flutuante"),
                "movsd",
            )),
        }
    }

    fn load_float(&mut self, operand: &Operand, xmm: u8, ty: Ty) -> EmitResult {
        let source = self.float_source(operand, ty)?;
        if source != format!("%xmm{xmm}") {
            self.line(format!("mov{} {source}, %xmm{xmm}", float_suffix(ty)));
        }
        Ok(())
    }

    fn store_float(&mut self, xmm: u8, dst: &Operand, ty: Ty) -> EmitResult {
        let target = match self.frame.location(dst) {
            Some(Location::Float(to)) if to == xmm => return Ok(()),
            Some(Location::Float(to)) => format!("%xmm{to}"),
            Some(Location::Stack(offset)) => format!("{offset}(%rbp)"),
            _ => {
                return Err(codegen_error(
                    format!("{dst} sem lugar para ponto flutuante"),
                    "movsd",
                ))
            }
        };
        self.line(format!("mov{} %xmm{xmm}, {target}", float_suffix(ty)));
        Ok(())
    }

    fn float_target(&self, dst: &Operand) -> u8 {
        match self.frame.location(dst) {
            Some(Location::Float(xmm)) => xmm,
            _ => 0,
        }
    }

    /// Operando de memória para `[address]`, usando `scratch` se o ponteiro
    /// estiver na pilha.
    fn memory(&mut self, address: &Operand, scratch: Register) -> EmitResult<String> {
        if let Some(named) = self.named_address(address)? {
            return Ok(named);
        }
        if let Some(register) = self.int_register(address) {
            return Ok(format!("({})", register.name(8)));
        }
        self.load_int(address, scratch, 8)?;
        Ok(format!("({})", scratch.name(8)))
    }

    // ── Função ──────────────────────────────────────────────────────────────

    fn function(&mut self) -> EmitResult {
        let name = &self.func.name;
        self.lines.push(format!("    .globl {name}"));
        self.lines.push(format!("{name}:"));
        self.line("pushq %rbp");
        self.line("movq %rsp, %rbp");
        if self.frame.size > 0 {
            self.line(format!("subq ${}, %rsp", self.frame.size));
        }
        for (register, offset) in self.frame.saved.clone() {
            self.line(format!("movq {}, {offset}(%rbp)", register.name(8)));
        }
        self.receive_params()?;

        let uses = self.count_uses();
        let func = self.func;
        let mut at = 0;
        while at < func.instrs.len() {
            let instr = &func.instrs[at];
            let next = func.instrs.get(at + 1);
            if let (
                TacInstr::BinOp {
                    dst,
                    op,
                    lhs,
                    rhs,
                    ty,
                },
                Some(TacInstr::CondJump {
                    cond,
                    then_label,
                    else_label,
                }),
            ) = (instr, next)
            {
                // Comparação que só alimenta este desvio: dispensa o 0/1.
                if is_comparison(op) && *cond == Operand::Temp(*dst) && uses.get(&dst.0) == Some(&1)
                {
                    let following = func.instrs.get(at + 2);
                    self.compare_and_branch(
                        op,
                        lhs,
                        rhs,
                        *ty,
                        *then_label,
                        *else_label,
                        following,
                    )?;
                    at += 2;
                    continue;
                }
            }
            self.instr(instr, next)?;
            at += 1;
        }
        if !func.instrs.last().is_some_and(TacInstr::is_terminator) {
            self.epilogue();
        }
        Ok(())
    }

    fn count_uses(&self) -> HashMap<u32, usize> {
        let mut uses = HashMap::new();
        for operand in self.func.instrs.iter().flat_map(TacInstr::uses) {
            if let Operand::Temp(id) = operand {
                *uses.entry(id.0).or_insert(0) += 1;
            }
        }
        uses
    }

    fn receive_params(&mut self) -> EmitResult {
        let (mut ints, mut floats, mut on_stack) = (0, 0, 0);
        for (name, ty) in self.func.params.iter().zip(&self.func.param_tys) {
            let param = Operand::Var(name.clone());
            let in_register = if ty.is_float() {
                floats += 1;
                floats <= MAX_FLOAT_ARGS
            } else {
                ints += 1;
                ints <= MAX_REG_ARGS
            };
            if !in_register {
                let offset = stack_arg_offset(MAX_REG_ARGS + on_stack);
                on_stack += 1;
                if ty.is_float() {
                    self.line(format!("mov{} {offset}(%rbp), %xmm0", float_suffix(*ty)));
                    // `%xmm0` já foi guardado: este é, no mínimo, o nono float.
                    self.store_float(0, &param, *ty)?;
                } else {
                    self.line(format!("movq {offset}(%rbp), %rax"));
                    self.store_int(Register::Rax, &param, ty.size().max(4))?;
                }
            } else if ty.is_float() {
                self.store_float(floats as u8 - 1, &param, *ty)?;
            } else {
                self.store_int(ARG_REGISTERS[ints - 1], &param, ty.size().max(4))?;
            }
        }
        Ok(())
    }

    fn epilogue(&mut self) {
        for (register, offset) in self.frame.saved.clone() {
            self.line(format!("movq {offset}(%rbp), {}", register.name(8)));
        }
        self.line("leave");
        self.line("ret");
    }

    // ── Instruções ──────────────────────────────────────────────────────────

    fn instr(&mut self, instr: &TacInstr, next: Option<&TacInstr>) -> EmitResult {
        match instr {
            TacInstr::Label(label) => {
                let label = self.label(*label);
                self.lines.push(format!("{label}:"));
            }
            TacInstr::Jump { label } => {
                let label = self.label(*label);
                self.line(format!("jmp {label}"));
            }
            TacInstr::CondJump {
                cond,
                then_label,
                else_label,
            } => {
                match self.int_register(cond) {
                    Some(register) => self.line(format!("testl {0}, {0}", register.name(4))),
                    None => {
                        self.load_int(cond, Register::Rax, 4)?;
                        self.line("testl %eax, %eax");
                    }
                }
                self.branch("ne", *then_label, *else_label, next);
            }
            TacInstr::BinOp {
                dst,
                op,
                lhs,
                rhs,
                ty,
            } => {
                let dst = Operand::Temp(*dst);
                if is_comparison(op) {
                    self.compare_to_value(&dst, op, lhs, rhs, *ty)?;
                } else if ty.is_float() {
                    self.float_binop(&dst, op, lhs, rhs, *ty)?;
                } else {
                    self.int_binop(&dst, op, lhs, rhs, *ty)?;
                }
            }
            TacInstr::UnOp { dst, op, src, ty } => {
                self.unop(&Operand::Temp(*dst), op, src, *ty)?;
            }
            TacInstr::Copy { dst, src, ty } if ty.is_float() => {
                let target = self.float_target(dst);
                self.load_float(src, target, *ty)?;
                self.store_float(target, dst, *ty)?;
            }
            TacInstr::Copy { dst, src, ty } => {
                let size = ty.size().max(4);
                let source = self.int_register(src);
                match (self.int_register(dst), source) {
                    (None, Some(from)) => self.store_int(from, dst, size)?,
                    (to, _) => {
                        let to = to.unwrap_or(Register::Rax);
                        self.load_int(src, to, size)?;
                        self.store_int(to, dst, size)?;
                    }
                }
            }
            TacInstr::Cast { dst, src, from, to } => {
                self.cast(&Operand::Temp(*dst), src, *from, *to)?;
            }
            TacInstr::Load { dst, addr, ty } => {
                let dst = Operand::Temp(*dst);
                let address = self.memory(addr, Register::Rcx)?;
                if ty.is_float() {
                    let target = self.float_target(&dst);
                    self.line(format!("mov{} {address}, %xmm{target}", float_suffix(*ty)));
                    self.store_float(target, &dst, *ty)?;
                } else {
                    let target = self.int_register(&dst).unwrap_or(Register::Rax);
                    let (op, size) = match ty {
                        Ty::I8 => ("movsbl", 4),
                        Ty::U8 => ("movzbl", 4),
                        Ty::I16 => ("movswl", 4),
                        Ty::U16 => ("movzwl", 4),
                        Ty::I32 | Ty::U32 => ("movl", 4),
                        _ => ("movq", 8),
                    };
                    self.line(format!("{op} {address}, {}", target.name(size)));
                    self.store_int(target, &dst, size)?;
                }
            }
            TacInstr::Store { addr, src, ty } => {
                let address = self.memory(addr, Register::Rcx)?;
                if ty.is_float() {
                    self.load_float(src, 0, *ty)?;
                    self.line(format!("mov{} %xmm0, {address}", float_suffix(*ty)));
                    return Ok(());
                }
                let size = ty.size();
                let value = match (src, self.int_register(src)) {
                    (_, Some(register)) => register.name(size).to_string(),
                    (Operand::Const(ConstValue::Int(value)), _)
                        if i32::try_from(*value).is_ok() =>
                    {
                        format!("${value}")
                    }
                    _ => {
                        self.load_int(src, Register::Rax, size.max(4))?;
                        Register::Rax.name(size).to_string()
                    }
                };
                self.line(format!("mov{} {value}, {address}", suffix(size)));
            }
            TacInstr::CopyBlock { dst, src, size } => {
                self.load_int(src, Register::Rsi, 8)?;
                self.load_int(dst, Register::Rdi, 8)?;
                if *size > INLINE_BLOCK {
                    self.line(format!("movl ${size}, %ecx"));
                    self.line("rep movsb");
                } else {
                    for (offset, part) in chunks(*size) {
                        let (mov, rax) = (suffix(part), Register::Rax.name(part));
                        self.line(format!("mov{mov} {offset}(%rsi), {rax}"));
                        self.line(format!("mov{mov} {rax}, {offset}(%rdi)"));
                    }
                }
            }
            TacInstr::ZeroBlock { addr, size } => {
                self.load_int(addr, Register::Rdi, 8)?;
                if *size > INLINE_BLOCK {
                    self.line(format!("movl ${size}, %ecx"));
                    self.line("xorl %eax, %eax");
                    self.line("rep stosb");
                } else {
                    for (offset, part) in chunks(*size) {
                        self.line(format!("mov{} $0, {offset}(%rdi)", suffix(part)));
                    }
                }
            }
            TacInstr::Call {
                dst,
                fn_name,
                args,
                arg_tys,
                ret,
            } => self.call(dst.map(Operand::Temp), fn_name, args, arg_tys, *ret)?,
            TacInstr::Return { val, ty } => {
                if let (Some(val), Some(ty)) = (val, ty) {
                    if ty.is_float() {
                        self.load_float(val, 0, *ty)?;
                    } else {
                        self.load_int(val, Register::Rax, ty.size().max(4))?;
                    }
                }
                self.epilogue();
            }
        }
        Ok(())
    }

    fn int_binop(
        &mut self,
        dst: &Operand,
        op: &BinOp,
        lhs: &Operand,
        rhs: &Operand,
        ty: Ty,
    ) -> EmitResult {
        let size = ty.size();
        let sfx = suffix(size);
        let target = self.int_register(dst);

        if matches!(op, BinOp::Div | BinOp::Mod) {
            self.load_int(lhs, Register::Rax, size)?;
            let divisor = match (rhs, self.int_source(rhs, size)) {
                (Operand::Temp(_) | Operand::Var(_), Some(source)) => source,
                _ => {
                    self.load_int(rhs, Register::Rcx, size)?;
                    Register::Rcx.name(size).to_string()
                }
            };
            if ty.is_signed() {
                self.line(if size == 4 { "cltd" } else { "cqto" });
                self.line(format!("idiv{sfx} {divisor}"));
            } else {
                self.line("xorl %edx, %edx");
                self.line(format!("div{sfx} {divisor}"));
            }
            let result = if *op == BinOp::Div {
                Register::Rax
            } else {
                Register::Rdx
            };
            return self.store_int(result, dst, size);
        }

        if matches!(op, BinOp::Shl | BinOp::Shr) {
            let mnemonic = match (op, ty.is_signed()) {
                (BinOp::Shl, _) => "sal",
                (_, true) => "sar",
                (_, false) => "shr",
            };
            let amount = if let Operand::Const(ConstValue::Int(value)) = rhs {
                format!("${}", value & 63)
            } else {
                self.load_int(rhs, Register::Rcx, 4)?;
                "%cl".to_string()
            };
            let work = target
                .filter(|register| self.int_register(rhs) != Some(*register))
                .unwrap_or(Register::Rax);
            self.load_int(lhs, work, size)?;
            self.line(format!("{mnemonic}{sfx} {amount}, {}", work.name(size)));
            return self.store_int(work, dst, size);
        }

        // Calcula direto no destino, a menos que ele guarde o operando direito.
        let commutes = *op != BinOp::Sub;
        let (lhs, rhs) = match target {
            Some(register) if commutes && self.int_register(rhs) == Some(register) => (rhs, lhs),
            _ => (lhs, rhs),
        };
        let work = target
            .filter(|register| self.int_register(rhs) != Some(*register))
            .unwrap_or(Register::Rax);
        let source = match self.int_source(rhs, size) {
            Some(source) => source,
            None => {
                self.load_int(rhs, Register::Rcx, size)?;
                Register::Rcx.name(size).to_string()
            }
        };
        self.load_int(lhs, work, size)?;
        let acc = work.name(size);
        let mnemonic = match op {
            BinOp::Add => "add",
            BinOp::Sub => "sub",
            BinOp::Mul if source.starts_with('$') => {
                self.line(format!("imul{sfx} {source}, {acc}, {acc}"));
                return self.store_int(work, dst, size);
            }
            BinOp::Mul => "imul",
            BinOp::BitAnd => "and",
            BinOp::BitOr => "or",
            BinOp::BitXor => "xor",
            _ => {
                return Err(codegen_error(
                    "operador logico deveria ter virado desvio",
                    "binop",
                ))
            }
        };
        self.line(format!("{mnemonic}{sfx} {source}, {acc}"));
        self.store_int(work, dst, size)
    }

    fn float_binop(
        &mut self,
        dst: &Operand,
        op: &BinOp,
        lhs: &Operand,
        rhs: &Operand,
        ty: Ty,
    ) -> EmitResult {
        let mnemonic = match op {
            BinOp::Add => "add",
            BinOp::Sub => "sub",
            BinOp::Mul => "mul",
            BinOp::Div => "div",
            _ => return Err(codegen_error("operacao invalida em float", "binop")),
        };
        let source = self.float_source(rhs, ty)?;
        let target = self.float_target(dst);
        let work = if source == format!("%xmm{target}") {
            0
        } else {
            target
        };
        self.load_float(lhs, work, ty)?;
        self.line(format!(
            "{mnemonic}{} {source}, %xmm{work}",
            float_suffix(ty)
        ));
        self.store_float(work, dst, ty)
    }

    fn unop(&mut self, dst: &Operand, op: &UnOp, src: &Operand, ty: Ty) -> EmitResult {
        if ty.is_float() {
            // Negar é inverter o bit de sinal; `0 - x` erraria no zero.
            let mask = Operand::Const(ConstValue::Double(-0.0));
            let mask = self.float_source(&mask, ty)?;
            self.load_float(src, 0, ty)?;
            self.line(format!("mov{} {mask}, %xmm1", float_suffix(ty)));
            self.line("xorps %xmm1, %xmm0");
            return self.store_float(0, dst, ty);
        }
        let size = ty.size();
        let work = self.int_register(dst).unwrap_or(Register::Rax);
        match op {
            UnOp::Neg | UnOp::BitNot => {
                let mnemonic = if *op == UnOp::Neg { "neg" } else { "not" };
                self.load_int(src, work, size)?;
                self.line(format!("{mnemonic}{} {}", suffix(size), work.name(size)));
                self.store_int(work, dst, size)
            }
            UnOp::Not => {
                self.load_int(src, Register::Rax, 4)?;
                self.line("testl %eax, %eax");
                self.line("sete %al");
                self.line(format!("movzbl %al, {}", work.name(4)));
                self.store_int(work, dst, 4)
            }
            UnOp::Deref | UnOp::AddrOf => Err(codegen_error("operador de endereco na TAC", "unop")),
        }
    }

    // ── Comparações e desvios ───────────────────────────────────────────────

    /// Emite a comparação e devolve a condição que a torna verdadeira.
    fn compare(
        &mut self,
        op: &BinOp,
        lhs: &Operand,
        rhs: &Operand,
        ty: Ty,
    ) -> EmitResult<&'static str> {
        if ty.is_float() {
            // `ucomisd` marca "abaixo" também para NaN. Trocar os lados de `<` e
            // `<=` permite testar sempre "acima", que é falso com NaN.
            let (lhs, rhs, cond) = match op {
                BinOp::Less => (rhs, lhs, "a"),
                BinOp::Leq => (rhs, lhs, "ae"),
                BinOp::Greater => (lhs, rhs, "a"),
                BinOp::Geq => (lhs, rhs, "ae"),
                BinOp::Eq => (lhs, rhs, "e"),
                _ => (lhs, rhs, "ne"),
            };
            self.load_float(lhs, 0, ty)?;
            let source = self.float_source(rhs, ty)?;
            self.line(format!("ucomi{} {source}, %xmm0", float_suffix(ty)));
            return Ok(cond);
        }

        let size = ty.size();
        let left = match self.int_register(lhs) {
            Some(register) => register,
            None => {
                self.load_int(lhs, Register::Rax, size)?;
                Register::Rax
            }
        };
        let left = left.name(size);
        let sfx = suffix(size);
        if *rhs == Operand::Const(ConstValue::Int(0)) {
            self.line(format!("test{sfx} {left}, {left}"));
        } else {
            let source = match self.int_source(rhs, size) {
                Some(source) => source,
                None => {
                    self.load_int(rhs, Register::Rcx, size)?;
                    Register::Rcx.name(size).to_string()
                }
            };
            self.line(format!("cmp{sfx} {source}, {left}"));
        }
        Ok(condition(op, ty.is_signed()))
    }

    fn compare_to_value(
        &mut self,
        dst: &Operand,
        op: &BinOp,
        lhs: &Operand,
        rhs: &Operand,
        ty: Ty,
    ) -> EmitResult {
        let cond = self.compare(op, lhs, rhs, ty)?;
        self.line(format!("set{cond} %al"));
        if ty.is_float() {
            // NaN nunca é igual a nada: a paridade denuncia a comparação sem ordem.
            match op {
                BinOp::Eq => {
                    self.line("setnp %cl");
                    self.line("andb %cl, %al");
                }
                BinOp::Neq => {
                    self.line("setp %cl");
                    self.line("orb %cl, %al");
                }
                _ => {}
            }
        }
        let work = self.int_register(dst).unwrap_or(Register::Rax);
        self.line(format!("movzbl %al, {}", work.name(4)));
        self.store_int(work, dst, 4)
    }

    #[allow(clippy::too_many_arguments)]
    fn compare_and_branch(
        &mut self,
        op: &BinOp,
        lhs: &Operand,
        rhs: &Operand,
        ty: Ty,
        then_label: LabelId,
        else_label: LabelId,
        next: Option<&TacInstr>,
    ) -> EmitResult {
        let cond = self.compare(op, lhs, rhs, ty)?;
        if ty.is_float() {
            let unordered = match op {
                BinOp::Eq => Some(else_label),
                BinOp::Neq => Some(then_label),
                _ => None,
            };
            if let Some(label) = unordered {
                let label = self.label(label);
                self.line(format!("jp {label}"));
            }
        }
        self.branch(cond, then_label, else_label, next);
        Ok(())
    }

    /// Desvia para `then_label` se `cond`; aproveita a queda para o próximo rótulo.
    fn branch(
        &mut self,
        cond: &str,
        then_label: LabelId,
        else_label: LabelId,
        next: Option<&TacInstr>,
    ) {
        let (then_name, else_name) = (self.label(then_label), self.label(else_label));
        if next == Some(&TacInstr::Label(then_label)) {
            self.line(format!("j{} {else_name}", negate(cond)));
        } else {
            self.line(format!("j{cond} {then_name}"));
            if next != Some(&TacInstr::Label(else_label)) {
                self.line(format!("jmp {else_name}"));
            }
        }
    }

    // ── Conversões ──────────────────────────────────────────────────────────

    fn cast(&mut self, dst: &Operand, src: &Operand, from: Ty, to: Ty) -> EmitResult {
        match (from.is_float(), to.is_float()) {
            (true, true) => {
                let source = self.float_source(src, from)?;
                let target = self.float_target(dst);
                let op = if to == Ty::F32 {
                    "cvtsd2ss"
                } else {
                    "cvtss2sd"
                };
                self.line(format!("{op} {source}, %xmm{target}"));
                self.store_float(target, dst, to)
            }
            (true, false) => self.float_to_int(dst, src, from, to),
            (false, true) => self.int_to_float(dst, src, from, to),
            (false, false) => self.int_to_int(dst, src, from, to),
        }
    }

    fn int_to_int(&mut self, dst: &Operand, src: &Operand, from: Ty, to: Ty) -> EmitResult {
        let work = self.int_register(dst).unwrap_or(Register::Rax);
        if to.size() == 8 && from.size() < 8 {
            if from.is_signed() {
                let source = match (src, self.int_source(src, 4)) {
                    (Operand::Temp(_) | Operand::Var(_), Some(source)) => source,
                    _ => {
                        self.load_int(src, Register::Rax, 4)?;
                        "%eax".to_string()
                    }
                };
                self.line(format!("movslq {source}, {}", work.name(8)));
            } else {
                // Escrever em um registrador de 32 bits zera a metade alta, mas só
                // se houver escrita: não dá para pular o `mov` para si mesmo.
                self.load_int(src, Register::Rax, 4)?;
                self.line(format!("movl %eax, {}", work.name(4)));
            }
            return self.store_int(work, dst, 8);
        }
        if to.size() == 8 {
            self.load_int(src, work, 8)?;
            return self.store_int(work, dst, 8);
        }
        if to.size() == 4 {
            self.load_int(src, work, 4)?;
            return self.store_int(work, dst, 4);
        }
        self.load_int(src, Register::Rax, 4)?;
        self.narrow(work, to);
        self.store_int(work, dst, 4)
    }

    /// Reduz `%eax` a um tipo de 1 ou 2 bytes, estendido de volta em `to_reg`.
    fn narrow(&mut self, to_reg: Register, to: Ty) {
        let (op, part) = match to {
            Ty::I8 => ("movsbl", "%al"),
            Ty::U8 => ("movzbl", "%al"),
            Ty::I16 => ("movswl", "%ax"),
            _ => ("movzwl", "%ax"),
        };
        self.line(format!("{op} {part}, {}", to_reg.name(4)));
    }

    fn int_to_float(&mut self, dst: &Operand, src: &Operand, from: Ty, to: Ty) -> EmitResult {
        let sfx = float_suffix(to);
        let target = self.float_target(dst);
        // O `cvtsi2sd` só escreve a parte baixa; zerar antes corta a dependência.
        self.line(format!("xorps %xmm{target}, %xmm{target}"));
        match from {
            Ty::U32 => {
                self.load_int(src, Register::Rax, 4)?;
                self.line("movl %eax, %eax");
                self.line(format!("cvtsi2{sfx}q %rax, %xmm{target}"));
            }
            Ty::U64 => {
                // Acima de 2^63 o valor pareceria negativo: converte a metade,
                // preservando o último bit para o arredondamento, e dobra.
                self.load_int(src, Register::Rax, 8)?;
                let (big, done) = (self.local_label("big"), self.local_label("done"));
                self.line("testq %rax, %rax");
                self.line(format!("js {big}"));
                self.line(format!("cvtsi2{sfx}q %rax, %xmm{target}"));
                self.line(format!("jmp {done}"));
                self.lines.push(format!("{big}:"));
                self.line("movq %rax, %rcx");
                self.line("shrq $1, %rax");
                self.line("andl $1, %ecx");
                self.line("orq %rcx, %rax");
                self.line(format!("cvtsi2{sfx}q %rax, %xmm{target}"));
                self.line(format!("add{sfx} %xmm{target}, %xmm{target}"));
                self.lines.push(format!("{done}:"));
            }
            _ => {
                let size = from.size().max(4);
                self.load_int(src, Register::Rax, size)?;
                let register = Register::Rax.name(size);
                self.line(format!(
                    "cvtsi2{sfx}{} {register}, %xmm{target}",
                    suffix(size)
                ));
            }
        }
        self.store_float(target, dst, to)
    }

    fn float_to_int(&mut self, dst: &Operand, src: &Operand, from: Ty, to: Ty) -> EmitResult {
        let sfx = float_suffix(from);
        let work = self.int_register(dst).unwrap_or(Register::Rax);
        match to {
            Ty::U64 => {
                // `cvttsd2si` só vai até 2^63: acima disso, desconta e repõe o bit.
                let limit = Operand::Const(ConstValue::Double(9223372036854775808.0));
                let limit = self.float_source(&limit, from)?;
                let (big, done) = (self.local_label("big"), self.local_label("done"));
                self.load_float(src, 0, from)?;
                self.line(format!("ucomi{sfx} {limit}, %xmm0"));
                self.line(format!("jae {big}"));
                self.line(format!("cvtt{sfx}2siq %xmm0, %rax"));
                self.line(format!("jmp {done}"));
                self.lines.push(format!("{big}:"));
                self.line(format!("sub{sfx} {limit}, %xmm0"));
                self.line(format!("cvtt{sfx}2siq %xmm0, %rax"));
                self.line("btcq $63, %rax");
                self.lines.push(format!("{done}:"));
                self.store_int(Register::Rax, dst, 8)
            }
            Ty::I64 | Ty::U32 => {
                let source = self.float_source(src, from)?;
                self.line(format!("cvtt{sfx}2siq {source}, {}", work.name(8)));
                self.store_int(work, dst, to.size())
            }
            _ => {
                let source = self.float_source(src, from)?;
                self.line(format!("cvtt{sfx}2sil {source}, %eax"));
                if to.size() < 4 {
                    self.narrow(Register::Rax, to);
                }
                self.store_int(Register::Rax, dst, 4)
            }
        }
    }

    /// Rótulo interno a uma instrução; a posição no texto o torna único.
    fn local_label(&self, kind: &str) -> String {
        format!(".L_{}_{kind}{}", self.func.name, self.lines.len())
    }

    // ── Chamadas ────────────────────────────────────────────────────────────

    /// O alocador garante que nenhum argumento está em um registrador volátil,
    /// então encher os registradores de argumento não destrói os próximos.
    fn call(
        &mut self,
        dst: Option<Operand>,
        name: &str,
        args: &[Operand],
        tys: &[Ty],
        ret: Option<Ty>,
    ) -> EmitResult {
        let mut ints = Vec::new();
        let mut floats = Vec::new();
        let mut stack = Vec::new();
        for (arg, ty) in args.iter().zip(tys) {
            let (group, limit) = if ty.is_float() {
                (&mut floats, MAX_FLOAT_ARGS)
            } else {
                (&mut ints, MAX_REG_ARGS)
            };
            if group.len() < limit {
                group.push((arg, *ty));
            } else {
                stack.push((arg, *ty));
            }
        }

        let padding = stack.len() % 2 * 8;
        if padding > 0 {
            self.line("subq $8, %rsp");
        }
        for (arg, ty) in stack.iter().rev() {
            if ty.is_float() {
                self.load_float(arg, 0, *ty)?;
                self.line("movq %xmm0, %rax");
            } else {
                self.load_int(arg, Register::Rax, ty.size().max(4))?;
            }
            self.line("pushq %rax");
        }
        for (index, (arg, ty)) in ints.iter().enumerate() {
            self.load_int(arg, ARG_REGISTERS[index], ty.size().max(4))?;
        }
        for (index, (arg, ty)) in floats.iter().enumerate() {
            self.load_float(arg, index as u8, *ty)?;
        }

        if self.module.defined.contains(name) {
            self.line(format!("call {name}"));
        } else {
            // Funções variádicas leem em `%al` quantos `xmm` foram usados.
            self.line(format!("movl ${}, %eax", floats.len()));
            self.line(format!("call {name}@PLT"));
        }
        let pushed = stack.len() * 8 + padding;
        if pushed > 0 {
            self.line(format!("addq ${pushed}, %rsp"));
        }

        match (dst, ret) {
            (Some(dst), Some(ty)) if ty.is_float() => self.store_float(0, &dst, ty),
            (Some(dst), Some(ty)) => self.store_int(Register::Rax, &dst, ty.size().max(4)),
            _ => Ok(()),
        }
    }
}

/// Divide um bloco em partes de 8, 4, 2 e 1 bytes: `(deslocamento, tamanho)`.
fn chunks(size: i64) -> Vec<(i64, i64)> {
    let mut parts = Vec::new();
    let mut offset = 0;
    for part in [8, 4, 2, 1] {
        while size - offset >= part {
            parts.push((offset, part));
            offset += part;
        }
    }
    parts
}
