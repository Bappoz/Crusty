//! O mesmo programa C, compilado pelo gcc e pelo Crusty, tem que fazer a mesma
//! coisa: em cada nível de otimização, no código nativo e no interpretador.
//!
//! `CRUSTY_FUZZ=2000 cargo test --release --test differential_test` procura mais
//! fundo; `CRUSTY_SEED=123` começa de outra semente.

#[path = "support/generator.rs"]
mod generator;
mod support;

use std::sync::atomic::{AtomicU64, Ordering};

fn setting(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

#[test]
fn corpus_matches_gcc() {
    if !support::gcc_available() {
        eprintln!("gcc indisponivel: teste pulado");
        return;
    }
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/programs");
    let mut failures = Vec::new();
    let mut count = 0;
    for entry in std::fs::read_dir(&dir).expect("sem tests/programs") {
        let path = entry.expect("entrada ilegivel").path();
        let source = std::fs::read_to_string(&path).expect("fonte ilegivel");
        count += 1;
        failures.extend(support::agree(&path.display().to_string(), &source).err());
    }
    assert!(count > 0, "nenhum programa em {}", dir.display());
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

#[test]
fn random_programs_match_gcc() {
    if !support::gcc_available() {
        eprintln!("gcc indisponivel: teste pulado");
        return;
    }
    let first = setting("CRUSTY_SEED", 1);
    let last = first + setting("CRUSTY_FUZZ", 40);
    let next = AtomicU64::new(first);
    let failures: Vec<String> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    let mut failures = Vec::new();
                    loop {
                        let seed = next.fetch_add(1, Ordering::Relaxed);
                        if seed >= last || failures.len() >= 3 {
                            return failures;
                        }
                        let source = generator::program(seed);
                        let name = format!("semente {seed}");
                        let result = std::panic::catch_unwind(|| support::agree(&name, &source));
                        failures.extend(match result {
                            Ok(result) => result.err(),
                            Err(_) => Some(format!("{name}: panico\n{source}")),
                        });
                    }
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| worker.join().expect("trabalhador caiu"))
            .collect()
    });
    assert!(
        failures.is_empty(),
        "{} falhas\n\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}
