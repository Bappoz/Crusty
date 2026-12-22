//! Representação intermediária: código de três endereços (TAC) tipado.
//!
//! Todo valor tem um tipo de máquina ([`Ty`]) e todo acesso à memória é
//! explícito ([`TacInstr::Load`]/[`TacInstr::Store`]), com o tamanho exato do
//! que lê ou escreve. Variáveis escalares cujo endereço nunca é tomado são
//! registradores virtuais ([`Operand::Var`]); as demais vivem na memória e só
//! aparecem pelo endereço ([`Operand::Addr`]).

use std::collections::BTreeMap;
use std::fmt;

use crate::common::ast::expr::{BinOp, UnOp};

/// Tipo de máquina de um valor. Ponteiros são `U64`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Ty {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    I64,
    U64,
    F32,
    F64,
}

impl Ty {
    pub const PTR: Ty = Ty::U64;

    pub fn size(self) -> i64 {
        match self {
            Ty::I8 | Ty::U8 => 1,
            Ty::I16 | Ty::U16 => 2,
            Ty::I32 | Ty::U32 | Ty::F32 => 4,
            Ty::I64 | Ty::U64 | Ty::F64 => 8,
        }
    }

    pub fn is_float(self) -> bool {
        matches!(self, Ty::F32 | Ty::F64)
    }

    pub fn is_signed(self) -> bool {
        matches!(self, Ty::I8 | Ty::I16 | Ty::I32 | Ty::I64)
    }

    /// Reduz um inteiro à faixa do tipo, como um registrador desse tamanho faria.
    /// `U64` usa o padrão de bits de `i64`.
    pub fn wrap(self, value: i64) -> i64 {
        match self {
            Ty::I8 => value as i8 as i64,
            Ty::U8 => value as u8 as i64,
            Ty::I16 => value as i16 as i64,
            Ty::U16 => value as u16 as i64,
            Ty::I32 => value as i32 as i64,
            Ty::U32 => value as u32 as i64,
            _ => value,
        }
    }
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Ty::I8 => "i8",
            Ty::U8 => "u8",
            Ty::I16 => "i16",
            Ty::U16 => "u16",
            Ty::I32 => "i32",
            Ty::U32 => "u32",
            Ty::I64 => "i64",
            Ty::U64 => "u64",
            Ty::F32 => "f32",
            Ty::F64 => "f64",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TempId(pub u32);

#[derive(Debug, Clone, Default)]
pub struct TempGen {
    next: u32,
}

impl TempGen {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn fresh(&mut self) -> TempId {
        let temp = TempId(self.next);
        self.next += 1;
        temp
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LabelId(pub u32);

#[derive(Debug, Clone, Default)]
pub struct LabelGen {
    next: u32,
}

impl LabelGen {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn fresh(&mut self) -> LabelId {
        let label = LabelId(self.next);
        self.next += 1;
        label
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ConstValue {
    Int(i64),
    Double(f64),
    /// Endereço de uma string estática terminada em zero.
    String(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Operand {
    Temp(TempId),
    /// Valor de uma variável local mantida em registrador virtual.
    Var(String),
    /// Endereço de uma variável local que vive na memória.
    Addr(String),
    /// Endereço de um objeto com duração estática.
    Global(String),
    Const(ConstValue),
}

#[derive(Debug, Clone, PartialEq)]
pub enum TacInstr {
    /// `ty` é o tipo dos operandos; comparações produzem `I32` (0 ou 1).
    BinOp {
        dst: TempId,
        op: BinOp,
        lhs: Operand,
        rhs: Operand,
        ty: Ty,
    },
    UnOp {
        dst: TempId,
        op: UnOp,
        src: Operand,
        ty: Ty,
    },
    /// `dst` é `Temp` ou `Var`.
    Copy {
        dst: Operand,
        src: Operand,
        ty: Ty,
    },
    Cast {
        dst: TempId,
        src: Operand,
        from: Ty,
        to: Ty,
    },
    Load {
        dst: TempId,
        addr: Operand,
        ty: Ty,
    },
    Store {
        addr: Operand,
        src: Operand,
        ty: Ty,
    },
    /// Copia `size` bytes entre objetos que não se sobrepõem parcialmente.
    CopyBlock {
        dst: Operand,
        src: Operand,
        size: i64,
    },
    ZeroBlock {
        addr: Operand,
        size: i64,
    },
    Jump {
        label: LabelId,
    },
    /// `cond` é sempre um `I32`.
    CondJump {
        cond: Operand,
        then_label: LabelId,
        else_label: LabelId,
    },
    Call {
        dst: Option<TempId>,
        fn_name: String,
        args: Vec<Operand>,
        arg_tys: Vec<Ty>,
        /// `None` para funções `void`.
        ret: Option<Ty>,
    },
    Return {
        val: Option<Operand>,
        ty: Option<Ty>,
    },
    Label(LabelId),
}

/// Espaço de uma variável local que vive na memória.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slot {
    pub size: i64,
    pub align: i64,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct TacFunction {
    pub name: String,
    /// Parâmetros, na ordem; chegam como [`Operand::Var`].
    pub params: Vec<String>,
    pub param_tys: Vec<Ty>,
    pub instrs: Vec<TacInstr>,
    pub slots: BTreeMap<String, Slot>,
}

/// Endereço que o ligador resolve dentro de um dado estático.
#[derive(Debug, Clone, PartialEq)]
pub enum StaticRef {
    Global(String, i64),
    String(String, i64),
}

#[derive(Debug, Clone, PartialEq)]
pub struct TacGlobal {
    pub name: String,
    pub size: i64,
    pub align: i64,
    /// Bytes iniciais; vazio significa tudo zero.
    pub data: Vec<u8>,
    /// Ponteiros a preencher em `data`, por deslocamento.
    pub refs: Vec<(usize, StaticRef)>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct TacProgram {
    pub globals: Vec<TacGlobal>,
    pub functions: Vec<TacFunction>,
}

impl TacInstr {
    /// Registrador virtual que a instrução define, se houver.
    pub fn def(&self) -> Option<Operand> {
        match self {
            TacInstr::BinOp { dst, .. }
            | TacInstr::UnOp { dst, .. }
            | TacInstr::Cast { dst, .. }
            | TacInstr::Load { dst, .. } => Some(Operand::Temp(*dst)),
            TacInstr::Call { dst, .. } => dst.map(Operand::Temp),
            TacInstr::Copy { dst, .. } => Some(dst.clone()),
            _ => None,
        }
    }

    /// Operandos lidos pela instrução.
    pub fn uses(&self) -> Vec<&Operand> {
        match self {
            TacInstr::BinOp { lhs, rhs, .. } => vec![lhs, rhs],
            TacInstr::UnOp { src, .. }
            | TacInstr::Copy { src, .. }
            | TacInstr::Cast { src, .. } => vec![src],
            TacInstr::Load { addr, .. } | TacInstr::ZeroBlock { addr, .. } => vec![addr],
            TacInstr::Store { addr, src, .. } => vec![addr, src],
            TacInstr::CopyBlock { dst, src, .. } => vec![dst, src],
            TacInstr::CondJump { cond, .. } => vec![cond],
            TacInstr::Call { args, .. } => args.iter().collect(),
            TacInstr::Return { val, .. } => val.iter().collect(),
            TacInstr::Jump { .. } | TacInstr::Label(_) => Vec::new(),
        }
    }

    pub fn uses_mut(&mut self) -> Vec<&mut Operand> {
        match self {
            TacInstr::BinOp { lhs, rhs, .. } => vec![lhs, rhs],
            TacInstr::UnOp { src, .. }
            | TacInstr::Copy { src, .. }
            | TacInstr::Cast { src, .. } => vec![src],
            TacInstr::Load { addr, .. } | TacInstr::ZeroBlock { addr, .. } => vec![addr],
            TacInstr::Store { addr, src, .. } => vec![addr, src],
            TacInstr::CopyBlock { dst, src, .. } => vec![dst, src],
            TacInstr::CondJump { cond, .. } => vec![cond],
            TacInstr::Call { args, .. } => args.iter_mut().collect(),
            TacInstr::Return { val, .. } => val.iter_mut().collect(),
            TacInstr::Jump { .. } | TacInstr::Label(_) => Vec::new(),
        }
    }

    pub fn is_terminator(&self) -> bool {
        matches!(
            self,
            TacInstr::Jump { .. } | TacInstr::CondJump { .. } | TacInstr::Return { .. }
        )
    }
}

impl fmt::Display for TempId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "t{}", self.0)
    }
}

impl fmt::Display for LabelId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "L{}", self.0)
    }
}

impl fmt::Display for ConstValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConstValue::Int(value) => write!(f, "{value}"),
            ConstValue::Double(value) => write!(f, "{value:?}"),
            ConstValue::String(value) => write!(f, "{value:?}"),
        }
    }
}

impl fmt::Display for Operand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Operand::Temp(temp) => write!(f, "{temp}"),
            Operand::Var(name) => write!(f, "{name}"),
            Operand::Addr(name) => write!(f, "&{name}"),
            Operand::Global(name) => write!(f, "@{name}"),
            Operand::Const(value) => write!(f, "{value}"),
        }
    }
}

impl fmt::Display for TacInstr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TacInstr::BinOp {
                dst, op, lhs, rhs, ..
            } => write!(f, "{dst} = {lhs} {} {rhs}", bin_op_symbol(op)),
            TacInstr::UnOp { dst, op, src, .. } => write!(f, "{dst} = {}{src}", un_op_symbol(op)),
            TacInstr::Copy { dst, src, .. } => write!(f, "{dst} = {src}"),
            TacInstr::Cast { dst, src, from, to } => write!(f, "{dst} = {src} as {from}->{to}"),
            TacInstr::Load { dst, addr, ty } => write!(f, "{dst} = load.{ty} [{addr}]"),
            TacInstr::Store { addr, src, ty } => write!(f, "store.{ty} [{addr}], {src}"),
            TacInstr::CopyBlock { dst, src, size } => write!(f, "copy [{dst}], [{src}], {size}"),
            TacInstr::ZeroBlock { addr, size } => write!(f, "zero [{addr}], {size}"),
            TacInstr::Jump { label } => write!(f, "goto {label}"),
            TacInstr::CondJump {
                cond,
                then_label,
                else_label,
            } => write!(f, "if {cond} goto {then_label} else goto {else_label}"),
            TacInstr::Call {
                dst, fn_name, args, ..
            } => {
                if let Some(dst) = dst {
                    write!(f, "{dst} = ")?;
                }
                write!(f, "call {fn_name}(")?;
                for (index, arg) in args.iter().enumerate() {
                    if index > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{arg}")?;
                }
                write!(f, ")")
            }
            TacInstr::Return { val: Some(val), .. } => write!(f, "return {val}"),
            TacInstr::Return { val: None, .. } => write!(f, "return"),
            TacInstr::Label(label) => write!(f, "{label}:"),
        }
    }
}

impl fmt::Display for TacFunction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let params: Vec<String> = self
            .params
            .iter()
            .zip(&self.param_tys)
            .map(|(name, ty)| format!("{name}: {ty}"))
            .collect();
        writeln!(f, "fn {}({}) {{", self.name, params.join(", "))?;
        for (name, slot) in &self.slots {
            writeln!(f, "    slot {name}: {} bytes", slot.size)?;
        }
        for instr in &self.instrs {
            match instr {
                TacInstr::Label(label) => writeln!(f, "  {label}:")?,
                other => writeln!(f, "    {other}")?,
            }
        }
        writeln!(f, "}}")
    }
}

impl fmt::Display for TacProgram {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for global in &self.globals {
            writeln!(f, "global @{}: {} bytes", global.name, global.size)?;
        }
        for (index, function) in self.functions.iter().enumerate() {
            if index > 0 || !self.globals.is_empty() {
                writeln!(f)?;
            }
            write!(f, "{function}")?;
        }
        Ok(())
    }
}

pub fn bin_op_symbol(op: &BinOp) -> &'static str {
    match op {
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Div => "/",
        BinOp::Mod => "%",
        BinOp::Eq => "==",
        BinOp::Neq => "!=",
        BinOp::Less => "<",
        BinOp::Greater => ">",
        BinOp::Leq => "<=",
        BinOp::Geq => ">=",
        BinOp::And => "&&",
        BinOp::Or => "||",
        BinOp::BitAnd => "&",
        BinOp::BitOr => "|",
        BinOp::BitXor => "^",
        BinOp::Shl => "<<",
        BinOp::Shr => ">>",
    }
}

fn un_op_symbol(op: &UnOp) -> &'static str {
    match op {
        UnOp::Neg => "-",
        UnOp::Not => "!",
        UnOp::BitNot => "~",
        UnOp::Deref => "*",
        UnOp::AddrOf => "&",
    }
}
