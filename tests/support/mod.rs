//! Compila e executa o mesmo programa C por caminhos diferentes.
#![allow(dead_code)]

use std::path::Path;
use std::process::{Command, Stdio};

use crusty::codegen::inter::opt::OptLevel;
use crusty::driver::{assembly, compile};
use crusty::ir::interp::{self, Limits};
use crusty::ir::tac::TacProgram;

pub const LEVELS: [OptLevel; 4] = [OptLevel::O0, OptLevel::O1, OptLevel::O2, OptLevel::O3];

/// O que se observa de um programa: a saída e o código com que terminou.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub output: String,
    pub code: Option<i32>,
}

pub fn gcc_available() -> bool {
    Command::new("gcc")
        .arg("--version")
        .stdout(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

pub fn lower(source: &str, level: OptLevel) -> TacProgram {
    match compile(source, level) {
        Ok(compiled) => compiled.program,
        Err(failure) => panic!("erro {}: {:#?}\n{source}", failure.stage, failure.errors),
    }
}

pub fn interpret(source: &str, level: OptLevel) -> Outcome {
    let execution = interp::run(&lower(source, level), Limits::default());
    let code = match execution.result {
        Ok(code) => code,
        Err(message) => panic!("o interpretador parou: {message}\n{source}"),
    };
    Outcome {
        output: String::from_utf8_lossy(&execution.output).into_owned(),
        code: Some(code.into()),
    }
}

fn link_and_run(input: &Path, extra: &[&str]) -> Outcome {
    let exe = input.with_extension(format!(
        "{}.bin",
        input.extension().unwrap_or_default().to_string_lossy()
    ));
    let built = Command::new("gcc")
        .args(extra)
        .arg(input)
        .arg("-o")
        .arg(&exe)
        .arg("-lm")
        .output()
        .expect("gcc nao rodou");
    assert!(
        built.status.success(),
        "gcc recusou {}:\n{}",
        input.display(),
        String::from_utf8_lossy(&built.stderr)
    );
    let run = Command::new(&exe).output().expect("o binario nao rodou");
    Outcome {
        output: String::from_utf8_lossy(&run.stdout).into_owned(),
        code: run.status.code(),
    }
}

/// Executa o código nativo que o Crusty gera.
pub fn native(source: &str, level: OptLevel, dir: &Path) -> Outcome {
    let asm = assembly(&lower(source, level), level).expect("falha ao gerar codigo");
    let path = dir.join(format!("{level:?}.s"));
    std::fs::write(&path, asm).expect("falha ao gravar o assembly");
    link_and_run(&path, &[])
}

/// Executa o que o gcc gera: a referência. `-fwrapv` dá ao estouro com sinal o
/// mesmo significado que ele tem no Crusty.
pub fn reference(source: &str, dir: &Path) -> Outcome {
    let path = dir.join("reference.c");
    std::fs::write(&path, source).expect("falha ao gravar o fonte");
    link_and_run(&path, &["-w", "-O1", "-fwrapv"])
}

/// Todos os caminhos precisam dar o mesmo resultado que o gcc.
pub fn agree(name: &str, source: &str) -> Result<(), String> {
    let dir = tempfile::tempdir().expect("sem diretorio temporario");
    let expected = reference(source, dir.path());
    for level in LEVELS {
        for (path, got) in [
            ("nativo", native(source, level, dir.path())),
            ("interpretador", interpret(source, level)),
        ] {
            if got != expected {
                return Err(format!(
                    "{name}: {path} em {level:?}\n  crusty: {got:?}\n  gcc:    {expected:?}\n{source}"
                ));
            }
        }
    }
    Ok(())
}
