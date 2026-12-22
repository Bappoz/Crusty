pub mod analyser;
pub mod codegen;
pub mod common;
pub mod driver;
pub mod ir;
pub mod lexer;
pub mod parser;

#[cfg(target_family = "wasm")]
mod playground;
#[cfg(test)]
mod tests;
