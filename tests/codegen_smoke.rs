//! Testes de smoke do backend x86-64.
//!
//! Estes testes montam e (quando possivel) executam a saida do codegen com o
//! `gcc` do sistema para garantir que o assembly gerado nao apenas e
//! sintaticamente valido, mas tambem produz o resultado esperado em tempo de
//! execucao. Se o `gcc` nao estiver disponivel no ambiente, os testes sao
//! ignorados (skip) em vez de falhar.

#![cfg_attr(not(unix), allow(unused_variables))]

use std::path::PathBuf;
use std::process::Command;

use crusty::codegen::last::emit_program;
use crusty::common::ast::expr::BinOp;
use crusty::ir::tac::{
    ConstValue, LabelId, Operand, TacFunction, TacInstr, TacProgram, TempId, Ty,
};

fn gcc_available() -> bool {
    Command::new("gcc")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Ignora o teste quando nao ha `gcc` no ambiente.
macro_rules! require_gcc {
    () => {
        if !gcc_available() {
            eprintln!("gcc indisponivel: pulando teste de smoke");
            return;
        }
    };
}

fn build_soma_program() -> TacProgram {
    let soma = TacFunction {
        name: "soma".to_string(),
        params: vec!["a".to_string(), "b".to_string()],
        param_tys: vec![Ty::I32; 2],
        instrs: vec![
            TacInstr::BinOp {
                dst: TempId(0),
                op: BinOp::Add,
                lhs: Operand::Var("a".to_string()),
                rhs: Operand::Var("b".to_string()),
                ty: Ty::I32,
            },
            TacInstr::Return {
                val: Some(Operand::Temp(TempId(0))),
                ty: Some(Ty::I32),
            },
        ],
        ..Default::default()
    };

    let main = TacFunction {
        name: "main".to_string(),
        instrs: vec![
            TacInstr::Call {
                dst: Some(TempId(0)),
                fn_name: "soma".to_string(),
                args: vec![
                    Operand::Const(ConstValue::Int(2)),
                    Operand::Const(ConstValue::Int(3)),
                ],
                arg_tys: vec![Ty::I32; 2],
                ret: Some(Ty::I32),
            },
            TacInstr::Return {
                val: Some(Operand::Temp(TempId(0))),
                ty: Some(Ty::I32),
            },
        ],
        ..Default::default()
    };

    TacProgram {
        globals: Vec::new(),
        functions: vec![soma, main],
    }
}

fn write_temp_source(name: &str, contents: &str) -> PathBuf {
    let mut path = std::env::temp_dir();
    path.push(format!("crusty_smoke_{name}_{}.s", std::process::id()));
    std::fs::write(&path, contents).expect("falha ao escrever arquivo .s temporario");
    path
}

#[test]
fn smoke_assembles_with_gcc() {
    require_gcc!();

    let asm = emit_program(&build_soma_program()).unwrap();
    let source = write_temp_source("assemble", &asm);
    let object = source.with_extension("o");

    let status = Command::new("gcc")
        .args(["-c", "-x", "assembler-with-cpp"])
        .arg(&source)
        .arg("-o")
        .arg(&object)
        .status()
        .expect("falha ao invocar gcc");

    assert!(
        status.success(),
        "gcc nao conseguiu montar a saida do codegen"
    );

    let _ = std::fs::remove_file(&source);
    let _ = std::fs::remove_file(&object);
}

#[test]
fn smoke_links_and_runs_with_expected_exit_code() {
    require_gcc!();

    let asm = emit_program(&build_soma_program()).unwrap();
    let source = write_temp_source("run", &asm);
    let exe = source.with_extension("bin");

    let link = Command::new("gcc")
        .arg(&source)
        .arg("-o")
        .arg(&exe)
        .status()
        .expect("falha ao invocar gcc");
    assert!(
        link.success(),
        "gcc nao conseguiu linkar a saida do codegen"
    );

    let exit = Command::new(&exe)
        .status()
        .expect("falha ao executar o binario gerado");

    // soma(2, 3) == 5: o valor de retorno de `main` vira o exit code.
    #[cfg(unix)]
    assert_eq!(exit.code(), Some(5), "esperava exit code 5 (soma de 2 + 3)");

    let _ = std::fs::remove_file(&source);
    let _ = std::fs::remove_file(&exe);
}

#[test]
fn smoke_simple_return_const_runs() {
    require_gcc!();

    let prog = TacProgram {
        globals: Vec::new(),
        functions: vec![TacFunction {
            name: "main".to_string(),
            instrs: vec![TacInstr::Return {
                val: Some(Operand::Const(ConstValue::Int(42))),
                ty: Some(Ty::I32),
            }],
            ..Default::default()
        }],
    };

    let asm = emit_program(&prog).unwrap();
    let source = write_temp_source("const", &asm);
    let exe = source.with_extension("bin");

    let link = Command::new("gcc")
        .arg(&source)
        .arg("-o")
        .arg(&exe)
        .status()
        .expect("falha ao invocar gcc");
    assert!(link.success());

    let exit = Command::new(&exe).status().expect("falha ao executar");

    #[cfg(unix)]
    assert_eq!(exit.code(), Some(42));

    let _ = std::fs::remove_file(&source);
    let _ = std::fs::remove_file(&exe);
}

#[test]
fn smoke_call_with_more_than_six_args_runs() {
    require_gcc!();

    // sum9(1..9) = 45, exercitando 3 argumentos passados pela stack (alem
    // dos 6 em registrador) e o padding de alinhamento de 8 bytes.
    let sum9 = TacFunction {
        name: "sum9".to_string(),
        params: (1..=9).map(|n| format!("a{n}")).collect(),
        param_tys: vec![Ty::I32; 9],
        instrs: vec![
            TacInstr::BinOp {
                dst: TempId(0),
                op: BinOp::Add,
                lhs: Operand::Var("a1".to_string()),
                rhs: Operand::Var("a2".to_string()),
                ty: Ty::I32,
            },
            TacInstr::BinOp {
                dst: TempId(1),
                op: BinOp::Add,
                lhs: Operand::Temp(TempId(0)),
                rhs: Operand::Var("a3".to_string()),
                ty: Ty::I32,
            },
            TacInstr::BinOp {
                dst: TempId(2),
                op: BinOp::Add,
                lhs: Operand::Temp(TempId(1)),
                rhs: Operand::Var("a4".to_string()),
                ty: Ty::I32,
            },
            TacInstr::BinOp {
                dst: TempId(3),
                op: BinOp::Add,
                lhs: Operand::Temp(TempId(2)),
                rhs: Operand::Var("a5".to_string()),
                ty: Ty::I32,
            },
            TacInstr::BinOp {
                dst: TempId(4),
                op: BinOp::Add,
                lhs: Operand::Temp(TempId(3)),
                rhs: Operand::Var("a6".to_string()),
                ty: Ty::I32,
            },
            TacInstr::BinOp {
                dst: TempId(5),
                op: BinOp::Add,
                lhs: Operand::Temp(TempId(4)),
                rhs: Operand::Var("a7".to_string()),
                ty: Ty::I32,
            },
            TacInstr::BinOp {
                dst: TempId(6),
                op: BinOp::Add,
                lhs: Operand::Temp(TempId(5)),
                rhs: Operand::Var("a8".to_string()),
                ty: Ty::I32,
            },
            TacInstr::BinOp {
                dst: TempId(7),
                op: BinOp::Add,
                lhs: Operand::Temp(TempId(6)),
                rhs: Operand::Var("a9".to_string()),
                ty: Ty::I32,
            },
            TacInstr::Return {
                val: Some(Operand::Temp(TempId(7))),
                ty: Some(Ty::I32),
            },
        ],
        ..Default::default()
    };

    let main = TacFunction {
        name: "main".to_string(),
        instrs: vec![
            TacInstr::Call {
                dst: Some(TempId(0)),
                fn_name: "sum9".to_string(),
                args: (1..=9)
                    .map(|n| Operand::Const(ConstValue::Int(n)))
                    .collect(),
                arg_tys: vec![Ty::I32; 9],
                ret: Some(Ty::I32),
            },
            TacInstr::Return {
                val: Some(Operand::Temp(TempId(0))),
                ty: Some(Ty::I32),
            },
        ],
        ..Default::default()
    };

    let prog = TacProgram {
        globals: Vec::new(),
        functions: vec![sum9, main],
    };

    let asm = emit_program(&prog).unwrap();
    let source = write_temp_source("manyargs", &asm);
    let exe = source.with_extension("bin");

    let link = Command::new("gcc")
        .arg(&source)
        .arg("-o")
        .arg(&exe)
        .status()
        .expect("falha ao invocar gcc");
    assert!(link.success());

    let exit = Command::new(&exe).status().expect("falha ao executar");

    #[cfg(unix)]
    assert_eq!(
        exit.code(),
        Some(45),
        "esperava exit code 45 (soma de 1..=9)"
    );

    let _ = std::fs::remove_file(&source);
    let _ = std::fs::remove_file(&exe);
}

#[test]
fn smoke_control_flow_if_else_runs() {
    require_gcc!();

    // main: if (1) return 10; else return 20;  -> espera-se 10.
    let prog = TacProgram {
        globals: Vec::new(),
        functions: vec![TacFunction {
            name: "main".to_string(),
            instrs: vec![
                TacInstr::CondJump {
                    cond: Operand::Const(ConstValue::Int(1)),
                    then_label: LabelId(0),
                    else_label: LabelId(1),
                },
                TacInstr::Label(LabelId(0)),
                TacInstr::Return {
                    val: Some(Operand::Const(ConstValue::Int(10))),
                    ty: Some(Ty::I32),
                },
                TacInstr::Label(LabelId(1)),
                TacInstr::Return {
                    val: Some(Operand::Const(ConstValue::Int(20))),
                    ty: Some(Ty::I32),
                },
            ],
            ..Default::default()
        }],
    };

    let asm = emit_program(&prog).unwrap();
    let source = write_temp_source("ifelse", &asm);
    let exe = source.with_extension("bin");

    let link = Command::new("gcc")
        .arg(&source)
        .arg("-o")
        .arg(&exe)
        .status()
        .expect("falha ao invocar gcc");
    assert!(link.success());

    let exit = Command::new(&exe).status().expect("falha ao executar");

    #[cfg(unix)]
    assert_eq!(exit.code(), Some(10));

    let _ = std::fs::remove_file(&source);
    let _ = std::fs::remove_file(&exe);
}
