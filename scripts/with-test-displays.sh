#!/bin/bash
set -euo pipefail

if [ -z "${DISPLAY:-}" ] || [ $# = 0 ]; then
    printf 'Usage: xvfb-run -a bash scripts/with-test-displays.sh COMMAND...\n' >&2
    exit 2
fi
case $(weston --help 2>&1) in
    *--renderer*) options=(--backend=x11 --renderer=pixman) ;;
    *) options=(--backend=x11-backend.so --use-pixman) ;;
esac

runtime=$(mktemp -d)
export FLIT_TEST_WAYLAND_DISPLAY=$runtime/flit-test
XDG_RUNTIME_DIR=$runtime weston "${options[@]}" --no-config --socket=flit-test --idle-time=0 > "$runtime/weston.log" 2>&1 &
weston=$!
trap 'kill "$weston" 2>/dev/null || true; wait "$weston" || true; rm -rf "$runtime"' EXIT
for _ in $(seq 100); do
    [ ! -S "$FLIT_TEST_WAYLAND_DISPLAY" ] || break
    sleep 0.1
done
if [ ! -S "$FLIT_TEST_WAYLAND_DISPLAY" ]; then
    cat "$runtime/weston.log" >&2
    exit 1
fi

xvfb-run -a bash -c 'FLIT_TEST_XVFB_DISPLAY=$DISPLAY exec "$@"' bash "$@"
