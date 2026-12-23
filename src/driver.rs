//! O caminho do fonte C até a TAC otimizada, usado pelo executável, pelo
//! playground e pelos testes.

use crate::analyser::analyse_with_builtins;
use crate::codegen::inter::opt::{optimize, OptLevel};
use crate::codegen::last;
use crate::common::errors::report::{Report, ToReport};
use crate::common::errors::types::{CodegenError, Diagnostic};
use crate::common::input::source::SourceFile;
use crate::ir::lower::lower_program;
use crate::ir::tac::TacProgram;
use crate::lexer::scanner::Scanner;
use crate::parser::Parser;

/// Fase em que a compilação parou, com os erros encontrados nela.
pub struct Failure {
    pub stage: &'static str,
    pub errors: Vec<Report>,
}

pub struct Compiled {
    pub program: TacProgram,
    pub warnings: Vec<Report>,
}

/// Compila `source` até a TAC, já no nível de otimização pedido.
pub fn compile(source: &str, level: OptLevel) -> Result<Compiled, Failure> {
    let mut scanner = Scanner::new(SourceFile::from_string(source));
    scanner.scan();
    fail_if_any("lexico", &scanner.diagnostics)?;

    let mut parser = Parser::new(scanner.tokens);
    let ast = parser.parse_program().map_err(|errors| Failure {
        stage: "sintatico",
        errors: errors.iter().map(ToReport::to_report).collect(),
    })?;

    let (errors, warnings): (Vec<Diagnostic>, Vec<Diagnostic>) =
        analyse_with_builtins(&ast, scanner.builtins)
            .into_iter()
            .partition(Diagnostic::is_error);
    fail_if_any("semantico", &errors)?;

    let mut program = lower_program(&ast).map_err(|error| Failure {
        stage: "traducao",
        errors: vec![error.to_report()],
    })?;
    optimize(&mut program, level);
    Ok(Compiled {
        program,
        warnings: warnings.iter().map(ToReport::to_report).collect(),
    })
}

/// Assembly x86-64 do programa. O alocador de registradores entra a partir de
/// `-O1`; em `-O0` cada valor tem lugar fixo na pilha, mais fácil de depurar.
pub fn assembly(program: &TacProgram, level: OptLevel) -> Result<String, CodegenError> {
    if level == OptLevel::O0 {
        last::emit_program(program)
    } else {
        last::emit_program_with_registers(program)
    }
}

fn fail_if_any<E: ToReport>(stage: &'static str, errors: &[E]) -> Result<(), Failure> {
    if errors.is_empty() {
        return Ok(());
    }
    Err(Failure {
        stage,
        errors: errors.iter().map(ToReport::to_report).collect(),
    })
}
