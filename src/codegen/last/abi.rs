//! Auxiliares da convencao de chamada System V AMD64 ABI.
//!
//! Resumo do System V AMD64:
//! - Argumentos inteiros: `rdi`, `rsi`, `rdx`, `rcx`, `r8`, `r9` (depois stack)
//! - Argumentos `float`/`double`: `xmm0`-`xmm7` (depois stack)
//! - Retorno: `rax` ou `xmm0`
//! - Todos os `xmm` sao caller-saved
//! - caller-saved: `rax`, `rcx`, `rdx`, `rsi`, `rdi`, `r8`-`r11`
//! - callee-saved: `rbx`, `rbp`, `r12`-`r15`

use crate::codegen::reg_alloc::Register;

/// Registradores usados para passar argumentos inteiros, em ordem.
pub const ARG_REGISTERS: [Register; 6] = [
    Register::Rdi,
    Register::Rsi,
    Register::Rdx,
    Register::Rcx,
    Register::R8,
    Register::R9,
];

/// Quantidade maxima de argumentos passados em registrador (antes da stack).
pub const MAX_REG_ARGS: usize = ARG_REGISTERS.len();

/// Offset positivo, a partir de `%rbp`, onde o enesimo argumento passado na
/// stack do chamador fica disponivel dentro da funcao chamada.
///
/// Para `index >= MAX_REG_ARGS`, o argumento chega em `16 + 8 * (index - 6)`
/// bytes acima de `%rbp` (acima do return address e do `%rbp` salvo).
pub fn stack_arg_offset(index: usize) -> i64 {
    debug_assert!(index >= MAX_REG_ARGS);
    16 + 8 * (index - MAX_REG_ARGS) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arg_registers_match_system_v_order() {
        let names = ARG_REGISTERS.map(|register| register.name(8));
        assert_eq!(names, ["%rdi", "%rsi", "%rdx", "%rcx", "%r8", "%r9"]);
    }

    #[test]
    fn stack_arg_offsets_skip_saved_rbp_and_return_addr() {
        // 16 = return address (8) + saved %rbp (8).
        assert_eq!(stack_arg_offset(6), 16);
        assert_eq!(stack_arg_offset(7), 24);
        assert_eq!(stack_arg_offset(10), 48);
    }
}
