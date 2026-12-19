#!/bin/bash
# Proves that the one-line install command in the README works on a clean system, and
# that the package manager is left set up to bring updates.
#
#   packaging/install-line-test.sh dnf|apt|pacman PACKAGE_FILE
#   packaging/install-line-test.sh --live dnf|apt|pacman [VERSION]
#
# Run as root in a throwaway container of the matching Linux (it installs things and
# changes the package manager's configuration).
#
# With a PACKAGE_FILE it tests a package that is not released yet, and never touches the
# real repository:
#  1. makes a throwaway signing key and a signed repository holding PACKAGE_FILE,
#     laid out and signed exactly like the real one (packaging/wheelguard-sign);
#  2. serves it on this machine;
#  3. takes the install line from README.md and changes only two things in it: the
#     website address (to this machine) and the key fingerprint (to the throwaway key);
#  4. runs the line UNCHANGED in its fingerprint first: it must refuse the throwaway
#     key and leave nothing behind;
#  5. runs the adjusted line: the package must install, with every signature checked;
#  6. points the repository entry that the package installed at the same test site and
#     asks the package manager for it: that is the path every later update takes.
#
# With --live it tests what people really get: it runs the README's line exactly as
# written, against the published website and the real key, then does steps 5 and 6
# without changing anything. With a VERSION, that version must be what was installed.
set -euo pipefail

live=0
if [ "${1:-}" = --live ]; then live=1; shift; fi
kind="${1:?dnf, apt or pacman}"
here="$(cd "$(dirname "$0")/.." && pwd)"
real_site=https://djshiye.github.io/wheelguard
real_fpr=D49A308168257FDBF9D5AE14BD1AC1C6F56A7252
if [ "$live" = 1 ]; then
    want_version="${2:-}"
    test_site="$real_site"       # nothing is redirected: the site under test is the real one
else
    package="$(realpath "${2:?the package file to test}")"
    test_site=http://127.0.0.1:8765
fi
work="$(mktemp -d)"
site="$work/site"
export GNUPGHOME="$work/gnupg"
mkdir -p "$site" "$GNUPGHOME"
chmod 700 "$GNUPGHOME"

say() { printf '\n== %s\n' "$*"; }
die() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }

# ---- the line under test -------------------------------------------------------------
line="$(awk -v k="$kind" '$0 == "<!-- install-line: " k " -->" { f = 1; next } f && /^```sh$/ { getline; print; exit }' "$here/README.md")"
[ -n "$line" ] || die "README.md has no install line for $kind"
say "The README's install line for $kind"
printf '%s\n' "$line"
# One line, and none of the shortcuts that would make it unsafe.
[ "$(printf '%s\n' "$line" | wc -l)" -eq 1 ] || die "the install command is not a single line"
# Nothing downloaded is piped into a shell.
if grep -Eq '\|[[:space:]]*(sudo[[:space:]]+)?(ba|da|z)?sh([[:space:]]|$)' <<<"$line"; then
    die "the install line pipes something into a shell"
fi
for bad in 'trusted=yes' 'nogpgcheck' 'allow-unauthenticated' 'allow-insecure' 'SigLevel = Never' \
           'SigLevel = Optional' 'gpgcheck=0' ' -k ' '--insecure' 'no-check-certificate'; do
    if grep -Fq -- "$bad" <<<"$line"; then die "the install line contains '$bad'"; fi
done
grep -q "$real_fpr" <<<"$line" || die "the install line does not check the key's fingerprint"
grep -q "$real_site" <<<"$line" || die "the install line does not use $real_site"

if [ "$live" = 1 ]; then
    # A clean Arch container has no pacman keyring yet; every installed Arch has one.
    if [ "$kind" = pacman ]; then pacman-key --init >/dev/null 2>&1; fi
else
    # ---- a throwaway key and a signed repository -----------------------------------------
    say "A throwaway signing key and a signed test repository"
    gpg --batch --quiet --passphrase '' --quick-gen-key 'Wheelguard install test (throwaway)' rsa3072 sign never
    fpr="$(gpg --batch --with-colons --list-secret-keys | awk -F: '$1 == "fpr" { print $10; exit }')"
    [ "${#fpr}" -eq 40 ] || die "no throwaway key"
    [ "$fpr" != "$real_fpr" ] || die "impossible"
    gpg --batch --armor --export-options export-minimal --export "$fpr" > "$site/RPM-GPG-KEY-wheelguard"
    sign() { gpg --batch --quiet --yes -u "$fpr" --digest-algo SHA512 "$@"; }

    case "$kind" in
        dnf)
            mkdir -p "$site/rpms"
            cp "$package" "$site/rpms/"
            rpmsign --define "_openpgp_sign_id $fpr" --define "_gpg_name $fpr" --addsign "$site"/rpms/*.rpm >/dev/null
            createrepo_c --quiet "$site/rpms"
            sign --armor --detach-sign "$site/rpms/repodata/repomd.xml"
            ;;
        apt)
            mkdir -p "$site/apt"
            cp "$package" "$site/apt/"
            SOURCE_DATE_EPOCH="$(date +%s)" python3 -I "$here/packaging/repo_index.py" apt "$site/apt"
            sign --clearsign -o "$site/apt/InRelease" "$site/apt/Release"
            sign --armor --detach-sign -o "$site/apt/Release.gpg" "$site/apt/Release"
            ;;
        pacman)
            mkdir -p "$site/arch"
            cp "$package" "$site/arch/"
            for p in "$site"/arch/*.pkg.tar.xz; do sign --detach-sign -o "$p.sig" "$p"; done
            SOURCE_DATE_EPOCH="$(date +%s)" python3 -I "$here/packaging/repo_index.py" arch "$site/arch" wheelguard
            for db in wheelguard.db wheelguard.db.tar.gz; do sign --detach-sign -o "$site/arch/$db.sig" "$site/arch/$db"; done
            pacman-key --init >/dev/null 2>&1
            ;;
        *) die "unknown kind: $kind" ;;
    esac
    chmod -R a+rX "$work"
    (cd "$site" && exec python3 -I -m http.server 8765 --bind 127.0.0.1 >/dev/null 2>&1) &
    server=$!
    trap 'kill "$server" 2>/dev/null || true' EXIT
    for _ in $(seq 1 50); do curl -fsS -o /dev/null "$test_site/RPM-GPG-KEY-wheelguard" 2>/dev/null && break; sleep 0.1; done
    curl -fsS -o /dev/null "$test_site/RPM-GPG-KEY-wheelguard" || die "the test site did not start"
fi

installed() {
    case "$kind" in
        dnf) rpm -q wheelguard >/dev/null 2>&1 ;;
        apt) dpkg-query -W -f='${Status}' wheelguard 2>/dev/null | grep -q 'install ok installed' ;;
        pacman) pacman -Q wheelguard >/dev/null 2>&1 ;;
    esac
}
# Answers the package manager's own questions the way a person would. dnf and apt ask
# "Is this ok?" and take "y". pacman also asks which of several packages to take for a
# dependency ("Enter a number (default=1)"), where "y" is not an answer and it asks again
# for ever; there a person presses Enter, which is also its yes. `yes` is stopped by a
# closed pipe when the command ends; that is not a failure.
answer_yes() {
    local status answer=y
    if [ "$kind" = pacman ]; then answer=''; fi
    set +o pipefail
    # A question nobody answers must end the test, not fill the log until the job is stopped.
    yes "$answer" | timeout 900 "$@"
    status=$?
    set -o pipefail
    return "$status"
}
run_line() { answer_yes bash -c "$1"; }

if [ "$live" = 1 ]; then
    say "The install line exactly as the README has it, against $real_site"
    run_line "$line"
else
    # ---- 4. a key with the wrong fingerprint is refused ----------------------------------
    say "A key with another fingerprint must be refused"
    wrong="${line//$real_site/$test_site}"          # the test site's key, the REAL fingerprint
    set +e
    out="$(run_line "$wrong" 2>&1)"
    set -e
    printf '%s\n' "$out" | tail -5
    grep -q 'Stopped: not the Wheelguard key.' <<<"$out" || die "the line did not stop on a wrong key"
    if installed; then die "wheelguard was installed although the key was wrong"; fi
    for left in /etc/pki/rpm-gpg/RPM-GPG-KEY-wheelguard /usr/share/keyrings/wheelguard.asc \
                /etc/yum.repos.d/wheelguard-setup.repo /etc/apt/sources.list.d/wheelguard-setup.sources; do
        if [ -e "$left" ]; then die "$left was left behind by a refused install"; fi
    done
    if grep -q '^\[wheelguard\]' /etc/pacman.conf 2>/dev/null; then die "pacman.conf was changed by a refused install"; fi
    echo "ok: refused, and nothing was changed"

    # ---- 5. the real thing -------------------------------------------------------------
    say "The install line, against the signed test repository"
    good="${wrong//$real_fpr/$fpr}"
    run_line "$good"
fi
installed || die "wheelguard is not installed"
echo "ok: installed"
if [ "$live" = 1 ]; then
    case "$kind" in
        dnf) got="$(rpm -q --qf '%{version}' wheelguard)" ;;
        apt) got="$(dpkg-query -W -f='${Version}' wheelguard)"; got="${got%-*}" ;;
        pacman) got="$(pacman -Q wheelguard | awk '{ print $2 }')"; got="${got%-*}" ;;
    esac
    echo "installed version: $got"
    if [ -n "$want_version" ] && [ "$got" != "$want_version" ]; then die "the site serves $got, not $want_version"; fi
fi
# The temporary setup entries are gone again.
for left in /etc/yum.repos.d/wheelguard-setup.repo /etc/apt/sources.list.d/wheelguard-setup.sources; do
    if [ -e "$left" ]; then die "$left was left behind"; fi
done

say "The installed package"
bash "$here/packaging/package-smoke.sh" | tee "$work/smoke.log"
# The service check must have run, not been skipped for a missing tool.
grep -q 'wheelguard-daemon --help runs' "$work/smoke.log" || { echo "FAIL  the service check was skipped"; exit 1; }

# ---- 6. the update path ----------------------------------------------------------------
say "Updates: the repository entry the package manager keeps"
case "$kind" in
    dnf)
        repo=/etc/yum.repos.d/wheelguard.repo
        grep -q "^baseurl=$real_site/rpms/\$" "$repo" || die "$repo does not point at $real_site"
        grep -q '^gpgcheck=1$' "$repo" && grep -q '^repo_gpgcheck=1$' "$repo" || die "$repo does not check signatures"
        # The same entry (for an unreleased package: pointed at the test site and the test
        # key): dnf must accept the signed index and offer the package from it.
        if [ "$live" = 0 ]; then
            sed -i "s|$real_site|$test_site|" "$repo"
            install -m644 "$site/RPM-GPG-KEY-wheelguard" /etc/pki/rpm-gpg/RPM-GPG-KEY-wheelguard
        fi
        answer_yes dnf -q --refresh --repo wheelguard repoquery wheelguard | tee "$work/offer"
        grep -q '^wheelguard-' "$work/offer" || die "dnf does not see wheelguard in the repository"
        answer_yes dnf --refresh upgrade wheelguard 2>&1 | tail -3
        ;;
    apt)
        src=/etc/apt/sources.list.d/wheelguard.sources
        grep -q "^URIs: $real_site/apt/\$" "$src" || die "$src does not point at $real_site"
        grep -q '^Signed-By: /usr/share/keyrings/wheelguard.asc$' "$src" || die "$src does not name the key"
        if [ "$live" = 0 ]; then
            sed -i "s|$real_site|$test_site|" "$src"
            install -m644 "$site/RPM-GPG-KEY-wheelguard" /usr/share/keyrings/wheelguard.asc
        fi
        apt-get update -o APT::Update::Error-Mode=any 2>&1 | tee "$work/update"
        if grep -qiE '^(W|E):' "$work/update"; then die "apt did not accept the repository"; fi
        apt-cache policy wheelguard | tee "$work/policy"
        # The package itself has priority 500; everything else from the repository has -1,
        # so nothing but wheelguard can ever come from it (packaging/deb/wheelguard.pref).
        grep -Eq '^ \*\*\* [0-9][^ ]* 500$' "$work/policy" || die "wheelguard does not have priority 500"
        grep -Eq "^ +-1 $test_site/apt " "$work/policy" || die "apt does not see wheelguard in the repository"
        apt-get -y upgrade 2>&1 | tail -2
        ;;
    pacman)
        grep -A2 '^\[wheelguard\]' /etc/pacman.conf | grep -q '^SigLevel = Required DatabaseRequired$' \
            || die "pacman.conf does not require signatures for [wheelguard]"
        pacman -Sy
        pacman -Si wheelguard | tee "$work/offer"
        grep -Eq '^Repository +: wheelguard$' "$work/offer" || die "pacman does not see wheelguard in the repository"
        answer_yes pacman -Syu 2>&1 | tail -2
        ;;
esac
installed || die "wheelguard is gone after an update"
echo
if [ "$live" = 1 ]; then
    echo "PASS: the README's $kind line installed Wheelguard $got from $real_site and left updates set up"
else
    echo "PASS: the $kind install line works, refuses a wrong key, and leaves updates set up"
fi
