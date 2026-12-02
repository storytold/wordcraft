#!/usr/bin/env bash
# Source this in QA to keep the checkout overlay private to this runner.
set -euo pipefail

baseline="$1"
old_cargo_home="${CARGO_HOME:-$HOME/.cargo}"
export CARGO_HOME="$RUNNER_TEMP/print-qa-cargo"
mkdir -p "$CARGO_HOME/git" "$old_cargo_home/git/db" "$old_cargo_home/registry"
ln -s "$old_cargo_home/git/db" "$CARGO_HOME/git/db"
ln -s "$old_cargo_home/registry" "$CARGO_HOME/registry"
for config in config.toml config; do
    if [[ -f "$old_cargo_home/$config" ]]; then
        cp "$old_cargo_home/$config" "$CARGO_HOME/$config"
    fi
done

target="$(rustc -vV | sed -n 's/^host: //p')"
cargo metadata --locked --format-version 1 --filter-platform "$target" >/dev/null
shopt -s nullglob
framework=("$CARGO_HOME"/git/checkouts/craft-libs-*/"${baseline:0:7}")
if [[ ${#framework[@]} != 1 || "$(git -C "${framework[0]}" rev-parse HEAD)" != "$baseline" ]]; then
    echo "Expected one private craft-libs checkout at $baseline" >&2
    exit 1
fi

for patch in .github/qa/*.patch.b64; do
    base64 --decode "$patch" | git -C "${framework[0]}" apply --check
    base64 --decode "$patch" | git -C "${framework[0]}" apply
done
cargo update --workspace --offline
git diff --exit-code -- Cargo.lock
