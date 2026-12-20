#!/usr/bin/env python3
"""Build a signed platform package or assemble the public Tauri release feed."""

import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import tomllib
from urllib.parse import quote


ROOT = Path(__file__).resolve().parents[1]
TARGET = ROOT / "target"
DESTINATION = ROOT / "dist"
TAURI_VERSION = "2.13.1"
REPOSITORY = "AlexDev505/YMStats"
PLATFORMS = {
    "windows-x86_64": ("x86_64-pc-windows-msvc", "nsis", "nsis", "-setup.exe"),
    "linux-x86_64": ("x86_64-unknown-linux-gnu", "appimage", "appimage", ".AppImage"),
    "darwin-x86_64": ("x86_64-apple-darwin", "app,dmg", "macos", ".app.tar.gz"),
    "darwin-aarch64": ("aarch64-apple-darwin", "app,dmg", "macos", ".app.tar.gz"),
}


def version(tag):
    with (ROOT / "desktop/Cargo.toml").open("rb") as file:
        desktop = tomllib.load(file)["package"]["version"]
    with (ROOT / "Cargo.toml").open("rb") as file:
        daemon = tomllib.load(file)["package"]["version"]
    if not re.fullmatch(r"v(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)", tag):
        raise SystemExit("Expected a stable tag of the form v1.2.3")
    if tag != f"v{desktop}" or desktop != daemon:
        raise SystemExit("Release tag and both Cargo.toml versions must match")
    return desktop


def tauri_cli():
    tools = TARGET / "release-tools"
    relative = Path("node_modules/@tauri-apps/cli/tauri.js")
    cli = tools / relative
    windows_cache = TARGET / "windows-installer/tools" / relative
    if not cli.exists() and windows_cache.is_file():
        return windows_cache
    if not cli.exists():
        npm = "npm.cmd" if os.name == "nt" else "npm"
        subprocess.run(
            [npm, "install", "--prefix", tools, "--no-save", "--no-package-lock",
                "--ignore-scripts", "--no-audit", "--no-fund", f"@tauri-apps/cli@{TAURI_VERSION}"],
            cwd=ROOT, check=True,
        )
    return cli


def one_file(directory, pattern):
    files = sorted(directory.glob(pattern))
    if len(files) != 1 or not files[0].is_file():
        raise SystemExit(f"Expected one file matching {directory / pattern}, found {files}")
    return files[0]


def asset_name(release_version, platform, extension=None):
    extension = extension or PLATFORMS[platform][3]
    return f"YMStats_{release_version}_{platform}{extension}"


def verify_unix_installation(bin_dir, resource_dir):
    if (resource_dir / "LICENSE.txt").read_bytes() != (ROOT / "LICENSE").read_bytes():
        raise SystemExit(f"Incorrect license in {resource_dir}")
    assets = ROOT / "assets"
    for source in assets.rglob("*"):
        if source.is_file():
            packaged = resource_dir / "wrapped_assets" / source.relative_to(assets)
            if packaged.read_bytes() != source.read_bytes():
                raise SystemExit(f"Incorrect resource in package: {packaged}")
    for name in ("ym-stats", "ym-stats-daemon"):
        subprocess.run([bin_dir / name, "--help"], check=True, stdout=subprocess.DEVNULL)


def build(platform, release_version):
    if not os.environ.get("TAURI_SIGNING_PRIVATE_KEY") or not os.environ.get("TAURI_SIGNING_PRIVATE_KEY_PASSWORD"):
        raise SystemExit("Configure the two Tauri signing secrets before building a release")

    triple, bundles, folder, extension = PLATFORMS[platform]
    env = {**os.environ, "CARGO_TARGET_DIR": str(TARGET)}
    for tool in (["rustup", "target", "add", triple],
                 ["cargo", "build", "--release", "--locked", "--target", triple, "--bin", "ym-stats-daemon"]):
        subprocess.run(tool, env=env, cwd=ROOT, check=True)
    release = TARGET / triple / "release"
    if platform.startswith("windows-"):
        config = ["windows/installer.conf.json"]
        source = release / "ym-stats-daemon.exe"
        staged = TARGET / "windows-installer/payload" / source.name
    else:
        config = ["unix/installer.conf.json"]
        source = release / "ym-stats-daemon"
        staged = TARGET / "release-payload" / f"ym-stats-daemon-{triple}"
    if platform.startswith("darwin-"):
        config.append("unix/macos.conf.json")
    staged.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(source, staged)

    command = ["node", tauri_cli(), "build", "--ci", "--target", triple, "--bundles", bundles]
    for overlay in [*config, "updater.conf.json"]:
        command.extend(["--config", overlay])
    subprocess.run([*command, "--", "--locked"], env=env, cwd=ROOT / "desktop", check=True)

    bundle = release / "bundle"
    update = one_file(bundle / folder, f"*{extension}")
    signature = update.with_name(update.name + ".sig")
    if not signature.is_file() or not signature.stat().st_size:
        raise SystemExit(f"Missing update signature for {update.name}")
    if platform.startswith("linux-"):
        with tempfile.TemporaryDirectory(dir=TARGET) as extracted:
            subprocess.run([update, "--appimage-extract"], cwd=extracted, check=True, stdout=subprocess.DEVNULL)
            appdir = Path(extracted) / "squashfs-root/usr"
            verify_unix_installation(appdir / "bin", appdir / "lib/YM Stats")
    elif platform.startswith("darwin-"):
        app = bundle / "macos/YM Stats.app"
        verify_unix_installation(app / "Contents/MacOS", app / "Contents/Resources")
        subprocess.run(["codesign", "--verify", "--deep", "--strict", app], check=True)
    output = DESTINATION / platform
    output.mkdir(parents=True, exist_ok=True)
    name = asset_name(release_version, platform)
    shutil.copy2(update, output / name)
    shutil.copy2(signature, output / f"{name}.sig")
    if platform.startswith("darwin-"):
        dmg = one_file(bundle / "dmg", "*.dmg")
        subprocess.run(["hdiutil", "verify", dmg], check=True)
        shutil.copy2(dmg, output / asset_name(release_version, platform, ".dmg"))


def manifest(directory, tag, release_version):
    feed = {"version": release_version, "platforms": {}}
    for platform in PLATFORMS:
        filename = asset_name(release_version, platform)
        if not (directory / filename).is_file() or not (directory / filename).stat().st_size:
            raise SystemExit(f"Missing update package: {filename}")
        signature = (directory / f"{filename}.sig").read_text(encoding="utf-8").strip()
        if not signature:
            raise SystemExit(f"Empty update signature: {filename}.sig")
        if platform.startswith("darwin-") and not (directory / asset_name(release_version, platform, ".dmg")).is_file():
            raise SystemExit(f"Missing installer for {platform}")
        feed["platforms"][platform] = {
            "signature": signature,
            "url": f"https://github.com/{REPOSITORY}/releases/download/{quote(tag)}/{quote(filename)}",
        }
    (directory / "latest.json").write_text(json.dumps(feed, indent=2) + "\n", encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    actions = parser.add_subparsers(dest="action", required=True)
    package = actions.add_parser("build")
    package.add_argument("platform", choices=PLATFORMS)
    package.add_argument("tag")
    feed = actions.add_parser("manifest")
    feed.add_argument("directory", type=Path)
    feed.add_argument("tag")
    args = parser.parse_args()
    release_version = version(args.tag)
    if args.action == "build":
        build(args.platform, release_version)
    else:
        manifest(args.directory, args.tag, release_version)


if __name__ == "__main__":
    main()
