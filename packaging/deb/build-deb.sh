#!/bin/sh
# Builds the Ubuntu/Debian package: packaging/deb/build-deb.sh VERSION OUT_DIR
# Run from the source folder, after packaging/build.sh. Needs dpkg-dev (dpkg-deb and
# dpkg-shlibdeps).
set -eu
ver="$1"
out="$2"
case "$ver" in *[!0-9.]*|'') echo "bad version: $ver" >&2; exit 1 ;; esac
src="$(pwd)"
arch="$(dpkg --print-architecture)"
[ "$arch" = amd64 ] || { echo "Wheelguard is built for amd64 only, not $arch" >&2; exit 1; }
root="$(mktemp -d)"
work="$(mktemp -d)"
trap 'rm -rf "$root" "$work"' EXIT
chmod 755 "$root"
# Debian-only file: the systemd drop-in for Ubuntu's AppArmor (see packaging/ubuntu-sandbox.conf).
WHEELGUARD_PACKAGE_FORMAT=deb sh packaging/install-tree.sh "$src" "$root"
# Debian keeps licences with the docs.
install -d "$root/usr/share/doc/wheelguard"
mv "$root/usr/share/licenses/wheelguard/LICENSE" "$root/usr/share/doc/wheelguard/copyright"
rm -r "$root/usr/share/licenses"
install -m644 README.md PROTOCOL.md "$root/usr/share/doc/wheelguard/"
# The repository it updates from, its key and the pin that lets only wheelguard through.
# The source and the pin are not conffiles: postinst puts them in /etc/apt from here and
# postrm takes them out again, so `apt remove` never leaves a source whose key is gone.
install -Dm644 packaging/deb/wheelguard.sources "$root/usr/share/wheelguard/apt/wheelguard.sources"
install -Dm644 packaging/deb/wheelguard.pref "$root/usr/share/wheelguard/apt/wheelguard.pref"
install -Dm644 packaging/RPM-GPG-KEY-wheelguard "$root/usr/share/keyrings/wheelguard.asc"

# The libraries the service links (the C library): asked of dpkg, never guessed.
mkdir -p "$work/debian"
printf 'Source: wheelguard\n\nPackage: wheelguard\nArchitecture: any\n' > "$work/debian/control"
shlibs="$(cd "$work" && dpkg-shlibdeps -O -e "$root/usr/libexec/wheelguard-daemon" | sed -n 's/^shlibs:Depends=//p')"
[ -n "$shlibs" ] || { echo "dpkg-shlibdeps found no libraries" >&2; exit 1; }

find "$root" -type d -exec chmod 755 {} +
install -d "$root/DEBIAN"
size="$(du -sk --exclude=DEBIAN "$root" | cut -f1)"
sed -e "s/@VERSION@/$ver-1/" -e "s/@ARCH@/$arch/" -e "s/@SIZE@/$size/" -e "s|@SHLIBS@|$shlibs|" \
    packaging/deb/control.in > "$root/DEBIAN/control"
install -m755 packaging/deb/postinst packaging/deb/prerm "$root/DEBIAN/"
# postrm knows our source and pin by their entries (comments aside), as postinst does.
entries_sum() { sed -e 's/[[:space:]]*$//' -e '/^#/d' -e '/^$/d' "$1" | sha256sum | cut -d' ' -f1; }
sed -e "s/@SOURCES_SUM@/$(entries_sum packaging/deb/wheelguard.sources)/" \
    -e "s/@PREF_SUM@/$(entries_sum packaging/deb/wheelguard.pref)/" packaging/deb/postrm > "$root/DEBIAN/postrm"
chmod 755 "$root/DEBIAN/postrm"
# No conffiles on purpose. dpkg keeps a conffile on `apt remove` (only purge deletes it),
# which would leave the autostart entry in /etc/xdg/autostart pointing at a program that is
# gone. As a plain file it leaves with the package. To switch it off for one person, put a
# file of the same name with Hidden=true in ~/.config/autostart.
(cd "$root" && find . -path ./DEBIAN -prune -o -type f -printf '%P\n' | LC_ALL=C sort | xargs -d '\n' md5sum) > "$root/DEBIAN/md5sums"
mkdir -p "$out"
# xz for both members, so the signing script can read the control file with Python alone.
SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-$(git log -1 --format=%ct 2>/dev/null || date +%s)}" \
    dpkg-deb --root-owner-group -Zxz --build "$root" "$out/wheelguard_${ver}-1_${arch}.deb" >/dev/null
echo "$out/wheelguard_${ver}-1_${arch}.deb"
