#!/bin/sh
# Puts Wheelguard's files into a package tree. The Fedora, Ubuntu and Arch packages all use
# it, so the three install exactly the same files, at the same paths.
#
#   packaging/install-tree.sh SOURCE_DIR DEST_DIR
#
# Run packaging/build.sh first (it builds rust/target/release/wheelguard-daemon). The Ubuntu
# package sets WHEELGUARD_PACKAGE_FORMAT=deb, which adds one systemd drop-in that only Ubuntu
# needs (packaging/ubuntu-sandbox.conf).
set -eu
src="$1"
dest="$2"
# This fills a package tree. It is not an installer: it sets the permissions of every
# folder under DEST_DIR, which must never be done to a live system.
case "$(realpath -m "$dest")" in
    /|/usr|/etc) echo "refusing: $dest is a live system folder, not a package tree" >&2; exit 1 ;; esac
aux="$src/build-aux"
app_id=io.github.djshiye.Wheelguard
uuid=wheelguard@djshiye.github.io
share=/usr/share/wheelguard

# The Python app and the old service (the whole package tree: gui/qml with its qmldir, hw/).
install -d "$dest$share"
cp -R "$src/wheelguard" "$dest$share/"
find "$dest$share" -name __pycache__ -prune -exec rm -rf {} +
find "$dest$share" -type d -exec chmod 755 {} +
find "$dest$share" -type f -exec chmod 644 {} +
# The app loads its logo from next to its gui files; point that at the themed icon.
ln -s "../../../icons/hicolor/scalable/apps/$app_id.svg" "$dest$share/wheelguard/gui/$app_id.svg"

# The launchers run on the system's own Python (no version is pinned anywhere).
install -d "$dest/usr/bin" "$dest/usr/libexec"
printf "#!/usr/bin/python3 -sP\nimport sys\nsys.path.insert(0, '%s')\nfrom wheelguard.gui.app import main\nsys.exit(main())\n" \
    "$share" > "$dest/usr/bin/wheelguard-settings"
# 1.15 only: the previous Python service, which WHEELGUARD_DAEMON=python in the unit's
# environment switches back to. It calls itself by the Rust service's name.
printf "#!/usr/bin/python3 -sP\nimport sys\nsys.argv[0] = '/usr/libexec/wheelguard-daemon'\nsys.path.insert(0, '%s')\nfrom wheelguard.daemon import main\nsys.exit(main())\n" \
    "$share" > "$dest/usr/libexec/wheelguard-daemon-python"
chmod 755 "$dest/usr/bin/wheelguard-settings" "$dest/usr/libexec/wheelguard-daemon-python"

# The service (Rust). On Arch too it lives in /usr/libexec.
install -Dm755 "$src/rust/target/release/wheelguard-daemon" "$dest/usr/libexec/wheelguard-daemon"

# "Allow this mouse": the one root helper (run through pkexec) and its polkit action.
install -Dm755 "$aux/wheelguard-allow-mouse" "$dest/usr/libexec/wheelguard-allow-mouse"
install -Dm644 "$aux/$app_id.policy" "$dest/usr/share/polkit-1/actions/$app_id.policy"

# The user service, its preset (on for every login) and the udev rules and checks.
install -Dm644 "$aux/wheelguard.service" "$dest/usr/lib/systemd/user/wheelguard.service"
if [ "${WHEELGUARD_PACKAGE_FORMAT:-}" = deb ]; then
    # Under Ubuntu's kernel.apparmor_restrict_unprivileged_userns=1 the user manager can't
    # apply three of the unit's options and the service fails with status=218/CAPABILITIES.
    # This drop-in turns off only those three (see the file).
    install -Dm644 "$src/packaging/ubuntu-sandbox.conf" \
        "$dest/usr/lib/systemd/user/wheelguard.service.d/50-elite-ubuntu-sandbox.conf"
fi
install -Dm644 "$aux/80-wheelguard.preset" "$dest/usr/lib/systemd/user-preset/80-wheelguard.preset"
install -Dm644 "$aux/70-wheelguard.rules" "$dest/usr/lib/udev/rules.d/70-wheelguard.rules"
install -Dm755 "$aux/wheelguard-gmmk-check" "$dest/usr/lib/udev/wheelguard-gmmk-check"
install -Dm755 "$aux/wheelguard-glorious-check" "$dest/usr/lib/udev/wheelguard-glorious-check"

# The app in the app grid, its autostart entry (the panel icon), icon and software-centre data.
install -Dm644 "$aux/$app_id.desktop" "$dest/usr/share/applications/$app_id.desktop"
install -Dm644 "$aux/$app_id-autostart.desktop" "$dest/etc/xdg/autostart/$app_id.desktop"
install -Dm644 "$aux/$app_id.svg" "$dest/usr/share/icons/hicolor/scalable/apps/$app_id.svg"
install -Dm644 "$aux/$app_id.metainfo.xml" "$dest/usr/share/metainfo/$app_id.metainfo.xml"

# The panel icon: a GNOME Shell extension, for every user of the PC (turned on for a user at
# their next login by `wheelguard-settings --tray`). It has no settings schema.
ext="$dest/usr/share/gnome-shell/extensions/$uuid"
install -d "$ext"
cp -R "$aux/gnome-extension/." "$ext/"
find "$ext" -type d -exec chmod 755 {} +
find "$ext" -type f -exec chmod 644 {} +

install -Dm644 "$src/LICENSE" "$dest/usr/share/licenses/wheelguard/LICENSE"
