#!/bin/sh
# Stable AppImage entry point. Keep the caller's working directory.
set -eu
here="$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)"
case "${1-}" in
  --cli)
    shift
    exec "$here/usr/bin/soundcraft-cli" "$@"
    ;;
esac
exec "$here/usr/bin/soundcraft" "$@"
