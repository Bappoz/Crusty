//! Tipos C já resolvidos, com tamanho, alinhamento e layout de structs.

use std::collections::HashMap;

use crate::common::ast::ast::{QualifierType, Type};
use crate::common::errors::types::CodegenError;
use crate::ir::tac::Ty;

pub type LowerResult<T> = Result<T, CodegenError>;

pub fn codegen_error(message: impl Into<String>, instruction: &str) -> CodegenError {
    CodegenError {
        message: message.into(),
        instruction: Some(instruction.to_string()),
    }
}

/// Tipo de uma expressão C, sem aliases e com o sinal embutido nos inteiros.
#[derive(Debug, Clone, PartialEq)]
pub enum CType {
    Void,
    Bool,
    Scalar(Ty),
    Pointer(Box<CType>),
    Array(Box<CType>, i64),
    Struct(String),
}

impl CType {
    pub const INT: CType = CType::Scalar(Ty::I32);

    /// Tipo de máquina de um valor escalar; agregados viajam pelo endereço.
    pub fn machine(&self) -> Ty {
        match self {
            CType::Scalar(ty) => *ty,
            CType::Bool => Ty::U8,
            _ => Ty::PTR,
        }
    }

    pub fn is_aggregate(&self) -> bool {
        matches!(self, CType::Array(..) | CType::Struct(_))
    }

    pub fn is_arithmetic(&self) -> bool {
        matches!(self, CType::Scalar(_) | CType::Bool)
    }
}

#[derive(Debug, Clone)]
pub struct Field {
    pub name: String,
    pub offset: i64,
    pub ty: CType,
}

#[derive(Debug, Clone)]
pub struct StructLayout {
    pub fields: Vec<Field>,
    pub size: i64,
    pub align: i64,
}

#[derive(Debug, Clone, Default)]
pub struct TypeTable {
    aliases: HashMap<String, CType>,
    structs: HashMap<String, StructLayout>,
}

impl TypeTable {
    pub fn add_alias(&mut self, name: &str, qty: &QualifierType) -> LowerResult<()> {
        let ty = self.resolve(qty)?;
        self.aliases.insert(name.to_string(), ty);
        Ok(())
    }

    pub fn add_struct(
        &mut self,
        name: &str,
        fields: &[(QualifierType, String)],
    ) -> LowerResult<()> {
        let mut layout = StructLayout {
            fields: Vec::with_capacity(fields.len()),
            size: 0,
            align: 1,
        };
        for (qty, field) in fields {
            let ty = self.resolve(qty)?;
            let (size, align) = self.size_align(&ty)?;
            let offset = align_up(layout.size, align);
            layout.size = offset + size;
            layout.align = layout.align.max(align);
            layout.fields.push(Field {
                name: field.clone(),
                offset,
                ty,
            });
        }
        layout.size = align_up(layout.size, layout.align);
        self.structs.insert(name.to_string(), layout);
        Ok(())
    }

    pub fn layout(&self, name: &str) -> LowerResult<&StructLayout> {
        self.structs
            .get(name)
            .ok_or_else(|| codegen_error(format!("struct '{name}' usada sem definicao"), "struct"))
    }

    pub fn resolve(&self, qty: &QualifierType) -> LowerResult<CType> {
        self.resolve_type(&qty.ty, qty.is_unsigned)
    }

    fn resolve_type(&self, ty: &Type, unsigned: bool) -> LowerResult<CType> {
        let int = |signed, plain| CType::Scalar(if unsigned { plain } else { signed });
        Ok(match ty {
            Type::Char => int(Ty::I8, Ty::U8),
            Type::Short => int(Ty::I16, Ty::U16),
            Type::Int => int(Ty::I32, Ty::U32),
            Type::Long => int(Ty::I64, Ty::U64),
            Type::Enum(_) => CType::INT,
            Type::Bool => CType::Bool,
            Type::Float => CType::Scalar(Ty::F32),
            Type::Double => CType::Scalar(Ty::F64),
            Type::Void => CType::Void,
            Type::Pointer(inner) => CType::Pointer(Box::new(self.resolve_type(inner, unsigned)?)),
            Type::Array(inner, Some(len)) => {
                CType::Array(Box::new(self.resolve_type(inner, unsigned)?), *len as i64)
            }
            Type::Array(_, None) => {
                return Err(codegen_error(
                    "o tamanho do array precisa ser uma constante",
                    "array",
                ))
            }
            Type::Struct(name) => CType::Struct(name.clone()),
            Type::Alias(name) => self
                .aliases
                .get(name)
                .cloned()
                .ok_or_else(|| codegen_error(format!("tipo '{name}' desconhecido"), "type"))?,
            Type::Function(..) => {
                return Err(codegen_error("ponteiro para funcao nao suportado", "type"))
            }
        })
    }

    pub fn size(&self, ty: &CType) -> LowerResult<i64> {
        self.size_align(ty).map(|(size, _)| size)
    }

    pub fn size_align(&self, ty: &CType) -> LowerResult<(i64, i64)> {
        Ok(match ty {
            CType::Void => return Err(codegen_error("void nao tem tamanho", "sizeof")),
            CType::Array(inner, len) => {
                let (size, align) = self.size_align(inner)?;
                let total = size
                    .checked_mul(*len)
                    .filter(|total| *total <= i32::MAX as i64)
                    .ok_or_else(|| codegen_error("array grande demais", "array"))?;
                (total, align)
            }
            CType::Struct(name) => {
                let layout = self.layout(name)?;
                (layout.size, layout.align)
            }
            scalar => (scalar.machine().size(), scalar.machine().size()),
        })
    }
}

pub fn align_up(value: i64, alignment: i64) -> i64 {
    (value + alignment - 1) / alignment * alignment
}
