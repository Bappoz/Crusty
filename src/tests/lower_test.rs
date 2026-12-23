//! O que o lowering e cada passe de otimização fazem com programas pequenos,
//! conferido no texto da TAC (o mesmo de `--dump-ir`).

use crate::codegen::inter::opt::{
    ConstantFoldPass, CopyPropagationPass, CsePass, DeadCodeElimPass, InliningPass,
    LoopInvariantCodeMotionPass, OptLevel, OptPass, PassManager,
};
use crate::driver::compile;
use crate::ir::interp::{run, Limits};
use crate::ir::tac::{Slot, TacProgram};

fn lower(source: &str) -> TacProgram {
    match compile(source, OptLevel::O0) {
        Ok(compiled) => compiled.program,
        Err(failure) => panic!("erro {}: {:?}", failure.stage, failure.errors),
    }
}

/// Corpo de `name`, uma instrução por linha, sem recuo.
fn body(program: &TacProgram, name: &str) -> Vec<String> {
    let func = program.functions.iter().find(|f| f.name == name).unwrap();
    func.instrs.iter().map(|i| i.to_string()).collect()
}

fn only<P: OptPass + 'static>(pass: P) -> PassManager {
    let mut passes = PassManager::new();
    passes.add(pass);
    passes
}

fn optimized(source: &str, passes: PassManager) -> TacProgram {
    let mut program = lower(source);
    passes.run(&mut program, 10);
    program
}

fn stop(source: &str) -> String {
    run(&lower(source), Limits::default()).result.unwrap_err()
}

// ── Lowering ────────────────────────────────────────────────────────────────

#[test]
fn nested_expression_evaluates_inner_first() {
    let program = lower("int f(int a, int b) { return 2 + a * b; }");
    assert_eq!(
        body(&program, "f"),
        ["t0 = a * b", "t1 = 2 + t0", "return t1"]
    );
}

#[test]
fn if_else_and_while_become_labels_and_jumps() {
    let program = lower("int f(int n) { while (n > 9) n = n - 1; return n; }");
    let code = body(&program, "f");
    assert_eq!(code[0], "L0:");
    assert!(code.contains(&"goto L0".to_string()), "{code:?}");
    assert!(code.iter().any(|line| line.starts_with("if t0 goto")));
}

#[test]
fn logical_operators_do_not_evaluate_the_right_side_early() {
    let program = lower("int f(int *p) { return p && *p; }");
    let code = body(&program, "f");
    let branch = code.iter().position(|l| l.starts_with("if ")).unwrap();
    let read = code
        .iter()
        .position(|l| l.contains("*p") || l.contains("[p]"));
    assert!(read.unwrap() > branch, "{code:?}");
}

#[test]
fn arrays_and_addressed_variables_get_a_slot() {
    let program = lower("int main() { int a[3]; int x = 1; int *p = &x; return *p; }");
    let slots = &program.functions[0].slots;
    assert_eq!(slots.get("a"), Some(&Slot { size: 12, align: 4 }));
    assert_eq!(slots.get("x"), Some(&Slot { size: 4, align: 4 }));
    assert!(!slots.contains_key("p"));
}

#[test]
fn inner_variable_does_not_overwrite_the_outer_one() {
    let source = "int main() { int x = 1; { int x = 2; x = x + 1; } return x; }";
    assert_eq!(run(&lower(source), Limits::default()).result, Ok(1));
}

// ── Passes ──────────────────────────────────────────────────────────────────

#[test]
fn constants_are_folded_and_powers_of_two_become_shifts() {
    let program = optimized(
        "unsigned int f(unsigned int x) { return x / 8 + x % 8 + (2 + 3); }",
        only(ConstantFoldPass),
    );
    let code = body(&program, "f").join("\n");
    assert!(code.contains("x >> 3") && code.contains("x & 7"), "{code}");
    assert!(!code.contains("2 + 3"), "{code}");
}

#[test]
fn signed_division_is_not_turned_into_a_shift() {
    let program = optimized("int f(int x) { return x / 8; }", only(ConstantFoldPass));
    assert_eq!(body(&program, "f")[0], "t0 = x / 8");
}

#[test]
fn division_by_zero_is_left_for_run_time() {
    let program = optimized("int f() { return 1 / 0; }", only(ConstantFoldPass));
    assert_eq!(body(&program, "f")[0], "t0 = 1 / 0");
}

#[test]
fn dead_code_goes_but_calls_stay() {
    let program = optimized(
        "int g(int x) { return x; } \
         int f(int x) { int unused = x * 2; int a[4]; a[0] = x; g(x); return 1; x = 3; }",
        only(DeadCodeElimPass),
    );
    let func = program.functions.iter().find(|f| f.name == "f").unwrap();
    assert_eq!(body(&program, "f"), ["call g(x)", "return 1"]);
    assert!(func.slots.is_empty());
}

#[test]
fn copies_are_not_propagated_across_a_write() {
    // `b` guarda o valor antigo de `a`: trocar `b` por `a` daria 9.
    let source = "int f(int a) { int b = a; a = 9; return b; } int main() { return f(4); }";
    let program = optimized(source, only(CopyPropagationPass));
    assert_eq!(run(&program, Limits::default()).result, Ok(4));
}

#[test]
fn repeated_expression_is_computed_once() {
    let program = optimized(
        "int f(int a, int b) { return (a * b) + (a * b); }",
        only(CsePass),
    );
    let code = body(&program, "f").join("\n");
    assert_eq!(code.matches("a * b").count(), 1, "{code}");
}

#[test]
fn a_store_through_a_pointer_invalidates_earlier_reads() {
    let source = "int g; int f(int *p) { int a = g; *p = 7; return a * 10 + g; } \
                  int main() { g = 1; return f(&g); }";
    let program = optimized(source, only(CsePass));
    assert_eq!(run(&program, Limits::default()).result, Ok(17));
}

#[test]
fn invariant_expression_leaves_the_loop() {
    let program = optimized(
        "int f(int n, int k) { int s = 0; for (int i = 0; i < n; i++) s += k * k; return s; }",
        only(LoopInvariantCodeMotionPass),
    );
    let code = body(&program, "f");
    let product = code.iter().position(|l| l.contains("k * k")).unwrap();
    let test = code.iter().position(|l| l.contains("i < n")).unwrap();
    assert!(product < test, "{code:#?}");
}

#[test]
fn division_stays_in_a_loop_that_may_not_run() {
    let source = "int f(int n, int d) { int s = 0; for (int i = 0; i < n; i++) s += 10 / d; \
                  return s; } int main() { return f(0, 0); }";
    let program = optimized(source, only(LoopInvariantCodeMotionPass));
    assert_eq!(run(&program, Limits::default()).result, Ok(0));
}

#[test]
fn small_functions_are_inlined_and_recursive_ones_are_not() {
    let program = optimized(
        "int sq(int x) { return x * x; } \
         int fact(int n) { return n < 2 ? 1 : n * fact(n - 1); } \
         int main() { return sq(3) + fact(4); }",
        only(InliningPass),
    );
    let code = body(&program, "main").join("\n");
    assert!(
        !code.contains("call sq") && code.contains("call fact"),
        "{code}"
    );
    assert_eq!(run(&program, Limits::default()).result, Ok(33));
}

// ── Interpretador ───────────────────────────────────────────────────────────

#[test]
fn interpreter_reports_what_would_crash() {
    assert!(stop("int main() { int *p = 0; return *p; }").contains("nulo"));
    assert!(stop("int main() { int z = 0; return 1 / z; }").contains("divisao"));
    assert!(
        stop("int f(int n) { return f(n + 1); } int main() { return f(0); }").contains("recursao")
    );
    let twice =
        "#include <stdlib.h>\nint main() { char *p = malloc(4); free(p); free(p); return 0; }";
    assert!(stop(twice).contains("free"));
}

#[test]
fn interpreter_stops_endless_loops() {
    let limits = Limits {
        steps: 1000,
        ..Limits::default()
    };
    let execution = run(&lower("int main() { while (1) {} return 0; }"), limits);
    assert!(execution.result.is_err());
    assert_eq!(execution.steps, 1000);
}
