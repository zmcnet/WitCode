#!/usr/bin/env bash
# P7 工具集 + 文件流水线验收脚本（Git Bash / Linux / macOS）。
# 行为必须与 accept.ps1 等价；任一步失败立即非零退出；不依赖当前工作目录。
# 临时输出统一放 tmp/p7/accept/。
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/../../.."

TMP_DIR="tmp/p7/accept"
mkdir -p "$TMP_DIR"

run_step() {
    local label="$1"
    shift
    printf '[P7] %s\n' "$label"
    if ! "$@"; then
        printf '[P7] FAILED: %s\n' "$label" >&2
        exit 1
    fi
}

printf '[P7] checking required P7 paths\n'
missing=()
for required in \
    "crates/tools/src/fs" \
    "crates/tools/src/shell" \
    "crates/core/src/fs_pipeline" \
    "crates/tools/tests/p7_fs.rs" \
    "crates/tools/tests/p7_shell.rs" \
    "test/demos/read-edit-test/run.sh" \
    "test/fixtures/edits/README.md"
do
    if [ ! -e "$required" ]; then
        missing+=("$required")
    fi
done
if [ "${#missing[@]}" -ne 0 ]; then
    printf '[P7] FAILED: missing required paths:\n' >&2
    printf '  - %s\n' "${missing[@]}" >&2
    exit 1
fi

printf '[P7] checking golden edit fixtures\n'
golden_cases="
exact-basic
exact-multiline
normalized-smart-quotes
normalized-dash
trailing-whitespace
ambiguous
new-string-exists
closest-line
replace-all
"
fixture_failures=()
for case_name in $golden_cases; do
    case_dir="test/fixtures/edits/cases/$case_name"
    for file in case.json input.txt old.txt new.txt; do
        if [ ! -f "$case_dir/$file" ]; then
            fixture_failures+=("$case_dir/$file")
        fi
    done
    if [ -f "$case_dir/case.json" ] && grep -q '"mode": "ok"' "$case_dir/case.json"; then
        if [ ! -f "$case_dir/expected.txt" ]; then
            fixture_failures+=("$case_dir/expected.txt")
        fi
    fi
done
if [ "${#fixture_failures[@]}" -ne 0 ]; then
    printf '[P7] FAILED: incomplete golden fixtures:\n' >&2
    printf '  - %s\n' "${fixture_failures[@]}" >&2
    exit 1
fi

run_step "cargo fmt --all -- --check" \
    cargo fmt --all -- --check
run_step "cargo clippy --workspace --all-targets -- -D warnings" \
    cargo clippy --workspace --all-targets -- -D warnings
run_step "cargo test --workspace" \
    cargo test --workspace
run_step "cargo test -p witcode-tools" \
    cargo test -p witcode-tools
run_step "read-edit-test demo" \
    bash test/demos/read-edit-test/run.sh

printf 'P7 ACCEPTANCE PASSED\n'
