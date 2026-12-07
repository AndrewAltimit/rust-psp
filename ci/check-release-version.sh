#!/usr/bin/env bash
# Fail unless a release tag matches both crate versions and has a changelog
# entry. Usage: ci/check-release-version.sh v1.2.3
set -euo pipefail

cd "$(dirname "$0")/.."
want="${1#v}"
status=0

for manifest in Cargo.toml cargo-psp/Cargo.toml; do
    got="$(sed -n 's/^version = "\(.*\)"/\1/p' "$manifest" | head -n 1)"
    if [ "$got" != "$want" ]; then
        echo "::error file=$manifest::version is $got but the tag is v$want"
        status=1
    fi
done
if ! grep -qF "## [$want]" CHANGELOG.md; then
    echo "::error file=CHANGELOG.md::no section for $want"
    status=1
fi
exit "$status"
