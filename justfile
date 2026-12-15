set shell := ["bash", "-uc"]

default:
    @just --list

fmt:
    cargo fmt --all

fmt-check:
    cargo fmt --all -- --check

clippy:
    cargo clippy --workspace --all-targets -- -D warnings

test:
    cargo test --workspace

ui-install:
    [ -d ui/node_modules ] || npm --prefix ui install

ui-check:
    npm --prefix ui run lint
    npm --prefix ui run typecheck
    npm --prefix ui run build

tauri-install:
    [ -d node_modules ] || npm install

tauri-fmt-check:
    cargo fmt --manifest-path src-tauri/Cargo.toml -- --check

tauri-clippy:
    cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings

tauri-check:
    cargo check --manifest-path src-tauri/Cargo.toml

check: fmt-check clippy test ui-install ui-check tauri-install tauri-fmt-check tauri-clippy tauri-check

dev:
    npm run tauri dev

build:
    npm run tauri build

accept:
    bash data/acceptance/P20/accept.sh
