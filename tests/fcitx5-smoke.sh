#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."

if [[ $# != 1 ]]; then
    printf 'Usage: %s WETYPE_APK_OR_ASSET_DIRECTORY\n' "$0" >&2
    exit 2
fi
if [[ ${ANYIME_TEST_DBUS:-0} != 1 ]]; then
    exec dbus-run-session -- env ANYIME_TEST_DBUS=1 bash "$0" "$@"
fi

sandbox=$(mktemp -d)
export XDG_RUNTIME_DIR=$sandbox/runtime XDG_CONFIG_HOME=$sandbox/config
export XDG_STATE_HOME=$sandbox/state XDG_DATA_HOME=$sandbox/share
export FCITX_ADDON_DIRS="$PWD/build/release/lib/anyime-fcitx5:$(pkg-config --variable=libdir Fcitx5Core)/fcitx5"
export ANYIME_DAEMON="$PWD/target/release/anyime-daemon"
unset DISPLAY WAYLAND_DISPLAY ANYIME_WETYPE_DATA_DIR
install -d -m700 "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME/fcitx5" \
    "$XDG_DATA_HOME/fcitx5/addon" "$XDG_DATA_HOME/fcitx5/inputmethod"
install -m644 frontend/fcitx5/addon.conf "$XDG_DATA_HOME/fcitx5/addon/anyime.conf"
install -m644 frontend/fcitx5/inputmethod.conf "$XDG_DATA_HOME/fcitx5/inputmethod/anyime.conf"
"$PWD/target/release/anyime-import-wetype" "$1" >/dev/null
cat > "$XDG_CONFIG_HOME/fcitx5/profile" <<'PROFILE'
[Groups/0]
Name=Default
Default Layout=us
DefaultIM=anyime

[Groups/0/Items/0]
Name=keyboard-us
Layout=

[Groups/0/Items/1]
Name=anyime
Layout=

[GroupOrder]
0=Default
PROFILE

cleanup() {
    if [[ -n ${fcitx_pid:-} ]]; then
        fcitx5-remote -e >/dev/null 2>&1 || kill "$fcitx_pid" 2>/dev/null || true
        wait "$fcitx_pid" 2>/dev/null || true
    fi
    if [[ -s $sandbox/daemon.pid ]]; then
        kill "$(< "$sandbox/daemon.pid")" 2>/dev/null || true
    fi
    rm -rf -- "$sandbox"
}
trap cleanup EXIT
cat > "$sandbox/launch-daemon" <<'WRAPPER'
#!/usr/bin/env bash
printf '%s\n' "$$" > "$XDG_RUNTIME_DIR/../daemon.pid"
exec "$ANYIME_TEST_DAEMON" "$@"
WRAPPER
chmod +x "$sandbox/launch-daemon"
export ANYIME_TEST_DAEMON=$ANYIME_DAEMON ANYIME_DAEMON=$sandbox/launch-daemon

fcitx5 -k --disable all --enable dbus,dbusfrontend,anyime,keyboard > "$sandbox/fcitx.log" 2>&1 &
fcitx_pid=$!
for _ in {1..40}; do
    if fcitx5-remote --check >/dev/null; then break; fi
    sleep 0.05
done
if ! uv run --python /usr/bin/python3 tests/fcitx5_smoke.py; then
    cat "$sandbox/fcitx.log" >&2
    exit 1
fi
