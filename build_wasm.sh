#!/usr/bin/env bash
set -e

cargo build --target wasm32-unknown-unknown --release

wasm-bindgen --target web \
  --out-dir pkg \
  ./target/wasm32-unknown-unknown/release/rusty_js_obfuscator.wasm

cp public/index.html pkg/index.html
