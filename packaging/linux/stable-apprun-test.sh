#!/usr/bin/env bash
# Exercise the stable AppImage entry point with sibling binaries, without packaging.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/soundcraft launcher.XXXXXX")"
cleanup() {
  rm -f "$tmp/stderr" "$tmp/AppDir with spaces/AppRun" "$tmp/AppDir with spaces/usr/bin/soundcraft" \
    "$tmp/AppDir with spaces/usr/bin/soundcraft-cli"
  rmdir "$tmp/AppDir with spaces/usr/bin" "$tmp/AppDir with spaces/usr" \
    "$tmp/AppDir with spaces" "$tmp"
}
trap cleanup EXIT
app="$tmp/AppDir with spaces"
mkdir -p "$app/usr/bin"
cp "$here/stable-apprun.sh" "$app/AppRun"
chmod +x "$app/AppRun"
cat > "$app/usr/bin/soundcraft" <<'STUB'
#!/bin/sh
printf 'gui\n%s\n' "$PWD"
printf '<%s>\n' "$@"
STUB
cat > "$app/usr/bin/soundcraft-cli" <<'STUB'
#!/bin/sh
printf 'cli\n%s\nargc=%s\n' "$PWD" "$#"
printf '<%s>\n' "$@"
printf 'diagnostic\n' >&2
exit 23
STUB
chmod +x "$app/usr/bin/soundcraft" "$app/usr/bin/soundcraft-cli"
actual="$("$app/AppRun" 'file with spaces' --cli)"
expected="$(printf 'gui\n%s\n<file with spaces>\n<--cli>' "$PWD")"
[[ "$actual" == "$expected" ]]
status=0
actual="$("$app/AppRun" --cli --version 2>"$tmp/stderr")" || status=$?
[[ "$status" == 23 ]]
[[ "$actual" == "$(printf 'cli\n%s\nargc=1\n<--version>' "$PWD")" ]]
[[ "$(cat "$tmp/stderr")" == diagnostic ]]
rm -f "$tmp/stderr"
status=0
actual="$("$app/AppRun" --cli 'a b' '' --flag 2>/dev/null)" || status=$?
[[ "$status" == 23 && "$actual" == "$(printf 'cli\n%s\nargc=3\n<a b>\n<>\n<--flag>' "$PWD")" ]]
status=0
actual="$("$app/AppRun" --cli 2>/dev/null)" || status=$?
[[ "$status" == 23 && "$actual" == "$(printf 'cli\n%s\nargc=0\n<>' "$PWD")" ]]
echo "Stable AppImage launcher checks passed"
