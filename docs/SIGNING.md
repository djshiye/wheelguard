# How the packages are signed

The Wheelguard packages in the dnf, apt and pacman repositories, and each repository's own
index, are signed with Dino's own OpenPGP key. The signing happens on Dino's PC. The private key
is never on GitHub, in GitHub Actions, or anywhere online.

```
GitHub Actions           Dino's PC                      GitHub Actions          Your PC
Release workflow    ->   wheelguard-sign             ->   Repositories       ->   sudo dnf upgrade
builds the packages      checks where they came         workflow checks         checks every
(unsigned) as a DRAFT    from, signs them and the       every signature,        signature
and signs a provenance   index, uploads, then           publishes
record                   publishes the release
```

Wheelguard has compiled programs in it, so its packages are for one kind of PC: x86_64 (called
`amd64` on Ubuntu). There is one package per Linux: an `.rpm` for Fedora, a `.deb` for Ubuntu
and a `.pkg.tar.xz` for Arch.

- **Release** (`release.yml`) runs only for a commit that is on `main` (a pushed `v*` tag that
  points anywhere else is refused, and a run from the Actions tab must run on `main`). It also
  refuses a tag that does not match the version in `wheelguard/__init__.py`, and a version that
  differs in `rust/Cargo.toml`, the extension's `metadata.json`, the Fedora spec or the AppStream
  file (`packaging/version.sh`). It builds the three packages (`packages.yml`: each one is built, then
  installed and removed again on a fresh copy of its own Linux; the last job waits for all of
  them), attaches them to a **draft** GitHub release with their `SHA256SUMS`, and records a
  **build provenance attestation** for each package: a statement, signed through GitHub's
  Sigstore service with a certificate that only this workflow run can get, saying
  "release.yml built this file from commit X". The release is a draft so that nobody can
  install the unsigned packages from the release page: it is public only once they are signed.
  The tag is made by the workflow before the draft, so publishing the draft later starts no
  second workflow run.
- **`wheelguard-sign`** (`packaging/wheelguard-sign`), run on Dino's PC, checks before it
  signs anything that:
  1. the release's tag points at a commit that is on `main`;
  2. all three packages are in the release's `SHA256SUMS`, and every package matches it;
  3. every package has the right name, version and architecture;
  4. every package has a build provenance attestation from this repository's `release.yml`,
     for exactly that commit, made on GitHub's own runners (`gh attestation verify`).

  If any check fails it signs nothing, stops with an error, and (when it runs by itself) shows a
  notification that the release was **not** signed and why. Otherwise it signs the new release's
  packages, builds and signs the indexes (`repomd.xml.asc`, apt `InRelease`, the pacman database),
  checks everything the way dnf, apt and pacman will, uploads the result to the release as
  `wheelguard-repo.tar.gz`, **publishes the draft release** (`gh release edit --draft=false`, only
  now, after every check passed) and starts the Repositories workflow (`repo.yml`). If the signer stops after
  the upload and before publishing, the next run finds the draft again and finishes.
- **The two releases before it** stay in the repository, so `dnf downgrade` can go back. They are
  not signed again: their packages are taken from the earlier signed repository, and each one is
  kept only if Dino's signature on it (for Ubuntu: on the index that lists its checksum) still
  verifies. Anything else is left out.
- **Repositories** (`repo.yml`) has no key and can't sign. It publishes only if every package
  and index is signed by the key in `packaging/RPM-GPG-KEY-wheelguard` on `main`, every Fedora
  package is Wheelguard for x86_64, real `apt` (Ubuntu 26.10) and `pacman` (Arch) accept the
  repositories, and the version is not older than the one the site serves. The site is at
  `https://djshiye.github.io/wheelguard/`, with `rpms/`, `apt/` and `arch/` folders, the public key,
  `wheelguard.repo` and `version.txt`.
- **Your PC** checks the index and every package against the key it trusts. It never takes a new
  key from the web by itself.

Signing key: Dino Klisura (djshiye package signing), RSA 4096, fingerprint
`D49A 3081 6825 7FDB F9D5 AE14 BD1A C1C6 F56A 7252` (dnf shows it as
`D49A308168257FDBF9D5AE14BD1AC1C6F56A7252`, without spaces).

## First install

The install commands in the [README](../README.md#install) download the key from the site and
refuse it unless its fingerprint is exactly the one above (and it is the only key in the file).
Only then do they trust it and install `wheelguard` from the signed repository:

- **Fedora**: the key goes to `/etc/pki/rpm-gpg/RPM-GPG-KEY-wheelguard` and into rpm, a
  temporary `wheelguard-setup.repo` (with `gpgcheck=1` and `repo_gpgcheck=1`) installs the
  package, and is removed again. From then on the package's own `wheelguard.repo` is used.
- **Ubuntu**: the key goes to `/usr/share/keyrings/wheelguard.asc` (the same file the package
  ships), a temporary `wheelguard-setup.sources` with `Signed-By` installs the package, and is
  removed again.
- **Arch**: the key goes to a private temporary file and is added with `pacman-key --add` only
  after its fingerprint is checked; `pacman-key --lsign-key` then trusts only the key with that
  fingerprint. The `[wheelguard]` block in `/etc/pacman.conf` requires a signature on the packages
  and on the database. (A package can't edit `pacman.conf`, so this step stays in the README.)

If dnf asks `Is this ok [y/N]` about the key, check that it shows the fingerprint above, then
answer `y`.

## What this protects, and what it does not

Protected:

- **Someone who can change the GitHub releases** (upload or replace files, or edit `SHA256SUMS`)
  can't get a package signed: their files have no attestation from `release.yml`.
- **A `v*` tag pushed for a commit that is not on `main`** (for example from a side branch) is
  refused twice: the Release workflow stops, and `wheelguard-sign` refuses it.
- **Someone who can change the website** (GitHub Pages) can't change a package or the key your PC
  trusts: every package and index must be signed by the key, which your PC already has. The first
  install refuses any key with another fingerprint.
- **A package for the wrong kind of PC.** Every package must be named `wheelguard`, have the
  release's version, and be for x86_64. The signer checks all three packages, and the Pages
  workflow checks the Fedora ones again.
- **The private key** never leaves Dino's PC.

Not protected:

- **Code that reaches `main`.** The checks prove that a package was built by the Release workflow
  from a commit on `main`, not that the commit is good. Anyone who can push or merge to `main` (or
  who gets into Dino's GitHub account) can release, and Dino's PC will sign it. Branch protection
  on `main` and reviewing what is merged are what guard that.
- **The crates the service is built from.** The one crate (`libc`) is committed in `rust/vendor`
  and the build uses `--frozen --offline`, so nothing is downloaded and a crate that differs from
  `Cargo.lock` is refused. A crate that was bad when it was vendored is not caught (CI also runs
  `cargo audit` and `cargo deny`): review changes to `rust/vendor` and the lock file.
- **Dino's PC.** Whoever controls it can sign anything with the key.
- **Holding updates back.** Someone who controls the website can stop serving new versions, or keep
  serving the current signed one. They can't serve an unsigned or changed package.
- **The fingerprint you check.** It is printed here and in the README. If both were changed on
  GitHub, a new install that follows them would trust the wrong key; PCs that already have Wheelguard
  would not.

## One-time setup (GitHub, once)

1. **Turn on GitHub Pages.** Open the repository's **Settings → Pages**. Under **Build and
   deployment**, set **Source** to **GitHub Actions**. Nothing else is needed: the Pages
   workflow publishes the site.
2. **Make the `packages` label.** Open **Issues → Labels → New label** and call it `packages`.
   A pull request with this label builds and tests all three packages (it costs a few minutes
   each time, so ordinary pull requests don't).
3. **Protect the `v*` tags** (see below).
4. **Protect `main`.** In **Settings → Rules → Rulesets**, make a branch ruleset for `main` that
   asks for a pull request and blocks force pushes. What reaches `main` gets signed.

## Moving from the old repository (once)

Until this change the Fedora repository was built and signed by `ci.yml` with the `RPM_SIGNING_KEY`
secret and committed to the `gh-pages` branch. That is gone: **delete the `RPM_SIGNING_KEY` secret**
(Settings -> Secrets and variables -> Actions) once the first signed release is published, and switch
Settings -> Pages -> Source to **GitHub Actions** (the `gh-pages` branch can then be deleted). The old
site address (`.../wheelguard/rpm/`) stops working when the switch is made, so a PC that still has
the old `wheelguard.repo` has to run the install command in the README again. Note that the old
builds were numbered `1.15.0-1.<commit count>`, which sort *above* `1.15.0-1`: a PC with one of those
only upgrades to a release with a higher version, so the first signed release should be 1.15.1 or newer.

## One-time setup (Dino's PC)

```sh
sudo dnf install rpm-sign createrepo_c gh
gh auth status || gh auth login
mkdir -p ~/.local/bin
curl -fsSL https://raw.githubusercontent.com/djshiye/wheelguard/main/packaging/wheelguard-sign -o ~/.local/bin/wheelguard-sign
chmod +x ~/.local/bin/wheelguard-sign
wheelguard-sign setup
```

`setup` picks your signing key (if you have several it lists them: run it again with the one you
want), checks that it can sign, and saves the public key to
`~/.config/wheelguard-signing/RPM-GPG-KEY-wheelguard`. It is the key you already have, and
it must be the key in `packaging/RPM-GPG-KEY-wheelguard` on `main`.

## The signer updates itself

The signer on your PC is a copy of `packaging/wheelguard-sign`. Since 2026-12-21 it keeps itself up to
date: each time the timer runs it, it first fetches `packaging/wheelguard-sign` from `main` and, when that
differs, checks that it is a whole bash script of this signer for `djshiye/wheelguard` (`bash -n`, the
repository name, the `auto` command) and swaps itself for it, then carries on as the new version.
You get a notification when that happens. A copy that fails any check is ignored and the old one
keeps working.

This trusts nothing new: every package the timer signs is built from `main` already, so whoever
could change the signer on `main` could already ship a package that your PC installs.

A signer older than this (before 2026-12-21) can't update itself. Replace it once, the last time
by hand:

```sh
curl -fsSL https://raw.githubusercontent.com/djshiye/wheelguard/main/packaging/wheelguard-sign -o ~/.local/bin/wheelguard-sign.new &&
bash -n ~/.local/bin/wheelguard-sign.new && chmod +x ~/.local/bin/wheelguard-sign.new &&
mv ~/.local/bin/wheelguard-sign.new ~/.local/bin/wheelguard-sign
```

## Protect the v* tags (once, in GitHub's settings)

So nobody can move or delete a release tag after the fact:

1. On GitHub open the repository's **Settings → Rules → Rulesets → New ruleset → New tag
   ruleset**.
2. Name it `Release tags`, set **Enforcement status** to **Active**.
3. Under **Target tags** choose **Add target → Include by pattern** and enter `v*`.
4. Tick **Restrict updates**, **Restrict deletions** and **Block force pushes**, then **Create**.

Leave **Restrict creations** off: releases started from the Actions tab create their tag from the
workflow, and that rule would stop them. (Tags for commits that are not on `main` are refused
anyway, see above.)

## Back up the key (once, and keep it offline)

If you already have a backup of this key, that backup is enough. To make a new one:

```sh
wheelguard-sign backup /run/media/$USER/<your USB stick>
```

This writes `wheelguard-signing-key-backup.asc`: your private key, encrypted with a new password
that you choose (store that password in your password manager), plus the key's revocation
certificate if gpg made one. Keep the stick somewhere safe. Never put the backup in this repository,
in GitHub, or in a cloud-synced folder.

To restore it on a reset or new PC:

```sh
gpg -d /run/media/$USER/<your USB stick>/wheelguard-signing-key-backup.asc | gpg --import
wheelguard-sign setup
```

## Each release

1. Raise the version in `wheelguard/__init__.py`, `rust/Cargo.toml` (and `rust/Cargo.lock`),
   `build-aux/gnome-extension/metadata.json`, `Version:` in `packaging/wheelguard.spec` (with a
   line in its `%changelog`) and the AppStream file's newest `<release>`. Merge that to `main`.
   (`sh packaging/version.sh` and the Release workflow stop if any of them disagree, or if the
   tag does not match.)
2. Push the tag `vX.Y.Z` on that commit, or start **Release** from the Actions tab on `main`.
3. The Release workflow builds and tests the packages and makes the **draft** release.
4. Sign it, by hand or automatically (below). It publishes the release, then GitHub Pages
   publishes the repositories. After about 2 minutes `sudo dnf upgrade --refresh` (Ubuntu:
   `sudo apt update && sudo apt upgrade`, Arch: `sudo pacman -Syu`) finds it.
5. Once the site is published, the **Live install lines** workflow runs the README's three
   install commands exactly as written on a clean Fedora, Ubuntu and Arch, and fails if any of
   them does not install the new version. Look for its green tick in the Actions tab.

## Each release: automatic

Turn it on once:

```sh
wheelguard-sign enable-auto
```

If gpg opens a password window, tick **Save in password manager**, so GNOME's keyring can unlock the
key from then on. This adds a small systemd user timer (`wheelguard-sign.timer`) that looks for a
new release every 10 minutes while you are logged in. When one appears, it checks and signs it as
above and shows **"signed, publishing it now"**. A later run shows **"published"** once the website
really serves the new version.

If the website stays behind (the publish workflow sometimes times out), the timer starts the
publish workflow again, at most 3 times and at least 20 minutes apart, and says so each time. After
that it stops and shows **"signed but NOT published"**, with a link to the workflow runs.

A new release is a draft until then (only you can see it on the releases page); it goes public
at the moment you get **"signed, publishing it now"**.

If a release fails a check, it shows **"was NOT signed"** and why. If something else goes wrong (for
example the password window was closed) it shows why. Either way it tries again an hour later. The
details of the last run are in `~/.config/wheelguard-signing/auto.log`.

The key still never leaves your PC. If your PC is off when a release comes out, it is signed a few
minutes after you next log in.

To turn it off: `wheelguard-sign disable-auto`. To sign a release by hand:
`wheelguard-sign` (latest) or `wheelguard-sign vX.Y.Z`.

## Lost key

If the key is gone and there is no backup, PCs with Wheelguard keep working: they only refuse new
updates, because nothing new is signed by the key they trust. To move on to a new key:

1. Make a new key (`gpg --quick-gen-key "Your Name <you@example.com>" default default never`) and
   run `wheelguard-sign setup` and `wheelguard-sign backup ...` with it.
2. Replace `packaging/RPM-GPG-KEY-wheelguard` on `main` with the new public key, put the new
   fingerprint in the README's install commands and in this file, release a new version, and run
   `wheelguard-sign` for it. Packages of older releases are signed by the old key, so the new
   repository holds only the new release.
3. On each PC, once, run the install commands from the README again (they check the new
   fingerprint and trust the new key), then `sudo dnf upgrade --refresh` (Ubuntu:
   `sudo apt update && sudo apt upgrade`, Arch: `sudo pacman -Syu`).

This step is by hand on purpose: if a PC took a new key from the website by itself, anyone who got
into the GitHub account could swap the key and ship their own packages.
