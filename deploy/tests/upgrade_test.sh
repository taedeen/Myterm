#!/usr/bin/env bash
# Tests when upgrade.sh rebuilds an app, with local Git repositories and a stand-in for docker.
set -euo pipefail
script="$(cd "$(dirname "$0")/.." && pwd)/upgrade.sh"
t="$(mktemp -d)"; trap 'rm -rf "$t"' EXIT
export HOME="$t/home" UPGRADE_CONF="$t/apps.conf" UPGRADE_BACKUPS="$t/backups" UPGRADE_SUDO=""
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.com GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.com
mkdir -p "$HOME" "$t/bin"
printf '#!/bin/sh\necho "$*" >> "%s/docker.log"\n[ ! -e "%s/fail" ] || [ "$1" != compose ]\n' "$t" "$t" > "$t/bin/docker"
chmod +x "$t/bin/docker"; export PATH="$t/bin:$PATH"

up="$t/up"; git init -q -b main "$up"
put() { local f; for f in "$@"; do mkdir -p "$up/$(dirname "$f")"; echo "$RANDOM$RANDOM" >> "$up/$f"; done
        git -C "$up" add -A; git -C "$up" commit -qm "change $*"; }
put app.py server/main.py docs/a.md
git clone -q "$up" "$t/whole"; git clone -q "$up" "$t/part"; git clone -q "$up" "$t/custom"
echo secret > "$t/whole/.env"; echo .env >> "$t/whole/.git/info/exclude"
cat > "$UPGRADE_CONF" <<CONF
[whole]
dir = $t/whole
backup = .env
[part]
dir = $t/part
subdir = server
[custom]
dir = $t/custom
ignore = .github
CONF

fails=0
check() {  # check WHAT APP rebuilt|skipped [ARGS]
  local what="$1" app="$2" want="$3" got=skipped; shift 3
  : > "$t/docker.log"
  bash "$script" "$app" "$@" > "$t/out" 2>&1 || { cat "$t/out"; echo "FAIL $what: exit status"; fails=1; }
  grep -q 'compose up' "$t/docker.log" && got=rebuilt
  if [ "$(git -C "$t/$app" rev-parse HEAD)" != "$(git -C "$up" rev-parse HEAD)" ]; then got="$got, not updated"; fi
  if [ "$got" = "$want" ]; then echo "ok   $what: $got"; else cat "$t/out"; echo "FAIL $what: $got, expected $want"; fails=1; fi
}

check "nothing new"              whole skipped
put .gitea/workflows/ci.yml .github/x.yml docs/b.txt README.md sub/NOTES.md LICENSE
bash "$script" --list > "$t/out"; grep -q '^whole .*none in the app' "$t/out" || { cat "$t/out"; echo "FAIL --list"; fails=1; }
check "CI and docs only"         whole skipped
[ ! -e "$UPGRADE_BACKUPS/whole" ] || { echo "FAIL backup made for a skipped rebuild"; fails=1; }
check "own ignore list"          custom rebuilt
put app.py
check "app file"                 whole rebuilt
[ -n "$(ls "$UPGRADE_BACKUPS/whole")" ] || { echo "FAIL no backup before a rebuild"; fails=1; }
check "outside the subfolder"    part skipped
put server/README.md
check "docs in the subfolder"    part skipped
put server/main.py .github/x.yml
check "inside the subfolder"     part rebuilt
check "app and CI together"      whole rebuilt
put docs/c.md
check "docs with --force"        whole rebuilt --force
check "up to date with --force"  whole rebuilt --force
git -C "$up" mv app.py docs/app.py; git -C "$up" commit -qm "move out"
check "file moved into docs"     whole rebuilt

# A failed build must be tried again next time, also after docs-only commits.
put new.py; touch "$t/fail"
if bash "$script" whole > "$t/out" 2>&1; then echo "FAIL failed build reported success"; fails=1; fi
rm "$t/fail"; put docs/d.md
check "retry after a failure"    whole rebuilt
[ "$fails" = 0 ] && echo "All passed." || exit 1
