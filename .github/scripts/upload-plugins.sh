#!/usr/bin/env bash
# zips each out/<id>/ (plugin.json + plugin.wasm at the root) and uploads it for $COMMIT.
# only for listings the site already has at this commit
set -euo pipefail

dir="${1:?folder with the built plugins}"
SITE="${SITE:-https://cinderclient.xyz}"
WAIT_TRIES="${WAIT_TRIES:-10}"
WAIT_SECONDS="${WAIT_SECONDS:-30}"
ID_RE='^[A-Za-z0-9_-][A-Za-z0-9_.-]{0,63}$'
# "\0asm", then component layer 1, version 0x0d
COMPONENT="0061736d0d000100"

if [ -z "${PLUGIN_UPLOAD_TOKEN:-}" ] && [ -z "${DRY_RUN:-}" ]; then
  echo "::warning::PLUGIN_UPLOAD_TOKEN isn't set, nothing uploaded"
  exit 0
fi
[[ "${COMMIT:-}" =~ ^[0-9a-f]{40}$ ]] || { echo "::error::COMMIT isn't a commit id"; exit 1; }

# the commit the site lists for this plugin, empty if none
listed() {
  curl -fsS --max-time 30 "$SITE/api/registry" | jq -r --arg id "$1" \
    '.plugins[] | select((.id | ascii_downcase) == ($id | ascii_downcase)) | .mergedSha // empty'
}

# same bytes for the same files: fixed dates and order
zip_it() {
  python3 - "$1" "$2" <<'PY'
import sys, zipfile
src, out = sys.argv[1], sys.argv[2]
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
    for name in ("plugin.json", "plugin.wasm"):
        info = zipfile.ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0))
        info.compress_type = zipfile.ZIP_DEFLATED
        info.external_attr = 0o644 << 16
        with open(f"{src}/{name}", "rb") as f:
            z.writestr(info, f.read())
PY
}

failed=0
for p in "$dir"/*/; do
  id=$(basename "$p")
  [[ "$id" =~ $ID_RE ]] || { echo "::warning::skipping \"$id\""; continue; }
  head=$(head -c 8 "$p/plugin.wasm" | od -An -tx1 | tr -d ' \n')
  if [ "$head" != "$COMPONENT" ]; then
    echo "::error::$id: plugin.wasm isn't a WebAssembly component"
    failed=1; continue
  fi
  version=$(jq -r '.version // empty' "$p/plugin.json")
  [ -n "$version" ] || { echo "::error::$id: plugin.json has no version"; failed=1; continue; }
  zip="$dir/$id.zip"
  zip_it "$p" "$zip"
  sha=$(sha256sum "$zip" | cut -c1-64)
  echo "$id $version: $(wc -c < "$zip") bytes, sha256 $sha"
  if [ -n "${DRY_RUN:-}" ]; then continue; fi

  # the site learns about the merge from github, that can take a moment
  ok=""
  for ((i = 1; i <= WAIT_TRIES; i++)); do
    at=$(listed "$id" || true)
    if [ "$at" = "$COMMIT" ]; then ok=1; break; fi
    [ "$i" -lt "$WAIT_TRIES" ] && sleep "$WAIT_SECONDS"
  done
  if [ -z "$ok" ]; then
    echo "::notice::$id: the site doesn't list it at this commit (bundled, unlisted or not approved yet), not uploaded"
    continue
  fi

  code=$(curl -sS --max-time 300 -o "$dir/$id.answer" -w '%{http_code}' \
    -H "Authorization: Bearer $PLUGIN_UPLOAD_TOKEN" \
    --form-string "commit=$COMMIT" --form-string "version=$version" \
    -F "file=@$zip;type=application/zip" \
    "$SITE/api/plugins/$id/artifact")
  case "$code" in
    201)
      got=$(jq -r '.sha256 // empty' "$dir/$id.answer")
      if [ "$got" != "$sha" ]; then
        echo "::error::$id: the site stored sha256 $got, not $sha"; failed=1
      else
        echo "$id uploaded"
      fi ;;
    409) echo "::notice::$id: already uploaded for this commit" ;;
    *) echo "::error::$id: the site answered $code: $(jq -r '.error.message // empty' "$dir/$id.answer" 2>/dev/null)"; failed=1 ;;
  esac
done
exit "$failed"
