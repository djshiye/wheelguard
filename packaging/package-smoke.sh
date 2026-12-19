#!/bin/bash
# Checks an installed Wheelguard package, the same way on Fedora, Ubuntu and Arch.
#
#   packaging/package-smoke.sh            after installing: everything is there and starts
#   packaging/package-smoke.sh --removed  after removing: nothing is left behind
set -euo pipefail
uuid=wheelguard@djshiye.github.io
app=io.github.djshiye.Wheelguard
fail=0
ok()  { echo "  ok    $1"; }
bad() { echo "  FAIL  $1"; fail=1; }
have() { if [ -e "$1" ]; then ok "$1"; else bad "$1 is missing"; fi; }
gone() { if [ -e "$1" ] || [ -L "$1" ]; then bad "$1 is still there"; else ok "$1 is gone"; fi; }

files=(
    /usr/bin/wheelguard-settings
    /usr/libexec/wheelguard-daemon
    /usr/libexec/wheelguard-daemon-python
    /usr/libexec/wheelguard-allow-mouse
    "/usr/share/polkit-1/actions/$app.policy"
    /usr/lib/systemd/user/wheelguard.service
    /usr/lib/systemd/user-preset/80-wheelguard.preset
    /usr/lib/udev/rules.d/70-wheelguard.rules
    /usr/lib/udev/wheelguard-gmmk-check
    /usr/lib/udev/wheelguard-glorious-check
    "/usr/share/applications/$app.desktop"
    "/etc/xdg/autostart/$app.desktop"
    "/usr/share/icons/hicolor/scalable/apps/$app.svg"
    "/usr/share/metainfo/$app.metainfo.xml"
    /usr/share/wheelguard/wheelguard/__init__.py
    /usr/share/wheelguard/wheelguard/gui/qml/Main.qml
    /usr/share/wheelguard/wheelguard/gui/qml/Wg/qmldir
    "/usr/share/gnome-shell/extensions/$uuid/metadata.json"
    "/usr/share/gnome-shell/extensions/$uuid/extension.js"
    "/usr/share/gnome-shell/extensions/$uuid/stylesheet.css"
)

if [ "${1:-}" = --removed ]; then
    for f in "${files[@]}"; do gone "$f"; done
    gone "/usr/share/gnome-shell/extensions/$uuid"
    gone /usr/share/wheelguard
    gone /etc/apt/sources.list.d/wheelguard.sources
    gone /etc/apt/preferences.d/wheelguard.pref
    gone /etc/yum.repos.d/wheelguard.repo
    exit "$fail"
fi

for f in "${files[@]}"; do have "$f"; done

# The Ubuntu package (only) carries the systemd drop-in that keeps the service starting under
# Ubuntu's AppArmor rule; no other package may carry it.
dropin=/usr/lib/systemd/user/wheelguard.service.d/50-elite-ubuntu-sandbox.conf
if [ -f /etc/os-release ] && grep -qiE '^ID(_LIKE)?=.*(ubuntu|debian)' /etc/os-release; then have "$dropin"; else gone "$dropin"; fi

# Only root may change what the package installed.
loose="$(find "${files[@]}" /usr/share/wheelguard "/usr/share/gnome-shell/extensions/$uuid" -perm /022 -not -type l 2>/dev/null | head -5)"
if [ -z "$loose" ]; then ok "no file is writable by others"; else bad "writable by others: $loose"; fi

# The Rust service is a program of this system: it starts, and links only libraries that exist.
help="$(/usr/libexec/wheelguard-daemon --help 2>&1 || true)"
if [[ "$help" == usage:\ wheelguard-daemon* ]]; then
    ok "wheelguard-daemon --help runs"
else
    bad "wheelguard-daemon --help"
fi
libs="$(ldd /usr/libexec/wheelguard-daemon 2>&1 || true)"
if [[ "$libs" == *"not found"* ]]; then bad "wheelguard-daemon has missing libraries"; else ok "wheelguard-daemon finds its libraries"; fi

# The app's Python code imports with the system's own PySide6 (no Python version is pinned),
# and the launcher runs on /usr/bin/python3.
if QT_QPA_PLATFORM=offscreen /usr/bin/python3 -sP -c 'import sys; sys.path.insert(0, "/usr/share/wheelguard"); import wheelguard.core, wheelguard.daemon, wheelguard.gui.app, wheelguard.gui.backend, wheelguard.hw.drivers'; then
    ok "the app's Python modules import"
else
    bad "the app's Python modules do not import"
fi
if [ "$(head -n1 /usr/bin/wheelguard-settings)" = '#!/usr/bin/python3 -sP' ]; then ok "the launcher uses /usr/bin/python3"; else bad "the launcher"; fi

# The app's window really opens: every QML module it loads is installed. There is no screen
# here, so Qt draws into memory, and --screenshot (which needs no running service and no session
# bus) saves what the window shows. An empty page file or a QML error means a module is missing.
shots="$(mktemp -d)"
log="$shots/log"
code=0
QT_QPA_PLATFORM=offscreen HOME="$shots" XDG_RUNTIME_DIR="$shots" timeout 60 \
    wheelguard-settings --page scroll --screenshot "$shots/scroll.png" --delay-ms 1000 >"$log" 2>&1 || code=$?
if [ "$code" -eq 0 ] && [ -s "$shots/scroll.png" ] && ! grep -Eq '\.qml:[0-9]+|is not installed' "$log"; then
    ok "the app's window opens"
else
    bad "the app's window did not open (exit $code): $(head -5 "$log")"
fi
rm -rf "$shots"

# The panel extension must say it supports the GNOME Shell on this system, or GNOME won't load it.
if command -v gnome-shell >/dev/null 2>&1; then
    major="$(gnome-shell --version | grep -Eo '[0-9]+' | head -1)"
    if grep -Eq "\"$major\"" "/usr/share/gnome-shell/extensions/$uuid/metadata.json"; then
        ok "the extension supports GNOME Shell $major"
    else
        bad "the extension does not list GNOME Shell $major in metadata.json"
    fi
fi
exit "$fail"
