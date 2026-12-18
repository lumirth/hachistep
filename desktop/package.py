#!/usr/bin/env python3
"""Package the desktop release build for the current platform."""
import argparse
import json
import os
from pathlib import Path
import platform
import plistlib
import shutil
import subprocess
import sys
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parent
APPCAST_URL = "https://github.com/lumirth/hachistep/releases/latest/download/appcast-arm64.xml"


def run(command, **kwargs):
    print("+", " ".join(str(part) for part in command), flush=True)
    return subprocess.run(command, check=True, **kwargs)


def notarize(path, profile):
    if os.environ.get("HACHISTEP_SKIP_NOTARIZE") == "1":
        print(f"Skipping notarization for {path} (HACHISTEP_SKIP_NOTARIZE=1)")
        return
    keychain = os.environ.get("HACHISTEP_NOTARY_KEYCHAIN")
    command = [
        "xcrun", "notarytool", "submit", str(path),
        "--keychain-profile", profile,
        "--wait", "--output-format", "json",
    ]
    if keychain:
        command.extend(["--keychain", keychain])
    result = subprocess.run(command, text=True, capture_output=True)
    print(result.stdout, end="")
    print(result.stderr, end="", file=sys.stderr)
    if result.returncode != 0:
        raise RuntimeError(f"notarytool failed for {path}")
    try:
        report = json.loads(result.stdout)
    except json.JSONDecodeError as error:
        raise RuntimeError(f"notarytool did not return JSON for {path}") from error
    if report.get("status") != "Accepted":
        submission = report.get("id")
        if submission:
            log = ["xcrun", "notarytool", "log", submission, "--keychain-profile", profile]
            if keychain:
                log.extend(["--keychain", keychain])
            subprocess.run(log, check=False)
        raise RuntimeError(f"notarization status for {path}: {report.get('status')}")


def sign_mac_app(app):
    identity = os.environ.get("HACHISTEP_SIGN_IDENTITY")
    update_key = os.environ.get("HACHISTEP_UPDATE_KEY")
    profile = os.environ.get("HACHISTEP_NOTARY_PROFILE")
    missing = [
        name for name, value in [
            ("HACHISTEP_SIGN_IDENTITY", identity),
            ("HACHISTEP_UPDATE_KEY", update_key),
            ("HACHISTEP_NOTARY_PROFILE", profile),
        ] if not value
    ]
    if missing:
        raise RuntimeError("missing required signing environment: " + ", ".join(missing))
    run([
        "gpui-updater-release", "sparkle", "embed", "--app", app,
        "--feed-url", APPCAST_URL, "--public-key", update_key,
        "--automatic-checks", "true", "--allows-automatic-updates", "true",
    ])
    with (app / "Contents/Info.plist").open("rb") as file:
        plist = plistlib.load(file)
    for key in ("SUFeedURL", "SUPublicEDKey"):
        if not plist.get(key):
            raise RuntimeError(f"Info.plist is missing {key}")
    run(["gpui-updater-release", "sparkle", "codesign", "--app", app, "--identity", identity])
    run(["codesign", "--force", "--options", "runtime", "--timestamp", "--sign", identity, app])
    run(["codesign", "--verify", "--deep", "--strict", app])
    run([
        "gpui-updater-release", "sparkle", "verify", "--app", app,
        "--feed-url", APPCAST_URL, "--public-key", update_key,
    ])
    if os.environ.get("HACHISTEP_SKIP_NOTARIZE") == "1":
        return
    with tempfile.TemporaryDirectory() as temporary:
        zipped = Path(temporary) / "hachistep.zip"
        run(["ditto", "-c", "-k", "--keepParent", app, zipped])
        notarize(zipped, profile)
    run(["xcrun", "stapler", "staple", app])
    run(["spctl", "--assess", "--type", "execute", app])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--binary", type=Path)
    parser.add_argument("--sign", action="store_true")
    args = parser.parse_args()
    version = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]["version"]
    core_version = tomllib.loads((ROOT.parent / "Cargo.toml").read_text())["workspace"]["package"]["version"]
    if version != core_version:
        parser.error("Core and desktop release versions differ")
    systems = {"darwin": "macos", "win32": "windows", "linux": "linux"}
    if sys.platform not in systems:
        parser.error("Desktop packaging supports macOS, Windows, and Linux")
    arch = platform.machine().lower()
    arch = {"aarch64": "arm64", "amd64": "x86_64"}.get(arch, arch)
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    stage = out / "hachistep"
    stage.mkdir()
    assets = ROOT.parent / "assets/icons"
    suffix = ".exe" if sys.platform == "win32" else ""
    binary = args.binary or ROOT / f"target/release/hs-desktop{suffix}"
    archive = out / f"hachistep-{version}-{systems[sys.platform]}-{arch}"
    if sys.platform == "darwin":
        import dmgbuild

        app = stage / "hachistep.app"
        contents = app / "Contents"
        (contents / "MacOS").mkdir(parents=True)
        (contents / "Resources").mkdir()
        shutil.copy2(binary, contents / "MacOS/hachistep")
        shutil.copy2(assets / "macos/icon.icns", contents / "Resources/hachistep.icns")
        shutil.copy2(ROOT.parent / "LICENSE", contents / "Resources/LICENSE")
        with (contents / "Info.plist").open("wb") as file:
            plistlib.dump({
                "CFBundleExecutable": "hachistep", "CFBundleName": "hachistep",
                "CFBundleDisplayName": "hachistep", "CFBundleIdentifier": "me.kukas.hachistep",
                "CFBundlePackageType": "APPL", "CFBundleIconFile": "hachistep.icns",
                "CFBundleShortVersionString": version.split("-")[0],
                "CFBundleVersion": version.split("-")[0],
                "LSMinimumSystemVersion": "11.0",
                "NSHighResolutionCapable": True,
                # .hachi and .pwstate are hachistep's own; raw images are
                # opened by whatever else the user picks for them.
                "UTExportedTypeDeclarations": [
                    {
                        "UTTypeIdentifier": "me.kukas.hachistep.hachi",
                        "UTTypeDescription": "hachistep file",
                        "UTTypeConformsTo": ["public.data"],
                        "UTTypeTagSpecification": {"public.filename-extension": ["hachi"]},
                    },
                    {
                        "UTTypeIdentifier": "me.kukas.hachistep.pwstate",
                        "UTTypeDescription": "Pokéwalker save state",
                        "UTTypeConformsTo": ["public.data"],
                        "UTTypeTagSpecification": {"public.filename-extension": ["pwstate"]},
                    },
                ],
                "CFBundleDocumentTypes": [
                    {
                        "CFBundleTypeName": "hachistep file",
                        "CFBundleTypeRole": "Editor",
                        "LSHandlerRank": "Owner",
                        "LSItemContentTypes": ["me.kukas.hachistep.hachi"],
                    },
                    {
                        "CFBundleTypeName": "Pokéwalker save state",
                        "CFBundleTypeRole": "Editor",
                        "LSHandlerRank": "Owner",
                        "LSItemContentTypes": ["me.kukas.hachistep.pwstate"],
                    },
                    {
                        "CFBundleTypeName": "Pokéwalker image",
                        "CFBundleTypeRole": "Editor",
                        "LSHandlerRank": "Alternate",
                        "CFBundleTypeExtensions": ["bin", "rom", "eeprom"],
                    },
                ],
            }, file)
        if args.sign:
            sign_mac_app(app)
        else:
            run(["codesign", "--force", "--sign", "-", "--timestamp=none", app])
        archive = Path(f"{archive}.dmg")
        dmgbuild.build_dmg(str(archive), "hachistep", settings={
            "format": "UDZO",
            "files": [str(app)],
            "symlinks": {"Applications": "/Applications"},
            "icon": str(assets / "macos/icon.icns"),
            "background": str(ROOT.parent / "assets/dmg/background.png"),
            # Finder can keep the user's path and status bars visible.
            # Leave room below the icon labels.
            "window_rect": ((200, 200), (640, 420)),
            "icon_locations": {"hachistep.app": (166, 220), "Applications": (474, 220)},
            "icon_size": 112,
            "text_size": 14,
        })
        if args.sign:
            profile = os.environ["HACHISTEP_NOTARY_PROFILE"]
            identity = os.environ["HACHISTEP_SIGN_IDENTITY"]
            run(["codesign", "--timestamp", "--sign", identity, archive])
            notarize(archive, profile)
            if os.environ.get("HACHISTEP_SKIP_NOTARIZE") != "1":
                run(["xcrun", "stapler", "staple", archive])
    elif sys.platform == "win32":
        portable = Path(f"{archive}.exe")
        shutil.copy2(binary, portable)
        iscc = shutil.which("iscc") or r"C:\Program Files (x86)\Inno Setup 6\ISCC.exe"
        run([
            iscc, "/Q", f"/DVersion={version}", f"/DBinary={binary.resolve()}",
            f"/DIcon={assets / 'windows/icon.ico'}", f"/DOutputDir={out}",
            f"/DOutputBaseFilename={archive.name}-setup", ROOT / "windows/hachistep.iss",
        ])
        print(portable)
        archive = Path(f"{archive}-setup.exe")
    else:
        shutil.copy2(binary, stage / "hachistep")
        shutil.copy2(ROOT.parent / "LICENSE", stage / "LICENSE")
        shutil.copy2(ROOT.parent / "assets/glyph.svg", stage / "hachistep.svg")
        tarball = shutil.make_archive(str(archive), "gztar", out, stage.name)
        print(tarball)
        archive = Path(f"{archive}.AppImage")
        appimage(binary, archive, out, {"arm64": "aarch64"}.get(arch, arch))
    print(archive)


def appimage(binary, archive, out, arch):
    """Bundle the libraries the binary links, apart from those every desktop
    has, with linuxdeploy (HACHISTEP_LINUXDEPLOY)."""
    linux = ROOT / "linux"
    appdir = out / "AppDir"
    with tempfile.TemporaryDirectory() as temporary:
        icon = Path(temporary) / "me.kukas.hachistep.svg"
        shutil.copy2(ROOT.parent / "assets/glyph.svg", icon)
        binary_copy = Path(temporary) / "hachistep"
        shutil.copy2(binary, binary_copy)
        mime = appdir / "usr/share/mime/packages"
        mime.mkdir(parents=True)
        shutil.copy2(linux / "me.kukas.hachistep.xml", mime)
        run([
            os.environ["HACHISTEP_LINUXDEPLOY"], "--appdir", appdir,
            "--executable", binary_copy,
            "--desktop-file", linux / "me.kukas.hachistep.desktop",
            "--icon-file", icon, "--output", "appimage",
        ], cwd=out, env={**os.environ, "ARCH": arch, "LDAI_OUTPUT": str(archive),
            "APPIMAGE_EXTRACT_AND_RUN": "1"})
    shutil.rmtree(appdir)


if __name__ == "__main__":
    main()
