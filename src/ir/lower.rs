//! Tradução da AST para TAC tipada.
//!
//! A análise semântica já aprovou o programa; aqui cada expressão devolve o
//! operando e o tipo C dele, e toda conversão implícita da linguagem vira uma
//! instrução explícita. O que este compilador não traduz corretamente é
//! recusado com erro, nunca aproximado.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use crate::common::ast::{
    ast::Program,
    decl::Decl,
    expr::{BinOp, Expr, Literal, MemberAccess, UnOp},
    stmt::{Stmt, SwitchCase, SwitchLabel},
};
use crate::common::libc;
use crate::common::utils::char_utils::{c_bytes, char_value};
use crate::ir::eval;
use crate::ir::tac::{
    ConstValue, LabelGen, LabelId, Operand, Slot, StaticRef, TacFunction, TacGlobal, TacInstr,
    TacProgram, TempGen, TempId, Ty,
};
use crate::ir::types::{codegen_error, CType, LowerResult, TypeTable};

#[derive(Debug, Clone)]
struct Signature {
    ret: CType,
    params: Vec<CType>,
}

/// O que é visível em todo o programa: tipos, globais, enums e funções.
#[derive(Debug, Clone, Default)]
struct Context {
    types: TypeTable,
    globals: HashMap<String, CType>,
    enums: HashMap<String, i64>,
    functions: HashMap<String, Signature>,
}

/// Onde um nome local mora.
#[derive(Debug, Clone)]
enum Binding {
    /// Registrador virtual.
    Register(String, CType),
    /// Espaço no frame.
    Slot(String, CType),
    /// `static` local: um global com nome próprio.
    Static(String, CType),
}

/// Algo que pode ser lido ou escrito.
enum Place {
    Register(String, CType),
    Memory(Operand, CType),
}

type Value = (Operand, CType);

#[derive(Debug, Clone)]
pub struct Lowerer {
    context: Rc<Context>,
    temps: TempGen,
    labels: LabelGen,
    instrs: Vec<TacInstr>,
    scopes: Vec<HashMap<String, Binding>>,
    /// Quantas vezes cada nome já foi declarado, para separar os homônimos.
    declared: HashMap<String, u32>,
    slots: BTreeMap<String, Slot>,
    statics: Vec<TacGlobal>,
    /// Nomes que aparecem em `&nome`: precisam de endereço.
    addressed: HashSet<String>,
    function: String,
    ret: CType,
    /// Calcula operações entre constantes em vez de emiti-las. Usado só para
    /// expressões que a linguagem exige constantes.
    folding: bool,
}

#[derive(Debug, Clone, Copy, Default)]
struct ControlLabels {
    break_label: Option<LabelId>,
    continue_label: Option<LabelId>,
}

/// Parâmetro oculto com o endereço onde uma função deixa a struct que retorna.
const RETURN_POINTER: &str = "ret.ptr";

impl Lowerer {
    pub fn new() -> Self {
        Self::with_context(Rc::new(Context::default()))
    }

    fn with_context(context: Rc<Context>) -> Self {
        Self {
            context,
            temps: TempGen::new(),
            labels: LabelGen::new(),
            instrs: Vec::new(),
            scopes: vec![HashMap::new()],
            declared: HashMap::new(),
            slots: BTreeMap::new(),
            statics: Vec::new(),
            addressed: HashSet::new(),
            function: String::new(),
            ret: CType::INT,
            folding: false,
        }
    }

    pub fn finish(self) -> Vec<TacInstr> {
        self.instrs
    }

    // ── Nomes ───────────────────────────────────────────────────────────────

    fn unique_name(&mut self, name: &str) -> String {
        let count = self.declared.entry(name.to_string()).or_insert(0);
        *count += 1;
        match *count {
            1 => name.to_string(),
            n => format!("{name}.{}", n - 1),
        }
    }

    fn bind(&mut self, name: &str, binding: Binding) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.to_string(), binding);
        }
    }

    fn declare_local(&mut self, name: &str, ty: &CType) -> LowerResult<Place> {
        let (size, align) = self.context.types.size_align(ty)?;
        let unique = self.unique_name(name);
        if ty.is_aggregate() || self.addressed.contains(name) {
            self.slots.insert(unique.clone(), Slot { size, align });
            self.bind(name, Binding::Slot(unique.clone(), ty.clone()));
            Ok(Place::Memory(Operand::Addr(unique), ty.clone()))
        } else {
            self.bind(name, Binding::Register(unique.clone(), ty.clone()));
            Ok(Place::Register(unique, ty.clone()))
        }
    }

    fn scratch_slot(&mut self, ty: &CType) -> LowerResult<Operand> {
        let (size, align) = self.context.types.size_align(ty)?;
        let name = self.unique_name("tmp.");
        self.slots.insert(name.clone(), Slot { size, align });
        Ok(Operand::Addr(name))
    }

    fn with_scope<T>(&mut self, lower: impl FnOnce(&mut Self) -> LowerResult<T>) -> LowerResult<T> {
        self.scopes.push(HashMap::new());
        let result = lower(self);
        self.scopes.pop();
        result
    }

    // ── Emissão ─────────────────────────────────────────────────────────────

    fn push(&mut self, instr: TacInstr) {
        self.instrs.push(instr);
    }

    fn fresh_temp(&mut self) -> TempId {
        self.temps.fresh()
    }

    fn jump_unless_terminated(&mut self, label: LabelId) {
        if !matches!(
            self.instrs.last(),
            Some(TacInstr::Jump { .. } | TacInstr::Return { .. })
        ) {
            self.push(TacInstr::Jump { label });
        }
    }

    fn binop(&mut self, op: BinOp, lhs: Operand, rhs: Operand, ty: Ty) -> Operand {
        if self.folding {
            if let Some(value) = fold_binop(&op, &lhs, &rhs, ty) {
                return Operand::Const(value);
            }
        }
        let dst = self.fresh_temp();
        self.push(TacInstr::BinOp {
            dst,
            op,
            lhs,
            rhs,
            ty,
        });
        Operand::Temp(dst)
    }

    fn unop(&mut self, op: UnOp, src: Operand, ty: Ty) -> Operand {
        if self.folding {
            if let Some(value) = fold_unop(&op, &src, ty) {
                return Operand::Const(value);
            }
        }
        let dst = self.fresh_temp();
        self.push(TacInstr::UnOp { dst, op, src, ty });
        Operand::Temp(dst)
    }

    /// Converte entre tipos de máquina. Alargar dentro de 32 bits não custa nada:
    /// valores pequenos já vivem estendidos no registrador.
    fn convert(&mut self, src: Operand, from: Ty, to: Ty) -> Operand {
        if from == to {
            return src;
        }
        if let Operand::Const(value) = &src {
            if let Some(value) = fold_cast(value, from, to) {
                return Operand::Const(value);
            }
        }
        let widens = !from.is_float()
            && !to.is_float()
            && to.size() <= 4
            && from.size() < to.size()
            && (to.is_signed() || !from.is_signed());
        if widens {
            return src;
        }
        let dst = self.fresh_temp();
        self.push(TacInstr::Cast { dst, src, from, to });
        Operand::Temp(dst)
    }

    fn convert_value(&mut self, (src, from): Value, to: &CType) -> LowerResult<Operand> {
        match (&from, to) {
            (CType::Struct(a), CType::Struct(b)) if a == b => Ok(src),
            (CType::Struct(_) | CType::Void, _) | (_, CType::Struct(_) | CType::Void) => Err(
                codegen_error("conversao entre tipos incompativeis", "convert"),
            ),
            (from, CType::Bool) if *from != CType::Bool => Ok(self.is_true(src, from.machine())),
            _ => Ok(self.convert(src, from.machine(), to.machine())),
        }
    }

    /// `valor != 0`, como 0 ou 1.
    fn is_true(&mut self, src: Operand, ty: Ty) -> Operand {
        self.binop(BinOp::Neq, src, zero(ty), ty)
    }

    /// Soma um deslocamento constante a um endereço.
    fn offset(&mut self, base: Operand, offset: i64) -> Operand {
        if offset == 0 {
            return base;
        }
        self.binop(BinOp::Add, base, int(offset), Ty::PTR)
    }

    /// Soma `index` elementos de `size` bytes a um endereço.
    fn element_address(
        &mut self,
        base: Operand,
        (index, ty): Value,
        size: i64,
        op: BinOp,
    ) -> LowerResult<Operand> {
        if !ty.is_arithmetic() || ty.machine().is_float() {
            return Err(codegen_error("indice precisa ser inteiro", "index"));
        }
        let index = self.convert(index, ty.machine(), Ty::I64);
        let bytes = match index {
            Operand::Const(ConstValue::Int(value)) => int(value.wrapping_mul(size)),
            index if size == 1 => index,
            index => self.binop(BinOp::Mul, index, int(size), Ty::I64),
        };
        if bytes == int(0) {
            return Ok(base);
        }
        Ok(self.binop(op, base, bytes, Ty::PTR))
    }

    // ── Lugares ─────────────────────────────────────────────────────────────

    fn place(&mut self, expr: &Expr) -> LowerResult<Place> {
        match expr {
            Expr::Ident(name, _) => {
                let binding = self.scopes.iter().rev().find_map(|scope| scope.get(name));
                Ok(match binding.cloned() {
                    Some(Binding::Register(name, ty)) => Place::Register(name, ty),
                    Some(Binding::Slot(name, ty)) => Place::Memory(Operand::Addr(name), ty),
                    Some(Binding::Static(name, ty)) => Place::Memory(Operand::Global(name), ty),
                    None => match self.context.globals.get(name) {
                        Some(ty) => Place::Memory(Operand::Global(name.clone()), ty.clone()),
                        None => Place::Register(name.clone(), CType::INT),
                    },
                })
            }
            Expr::Unary(UnOp::Deref, inner, _) => match self.rvalue(inner)? {
                (address, CType::Pointer(ty)) => Ok(Place::Memory(address, *ty)),
                _ => Err(codegen_error("deref de valor que nao e ponteiro", "deref")),
            },
            Expr::Index(array, index, _) => {
                let mut base = self.rvalue(array)?;
                let mut index = self.rvalue(index)?;
                if matches!(index.1, CType::Pointer(_)) {
                    std::mem::swap(&mut base, &mut index);
                }
                let (base, CType::Pointer(element)) = base else {
                    return Err(codegen_error(
                        "indexacao de valor que nao e ponteiro nem array",
                        "index",
                    ));
                };
                let size = self.context.types.size(&element)?;
                let address = self.element_address(base, index, size, BinOp::Add)?;
                Ok(Place::Memory(address, *element))
            }
            Expr::Member(object, access, field, _) => {
                let (base, ty) = self.rvalue(object)?;
                let name = match (access, ty) {
                    (MemberAccess::Direct, CType::Struct(name)) => name,
                    (MemberAccess::Pointer, CType::Pointer(inner)) => match *inner {
                        CType::Struct(name) => name,
                        _ => return Err(codegen_error("'->' em quem nao aponta struct", "member")),
                    },
                    _ => {
                        return Err(codegen_error(
                            "acesso a campo de quem nao e struct",
                            "member",
                        ))
                    }
                };
                let context = Rc::clone(&self.context);
                let layout = context.types.layout(&name)?;
                let field = layout
                    .fields
                    .iter()
                    .find(|f| f.name == *field)
                    .ok_or_else(|| {
                        codegen_error(format!("struct '{name}' nao tem '{field}'"), "member")
                    })?;
                let address = self.offset(base, field.offset);
                Ok(Place::Memory(address, field.ty.clone()))
            }
            _ => Err(codegen_error(
                "esta expressao nao tem endereco para ler ou escrever",
                "lvalue",
            )),
        }
    }

    /// Lê um lugar. Arrays decaem para ponteiro; structs valem o endereço delas.
    fn load(&mut self, place: &Place) -> Value {
        match place {
            Place::Register(name, ty) => (Operand::Var(name.clone()), ty.clone()),
            Place::Memory(address, CType::Array(element, _)) => {
                (address.clone(), CType::Pointer(element.clone()))
            }
            Place::Memory(address, ty @ CType::Struct(_)) => (address.clone(), ty.clone()),
            Place::Memory(address, ty) => {
                let dst = self.fresh_temp();
                self.push(TacInstr::Load {
                    dst,
                    addr: address.clone(),
                    ty: ty.machine(),
                });
                (Operand::Temp(dst), ty.clone())
            }
        }
    }

    /// Converte `value` para o tipo do lugar, grava, e devolve o valor gravado.
    fn store(&mut self, place: &Place, value: Value) -> LowerResult<Value> {
        let (Place::Register(_, ty) | Place::Memory(_, ty)) = place;
        if matches!(ty, CType::Array(..)) {
            return Err(codegen_error("um array nao pode ser atribuido", "assign"));
        }
        let src = self.convert_value(value, ty)?;
        match place {
            Place::Register(name, _) => self.push(TacInstr::Copy {
                dst: Operand::Var(name.clone()),
                src: src.clone(),
                ty: ty.machine(),
            }),
            Place::Memory(address, CType::Struct(_)) => {
                let size = self.context.types.size(ty)?;
                self.push(TacInstr::CopyBlock {
                    dst: address.clone(),
                    src,
                    size,
                });
                return Ok((address.clone(), ty.clone()));
            }
            Place::Memory(address, _) => self.push(TacInstr::Store {
                addr: address.clone(),
                src: src.clone(),
                ty: ty.machine(),
            }),
        }
        Ok((src, ty.clone()))
    }

    // ── Expressões ──────────────────────────────────────────────────────────

    pub fn lower_expr(&mut self, expr: &Expr) -> LowerResult<Operand> {
        self.rvalue(expr).map(|(operand, _)| operand)
    }

    fn rvalue(&mut self, expr: &Expr) -> LowerResult<Value> {
        match expr {
            Expr::Literal(literal, _) => Ok(match literal {
                Literal::Int(value) if i32::try_from(*value).is_ok() => (int(*value), CType::INT),
                Literal::Int(value) => (int(*value), CType::Scalar(Ty::I64)),
                Literal::Char(c) => (int(char_value(*c)), CType::INT),
                Literal::Double(value) => (
                    Operand::Const(ConstValue::Double(*value)),
                    CType::Scalar(Ty::F64),
                ),
                Literal::String(text) => (
                    Operand::Const(ConstValue::String(text.clone())),
                    CType::Pointer(Box::new(CType::Scalar(Ty::I8))),
                ),
            }),
            Expr::Ident(name, _) => {
                let is_local = self.scopes.iter().any(|scope| scope.contains_key(name));
                match self.context.enums.get(name) {
                    Some(value) if !is_local => Ok((int(*value), CType::INT)),
                    _ => {
                        let place = self.place(expr)?;
                        Ok(self.load(&place))
                    }
                }
            }
            Expr::Unary(UnOp::Deref, ..) | Expr::Index(..) | Expr::Member(..) => {
                let place = self.place(expr)?;
                Ok(self.load(&place))
            }
            Expr::Unary(UnOp::AddrOf, inner, _) => match self.place(inner)? {
                Place::Memory(address, ty) => Ok((address, CType::Pointer(Box::new(ty)))),
                Place::Register(..) => Err(codegen_error("endereco de registrador", "addr")),
            },
            Expr::Unary(op, inner, _) => {
                let (src, ty) = self.rvalue(inner)?;
                if *op == UnOp::Not {
                    let truth = if ty.machine().size() == 8 || ty.machine().is_float() {
                        self.is_true(src, ty.machine())
                    } else {
                        src
                    };
                    return Ok((self.unop(UnOp::Not, truth, Ty::I32), CType::INT));
                }
                if !ty.is_arithmetic() {
                    return Err(codegen_error("operador unario em ponteiro", "unary"));
                }
                let promoted = promote(ty.machine());
                let src = self.convert(src, ty.machine(), promoted);
                Ok((
                    self.unop(op.clone(), src, promoted),
                    CType::Scalar(promoted),
                ))
            }
            Expr::Binary(lhs, op @ (BinOp::And | BinOp::Or), rhs, _) => {
                self.logical(expr, lhs, op, rhs)
            }
            Expr::Binary(lhs, op, rhs, _) => {
                let lhs = self.rvalue(lhs)?;
                let rhs = self.rvalue(rhs)?;
                self.arithmetic(op, lhs, rhs)
            }
            Expr::Assign(target, value, _) => {
                let value = self.rvalue(value)?;
                let place = self.place(target)?;
                self.store(&place, value)
            }
            Expr::CompoundAssign(op, target, value, _) => {
                let place = self.place(target)?;
                let value = self.rvalue(value)?;
                let old = self.load(&place);
                let new = self.arithmetic(op, old, value)?;
                self.store(&place, new)
            }
            Expr::Prefix(op, target, _) => {
                let place = self.place(target)?;
                let old = self.load(&place);
                let op = if matches!(op, crate::common::ast::expr::PrefixOp::Inc) {
                    BinOp::Add
                } else {
                    BinOp::Sub
                };
                let new = self.arithmetic(&op, old, (int(1), CType::INT))?;
                self.store(&place, new)
            }
            Expr::Postfix(op, target, _) => {
                let place = self.place(target)?;
                let (value, ty) = self.load(&place);
                // Uma variável em registrador muda logo abaixo: guarda o valor.
                let old = if matches!(place, Place::Register(..)) {
                    let saved = self.fresh_temp();
                    self.push(TacInstr::Copy {
                        dst: Operand::Temp(saved),
                        src: value,
                        ty: ty.machine(),
                    });
                    Operand::Temp(saved)
                } else {
                    value
                };
                let op = if matches!(op, crate::common::ast::expr::PostfixOp::Inc) {
                    BinOp::Add
                } else {
                    BinOp::Sub
                };
                let new = self.arithmetic(&op, (old.clone(), ty.clone()), (int(1), CType::INT))?;
                self.store(&place, new)?;
                Ok((old, ty))
            }
            Expr::Cast(qty, inner, _) => {
                let value = self.rvalue(inner)?;
                let to = self.context.types.resolve(qty)?;
                if to == CType::Void {
                    return Ok((int(0), CType::Void));
                }
                Ok((self.convert_value(value, &to)?, to))
            }
            Expr::Comma(first, second, _) => {
                self.rvalue(first)?;
                self.rvalue(second)
            }
            Expr::Ternary(cond, then, other, _) => self.ternary(cond, then, other),
            Expr::Call(callee, args, _) => self.call(callee, args),
            Expr::SizeofType(qty, _) => {
                let ty = self.context.types.resolve(qty)?;
                let size = self.context.types.size(&ty)?;
                Ok((int(size), CType::Scalar(Ty::U64)))
            }
            Expr::Sizeof(inner, _) => {
                let size = self.size_of_expr(inner)?;
                Ok((int(size), CType::Scalar(Ty::U64)))
            }
            Expr::InitList(..) => Err(codegen_error("{...} so vale em declaracoes", "init")),
        }
    }

    /// `sizeof expr`: só o tipo interessa, então o código gerado é descartado.
    fn size_of_expr(&mut self, expr: &Expr) -> LowerResult<i64> {
        let emitted = self.instrs.len();
        let ty = match expr {
            Expr::Literal(Literal::String(text), _) => {
                return Ok(c_bytes(text).len() as i64 + 1);
            }
            Expr::Ident(name, _) if self.context.enums.contains_key(name) => CType::INT,
            Expr::Ident(..) | Expr::Index(..) | Expr::Member(..) | Expr::Unary(UnOp::Deref, ..) => {
                let (Place::Register(_, ty) | Place::Memory(_, ty)) = self.place(expr)?;
                ty
            }
            _ => self.rvalue(expr)?.1,
        };
        self.instrs.truncate(emitted);
        self.context.types.size(&ty)
    }

    /// Operação binária sobre valores já calculados, com as conversões de C.
    fn arithmetic(&mut self, op: &BinOp, lhs: Value, rhs: Value) -> LowerResult<Value> {
        let comparison = eval::is_comparison(op);
        match (&lhs.1, &rhs.1) {
            (CType::Pointer(element), CType::Pointer(_)) if *op == BinOp::Sub => {
                let size = self.context.types.size(element)?;
                let bytes = self.binop(BinOp::Sub, lhs.0, rhs.0, Ty::I64);
                let count = if size == 1 {
                    bytes
                } else {
                    self.binop(BinOp::Div, bytes, int(size), Ty::I64)
                };
                return Ok((count, CType::Scalar(Ty::I64)));
            }
            (CType::Pointer(_), _) | (_, CType::Pointer(_)) if comparison => {
                let a = self.convert(lhs.0, lhs.1.machine(), Ty::PTR);
                let b = self.convert(rhs.0, rhs.1.machine(), Ty::PTR);
                return Ok((self.binop(op.clone(), a, b, Ty::PTR), CType::INT));
            }
            (CType::Pointer(element), _) if matches!(op, BinOp::Add | BinOp::Sub) => {
                let size = self.context.types.size(element)?;
                let address = self.element_address(lhs.0, rhs, size, op.clone())?;
                return Ok((address, lhs.1));
            }
            (_, CType::Pointer(element)) if *op == BinOp::Add => {
                let size = self.context.types.size(element)?;
                let address = self.element_address(rhs.0, lhs, size, BinOp::Add)?;
                return Ok((address, rhs.1));
            }
            (a, b) if !a.is_arithmetic() || !b.is_arithmetic() => {
                return Err(codegen_error(
                    "operacao invalida entre estes tipos",
                    "binary",
                ));
            }
            _ => {}
        }

        let (a, b) = (lhs.1.machine(), rhs.1.machine());
        if matches!(op, BinOp::Shl | BinOp::Shr) {
            // O tipo do deslocamento é só o do operando esquerdo.
            let ty = promote(a);
            let value = self.convert(lhs.0, a, ty);
            let amount = self.convert(rhs.0, b, ty);
            return Ok((self.binop(op.clone(), value, amount, ty), CType::Scalar(ty)));
        }
        let ty = common_type(a, b);
        if ty.is_float()
            && matches!(
                op,
                BinOp::Mod | BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor
            )
        {
            return Err(codegen_error(
                "operacao inteira em ponto flutuante",
                "binary",
            ));
        }
        let lhs = self.convert(lhs.0, a, ty);
        let rhs = self.convert(rhs.0, b, ty);
        let result = self.binop(op.clone(), lhs, rhs, ty);
        let ty = if comparison {
            CType::INT
        } else {
            CType::Scalar(ty)
        };
        Ok((result, ty))
    }

    /// `&&` e `||` como valor: o lado direito só roda se precisar.
    fn logical(&mut self, whole: &Expr, lhs: &Expr, op: &BinOp, rhs: &Expr) -> LowerResult<Value> {
        if self.folding {
            let left = self.constant_truth(lhs)?;
            let value = match op {
                BinOp::And => left && self.constant_truth(rhs)?,
                _ => left || self.constant_truth(rhs)?,
            };
            return Ok((int(value as i64), CType::INT));
        }

        let then_label = self.labels.fresh();
        let else_label = self.labels.fresh();
        let end_label = self.labels.fresh();
        let dst = self.fresh_temp();
        self.condition(whole, then_label, else_label)?;
        for (label, value) in [(then_label, 1), (else_label, 0)] {
            self.push(TacInstr::Label(label));
            self.push(TacInstr::Copy {
                dst: Operand::Temp(dst),
                src: int(value),
                ty: Ty::I32,
            });
            if value == 1 {
                self.push(TacInstr::Jump { label: end_label });
            }
        }
        self.push(TacInstr::Label(end_label));
        Ok((Operand::Temp(dst), CType::INT))
    }

    fn constant_truth(&mut self, expr: &Expr) -> LowerResult<bool> {
        let (value, ty) = self.rvalue(expr)?;
        match self.is_true(value, ty.machine()) {
            Operand::Const(ConstValue::Int(value)) => Ok(value != 0),
            _ => Err(codegen_error("a expressao precisa ser constante", "const")),
        }
    }

    /// Desvia para `then_label` ou `else_label` conforme o valor de `expr`.
    fn condition(
        &mut self,
        expr: &Expr,
        then_label: LabelId,
        else_label: LabelId,
    ) -> LowerResult<()> {
        match expr {
            Expr::Unary(UnOp::Not, inner, _) => self.condition(inner, else_label, then_label),
            Expr::Binary(lhs, op @ (BinOp::And | BinOp::Or), rhs, _) => {
                let next = self.labels.fresh();
                if *op == BinOp::And {
                    self.condition(lhs, next, else_label)?;
                } else {
                    self.condition(lhs, then_label, next)?;
                }
                self.push(TacInstr::Label(next));
                self.condition(rhs, then_label, else_label)
            }
            _ => {
                let (value, ty) = self.rvalue(expr)?;
                if matches!(ty, CType::Struct(_) | CType::Void) {
                    return Err(codegen_error("condicao precisa ser escalar", "cond"));
                }
                let machine = ty.machine();
                let cond = if machine.is_float() || machine.size() == 8 {
                    self.is_true(value, machine)
                } else {
                    value
                };
                self.push(TacInstr::CondJump {
                    cond,
                    then_label,
                    else_label,
                });
                Ok(())
            }
        }
    }

    fn ternary(&mut self, cond: &Expr, then: &Expr, other: &Expr) -> LowerResult<Value> {
        if self.folding {
            let branch = if self.constant_truth(cond)? {
                then
            } else {
                other
            };
            return self.rvalue(branch);
        }

        let then_label = self.labels.fresh();
        let else_label = self.labels.fresh();
        let end_label = self.labels.fresh();
        self.condition(cond, then_label, else_label)?;

        self.push(TacInstr::Label(then_label));
        let then_value = self.rvalue(then)?;
        let then_end = self.instrs.len();
        self.push(TacInstr::Label(else_label));
        let else_value = self.rvalue(other)?;

        let ty = match (&then_value.1, &else_value.1) {
            (CType::Void, _) | (_, CType::Void) => CType::Void,
            (a, b) if a.is_arithmetic() && b.is_arithmetic() => {
                CType::Scalar(common_type(a.machine(), b.machine()))
            }
            // `p ? p : 0`: vale o tipo do lado que é ponteiro.
            (a, b) if a.is_arithmetic() => b.clone(),
            (a, _) => a.clone(),
        };
        let dst = self.fresh_temp();
        if ty != CType::Void {
            self.select_branch(dst, else_value, &ty)?;
        }
        self.push(TacInstr::Label(end_label));

        // O tipo comum só é conhecido depois do segundo ramo; o fim do primeiro
        // é gerado agora e encaixado no lugar dele.
        let tail = std::mem::take(&mut self.instrs);
        if ty != CType::Void {
            self.select_branch(dst, then_value, &ty)?;
        }
        self.push(TacInstr::Jump { label: end_label });
        let then_tail = std::mem::replace(&mut self.instrs, tail);
        self.instrs.splice(then_end..then_end, then_tail);
        Ok((Operand::Temp(dst), ty))
    }

    fn select_branch(&mut self, dst: TempId, value: Value, ty: &CType) -> LowerResult<()> {
        let src = self.convert_value(value, ty)?;
        self.push(TacInstr::Copy {
            dst: Operand::Temp(dst),
            src,
            ty: ty.machine(),
        });
        Ok(())
    }

    fn call(&mut self, callee: &Expr, args: &[Expr]) -> LowerResult<Value> {
        let Expr::Ident(name, _) = callee else {
            return Err(codegen_error("chamada por ponteiro nao suportada", "call"));
        };
        let signature = match self.context.functions.get(name) {
            Some(signature) => Some(signature.clone()),
            None => match libc::lookup(name) {
                Some(function) => {
                    let types = &self.context.types;
                    let params = function.params.iter().map(|p| types.resolve(p));
                    Some(Signature {
                        ret: types.resolve(&function.ret)?,
                        params: params.collect::<LowerResult<_>>()?,
                    })
                }
                None => None,
            },
        };

        let mut operands = Vec::with_capacity(args.len() + 1);
        let mut arg_tys = Vec::with_capacity(args.len() + 1);
        let ret = signature.as_ref().map_or(CType::INT, |s| s.ret.clone());
        let mut returned = None;
        if matches!(ret, CType::Struct(_)) {
            let slot = self.scratch_slot(&ret)?;
            operands.push(slot.clone());
            arg_tys.push(Ty::PTR);
            returned = Some(slot);
        }
        for (index, arg) in args.iter().enumerate() {
            let value = self.rvalue(arg)?;
            let param = signature.as_ref().and_then(|s| s.params.get(index));
            let to = match param {
                Some(param) => param.clone(),
                // Argumento variádico: float vira double, inteiros são promovidos.
                None if value.1.is_arithmetic() => CType::Scalar(match value.1.machine() {
                    Ty::F32 => Ty::F64,
                    other => promote(other),
                }),
                None => value.1.clone(),
            };
            operands.push(self.convert_value(value, &to)?);
            arg_tys.push(to.machine());
        }

        let has_value = returned.is_none() && ret != CType::Void;
        let dst = has_value.then(|| self.fresh_temp());
        self.push(TacInstr::Call {
            dst,
            fn_name: name.clone(),
            args: operands,
            arg_tys,
            ret: has_value.then(|| ret.machine()),
        });
        let value = returned.or(dst.map(Operand::Temp)).unwrap_or(int(0));
        Ok((value, ret))
    }

    // ── Comandos ────────────────────────────────────────────────────────────

    pub fn lower_stmt(&mut self, stmt: &Stmt) -> LowerResult<()> {
        self.statement(stmt, ControlLabels::default())
    }

    fn statement(&mut self, stmt: &Stmt, control: ControlLabels) -> LowerResult<()> {
        match stmt {
            Stmt::Block(stmts, _) => {
                self.with_scope(|l| stmts.iter().try_for_each(|s| l.statement(s, control)))
            }
            Stmt::DeclList(decls, _) => decls.iter().try_for_each(|d| self.statement(d, control)),
            Stmt::VarDecl(qty, name, init, _) => {
                let ty = self.context.types.resolve(qty)?;
                let place = self.declare_local(name, &ty)?;
                match (init, place) {
                    (None, _) => Ok(()),
                    (Some(init), Place::Memory(address, ty)) => {
                        if ty.is_aggregate() && !self.fills(&ty, init)? {
                            let size = self.context.types.size(&ty)?;
                            self.push(TacInstr::ZeroBlock {
                                addr: address.clone(),
                                size,
                            });
                        }
                        self.initialize(address, &ty, init)
                    }
                    (Some(init), place) => {
                        let value = self.rvalue(single_item(init))?;
                        self.store(&place, value).map(|_| ())
                    }
                }
            }
            Stmt::StaticDecl(decl, _) => {
                let Stmt::VarDecl(qty, name, init, _) = decl.as_ref() else {
                    return Err(codegen_error("static so vale em variaveis", "static"));
                };
                let ty = self.context.types.resolve(qty)?;
                let unique = self.unique_name(name);
                let symbol = format!("{}.{unique}", self.function);
                self.bind(name, Binding::Static(symbol.clone(), ty.clone()));
                let global = static_object(&self.context, symbol, &ty, init.as_ref())?;
                self.statics.push(global);
                Ok(())
            }
            Stmt::If(cond, then, other, _) => {
                let then_label = self.labels.fresh();
                let else_label = self.labels.fresh();
                let end_label = self.labels.fresh();
                self.condition(cond, then_label, else_label)?;
                self.push(TacInstr::Label(then_label));
                self.statement(then, control)?;
                self.jump_unless_terminated(end_label);
                self.push(TacInstr::Label(else_label));
                if let Some(other) = other {
                    self.statement(other, control)?;
                }
                self.push(TacInstr::Label(end_label));
                Ok(())
            }
            Stmt::While(cond, body, _) => {
                let cond_label = self.labels.fresh();
                let body_label = self.labels.fresh();
                let end_label = self.labels.fresh();
                self.push(TacInstr::Label(cond_label));
                self.condition(cond, body_label, end_label)?;
                self.push(TacInstr::Label(body_label));
                self.statement(body, loop_labels(end_label, cond_label))?;
                self.jump_unless_terminated(cond_label);
                self.push(TacInstr::Label(end_label));
                Ok(())
            }
            Stmt::DoWhile(cond, body, _) => {
                let body_label = self.labels.fresh();
                let cond_label = self.labels.fresh();
                let end_label = self.labels.fresh();
                self.push(TacInstr::Label(body_label));
                self.statement(body, loop_labels(end_label, cond_label))?;
                self.push(TacInstr::Label(cond_label));
                self.condition(cond, body_label, end_label)?;
                self.push(TacInstr::Label(end_label));
                Ok(())
            }
            Stmt::For(init, cond, step, body, _) => self.with_scope(|l| {
                if let Some(init) = init {
                    l.statement(init, control)?;
                }
                let cond_label = l.labels.fresh();
                let body_label = l.labels.fresh();
                let step_label = l.labels.fresh();
                let end_label = l.labels.fresh();
                l.push(TacInstr::Label(cond_label));
                if let Some(cond) = cond {
                    l.condition(cond, body_label, end_label)?;
                }
                l.push(TacInstr::Label(body_label));
                l.statement(body, loop_labels(end_label, step_label))?;
                l.push(TacInstr::Label(step_label));
                if let Some(step) = step {
                    l.rvalue(step)?;
                }
                l.push(TacInstr::Jump { label: cond_label });
                l.push(TacInstr::Label(end_label));
                Ok(())
            }),
            Stmt::Switch(value, cases, _) => self.switch(value, cases, control),
            Stmt::Break(_) => match control.break_label {
                Some(label) => {
                    self.push(TacInstr::Jump { label });
                    Ok(())
                }
                None => Err(codegen_error("break fora de loop ou switch", "break")),
            },
            Stmt::Continue(_) => match control.continue_label {
                Some(label) => {
                    self.push(TacInstr::Jump { label });
                    Ok(())
                }
                None => Err(codegen_error("continue fora de loop", "continue")),
            },
            Stmt::ExprStmt(expr, _) => self.rvalue(expr).map(|_| ()),
            Stmt::Return(None, _) => {
                self.push(TacInstr::Return {
                    val: None,
                    ty: None,
                });
                Ok(())
            }
            Stmt::Return(Some(expr), _) => {
                let value = self.rvalue(expr)?;
                let ret = self.ret.clone();
                let val = self.convert_value(value, &ret)?;
                if matches!(ret, CType::Struct(_)) {
                    let size = self.context.types.size(&ret)?;
                    self.push(TacInstr::CopyBlock {
                        dst: Operand::Var(RETURN_POINTER.to_string()),
                        src: val,
                        size,
                    });
                    self.push(TacInstr::Return {
                        val: None,
                        ty: None,
                    });
                } else {
                    self.push(TacInstr::Return {
                        val: Some(val),
                        ty: Some(ret.machine()),
                    });
                }
                Ok(())
            }
        }
    }

    fn switch(
        &mut self,
        value: &Expr,
        cases: &[SwitchCase],
        control: ControlLabels,
    ) -> LowerResult<()> {
        let (value, ty) = self.rvalue(value)?;
        if !ty.is_arithmetic() || ty.machine().is_float() {
            return Err(codegen_error("switch precisa de um inteiro", "switch"));
        }
        let promoted = promote(ty.machine());
        let value = self.convert(value, ty.machine(), promoted);
        let end_label = self.labels.fresh();
        let labels: Vec<LabelId> = cases.iter().map(|_| self.labels.fresh()).collect();

        let mut fallback = end_label;
        for (case, label) in cases.iter().zip(&labels) {
            let expr = match &case.label {
                SwitchLabel::Case(expr) => expr,
                SwitchLabel::Default => {
                    fallback = *label;
                    continue;
                }
            };
            let constant = constant_int(&self.context, expr)?;
            let cond = self.binop(
                BinOp::Eq,
                value.clone(),
                int(promoted.wrap(constant)),
                promoted,
            );
            let next = self.labels.fresh();
            self.push(TacInstr::CondJump {
                cond,
                then_label: *label,
                else_label: next,
            });
            self.push(TacInstr::Label(next));
        }
        self.push(TacInstr::Jump { label: fallback });

        // Os corpos vêm em sequência: sem `break`, um caso cai no seguinte.
        let control = ControlLabels {
            break_label: Some(end_label),
            ..control
        };
        self.with_scope(|l| {
            for (case, label) in cases.iter().zip(&labels) {
                l.push(TacInstr::Label(*label));
                for stmt in &case.stmts {
                    l.statement(stmt, control)?;
                }
            }
            Ok(())
        })?;
        self.push(TacInstr::Label(end_label));
        Ok(())
    }

    // ── Inicialização de agregados ──────────────────────────────────────────

    /// O inicializador escreve todos os bytes do objeto? Se não, o resto precisa
    /// ser zerado antes.
    fn fills(&self, ty: &CType, init: &Expr) -> LowerResult<bool> {
        Ok(match (ty, init) {
            (CType::Array(element, len), Expr::InitList(items, _)) => {
                if (items.len() as i64) < *len {
                    return Ok(false);
                }
                for item in items {
                    if !self.fills(element, item)? {
                        return Ok(false);
                    }
                }
                true
            }
            // Pode haver folga entre campos; zerar sai barato e é previsível.
            (CType::Struct(_), Expr::InitList(..)) => false,
            (CType::Array(_, len), Expr::Literal(Literal::String(text), _)) => {
                c_bytes(text).len() as i64 + 1 >= *len
            }
            _ => true,
        })
    }

    fn initialize(&mut self, address: Operand, ty: &CType, init: &Expr) -> LowerResult<()> {
        match (ty, init) {
            (CType::Array(element, len), Expr::Literal(Literal::String(text), _))
                if element.machine().size() == 1 =>
            {
                let size = (c_bytes(text).len() as i64 + 1).min(*len);
                self.push(TacInstr::CopyBlock {
                    dst: address,
                    src: Operand::Const(ConstValue::String(text.clone())),
                    size,
                });
                Ok(())
            }
            (CType::Array(element, _), Expr::InitList(items, _)) => {
                let size = self.context.types.size(element)?;
                for (index, item) in items.iter().enumerate() {
                    let part = self.offset(address.clone(), index as i64 * size);
                    self.initialize(part, element, item)?;
                }
                Ok(())
            }
            (CType::Struct(name), Expr::InitList(items, _)) => {
                let context = Rc::clone(&self.context);
                for (field, item) in context.types.layout(name)?.fields.iter().zip(items) {
                    let part = self.offset(address.clone(), field.offset);
                    self.initialize(part, &field.ty, item)?;
                }
                Ok(())
            }
            (CType::Array(..), _) => Err(codegen_error("array precisa de {...}", "init")),
            _ => {
                let value = self.rvalue(single_item(init))?;
                self.store(&Place::Memory(address, ty.clone()), value)
                    .map(|_| ())
            }
        }
    }
}

impl Default for Lowerer {
    fn default() -> Self {
        Self::new()
    }
}

// ── Constantes ──────────────────────────────────────────────────────────────

fn int(value: i64) -> Operand {
    Operand::Const(ConstValue::Int(value))
}

fn zero(ty: Ty) -> Operand {
    Operand::Const(if ty.is_float() {
        ConstValue::Double(0.0)
    } else {
        ConstValue::Int(0)
    })
}

/// `{ x }` inicializando um escalar vale `x`.
fn single_item(init: &Expr) -> &Expr {
    match init {
        Expr::InitList(items, _) if items.len() == 1 => single_item(&items[0]),
        other => other,
    }
}

fn promote(ty: Ty) -> Ty {
    if !ty.is_float() && ty.size() < 4 {
        Ty::I32
    } else {
        ty
    }
}

/// Conversões aritméticas usuais: o tipo em que `a op b` é calculado.
fn common_type(a: Ty, b: Ty) -> Ty {
    let (a, b) = (promote(a), promote(b));
    [Ty::F64, Ty::F32, Ty::U64, Ty::I64, Ty::U32]
        .into_iter()
        .find(|ty| a == *ty || b == *ty)
        .unwrap_or(Ty::I32)
}

pub fn fold_binop(op: &BinOp, lhs: &Operand, rhs: &Operand, ty: Ty) -> Option<ConstValue> {
    match (lhs, rhs) {
        (Operand::Const(ConstValue::Int(a)), Operand::Const(ConstValue::Int(b)))
            if !ty.is_float() =>
        {
            eval::int_binop(op, ty, *a, *b).map(ConstValue::Int)
        }
        (Operand::Const(ConstValue::Double(a)), Operand::Const(ConstValue::Double(b)))
            if ty.is_float() =>
        {
            eval::float_binop(op, ty, *a, *b).map(|result| match result {
                eval::FloatResult::Number(value) => ConstValue::Double(value),
                eval::FloatResult::Truth(value) => ConstValue::Int(value as i64),
            })
        }
        _ => None,
    }
}

pub fn fold_unop(op: &UnOp, src: &Operand, ty: Ty) -> Option<ConstValue> {
    match src {
        Operand::Const(ConstValue::Int(value)) => {
            eval::int_unop(op, ty, *value).map(ConstValue::Int)
        }
        Operand::Const(ConstValue::Double(value)) if *op == UnOp::Neg => {
            Some(ConstValue::Double(-value))
        }
        _ => None,
    }
}

pub fn fold_cast(value: &ConstValue, from: Ty, to: Ty) -> Option<ConstValue> {
    Some(match value {
        ConstValue::Int(value) if to.is_float() => {
            ConstValue::Double(eval::int_to_float(*value, from, to))
        }
        ConstValue::Int(value) => ConstValue::Int(to.wrap(*value)),
        ConstValue::Double(value) if to == Ty::F32 => ConstValue::Double(*value as f32 as f64),
        ConstValue::Double(value) if to == Ty::F64 => ConstValue::Double(*value),
        ConstValue::Double(value) => ConstValue::Int(eval::float_to_int(*value, to)?),
        ConstValue::String(_) => return None,
    })
}

/// Valor de uma expressão que precisa ser conhecida na compilação, com um
/// deslocamento quando ela é um endereço (`&v[2]`).
fn constant(context: &Rc<Context>, expr: &Expr, to: &CType) -> LowerResult<(Operand, i64)> {
    let mut lowerer = Lowerer::with_context(Rc::clone(context));
    lowerer.folding = true;
    let value = lowerer.rvalue(expr)?;
    let value = lowerer.convert_value(value, to)?;
    match (value, lowerer.instrs.as_slice()) {
        (value @ (Operand::Const(_) | Operand::Global(_)), []) => Ok((value, 0)),
        (
            Operand::Temp(result),
            [TacInstr::BinOp {
                dst,
                op: BinOp::Add,
                lhs,
                rhs: Operand::Const(ConstValue::Int(offset)),
                ty: Ty::U64,
            }],
        ) if result == *dst && !matches!(lhs, Operand::Var(_)) => Ok((lhs.clone(), *offset)),
        _ => Err(codegen_error("a expressao precisa ser constante", "const")),
    }
}

fn constant_int(context: &Rc<Context>, expr: &Expr) -> LowerResult<i64> {
    match constant(context, expr, &CType::Scalar(Ty::I64))? {
        (Operand::Const(ConstValue::Int(value)), 0) => Ok(value),
        _ => Err(codegen_error("a constante precisa ser inteira", "const")),
    }
}

/// Monta os bytes iniciais de um objeto com duração estática.
fn static_object(
    context: &Rc<Context>,
    name: String,
    ty: &CType,
    init: Option<&Expr>,
) -> LowerResult<TacGlobal> {
    let (size, align) = context.types.size_align(ty)?;
    let mut global = TacGlobal {
        name,
        size,
        align,
        data: Vec::new(),
        refs: Vec::new(),
    };
    if let Some(init) = init {
        global.data = vec![0; size as usize];
        static_init(context, &mut global, 0, ty, init)?;
        if global.refs.is_empty() && global.data.iter().all(|byte| *byte == 0) {
            global.data.clear();
        }
    }
    Ok(global)
}

fn static_init(
    context: &Rc<Context>,
    global: &mut TacGlobal,
    offset: usize,
    ty: &CType,
    init: &Expr,
) -> LowerResult<()> {
    match (ty, init) {
        (CType::Array(element, len), Expr::Literal(Literal::String(text), _))
            if element.machine().size() == 1 =>
        {
            for (index, byte) in c_bytes(text).into_iter().take(*len as usize).enumerate() {
                global.data[offset + index] = byte;
            }
            Ok(())
        }
        (CType::Array(element, _), Expr::InitList(items, _)) => {
            let size = context.types.size(element)? as usize;
            items.iter().enumerate().try_for_each(|(index, item)| {
                static_init(context, global, offset + index * size, element, item)
            })
        }
        (CType::Struct(name), Expr::InitList(items, _)) => {
            let fields = &context.types.layout(name)?.fields;
            fields.iter().zip(items).try_for_each(|(field, item)| {
                let offset = offset + field.offset as usize;
                static_init(context, global, offset, &field.ty, item)
            })
        }
        (CType::Array(..) | CType::Struct(_), _) => {
            Err(codegen_error("inicializador precisa ser {...}", "init"))
        }
        _ => {
            let machine = ty.machine();
            let size = machine.size() as usize;
            let bytes = match constant(context, single_item(init), ty)? {
                (Operand::Const(ConstValue::Int(value)), add) => {
                    value.wrapping_add(add).to_le_bytes()
                }
                (Operand::Const(ConstValue::Double(value)), _) if machine == Ty::F32 => {
                    ((value as f32).to_bits() as u64).to_le_bytes()
                }
                (Operand::Const(ConstValue::Double(value)), _) => value.to_bits().to_le_bytes(),
                (Operand::Const(ConstValue::String(text)), add) => {
                    global.refs.push((offset, StaticRef::String(text, add)));
                    [0; 8]
                }
                (Operand::Global(name), add) => {
                    global.refs.push((offset, StaticRef::Global(name, add)));
                    [0; 8]
                }
                _ => return Err(codegen_error("a expressao precisa ser constante", "init")),
            };
            global.data[offset..offset + size].copy_from_slice(&bytes[..size]);
            Ok(())
        }
    }
}

fn loop_labels(break_label: LabelId, continue_label: LabelId) -> ControlLabels {
    ControlLabels {
        break_label: Some(break_label),
        continue_label: Some(continue_label),
    }
}

// ── Funções e programa ──────────────────────────────────────────────────────

pub fn lower_function(decl: &Decl) -> LowerResult<TacFunction> {
    lower_function_in(&Rc::new(Context::default()), decl).map(|(function, _)| function)
}

fn lower_function_in(
    context: &Rc<Context>,
    decl: &Decl,
) -> LowerResult<(TacFunction, Vec<TacGlobal>)> {
    let Decl::Function(ret, name, params, body, _) = decl else {
        return Err(codegen_error("esperava uma funcao", "function"));
    };
    let mut lowerer = Lowerer::with_context(Rc::clone(context));
    lowerer.function = name.clone();
    lowerer.ret = context.types.resolve(ret)?;
    for stmt in body {
        addressed_in_stmt(stmt, &mut lowerer.addressed);
    }

    let mut function = TacFunction {
        name: name.clone(),
        ..TacFunction::default()
    };
    if matches!(lowerer.ret, CType::Struct(_)) {
        function.params.push(RETURN_POINTER.to_string());
        function.param_tys.push(Ty::PTR);
    }
    for (qty, param) in params {
        let ty = context.types.resolve(qty)?;
        function.param_tys.push(ty.machine());
        match lowerer.declare_local(param, &ty)? {
            Place::Register(name, _) => function.params.push(name),
            // Precisa de endereço: chega em registrador e é gravado no frame.
            // Uma struct chega pelo endereço, e aqui ganha a cópia da função.
            place @ Place::Memory(..) => {
                let incoming = format!("{param}.in");
                function.params.push(incoming.clone());
                lowerer.store(&place, (Operand::Var(incoming), ty))?;
            }
        }
    }

    for stmt in body {
        lowerer.lower_stmt(stmt)?;
    }
    if !matches!(lowerer.instrs.last(), Some(TacInstr::Return { .. })) {
        // `main` sem `return` devolve 0, por definição da linguagem.
        let is_main = name == "main";
        lowerer.push(TacInstr::Return {
            val: is_main.then(|| int(0)),
            ty: is_main.then_some(Ty::I32),
        });
    }

    function.slots = std::mem::take(&mut lowerer.slots);
    let statics = std::mem::take(&mut lowerer.statics);
    function.instrs = lowerer.finish();
    Ok((function, statics))
}

pub fn lower_program(prog: &Program) -> LowerResult<TacProgram> {
    let mut context = Rc::new(Context::default());
    let mut globals: Vec<TacGlobal> = Vec::new();

    for decl in &prog.decls {
        match decl {
            Decl::Typedef(qty, name, _) => {
                Rc::make_mut(&mut context).types.add_alias(name, qty)?;
            }
            Decl::StructDecl(name, fields, _) => {
                Rc::make_mut(&mut context).types.add_struct(name, fields)?;
            }
            Decl::EnumDecl(_, variants, _) => {
                let mut next = 0;
                for (name, value) in variants {
                    if let Some(expr) = value {
                        next = constant_int(&context, expr)?;
                    }
                    Rc::make_mut(&mut context).enums.insert(name.clone(), next);
                    next += 1;
                }
            }
            Decl::GlobalVar(qty, name, init, _) => {
                let ty = context.types.resolve(qty)?;
                Rc::make_mut(&mut context)
                    .globals
                    .insert(name.clone(), ty.clone());
                globals.push(static_object(&context, name.clone(), &ty, init.as_ref())?);
            }
            Decl::Function(ret, name, params, ..) | Decl::Prototype(ret, name, params, _) => {
                let types = &context.types;
                let signature = Signature {
                    ret: types.resolve(ret)?,
                    params: params
                        .iter()
                        .map(|(qty, _)| types.resolve(qty))
                        .collect::<LowerResult<_>>()?,
                };
                Rc::make_mut(&mut context)
                    .functions
                    .insert(name.clone(), signature);
            }
        }
    }

    let mut functions = Vec::new();
    for decl in &prog.decls {
        if matches!(decl, Decl::Function(..)) {
            let (function, statics) = lower_function_in(&context, decl)?;
            functions.push(function);
            globals.extend(statics);
        }
    }
    Ok(TacProgram { globals, functions })
}

// ── Variáveis cujo endereço é tomado ────────────────────────────────────────

fn addressed_in_stmt(stmt: &Stmt, names: &mut HashSet<String>) {
    match stmt {
        Stmt::Block(stmts, _) | Stmt::DeclList(stmts, _) => {
            stmts.iter().for_each(|s| addressed_in_stmt(s, names));
        }
        Stmt::If(cond, then, other, _) => {
            addressed_in_expr(cond, names);
            addressed_in_stmt(then, names);
            if let Some(other) = other {
                addressed_in_stmt(other, names);
            }
        }
        Stmt::While(cond, body, _) | Stmt::DoWhile(cond, body, _) => {
            addressed_in_expr(cond, names);
            addressed_in_stmt(body, names);
        }
        Stmt::For(init, cond, step, body, _) => {
            if let Some(init) = init {
                addressed_in_stmt(init, names);
            }
            for expr in [cond, step].into_iter().flatten() {
                addressed_in_expr(expr, names);
            }
            addressed_in_stmt(body, names);
        }
        Stmt::Switch(value, cases, _) => {
            addressed_in_expr(value, names);
            for stmt in cases.iter().flat_map(|case| &case.stmts) {
                addressed_in_stmt(stmt, names);
            }
        }
        Stmt::ExprStmt(expr, _)
        | Stmt::Return(Some(expr), _)
        | Stmt::VarDecl(_, _, Some(expr), _) => addressed_in_expr(expr, names),
        Stmt::StaticDecl(..)
        | Stmt::VarDecl(..)
        | Stmt::Return(None, _)
        | Stmt::Break(_)
        | Stmt::Continue(_) => {}
    }
}

fn addressed_in_expr(expr: &Expr, names: &mut HashSet<String>) {
    match expr {
        Expr::Unary(op, inner, _) => {
            if let (UnOp::AddrOf, Expr::Ident(name, _)) = (op, inner.as_ref()) {
                names.insert(name.clone());
            }
            addressed_in_expr(inner, names);
        }
        Expr::Prefix(_, inner, _)
        | Expr::Postfix(_, inner, _)
        | Expr::Cast(_, inner, _)
        | Expr::Sizeof(inner, _)
        | Expr::Member(inner, ..) => addressed_in_expr(inner, names),
        Expr::Binary(a, _, b, _)
        | Expr::CompoundAssign(_, a, b, _)
        | Expr::Index(a, b, _)
        | Expr::Assign(a, b, _)
        | Expr::Comma(a, b, _) => {
            addressed_in_expr(a, names);
            addressed_in_expr(b, names);
        }
        Expr::Ternary(a, b, c, _) => {
            for expr in [a, b, c] {
                addressed_in_expr(expr, names);
            }
        }
        Expr::Call(_, items, _) | Expr::InitList(items, _) => {
            items.iter().for_each(|item| addressed_in_expr(item, names));
        }
        Expr::Literal(..) | Expr::Ident(..) | Expr::SizeofType(..) => {}
    }
}
