"""Wheelguard settings application: Qt Quick window, panel/tray integration, backends and a screenshot harness."""
import argparse
import os
import signal
import sys
from pathlib import Path

APP_ID = "io.github.djshiye.Wheelguard"
HERE = Path(__file__).resolve().parent
QML_DIR = HERE / "qml"
ICON_NAME = APP_ID + ".svg"
PAGES = {"scroll": 0, "clicks": 1, "mouse": 2, "pointer": 3, "profiles": 4, "settings": 5,
         "keyboard": 6}      # page numbers (the sidebar shows Keyboard after Mouse)
PAGE_ALIASES = {"about": "settings"}        # the page's name before 1.7.0


def find_icon() -> Path:
    """The SVG lives in build-aux/ next to the package (also checked next to the gui files, and in the
    system icon theme where the RPM installs it)."""
    for base in (HERE.parent.parent / "build-aux", HERE, Path.home() / ".local/share/wheelguard/build-aux",
                 Path("/usr/share/icons/hicolor/scalable/apps")):
        p = base / ICON_NAME
        if p.is_file():
            return p
    return HERE.parent.parent / "build-aux" / ICON_NAME


def parse_args(argv):
    ap = argparse.ArgumentParser(prog="wheelguard-settings", description="Wheelguard advanced mouse settings")
    ap.add_argument("--socket", help="daemon socket path (default $XDG_RUNTIME_DIR/wheelguard.sock)")
    ap.add_argument("--tray", action="store_true",
                    help="start hidden in the panel (does nothing if there is no panel icon or tray)")
    keys = ap.add_argument_group("for keyboard shortcuts (talk to the running app, no window)")
    keys.add_argument("--toggle-clicklock", action="store_true", help="switch Click-Lock on or off")
    keys.add_argument("--next-dpi-stage", action="store_true", help="switch the mouse to its next DPI stage")
    keys.add_argument("--toggle-pause", action="store_true",
                      help="pause Wheelguard (the service lets go of the mouse) or resume it")
    shot = ap.add_argument_group("screenshots (development)")
    shot.add_argument("--screenshot", metavar="PNG", help="render the window to PNG after a delay, then quit")
    shot.add_argument("--page", choices=tuple(PAGES) + tuple(PAGE_ALIASES), default="scroll")
    shot.add_argument("--section", type=int, metavar="N", help="on the Mouse page, show section N (0 to 3)")
    shot.add_argument("--picker", action="store_true", help="open the mouse picker under the status pill")
    shot.add_argument("--advanced", action="store_true", help="open the Advanced expander")
    shot.add_argument("--theme", choices=("dark", "light"), help="force a theme instead of following GNOME")
    shot.add_argument("--text-scale", type=float, help="force a text size factor (GNOME Large Text is 1.25)")
    shot.add_argument("--size", default="1008x708", help="window size WxH including shadow margin")
    shot.add_argument("--welcome", type=int, nargs="?", const=0, metavar="STEP",
                      help="show the first-run welcome at this step (0 to 2)")
    shot.add_argument("--stage-demo", action="store_true",
                      help="on the Mouse page, stage two edits once the mouse has been read")
    shot.add_argument("--profiles-demo", nargs="?", const="list", choices=("list", "pick", "edit"),
                      help="on the Profiles page, show the switch on with a few example profiles, one engaged "
                           "(optionally the app picker or the editor)")
    shot.add_argument("--hot-button", type=int, metavar="N",
                      help="on the Mouse page, light up button N (0 to 4) on the drawing")
    shot.add_argument("--key-editor", metavar="KEY", help="on the Keyboard page, open the editor for this key")
    shot.add_argument("--macro-editor", action="store_true", help="on the Keyboard page, open the macro editor")
    shot.add_argument("--keyboard-demo", action="store_true",
                      help="on the Keyboard page, turn the controls on and remap a few keys first")
    shot.add_argument("--delay-ms", type=int, default=1500)
    return ap.parse_args(argv)


def wait_for_panel(QEventLoop, QTimer, ext, stop, seconds=15) -> bool:
    """At login the shell's extension or tray host can start a moment after us: give it a little time to
    appear. `stop()` ends the wait early (someone launched the app by hand meanwhile)."""
    from .tray import tray_available
    loop = QEventLoop()
    ext.changed.connect(loop.quit)
    for _ in range(seconds):
        if ext.active or tray_available():
            return True
        if stop():
            break
        QTimer.singleShot(1000, loop.quit)
        loop.exec()
    return ext.active or tray_available()


def wait_for(QEventLoop, QTimer, signal, ms):
    """Spin the event loop until `signal` fires or `ms` pass."""
    loop = QEventLoop()
    signal.connect(loop.quit)
    QTimer.singleShot(ms, loop.quit)
    loop.exec()
    signal.disconnect(loop.quit)


def main(argv=None):
    args = parse_args(sys.argv[1:] if argv is None else argv)

    if args.toggle_clicklock or args.next_dpi_stage or args.toggle_pause:
        from . import commands
        action = (commands.TOGGLE_PAUSE if args.toggle_pause
                  else commands.TOGGLE_CLICKLOCK if args.toggle_clicklock else commands.NEXT_DPI_STAGE)
        return commands.main(action, args.socket)

    # Qt's QML disk cache trusts source mtimes, but RPM clamps every file to the build day, so two
    # releases built the same day look identical and stale bytecode gets loaded. Key it by version.
    from .. import __version__
    cache_root = Path(os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache")
    os.environ.setdefault("QML_DISK_CACHE_PATH", str(cache_root / "Wheelguard" / f"qmlcache-{__version__}"))

    try:
        from PySide6.QtCore import QEventLoop, QMetaObject, QObject, QTimer, QUrl
        from PySide6.QtGui import QFont, QGuiApplication, QIcon
        from PySide6.QtWidgets import QApplication
    except ImportError:
        print("wheelguard-settings needs PySide6: sudo dnf install python3-pyside6", file=sys.stderr)
        return 1

    from . import service
    QGuiApplication.setApplicationName("Wheelguard")
    QGuiApplication.setApplicationDisplayName("Wheelguard")
    QGuiApplication.setDesktopFileName(APP_ID)
    app = QApplication(sys.argv[:1])        # QtWidgets for QSystemTrayIcon; the UI itself is Qt Quick

    # Owning the bus name is the single-instance lock. A second launch hands over to the first before any
    # of the heavy modules (QML, backends) are even imported.
    shot = bool(args.screenshot)
    svc = None
    if not shot:
        if not service.claim():
            if not args.tray:
                service.call_remote("ShowWindow")
            return 0
        svc = service.Service(parent=app)
        svc.register()

    from PySide6.QtQml import QQmlApplicationEngine
    from PySide6.QtQuickControls2 import QQuickStyle
    from . import shellext, tray
    from .appsettings import AppSettings
    from .backend import Appearance, Autostart, DaemonClient, HandFollow, LiquidGlass, MouseFollow, PointerSettings
    from .batteryalert import BatteryAlerts
    from .diagnostics import Diagnostics
    from .keyboard import KeyboardController
    from .shortcuts import ShortcutsBackend
    from .mouse import MouseController
    from .mouseaccess import MouseAccess
    from .profilectl import PROVIDER_ID, AppIconProvider, ProfileController

    QQuickStyle.setStyle("Basic")
    if os.environ.get("QT_QPA_PLATFORM") == "offscreen":
        # Headless runs have no platform theme: use the GNOME UI font so screenshots match the desktop.
        from PySide6.QtGui import QFontDatabase
        families = set(QFontDatabase.families())
        for name in ("Adwaita Sans", "Cantarell"):
            if name in families:
                app.setFont(QFont(name, 11))
                break

    ext = None
    if not shot:
        ext = shellext.ExtensionWatcher(parent=app)
        if args.tray:
            if not ext.answered:
                wait_for(QEventLoop, QTimer, ext.infoReceived, 2500)    # one round trip to the shell
            marker = shellext.marker_path()
            if shellext.should_enable(ext.info, marker.exists(), True):
                ext.enable()                                    # once: afterwards the user's choice stands
                shellext.write_marker(marker)
                wait_for(QEventLoop, QTimer, ext.changed, 3000)         # so no tray icon flashes up meanwhile
            elif ext.active:
                shellext.write_marker(marker)
            if not wait_for_panel(QEventLoop, QTimer, ext, lambda: svc.pending_show) and not svc.pending_show:
                return 0                                        # no panel icon: don't pop a window up at login
        app.setQuitOnLastWindowClosed(False)                    # closing hides or quits via AppShell

    icon_path = find_icon()
    icon = QIcon(str(icon_path))
    if icon.isNull():
        icon = QIcon.fromTheme(APP_ID)
    app.setWindowIcon(icon)

    engine = QQmlApplicationEngine()
    # Backends are children of the engine so they outlive the QML objects bound to them at exit.
    override = None if args.theme is None else args.theme == "dark"
    appearance = Appearance(override, engine, text_scale=args.text_scale, motion=False if shot else None)
    glass = LiquidGlass(parent=engine)
    daemon = DaemonClient(args.socket, engine)
    pointer = PointerSettings(engine)
    mouse = MouseController(parent=engine)
    shell = tray.AppShell(engine)
    app_settings = AppSettings(parent=engine, welcome_enabled=not shot or args.welcome is not None)
    # The panel, the tray and the alerts: the mouse's own driver, else the battery UPower knows for it.
    view = mouse
    if not shot:
        from .mouseview import MouseView
        view = MouseView(mouse, daemon, parent=engine)
        BatteryAlerts(view, app_settings, parent=engine)

    profile_ctl = ProfileController(daemon, mouse, app_settings, ext, parent=engine)
    keyboard = KeyboardController(parent=engine)
    if args.keyboard_demo:
        keyboard.demo()
    engine.addImageProvider(PROVIDER_ID, AppIconProvider())
    if args.profiles_demo:
        app_settings.setProfilesEnabled(True)
        profile_ctl.demo()

    engine.addImportPath(str(QML_DIR))
    ctx = engine.rootContext()
    ctx.setContextProperty("daemon", daemon)
    ctx.setContextProperty("pointer", pointer)
    ctx.setContextProperty("mouse", mouse)
    ctx.setContextProperty("keyboard", keyboard)
    ctx.setContextProperty("appearance", appearance)
    ctx.setContextProperty("liquidGlass", glass)
    ctx.setContextProperty("shell", shell)
    ctx.setContextProperty("appSettings", app_settings)
    ctx.setContextProperty("profiles", profile_ctl)
    ctx.setContextProperty("shortcuts", ShortcutsBackend(parent=engine))
    ctx.setContextProperty("diagnostics", Diagnostics(daemon, mouse, ext, app_settings, engine))
    ctx.setContextProperty("autostart", Autostart(engine))
    # In a screenshot run the button is shown without the installed helper; it is never pressed there.
    access = MouseAccess(
        parent=engine, helper="/bin/true", which=lambda _n: "/bin/true",
        rules_path=os.environ.get("WHEELGUARD_SHOT_RULES", "/nonexistent")) if shot else MouseAccess(parent=engine)
    ctx.setContextProperty("mouseAccess", access)
    daemon.set_allowed_source(lambda: access.allowed)
    access.changed.connect(daemon.miceListChanged)
    MouseFollow(daemon, mouse, engine)          # the Mouse page and "ignore drags" follow the protected mouse
    HandFollow(daemon, pointer, engine)         # Click-Lock's button follows GNOME's left-handed switch
    ctx.setContextProperty("iconUrl", QUrl.fromLocalFile(str(icon_path)))
    engine.load(QUrl.fromLocalFile(str(QML_DIR / "Main.qml")))
    if not engine.rootObjects():
        return 1
    win = engine.rootObjects()[0]

    sni = not shot and tray.tray_available()
    tray_icon = None
    if sni:
        # Hidden until the shell has said whether the extension (which replaces this icon) is active.
        tray_icon = tray.TrayIcon(shell, daemon, view, icon, suppressed=not ext.answered or ext.active, parent=engine)
        ext.infoReceived.connect(lambda _info: tray_icon.setSuppressed(ext.active))
    shell.attach(win, ext, sni)
    if svc is not None:
        svc.attach(daemon, view)
        svc.attach_profiles(profile_ctl)
        svc.attach_settings(app_settings)
        svc.focusChanged.connect(profile_ctl.focusChanged)
        svc.showRequested.connect(shell.showMain)
        from .screenlock import ScreenLockWatcher
        ScreenLockWatcher(daemon, engine)       # a screen lock ends a running Click-Lock

    w, h = (int(v) for v in args.size.lower().split("x"))
    win.setWidth(w)
    win.setHeight(h)
    win.setProperty("pageIndex", PAGES[PAGE_ALIASES.get(args.page, args.page)])
    if args.section is not None:
        page = win.findChild(QObject, "mousePage")
        if page is not None:
            page.setProperty("section", max(0, min(3, args.section)))
    if args.picker:
        QTimer.singleShot(max(0, args.delay_ms - 900), lambda: win.setProperty("pickerOpen", True))
    if args.profiles_demo in ("pick", "edit"):
        page = win.findChild(QObject, "profilesPage")
        if page is not None:
            if args.profiles_demo == "pick":
                QMetaObject.invokeMethod(page, "startPick")
            else:
                page.setProperty("editName", "Counter-Strike 2")
                page.setProperty("protIndex", 3)
                page.setProperty("lockIndex", 2)
                page.setProperty("stageIndex", 2)
                page.setProperty("mode", "edit")
    if args.hot_button is not None:
        page = win.findChild(QObject, "mousePage")
        if page is not None:
            page.setProperty("hotButton", args.hot_button)
    if args.key_editor or args.macro_editor:
        page = win.findChild(QObject, "keyboardPage")
        if page is not None:
            prop, value = ("editorOpenFor", args.key_editor) if args.key_editor else ("macroEditorOpen", True)
            QTimer.singleShot(max(0, args.delay_ms - 700), lambda: page.setProperty(prop, value))
    if args.welcome is not None:
        win.setProperty("welcomeStep", max(0, min(2, args.welcome)))
    if args.advanced:
        win.setProperty("advancedOpen", True)

    if args.stage_demo:
        def stage_once():
            if mouse.state == "ready":
                mouse.stateChanged.disconnect(stage_once)
                mouse.stageDemoEdits()
        mouse.stateChanged.connect(stage_once)

    pointer.refresh()
    appearance.watch()
    glass.watch()
    daemon.start()
    if not shot:
        mouse.ensureLoaded()            # the panel needs the stages and battery before the Mouse page is opened
        mouse.startBackground()
    if (svc is not None and svc.pending_show) or not (args.tray and shell.panel_ok()):
        win.show()

    signal.signal(signal.SIGINT, signal.SIG_DFL)
    app.aboutToQuit.connect(profile_ctl.shutdown)       # hands the user's settings back before the mouse goes
    app.aboutToQuit.connect(pointer.flush)
    app.aboutToQuit.connect(appearance.shutdown)
    app.aboutToQuit.connect(mouse.shutdown)
    app.aboutToQuit.connect(keyboard.shutdown)
    if tray_icon is not None:
        app.aboutToQuit.connect(tray_icon.hide)

    if shot:
        def grab():
            img = win.grabWindow()
            ok = img.save(args.screenshot)
            print(f"screenshot {'saved' if ok else 'FAILED'}: {args.screenshot} {img.width()}x{img.height()}", flush=True)
            app.exit(0 if ok else 2)
        QTimer.singleShot(args.delay_ms, grab)

    return app.exec()
