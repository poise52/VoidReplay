"""Prepare VOID release assets locally. No network access, Git commands or uploads."""
import argparse
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tomllib
import zipfile

ROOT = Path(__file__).resolve().parents[1]
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text("utf-8"))["workspace"]["package"]["version"]
NAME = f"VoidReplay-{VERSION}"
SOURCE = (
    ".cargo/config.toml", ".gitignore", "Cargo.toml", "Cargo.lock", "README.md", "TESTS.md",
    "THIRD-PARTY.md", "VERSIONING.md", "clippy.toml", "deny.toml", "rustfmt.toml", "rust-toolchain.toml", "build.ps1",
    "crates/*/Cargo.toml", "crates/*/build.rs", "crates/*/src/**/*.rs", "crates/core/src/strings.tsv",
    "assets/*", "dox/*.md", ".github/*.md", "crates/ui/fonts/*",
    "crates/media-ffmpeg/wrapper.h", "crates/updates/src/publisher.b64",
    "installer/README.md", "installer/VoidReplay.ico", "installer/build-icon.ps1",
    "installer/build-msi.py", "installer/package.py", "installer/sign-update.ps1",
    "tests/**/*.cmd", "tests/**/*.cpp", "tests/**/*.ps1", "tests/**/*.py", "tests/encoder.txt",
)
PAYLOAD = (
    "VoidReplay.exe", "VoidUpdate.exe", "ffmpeg.exe", "ffprobe.exe", "avcodec-*.dll",
    "avdevice-*.dll", "avfilter-*.dll", "avformat-*.dll", "avutil-*.dll", "swresample-*.dll",
    "swscale-*.dll", "msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll", "README.md",
    "TESTS.md", "THIRD-PARTY.md", "VERSIONING.md", "licenses/**/*", "dox/*.md",
    "assets/widgets-*.svg", "assets/widgets-*.png",
)


def digest(path):
    with path.open("rb") as src:
        return hashlib.file_digest(src, "sha256").hexdigest()


def entries(folder, patterns):
    files = {}
    for pattern in patterns:
        for path in folder.glob(pattern):
            if path.is_symlink() or path.resolve() != path:
                raise ValueError(f"Link in package: {path.name}")
            if path.is_file():
                name = path.relative_to(folder).as_posix()
                if name.lower().endswith((".pfx", ".dpapi", ".pk8", ".key", ".pem", ".lnk", ".log", ".dmp", ".pdb")):
                    raise ValueError(f"Unexpected private file: {name}")
                files[name] = digest(path)
    return files


def archive(path, folder, prefix, files):
    with zipfile.ZipFile(path, "x", zipfile.ZIP_DEFLATED, compresslevel=6, strict_timestamps=False) as z:
        for name in sorted(files):
            z.write(folder / name, f"{prefix}/{name}")
    with zipfile.ZipFile(path) as z:
        for name, expected in files.items():
            with z.open(f"{prefix}/{name}") as src:
                if hashlib.file_digest(src, "sha256").hexdigest() != expected:
                    raise ValueError(f"Archive changed during packaging: {name}")


def run(*args):
    subprocess.run(args, check=True, cwd=ROOT, stdin=subprocess.DEVNULL, creationflags=subprocess.CREATE_NO_WINDOW)


def check_build_paths(executable):
    """Keep the publisher's home and local checkout out of distributed Rust diagnostics."""
    data = executable.read_bytes().lower()
    for folder in (Path.home(), ROOT):
        for prefix in (str(folder) + "\\", folder.as_posix() + "/"):
            if any(prefix.encode(enc).lower() in data for enc in ("utf-8", "utf-16le")):
                raise ValueError(f"Local path in {executable.name}. Rebuild with build.ps1 -RemapPaths")


def build(output, notes):
    bundle = output / f"{NAME}-x64"
    if not bundle.is_dir() or bundle.resolve() != bundle:
        raise SystemExit("Build into a fresh VoidReplay-X.Y.Z-x64 directory first")
    assets = [output / f"{NAME}-{suffix}" for suffix in ["win64.zip", "source.zip", "Setup-x64.msi"]]
    portable, source, installer = assets
    manifest = output / "VoidReplay-update.json"
    checksums = output / "SHA256SUMS.txt"
    if any(path.exists() for path in [*assets, manifest, checksums]):
        raise SystemExit("Choose a new output directory. Existing files will not be replaced.")
    sources = entries(ROOT, SOURCE)
    payload = entries(bundle, PAYLOAD)
    if not payload or payload != entries(bundle, ("**/*",)):
        raise SystemExit("Unexpected file in the portable distribution")
    if notes:
        for exe in ("VoidReplay.exe", "VoidUpdate.exe"):
            check_build_paths(bundle / exe)
    for name in ["README.md", "TESTS.md", "THIRD-PARTY.md", "VERSIONING.md", "Cargo.lock"]:
        target = "licenses/Cargo.lock" if name == "Cargo.lock" else name
        if sources[name] != payload[target]:
            raise SystemExit(f"Rebuild the distribution. Stale file: {name}")
    run(sys.executable, "-B", ROOT / "installer/build-msi.py", bundle, installer)
    archive(portable, bundle, bundle.name, payload)
    archive(source, ROOT, NAME, sources)
    if entries(bundle, ("**/*",)) != payload or entries(ROOT, SOURCE) != sources:
        raise SystemExit("Files changed during packaging")
    if notes:
        run("pwsh.exe", "-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-File",
            ROOT / "installer/sign-update.ps1", "-ReleaseDir", output, "-Notes", notes)
        run(bundle / "VoidUpdate.exe", "--verify", manifest)
        assets.append(manifest)
    checksums.write_text("".join(f"{digest(file)}  {file.name}\n" for file in assets), encoding="ascii", newline="\n")
    print(f"VOID {VERSION}: {len(payload)} payload files, {len(sources)} source files, signed feed: {bool(notes)}")


if __name__ == "__main__":
    if os.name != "nt" or sys.version_info[:2] != (3, 11) or sys.maxsize <= 2**32:
        raise SystemExit("Use CPython 3.11 x64 on Windows")
    parser = argparse.ArgumentParser()
    parser.add_argument("output", type=Path)
    parser.add_argument("--sign-notes", help="Publisher only. One line of release notes.")
    args = parser.parse_args()
    build(args.output.resolve(), args.sign_notes)
