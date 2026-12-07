#!/usr/bin/env bash
# Build every example plus ci/std_verification with `cargo psp`.
#
# Crates are built one at a time, not with --workspace: that would unify
# features (kernel, std, embedded-graphics) and hide missing-feature errors.
# All crates are attempted; the script fails if any of them failed.
#
# Expects cargo-psp and its helper tools on PATH, and `nightly` to be the
# pinned toolchain (as in the rust-ci container).
set -uo pipefail

cd "$(dirname "$0")/.."
toolchain="${PSP_TOOLCHAIN:-nightly}"
failed=()

for dir in examples/*/ ci/std_verification/; do
    [ -f "$dir/Cargo.toml" ] || continue
    echo "== $dir =="
    (cd "$dir" && cargo "+$toolchain" psp) || failed+=("$dir")
done

if [ "${#failed[@]}" -gt 0 ]; then
    echo "Failed to build: ${failed[*]}"
    exit 1
fi
echo "All examples built"
