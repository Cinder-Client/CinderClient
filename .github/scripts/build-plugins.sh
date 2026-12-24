#!/usr/bin/env bash
# builds plugins/<id> for wasm32-wasip2 with their Cargo.lock, into out/<id>/
# (plugin.json + plugin.wasm). ids from $WANTED, or the ones changed since $BEFORE
set -euo pipefail

TOOLCHAIN="${TOOLCHAIN:-1.100.1}"
ID_RE='^[A-Za-z0-9_-][A-Za-z0-9_.-]{0,63}$'

ids=()
if [ -n "${WANTED:-}" ]; then
  read -ra ids <<< "$WANTED"
else
  # a new branch has no before
  if [ -z "${BEFORE:-}" ] || [ "$BEFORE" = "0000000000000000000000000000000000000000" ] \
    || ! git cat-file -e "$BEFORE^{commit}" 2>/dev/null; then
    BEFORE="HEAD^"
  fi
  mapfile -t ids < <(git diff --name-only "$BEFORE" HEAD -- plugins/ | cut -d/ -f2 | sort -u)
fi

built=()
for id in "${ids[@]}"; do
  if ! [[ "$id" =~ $ID_RE ]]; then
    echo "::warning::skipping \"$id\": not a plugin id"
    continue
  fi
  dir="plugins/$id"
  # removed in this commit, or not a rust plugin
  if [ ! -f "$dir/Cargo.toml" ] || [ ! -f "$dir/plugin.json" ]; then
    echo "skipping $id: no Cargo.toml + plugin.json"
    continue
  fi
  if [ ! -f "$dir/Cargo.lock" ]; then
    echo "::error::$id has no Cargo.lock, it can't be built with the reviewed dependencies"
    exit 1
  fi
  if [ -z "${built[*]}" ] && [ -z "${OFFLINE:-}" ]; then
    rustup toolchain install "$TOOLCHAIN" --profile minimal --target wasm32-wasip2
  fi
  [ -n "${OFFLINE:-}" ] || export RUSTUP_TOOLCHAIN="$TOOLCHAIN"
  crate=$(sed -n 's/^name = "\(.*\)"$/\1/p' "$dir/Cargo.toml" | head -n1)
  # never the plugin.wasm that's committed next to the source
  (cd "$dir" && cargo build --release --locked ${OFFLINE:+--offline} --target wasm32-wasip2 \
    --target-dir "$PWD/../../target/plugin-packages")
  wasm="target/plugin-packages/wasm32-wasip2/release/${crate//-/_}.wasm"
  mkdir -p "out/$id"
  cp "$wasm" "out/$id/plugin.wasm"
  cp "$dir/plugin.json" "out/$id/plugin.json"
  echo "built $id: $(wc -c < "out/$id/plugin.wasm") bytes, sha256 $(sha256sum "out/$id/plugin.wasm" | cut -c1-64)"
  built+=("$id")
done

echo "ids=${built[*]}" >> "${GITHUB_OUTPUT:-/dev/null}"
[ -n "${built[*]}" ] || echo "no plugins to build"
