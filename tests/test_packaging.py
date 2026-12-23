"""The distro packages and the signed repository: the files around them agree with each other.

    python3 -m unittest tests.test_packaging -v

Checks what can be checked without building or installing anything: one version everywhere, the
signer carrying the same index tool as packaging/repo_index.py, the signing key, the file list the
three packages install, the Ubuntu package's upgrade fields and the workflows' security rules
(pinned actions and images, no signing secret anywhere, draft releases with provenance).
"""
from __future__ import annotations

import importlib.util
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PKG = ROOT / "packaging"
WORKFLOWS = ROOT / ".github" / "workflows"
FPR = "D49A308168257FDBF9D5AE14BD1AC1C6F56A7252"
UUID = "wheelguard@djshiye.github.io"
APP_ID = "io.github.djshiye.Wheelguard"


def _workflows():
    return {p.name: p.read_text() for p in sorted(WORKFLOWS.glob("*.yml"))}


class Version(unittest.TestCase):
    def test_every_file_agrees(self):
        out = subprocess.run(["sh", str(PKG / "version.sh")], capture_output=True, text=True)
        self.assertEqual(out.returncode, 0, out.stderr)
        self.assertRegex(out.stdout.strip(), r"^[0-9]+(\.[0-9]+)+$")


class Signer(unittest.TestCase):
    def test_carries_the_same_repo_index(self):
        text = (PKG / "wheelguard-sign").read_text()
        m = re.search(r"^REPO_INDEX_PY=\$\(cat <<'REPO_INDEX_EOF'\n(.*?)^REPO_INDEX_EOF\n", text, re.S | re.M)
        self.assertIsNotNone(m)
        self.assertEqual(m.group(1), (PKG / "repo_index.py").read_text())

    def test_is_for_this_repository_and_x86_64_only(self):
        text = (PKG / "wheelguard-sign").read_text()
        self.assertIn("REPO=djshiye/wheelguard", text)
        self.assertIn("SITE=https://djshiye.github.io/wheelguard", text)
        for want in ("wheelguard.x86_64.rpm", "wheelguard.amd64.deb", "wheelguard.x86_64.pkg.tar.xz",
                     "gh attestation verify", "--draft=false", "check_on_main"):
            self.assertIn(want, text)
        self.assertNotIn("noarch", text)

    def test_checks_provenance_before_signing(self):
        text = (PKG / "wheelguard-sign").read_text()
        self.assertLess(text.index("attested \"$f\""), text.index("--addsign"))
        self.assertLess(text.index("check_on_main \"$tag\""), text.index("--addsign"))

    def test_index_tool_refuses_other_architectures(self):
        spec = importlib.util.spec_from_file_location("repo_index", PKG / "repo_index.py")
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)
        self.assertEqual(mod.APT_ARCH, "amd64")
        self.assertEqual(mod.PACMAN_ARCH, "x86_64")


class Key(unittest.TestCase):
    def test_is_dinos_key_and_the_only_one(self):
        gpg = shutil.which("gpg")
        if not gpg:
            self.skipTest("gpg is not installed")
        out = subprocess.run([gpg, "--batch", "--with-colons", "--show-keys", str(PKG / "RPM-GPG-KEY-wheelguard")],
                             capture_output=True, text=True, check=True).stdout
        self.assertEqual([f.split(":")[9] for f in out.splitlines() if f.startswith("fpr:")], [FPR])
        self.assertEqual(len([f for f in out.splitlines() if f.startswith("pub:")]), 1)

    def test_the_same_fingerprint_is_in_the_readme_and_the_install_test(self):
        for f in (ROOT / "README.md", PKG / "install-line-test.sh"):
            self.assertIn(FPR, f.read_text(), f.name)
        self.assertIn(" ".join(FPR[i:i + 4] for i in range(0, 40, 4)), (ROOT / "docs" / "SIGNING.md").read_text())


class Files(unittest.TestCase):
    """packaging/install-tree.sh lays out the file list Elite 0.1.x installed for Wheelguard."""

    EXPECTED = {
        "etc/xdg/autostart/%s.desktop" % APP_ID,
        "usr/bin/wheelguard-settings",
        "usr/lib/systemd/user-preset/80-wheelguard.preset",
        "usr/lib/systemd/user/wheelguard.service",
        "usr/lib/udev/rules.d/70-wheelguard.rules",
        "usr/lib/udev/wheelguard-glorious-check",
        "usr/lib/udev/wheelguard-gmmk-check",
        "usr/libexec/wheelguard-allow-mouse",
        "usr/libexec/wheelguard-daemon",
        "usr/libexec/wheelguard-daemon-python",
        "usr/share/applications/%s.desktop" % APP_ID,
        "usr/share/gnome-shell/extensions/%s/extension.js" % UUID,
        "usr/share/gnome-shell/extensions/%s/icons/external-symbolic.svg" % UUID,
        "usr/share/gnome-shell/extensions/%s/icons/wheelguard-symbolic.svg" % UUID,
        "usr/share/gnome-shell/extensions/%s/metadata.json" % UUID,
        "usr/share/gnome-shell/extensions/%s/stylesheet.css" % UUID,
        "usr/share/icons/hicolor/scalable/apps/%s.svg" % APP_ID,
        "usr/share/licenses/wheelguard/LICENSE",
        "usr/share/metainfo/%s.metainfo.xml" % APP_ID,
        "usr/share/polkit-1/actions/%s.policy" % APP_ID,
        "usr/share/wheelguard/wheelguard/gui/%s.svg" % APP_ID,
    }
    DROPIN = "usr/lib/systemd/user/wheelguard.service.d/50-elite-ubuntu-sandbox.conf"

    def _tree(self, fmt=""):
        src = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, src, True)
        for d in ("build-aux", "wheelguard", "packaging"):
            shutil.copytree(ROOT / d, src / d)
        shutil.copy(ROOT / "LICENSE", src / "LICENSE")
        binary = src / "rust/target/release/wheelguard-daemon"
        binary.parent.mkdir(parents=True)
        binary.write_bytes(b"\x7fELF fake")
        dest = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, dest, True)
        env = {"PATH": "/usr/bin:/bin", "WHEELGUARD_PACKAGE_FORMAT": fmt}
        subprocess.run(["sh", str(src / "packaging/install-tree.sh"), str(src), str(dest)], check=True, env=env)
        return dest, {str(p.relative_to(dest)) for p in dest.rglob("*") if p.is_file() or p.is_symlink()}

    def test_the_tree(self):
        dest, files = self._tree()
        outside_app = {f for f in files if not f.startswith("usr/share/wheelguard/wheelguard/")}
        self.assertEqual(outside_app - {"usr/share/wheelguard/wheelguard/gui/%s.svg" % APP_ID}, self.EXPECTED - {
            "usr/share/wheelguard/wheelguard/gui/%s.svg" % APP_ID})
        self.assertTrue((dest / "usr/share/wheelguard/wheelguard/gui/qml/Wg/qmldir").is_file())
        self.assertTrue((dest / "usr/share/wheelguard/wheelguard/gui" / (APP_ID + ".svg")).is_symlink())
        self.assertFalse([f for f in files if "__pycache__" in f or f.endswith(".pyc")])
        self.assertFalse((dest / self.DROPIN).exists())
        self.assertEqual((dest / "usr/bin/wheelguard-settings").read_text().splitlines()[0], "#!/usr/bin/python3 -sP")

    def test_only_the_deb_has_the_ubuntu_dropin(self):
        _, files = self._tree("deb")
        self.assertIn(self.DROPIN, files)
        text = (PKG / "ubuntu-sandbox.conf").read_text()
        keys = re.findall(r"^(\w+)=no$", text, re.M)
        self.assertEqual(sorted(keys), ["ProtectClock", "ProtectKernelLogs", "ProtectKernelModules"])

    def test_refuses_a_live_system_folder(self):
        r = subprocess.run(["sh", str(PKG / "install-tree.sh"), str(ROOT), "/usr"], capture_output=True, text=True)
        self.assertNotEqual(r.returncode, 0)

    def test_the_spec_lists_each_file_once_and_is_x86_64_only(self):
        spec = (PKG / "wheelguard.spec").read_text()
        self.assertIn("ExclusiveArch:  x86_64", spec)
        self.assertIn("Requires:       gnome-shell >= 51", spec)
        self.assertIn("sh packaging/install-tree.sh", spec)
        self.assertIn("%config %{_sysconfdir}/yum.repos.d/%{name}.repo", spec)
        self.assertIn("RPM-GPG-KEY-%{name}", spec)

    def test_the_repo_file_is_signed_and_limited_to_this_package(self):
        text = (PKG / "wheelguard.repo").read_text()
        for want in ("baseurl=https://djshiye.github.io/wheelguard/rpms/", "includepkgs=wheelguard", "gpgcheck=1",
                     "repo_gpgcheck=1", "gpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-wheelguard"):
            self.assertIn(want, text)

    def test_the_deb_takes_over_from_the_old_elite_package(self):
        control = (PKG / "deb" / "control.in").read_text()
        # Elite 0.1 shipped Wheelguard's autostart entry as a conffile. dpkg keeps an obsolete
        # conffile listed under the package that had it, even after Elite 0.2.0 replaced 0.1, so
        # apt may unpack this package after elite 0.2.0 and still meet the file: Replaces covers
        # every Elite before 1.0, Breaks only the ones that still ship Wheelguard.
        self.assertIn("Replaces: elite (<< 1.0~)", control)
        self.assertIn("Breaks: elite (<< 0.2.0~)", control)
        self.assertIn("Architecture: @ARCH@", control)
        self.assertIn("gnome-shell (>= 51~)", control)
        for dep in ("python3-pyside6.qtdbus", "python3-pyside6.qtnetwork", "python3-pyside6.qtwidgets"):
            self.assertIn(dep, control)

    def test_apt_source_and_pin_name_only_this_package(self):
        src = (PKG / "deb" / "wheelguard.sources").read_text()
        self.assertIn("URIs: https://djshiye.github.io/wheelguard/apt/", src)
        self.assertIn("Signed-By: /usr/share/keyrings/wheelguard.asc", src)
        pref = (PKG / "deb" / "wheelguard.pref").read_text()
        self.assertEqual(len(re.findall(r"Pin-Priority: -1", pref)), 1)
        self.assertEqual(len(re.findall(r"Pin-Priority: 500", pref)), 1)

    def test_arch_package(self):
        text = (PKG / "arch" / "PKGBUILD").read_text()
        self.assertIn("arch=('x86_64')", text)
        self.assertIn("gnome-shell>=1:51", text)
        self.assertIn("install=wheelguard.install", text)


class Workflows(unittest.TestCase):
    def test_no_signing_secret_anywhere(self):
        for name, text in _workflows().items():
            self.assertNotIn("RPM_SIGNING_KEY", text, name)
            self.assertNotIn("gpg --import", text, name)
            self.assertNotIn("gpg --batch --quiet --import", text, name)
            self.assertNotIn("rpmsign", text, name)
            for m in re.finditer(r"secrets\.([A-Za-z0-9_]+)", text):
                self.assertEqual(m.group(1), "GITHUB_TOKEN", name)
        self.assertFalse((ROOT / "build-aux" / "dnf-repo.py").exists())

    def test_every_action_is_pinned_to_a_commit_and_every_image_to_a_digest(self):
        for name, text in _workflows().items():
            for m in re.finditer(r"^\s*(?:- )?uses:\s*(\S+)", text, re.M):
                ref = m.group(1)
                if ref.startswith("./"):
                    continue
                self.assertRegex(ref, r"@(?:[0-9a-f]{40}|[0-9a-f]{64})$", f"{name}: {ref}")
            for m in re.finditer(r"^[ \t]*(?:container|image):[ \t]*(\S+)", text, re.M):
                if "${{" in m.group(1):
                    continue
                self.assertRegex(m.group(1), r"@sha256:[0-9a-f]{64}$", f"{name}: {m.group(1)}")
        text = _workflows()["packages.yml"] + _workflows()["ci.yml"]
        for name, wf in _workflows().items():
            for m in re.finditer(r"(?:container|image):[ \t]*(\S+@sha256:\S+)", wf):
                self.assertRegex(m.group(1), r"^(fedora:45|ubuntu:26\.10|archlinux)@", name)
        self.assertNotIn("fedora:44", text)
        self.assertNotIn("ubuntu:26.04", text)

    def test_release_makes_a_draft_with_provenance_and_never_signs(self):
        text = _workflows()["release.yml"]
        self.assertIn("--draft", text)
        self.assertIn("actions/attest-build-provenance@", text)
        self.assertIn("id-token: write", text)
        self.assertIn("attestations: write", text)
        self.assertIn("is not on main", text)
        self.assertRegex(text, r'tags: \["v\*"\]')
        self.assertIn("workflow_dispatch", text)
        for n in ("wheelguard.x86_64.rpm", "wheelguard.amd64.deb", "wheelguard.x86_64.pkg.tar.xz"):
            self.assertIn(n, text)

    def test_the_site_workflow_has_no_key_and_checks_every_signature(self):
        text = _workflows()["repo.yml"]
        for want in ("gpgv --keyring ./key.gpg", "rpmkeys --root", "refusing: unexpected paths in the bundle",
                     "RPM-GPG-KEY-wheelguard", "Never go back to an older version", "pages: write"):
            self.assertIn(want, text)
        self.assertNotIn("--detach-sign", text)
        self.assertNotIn("--addsign", text)

    def test_least_privilege_defaults(self):
        for name, text in _workflows().items():
            self.assertRegex(text, r"(?m)^permissions:", name)
        self.assertNotIn("contents: write", _workflows()["ci.yml"])
        self.assertNotIn("contents: write", _workflows()["packages.yml"])


if __name__ == "__main__":
    unittest.main()
