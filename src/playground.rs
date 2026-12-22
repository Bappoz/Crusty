//! Ponte entre a página do playground e o compilador.
//!
//! A página escreve o pedido no buffer (um byte com o nível de otimização, de
//! `0` a `3`, seguido do fonte), chama [`run`] e lê a resposta em JSON. Só há
//! números e ponteiros na fronteira, então nenhum gerador de bindings é preciso.

use std::cell::RefCell;
use std::fmt::Write;

use crate::codegen::inter::opt::OptLevel;
use crate::common::errors::report::Report;
use crate::driver::{assembly, compile};
use crate::ir::interp::{self, Limits};

/// A página roda os quatro níveis em sequência: cada um precisa acabar logo.
const LIMITS: Limits = Limits {
    steps: 150_000_000,
    stack: 1 << 20,
    heap: 32 << 20,
    output: 1 << 16,
    depth: 20_000,
};

thread_local! {
    static REQUEST: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static REPLY: RefCell<String> = const { RefCell::new(String::new()) };
}

#[no_mangle]
pub extern "C" fn request_buffer(length: usize) -> *mut u8 {
    REQUEST.with_borrow_mut(|request| {
        request.clear();
        request.resize(length, 0);
        request.as_mut_ptr()
    })
}

/// Compila e executa o pedido. Devolve o tamanho da resposta em bytes.
#[no_mangle]
pub extern "C" fn run() -> usize {
    let reply = REQUEST.with_borrow(|request| {
        let (level, source) = request.split_first().unwrap_or((&b'0', &[]));
        let level = std::str::from_utf8(std::slice::from_ref(level))
            .ok()
            .and_then(OptLevel::parse)
            .unwrap_or_default();
        respond(&String::from_utf8_lossy(source), level)
    });
    REPLY.with_borrow_mut(|slot| {
        *slot = reply;
        slot.len()
    })
}

#[no_mangle]
pub extern "C" fn reply() -> *const u8 {
    REPLY.with_borrow(|reply| reply.as_ptr())
}

fn respond(source: &str, level: OptLevel) -> String {
    let compiled = match compile(source, level) {
        Ok(compiled) => compiled,
        Err(failure) => {
            return format!(
                "{{\"stage\":{},\"errors\":{}}}",
                text(failure.stage),
                reports(&failure.errors)
            )
        }
    };
    let asm = match assembly(&compiled.program, level) {
        Ok(asm) => asm,
        Err(error) => format!("# {error:?}"),
    };
    let execution = interp::run(&compiled.program, LIMITS);
    let (code, fault) = match &execution.result {
        Ok(code) => (code.to_string(), "null".to_string()),
        Err(message) => ("null".to_string(), text(message)),
    };
    format!(
        "{{\"output\":{},\"code\":{code},\"fault\":{fault},\"steps\":{},\"ir\":{},\"asm\":{},\"warnings\":{}}}",
        text(&String::from_utf8_lossy(&execution.output)),
        execution.steps,
        text(&compiled.program.to_string()),
        text(&asm),
        reports(&compiled.warnings)
    )
}

fn reports(reports: &[Report]) -> String {
    let items: Vec<String> = reports
        .iter()
        .map(|report| {
            let notes: Vec<&str> = std::iter::once(report.message.as_str())
                .chain(report.labels.iter().map(|label| label.message.as_str()))
                .chain(report.help.as_deref())
                .collect();
            let (line, column) = report
                .span
                .as_ref()
                .map_or((0, 0), |span| (span.line, span.column_start));
            format!(
                "{{\"line\":{line},\"column\":{column},\"message\":{}}}",
                text(&notes.join(" — "))
            )
        })
        .collect();
    format!("[{}]", items.join(","))
}

fn text(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if c < ' ' => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
