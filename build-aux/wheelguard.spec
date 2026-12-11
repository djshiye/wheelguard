%global app_id io.github.djshiye.Wheelguard
%global shell_ext wheelguard@djshiye.github.io
# One package for every Fedora: the app lives in %{_datadir}/%{name} (not in a
# python3.X site-packages) and runs on the system's /usr/bin/python3, so nothing
# may pin a Python version. Nothing should generate one; this is the safety net.
# The background service is a Rust program built from rust/ with the crates
# vendored there (no network during the build).
%global __requires_exclude ^python\\(abi\\)
%global __brp_python_bytecompile %{nil}
# The service binary is built stripped (rust/Cargo.toml): no debuginfo package.
%global debug_package %{nil}

Name:           wheelguard
Version:        1.15.0
# CI appends .<commit count> so every build from main is a newer release.
Release:        1%{?release_suffix}%{?dist}
Summary:        Scroll bounce filter, advanced mouse settings and Glorious keyboard controls

License:        MIT
URL:            https://github.com/djshiye/wheelguard
Source0:        %{name}-%{version}.tar.gz
# The public package signing key; CI exports it from the signing secret.
Source1:        RPM-GPG-KEY-djshiye
BuildRequires:  python3
BuildRequires:  rust >= 1.93
BuildRequires:  cargo
BuildRequires:  gcc
# for the import check in %%check
BuildRequires:  python3-evdev
BuildRequires:  desktop-file-utils
BuildRequires:  appstream
BuildRequires:  systemd-rpm-macros

Requires:       python3-pyside6
# only for the previous (Python) service, kept for one release behind WHEELGUARD_DAEMON=python
Requires:       python3-evdev
Requires:       hicolor-icon-theme
# "Allow this mouse" asks for the administrator password through pkexec
Requires:       polkit
# gdbus: desktop notifications, and the service ending Click-Lock when the screen locks
Requires:       glib2

%description
A small per-user daemon grabs a supported mouse (Endgame Gear XM2w 4k v2,
Logitech G Pro X Superlight, Razer DeathAdder V4 Pro), drops the bouncing
wrong-direction scroll-wheel ticks of a faulty encoder and passes everything
else through untouched. It also offers Click-Lock: hold the left button and
Wheelguard keeps clicking, or keeps it pressed, until the next click. The
Wheelguard app (Qt Quick) tunes the filter with a live view of the wheel, edits
the mouse's on-board settings (DPI, polling rate and more, per model) and the
GNOME pointer settings. A GNOME Shell extension adds a panel icon with a quick popup.
Not affiliated with Endgame Gear, Logitech or Razer.

%prep
%autosetup -n %{name}-%{version}

%build
cd rust
export RUSTFLAGS="%{?build_rustflags}"
cargo build --release --frozen

%install
# The whole package tree, including gui/qml (with its qmldir) and any hw/ modules.
install -d %{buildroot}%{_datadir}/%{name}
cp -r wheelguard %{buildroot}%{_datadir}/%{name}/
find %{buildroot}%{_datadir}/%{name} -name __pycache__ -prune -exec rm -rf {} +
find %{buildroot}%{_datadir}/%{name} -type d -exec chmod 0755 {} +
find %{buildroot}%{_datadir}/%{name} -type f -exec chmod 0644 {} +

install -d %{buildroot}%{_bindir} %{buildroot}%{_libexecdir}
printf '#!/usr/bin/python3 -sP\nimport sys\nsys.path.insert(0, "%{_datadir}/%{name}")\nfrom wheelguard.gui.app import main\nsys.exit(main())\n' > %{buildroot}%{_bindir}/wheelguard-settings
# The service (Rust). The previous Python service stays installed for one release as a fallback:
# WHEELGUARD_DAEMON=python in the service's environment runs it instead (see README).
install -pm 0755 rust/target/release/wheelguard-daemon %{buildroot}%{_libexecdir}/wheelguard-daemon
printf '#!/usr/bin/python3 -sP\nimport sys\nsys.argv[0] = "%{_libexecdir}/wheelguard-daemon"\nsys.path.insert(0, "%{_datadir}/%{name}")\nfrom wheelguard.daemon import main\nsys.exit(main())\n' > %{buildroot}%{_libexecdir}/wheelguard-daemon-python
chmod 0755 %{buildroot}%{_bindir}/wheelguard-settings %{buildroot}%{_libexecdir}/wheelguard-daemon-python

# "Allow this mouse": the one root helper (run through pkexec) and its polkit action.
install -pm 0755 build-aux/wheelguard-allow-mouse %{buildroot}%{_libexecdir}/wheelguard-allow-mouse
install -Dpm 0644 build-aux/%{app_id}.policy %{buildroot}%{_datadir}/polkit-1/actions/%{app_id}.policy

install -Dpm 0644 build-aux/wheelguard.service %{buildroot}%{_userunitdir}/wheelguard.service
install -Dpm 0644 build-aux/80-wheelguard.preset %{buildroot}%{_userpresetdir}/80-wheelguard.preset
install -Dpm 0644 build-aux/70-wheelguard.rules %{buildroot}%{_udevrulesdir}/70-wheelguard.rules
install -Dpm 0755 build-aux/wheelguard-gmmk-check %{buildroot}%{_udevrulesdir}/../wheelguard-gmmk-check
install -Dpm 0755 build-aux/wheelguard-glorious-check %{buildroot}%{_udevrulesdir}/../wheelguard-glorious-check
install -Dpm 0644 build-aux/%{app_id}.desktop %{buildroot}%{_datadir}/applications/%{app_id}.desktop
install -Dpm 0644 build-aux/%{app_id}-autostart.desktop %{buildroot}%{_sysconfdir}/xdg/autostart/%{app_id}.desktop
install -Dpm 0644 build-aux/%{app_id}.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/%{app_id}.svg
install -Dpm 0644 build-aux/%{app_id}.metainfo.xml %{buildroot}%{_metainfodir}/%{app_id}.metainfo.xml
# The panel icon: a GNOME Shell extension (enabled for the user at the next login by `wheelguard-settings --tray`).
install -d %{buildroot}%{_datadir}/gnome-shell/extensions/%{shell_ext}/icons
install -pm 0644 build-aux/gnome-extension/{metadata.json,extension.js,stylesheet.css} %{buildroot}%{_datadir}/gnome-shell/extensions/%{shell_ext}/
install -pm 0644 build-aux/gnome-extension/icons/*.svg %{buildroot}%{_datadir}/gnome-shell/extensions/%{shell_ext}/icons/
# The app loads its header/About logo from next to its gui files; point that at the themed icon.
ln -s ../../../icons/hicolor/scalable/apps/%{app_id}.svg %{buildroot}%{_datadir}/%{name}/wheelguard/gui/%{app_id}.svg
# The DNF repository definition and its signing key, so the repository keeps itself configured.
install -Dpm 0644 build-aux/%{name}.repo %{buildroot}%{_sysconfdir}/yum.repos.d/%{name}.repo
install -Dpm 0644 %{SOURCE1} %{buildroot}%{_sysconfdir}/pki/rpm-gpg/RPM-GPG-KEY-djshiye-%{name}

%check
desktop-file-validate %{buildroot}%{_datadir}/applications/%{app_id}.desktop
desktop-file-validate %{buildroot}%{_sysconfdir}/xdg/autostart/%{app_id}.desktop
appstreamcli validate --no-net --explain %{buildroot}%{_metainfodir}/%{app_id}.metainfo.xml
PYTHONPATH=%{buildroot}%{_datadir}/%{name} /usr/bin/python3 -c "import wheelguard.core, wheelguard.config, wheelguard.frames, wheelguard.control, wheelguard.ipc, wheelguard.clicklock, wheelguard.hotplug, wheelguard.hw.drivers"
%{buildroot}%{_libexecdir}/wheelguard-daemon --help > /dev/null
(cd rust && cargo test --release --frozen --lib)

%post
%systemd_user_post wheelguard.service
# Apply the udev rule now so the mouse, uinput and hidraw are usable without a reboot.
udevadm control --reload >/dev/null 2>&1 || :
udevadm trigger --subsystem-match=input --subsystem-match=misc --subsystem-match=hidraw >/dev/null 2>&1 || :
udevadm settle --timeout=5 >/dev/null 2>&1 || :
# First install: start the service for everyone already logged in.
# (A personal package: the preset above enables it for future logins.)
if [ $1 -eq 1 ]; then
    for unit in $(systemctl list-units 'user@*.service' --state=running --no-legend --plain 2>/dev/null | cut -d' ' -f1); do
        uid=${unit#user@}; uid=${uid%%.service}
        user=$(id -nu "$uid" 2>/dev/null) || continue
        systemctl --user -M "$user@" start wheelguard.service >/dev/null 2>&1 || :
    done
fi

%preun
%systemd_user_preun wheelguard.service

%postun
%systemd_user_postun_with_restart wheelguard.service
# Uninstalled (not upgraded): take back the access given with "Allow this mouse".
if [ $1 -eq 0 ]; then
    rm -f %{_sysconfdir}/udev/rules.d/71-wheelguard-allowed-mice.rules
    udevadm control --reload >/dev/null 2>&1 || :
fi

%files
%license LICENSE
%doc README.md PROTOCOL.md
%{_datadir}/%{name}/
%{_bindir}/wheelguard-settings
%{_libexecdir}/wheelguard-daemon
%{_libexecdir}/wheelguard-daemon-python
%{_libexecdir}/wheelguard-allow-mouse
%{_datadir}/polkit-1/actions/%{app_id}.policy
%{_userunitdir}/wheelguard.service
%{_userpresetdir}/80-wheelguard.preset
%{_udevrulesdir}/70-wheelguard.rules
%{_udevrulesdir}/../wheelguard-gmmk-check
%{_udevrulesdir}/../wheelguard-glorious-check
%{_datadir}/applications/%{app_id}.desktop
%config(noreplace) %{_sysconfdir}/xdg/autostart/%{app_id}.desktop
%{_datadir}/icons/hicolor/scalable/apps/%{app_id}.svg
%{_metainfodir}/%{app_id}.metainfo.xml
%{_datadir}/gnome-shell/extensions/%{shell_ext}/
# Plain %%config, not noreplace: an upgrade replaces an older hand-added copy
# (saved as .rpmorig/.rpmsave), which is how users of the old per-Fedora
# repository move to the signed one.
%config %{_sysconfdir}/yum.repos.d/%{name}.repo
%{_sysconfdir}/pki/rpm-gpg/RPM-GPG-KEY-djshiye-%{name}

%changelog
* Fri Dec 11 2026 Dino Klisura <115914552+djshiye@users.noreply.github.com> - 1.15.0-1
- The background service is rewritten in Rust. It does exactly what it did before, with about a third of the processor time for every report of the mouse and a tenth of the memory (about 3 MB instead of 30 MB)
- The previous service stays installed for this release, in case you need to go back (see the README)

* Thu Dec 03 2026 Dino Klisura <115914552+djshiye@users.noreply.github.com> - 1.14.0-1
- The panel icon keeps the same size when you hover it, so the icons around it no longer move
- Resting the pointer on the panel icon shows the mouse battery in a small tooltip under it
- New setting: "Battery % next to the panel icon" shows the battery beside the icon all the time, at a fixed width (off by default)

* Fri Nov 27 2026 Dino Klisura <115914552+djshiye@users.noreply.github.com> - 1.13.2-1
- Fix: with the Double-click fix on, letting go just before the Click-Lock hold time could still start Click-Lock (in Hold mode the button stayed down)
- Fix: settings are never written to a different mouse than the one the Mouse page showed
- Fix: keyboard settings are never sent to a device that took over the keyboard's old address after an unplug
- Fix: while another program holds the mouse, the service retries every 2 seconds instead of 4 times a second, and logs it once
- The service limits open connections and no longer spins when it runs out of file handles; the retry interval has a floor of 0.1 s
- Odd replies from Endgame and Logitech mice are reported as errors instead of "Unexpected error"

* Mon Nov 23 2026 Dino Klisura <115914552+djshiye@users.noreply.github.com> - 1.13.1-1
- Fix: with the Fedora Glass theme on, the mouse picker, dropdown lists, the key and macro editors, the welcome card and the Apply bar are solid; the page no longer shows through them
- A theme colour that is not a valid colour falls back to the app's own colour

* Tue Nov 17 2026 Dino Klisura <115914552+djshiye@users.noreply.github.com> - 1.13.0-1
- New: the Keyboard page also works with the Glorious GMMK 3 and GMMK 3 Pro, wired (100%, 75% and 65%, ANSI and ISO), with a Standby timer; controls start off until turned on
- New: the GMMK 3 Pro Wireless (by its USB cable) and the GMMK Numpad on the Keyboard page, controls off until turned on
- New: GMMK 3 HE and GMMK 3 Pro HE: polling up to 8000 Hz, standby, key remapping, actuation point and rapid trigger, controls off until turned on
- New: GMBK 75% and GMMK Eternal 96% on the Keyboard page (polling, standby, key remapping; debounce on the Eternal), controls off until turned on
- udev: the GMMK 3's two vendor interfaces (vendor 342d) are granted the same way as the Pro's, checked by wheelguard-gmmk-check
- The Keyboard page only points to RGBeast for boards RGBeast can light (the GMMK Pro so far)
- New, read-only for now: Glorious mice on the Mouse page and in the panel. Model O3 / D3 (wired and wireless): battery, charging and the sleep timer. Model O / O- / O Pro / D / D- / D Pro Wireless, Series One Pro, Model O2 Pro / D2 Pro (also 4K/8K) and Series 2 Pro Wireless: battery and charging, because their protocol has no way to read the other settings back
- udev: only each Glorious mouse's settings interface is granted, checked by the new wheelguard-glorious-check so a node that also carries input is never opened

* Tue Nov 17 2026 Dino Klisura <115914552+djshiye@users.noreply.github.com> - 1.12.0-1
- New: the Keyboard page also works with the Glorious GMMK 2 (65% and 96%, ANSI and ISO), drawn as each board looks; controls start off until turned on
- udev: the GMMK 2's two vendor interfaces are granted the same way as the Pro's, checked by wheelguard-gmmk-check
- Long key names shrink to fit on narrow keys

* Tue Nov 17 2026 Dino Klisura <115914552+djshiye@users.noreply.github.com> - 1.11.0-1
- New: a Keyboard page for the Glorious GMMK Pro (stock firmware, ANSI and ISO): polling rate, debounce, profiles and layers, key remapping and macros, stored on the keyboard; lighting stays with RGBeast
- The keyboard's controls start off until turned on; the Fn key and the knob are never remapped
- udev: only the GMMK Pro's two vendor interfaces are granted, checked by wheelguard-gmmk-check so a node that carries key presses is never opened

* Thu Nov 12 2026 Dino Klisura <115914552+djshiye@users.noreply.github.com> - 1.10.0-1
- New: Scroll speed. A slider on the Scroll protection page sets how far one notch of the wheel scrolls, from 50% to 300%, for the mouse Wheelguard protects (GNOME has no setting for it)
- Click-Lock works for left-handed use: with GNOME's left-handed switch on, it watches the right button of the mouse, which is then your main button
- The Double-click fix now also covers the two thumb buttons (Back and Forward), and the Clicks page counts them

* Thu Nov 12 2026 Dino Klisura <115914552+djshiye@users.noreply.github.com> - 1.9.1-1
- The background service does about 30% less work for every report of the mouse, so it uses less processor time while the mouse moves (most at 4000 and 8000 Hz polling)
- Looking for the mouse no longer opens the computer's other input devices (keyboards, touchpads): Wheelguard reads what the kernel shows about them and opens only the mouse
- A mouse that was asleep when Wheelguard started at login is picked up by itself: the panel's battery and DPI stages, the low-battery alerts and the profiles' DPI switch no longer wait for the popup or the Mouse page to be opened

* Wed Nov 11 2026 Dino Klisura <115914552+djshiye@users.noreply.github.com> - 1.9.0-1
- Fifteen more Logitech G mice are recognised: G Pro Wireless, G Pro Hero, G305, G102 / G203, G303 Shroud Edition, G403 Hero, G502 Hero, G502 Lightspeed, G502 X, G502 X Lightspeed, G502 X Plus, G604, G703 Hero, G705 and G903 Hero
- They are protected automatically, and the Mouse page and panel show their battery, DPI stages and polling rate; changing settings stays off until each model has been tested

* Wed Nov 11 2026 Dino Klisura <115914552+djshiye@users.noreply.github.com> - 1.8.0-1
- Ten more Razer mice are recognised: DeathAdder V3 Pro and V3 HyperSpeed, Viper V2 Pro, V3 Pro, V3 Pro SE, V3 HyperSpeed and Mini Signature Edition, Basilisk V3 Pro and V3 Pro 35K, Cobra Pro
- They are protected automatically, and the Mouse page and panel show their battery, DPI stages, polling rate and sleep timer; changing settings stays off until each model has been tested

* Wed Nov 11 2026 Dino Klisura <115914552+djshiye@users.noreply.github.com> - 1.7.2-1
- Battery for any wireless mouse: the panel icon, tray and low-battery alerts now show the battery Linux reports for a mouse Wheelguard has no driver for (read-only, through UPower)

* Wed Nov 11 2026 Dino Klisura <115914552+djshiye@users.noreply.github.com> - 1.7.1-1
- Automatic now protects the mice you allowed, so a mouse stays protected after Allow this mouse even when you switch between mice; a supported mouse still comes first
- Remove access is offered for an allowed mouse that Automatic is protecting
- Friendlier wording when Wheelguard finds a mouse it doesn't know yet

* Wed Nov 11 2026 Dino Klisura <115914552+djshiye@users.noreply.github.com> - 1.7.0-1
- Allow this mouse: one button and your administrator password let Wheelguard protect a mouse it doesn't know, so scroll protection, Click-Lock and the Double-click fix really work with any wheel mouse
- Take the access back any time with Remove access; uninstalling Wheelguard removes it too
- New Clicks page for Click-Lock and the Double-click fix, and a Settings page; the mouse to protect is now chosen from the status pill at the top of the window
- Pause: a shortcut (Super+Alt+P) or the Pause button makes Wheelguard let go of the mouse until you resume
- Per-game profiles no longer change your saved settings, and work for games started from Lutris, Heroic or Wine
- The Mouse page is split into sections, and follows the mouse being protected when two are connected
- Click-Lock ends when the screen locks even with the app closed; "ignore drags" follows your DPI
- The Double-click fix shows which button needed it
- After an update the app offers to restart itself or the service
- Fix: a clock change could stretch or shorten the filter's timing; pointer movement is passed on with less work
- Fix: on a high-resolution scroll wheel, a held partial step came out as a whole notch

* Tue Nov 10 2026 Dino Klisura <115914552+djshiye@users.noreply.github.com> - 1.6.2-1
- Fix: scroll protection didn't find the Logitech G Pro X Superlight behind its receiver and kept saying "Waiting for mouse"
- When only a mouse Wheelguard doesn't support is connected, the app now says so instead of "can't see the mouse"

* Mon Nov 09 2026 Dino Klisura <115914552+djshiye@users.noreply.github.com> - 1.6.1-1
- Fix: when the computer was busy, a click could get lost, or the left button could stay pressed and swallow the next click

* Mon Nov 09 2026 Dino Klisura <115914552+djshiye@users.noreply.github.com> - 1.6.0-1
- Per-game profiles: pick an app, such as a game, and Wheelguard switches scroll protection, Click-Lock and the DPI stage while it is in front, then back to your settings
- Double-click fix: ignores the extra click a worn mouse button sends, for every mouse
- Scroll protection works with any mouse that has a wheel; pick it in the new Mouse box
- Wheel health: a 7 and 30 day chart of how often the wheel needed blocking, with a warning if it starts bouncing more
- Click-Lock lets go by itself after 10 minutes (adjustable), and when the computer sleeps or the screen locks
- Click-Lock in Repeat mode no longer starts while you are dragging
- Low-battery alerts at 20% and 5%, with an amber dot on the panel icon
- Keyboard shortcuts for Click-Lock and the next DPI stage, added from the About page
- A drawing of your mouse on the Mouse page that lights up the button you are editing
- A short welcome for new users that checks the mouse, permissions and protection strength
- The status pill shows your mouse's real name and how it is connected
- Calmer panel popup when the mouse is asleep; hover the icon to see the battery
- Copy diagnostics: one click on About copies a privacy-safe report for bug reports
- Works with screen readers and the keyboard, and follows GNOME's Large Text and Reduce Animation settings
- The mouse is picked up the moment it wakes or is plugged in
- The background service runs in a tight sandbox: read-only system and home folder, no network

* Mon Nov 09 2026 Dino Klisura <115914552+djshiye@users.noreply.github.com> - 1.5.1-1
- Fix: a click at the exact moment Wheelguard took over the mouse could still leave the button stuck
- Fix: clicks, scrolls and moves made while Wheelguard was starting could happen twice
- Fix: a broken config file or a bad request could stop the scroll filter service
- Fix: switching on the Endgame sleep timer could save only part of the changes to the mouse
- Fix: the Logitech mouse could be set to a DPI stage that doesn't exist
- Fix: the panel popup could show controls after the app had closed

* Mon Nov 09 2026 Dino Klisura <115914552+djshiye@users.noreply.github.com> - 1.5.0-1
- Click-Lock: hold the left button for a set time (default 5 s) and Wheelguard keeps clicking, or keeps
  the button pressed, until the next click
- Switch it on and off, pick the mode and set the hold time from the panel popup or the Pointer page
- New mice: Logitech G Pro X Superlight (first generation) and Razer DeathAdder V4 Pro, with the scroll
  filter and their on-board settings (DPI stages, polling rate, battery; sleep timer on the Razer)
- Fix: the left button could stay pressed after the mouse woke up or reconnected while it was held

* Wed Nov 04 2026 Dino Klisura <115914552+djshiye@users.noreply.github.com> - 1.4.0-1
- One package for every Fedora release: installed under /usr/share/wheelguard, runs on any Python 3
- Signed packages and repository metadata, published by GitHub Actions on every push
- The package installs its own repository file and key
- The panel extension works on GNOME 51 (Fedora 45) as well as GNOME 50

* Wed Nov 04 2026 Dino Klisura <115914552+djshiye@users.noreply.github.com> - 1.3.1-1
- Build for Fedora 45 (Python 3.15) as well as Fedora 44

* Wed Oct 21 2026 Dino Klisura <115914552+djshiye@users.noreply.github.com> - 1.3.0-1
- Panel icon as a GNOME Shell extension: one click opens an instant popup (battery, scroll protection, DPI stage)
- The app owns a D-Bus name for the popup and for single instance; the maximized overlay popup is gone
- The extension is switched on once by the tray autostart; the StatusNotifier tray stays as a fallback

* Tue Oct 20 2026 Dino Klisura <115914552+djshiye@users.noreply.github.com> - 1.2.1-1
- Keep the QML cache per version so an upgrade never loads stale components

* Tue Oct 20 2026 Dino Klisura <115914552+djshiye@users.noreply.github.com> - 1.2.0-1
- Tray icon with a quick-view popup (battery, scroll protection, DPI stage) and a menu
- Closing the window hides it to the tray; a second launch brings the running window forward
- Start in the tray at login (autostart entry, switch on the About page)

* Tue Oct 20 2026 Dino Klisura <115914552+djshiye@users.noreply.github.com> - 1.1.0-1
- First RPM: per-user service, udev rule (input, uinput, hidraw) and app installed under /usr
- Hardware mouse settings page for the Endgame Gear XM2w 4k v2
