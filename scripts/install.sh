#!/bin/sh
# Installs adytum from this checkout with the Rust that rust-toolchain.toml
# pins, whatever cargo comes first on PATH.
# Usage: sh scripts/install.sh            (installs to ~/.local/bin/adytum)
#        ADYTUM_ROOT=/opt/x sh scripts/install.sh
set -eu
cd "$(dirname "$0")/.."
channel=$(sed -n 's/^channel = "\(.*\)"$/\1/p' rust-toolchain.toml)
[ -n "$channel" ] || { echo "install.sh: no channel in rust-toolchain.toml" >&2; exit 1; }
command -v rustup >/dev/null || { echo "install.sh: rustup is not on PATH; install it from https://rustup.rs" >&2; exit 1; }
rustup toolchain install "$channel" --profile minimal >/dev/null
bin="$(rustup run "$channel" rustc --print sysroot)/bin"
root="${ADYTUM_ROOT:-$HOME/.local}"
PATH="$bin:$PATH" cargo install --locked --force --path crates/adytum-cli --root "$root"
echo "install.sh: $("$root/bin/adytum" --version) is at $root/bin/adytum"
case ":$PATH:" in *":$root/bin:"*) ;; *) echo "install.sh: add $root/bin to PATH" ;; esac
