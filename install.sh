#!/usr/bin/env bash
# Build dogma and install it to ~/.local/bin (or $PREFIX/bin). Copies the example config on first install.
set -euo pipefail
cd "$(dirname "$0")"
prefix="${PREFIX:-$HOME/.local}"
nice -n 10 cargo build --release
install -Dm755 target/release/dogma "$prefix/bin/dogma"
conf="${XDG_CONFIG_HOME:-$HOME/.config}/dogma/config.toml"
if [ ! -e "$conf" ]; then
  install -Dm644 config.example.toml "$conf"
  echo "wrote an example config to $conf: edit it to match your server"
fi
echo "installed $prefix/bin/dogma ($("$prefix/bin/dogma" --version))"
