#!/bin/sh
# Monta o playground no diretório indicado (padrão: dist).
set -eu
cd "$(dirname "$0")/.."
out="${1:-dist}"
cargo rustc --locked --release --lib --crate-type cdylib --target wasm32-unknown-unknown
mkdir -p "$out"
cp web/index.html web/style.css web/app.js web/examples.js web/worker.js "$out/"
cp target/wasm32-unknown-unknown/release/crusty.wasm "$out/"
