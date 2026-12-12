#!/usr/bin/env -S python3 -I
"""Turns a built binary into the standard package of a platform.

  package.py rpm|deb|msi|dmg BINARY OUTDIR

Each format is built on its own platform: the tools exist only there, and a
Linux package needs a glibc at least as new as the one it was built with.
"""
import io, platform, plistlib, re, shutil, subprocess, sys, tarfile, tempfile
from pathlib import Path

PACKAGING = Path(__file__).resolve().parent
ROOT = PACKAGING.parent
VERSION = re.search(r'^version = "([^"]+)"', (ROOT / "Cargo.toml").read_text(), re.M)[1]
SUMMARY = "SQL manager for MySQL, MariaDB, PostgreSQL and SQLite"
ARCH = platform.machine().lower()
MAINTAINER = "Ginard Falgueras <ginardfalgueras@gmail.com>"
# Where a Linux package puts each file, and where it comes from.
LINUX_FILES = {
    "usr/share/applications/arumu.desktop": PACKAGING / "arumu.desktop",
    "usr/share/icons/hicolor/256x256/apps/arumu.png": ROOT / "resources/icon-256.png",
}
# Includes what is loaded at run time, which no tool can find in the binary.
DEB_DEPENDS = ("libgcc-s1", "libxcb1", "libxcb-xkb1", "libxkbcommon0", "libxkbcommon-x11-0",
               "libwayland-client0", "libfontconfig1", "libvulkan1")


def run(*command, **kwargs):
    done = subprocess.run([str(part) for part in command], capture_output=True, text=True, **kwargs)
    if done.returncode:
        sys.exit(f"package: {command[0]} failed\n{(done.stdout + done.stderr)[-1500:]}")


def rpm(binary, out):
    top = out / "rpmbuild"
    shutil.rmtree(top, ignore_errors=True)
    sources = top / "SOURCES"
    sources.mkdir(parents=True)
    shutil.copy(binary, sources / "arumu")
    for source in LINUX_FILES.values():
        shutil.copy(source, sources / source.name)
    run("rpmbuild", "-bb", "--define", f"_topdir {top}", "--define", f"arumu_version {VERSION}",
        PACKAGING / "arumu.spec")
    built = next(top.glob("RPMS/*/*.rpm"))
    target = out / built.name
    shutil.move(built, target)
    shutil.rmtree(top)
    return target


def tar_gz(files):
    """A .tar.gz of {path: (bytes, mode)}, owned by root, with its directories."""
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:gz", format=tarfile.GNU_FORMAT) as archive:
        directories = {str(p) for name in files for p in Path(name).parents if str(p) != "."}
        for name in sorted(directories):
            entry = tarfile.TarInfo(f"./{name}")
            entry.type, entry.mode = tarfile.DIRTYPE, 0o755
            entry.uname = entry.gname = "root"
            archive.addfile(entry)
        for name, (content, mode) in sorted(files.items()):
            entry = tarfile.TarInfo(f"./{name}")
            entry.size, entry.mode = len(content), mode
            entry.uname = entry.gname = "root"
            archive.addfile(entry, io.BytesIO(content))
    return buffer.getvalue()


def deb(binary, out):
    """Written here, so that it does not take a Debian system's tools."""
    program = binary.read_bytes()
    glibc = max(tuple(map(int, v)) for v in re.findall(rb"GLIBC_(\d+)\.(\d+)", program))
    arch = {"x86_64": "amd64", "aarch64": "arm64"}[ARCH]
    data = {"usr/bin/arumu": (program, 0o755)}
    data.update({name: (source.read_bytes(), 0o644) for name, source in LINUX_FILES.items()})
    control = "\n".join([
        "Package: arumu",
        f"Version: {VERSION}",
        f"Architecture: {arch}",
        f"Maintainer: {MAINTAINER}",
        f"Installed-Size: {sum(len(content) for content, _ in data.values()) // 1024}",
        f"Depends: libc6 (>= {glibc[0]}.{glibc[1]}), {', '.join(DEB_DEPENDS)}",
        "Section: database",
        "Priority: optional",
        f"Description: {SUMMARY}",
        " Arumu is a desktop SQL manager for MySQL, MariaDB, PostgreSQL and SQLite.",
        "",
    ])
    members = (
        ("debian-binary", b"2.0\n"),
        ("control.tar.gz", tar_gz({"control": (control.encode(), 0o644)})),
        ("data.tar.gz", tar_gz(data)),
    )
    target = out / f"arumu_{VERSION}_{arch}.deb"
    with target.open("wb") as package:
        package.write(b"!<arch>\n")
        for name, content in members:
            header = f"{name:<16}{0:<12}{0:<6}{0:<6}{'100644':<8}{len(content):<10}`\n"
            package.write(header.encode() + content + b"\n" * (len(content) % 2))
    return target


def msi(binary, out):
    target = out / f"arumu-{VERSION}-x64.msi"
    windows = PACKAGING / "windows"
    run("wix", "build", windows / "arumu.wxs", "-arch", "x64", "-d", f"Version={VERSION}",
        "-d", f"Binary={binary}", "-d", f"Icon={windows / 'arumu.ico'}", "-pdbtype", "none",
        "-o", target)
    return target


def dmg(binary, out):
    arch = {"arm64": "arm64", "x86_64": "x64"}[ARCH]
    target = out / f"arumu-{VERSION}-{arch}.dmg"
    with tempfile.TemporaryDirectory() as temporary:
        stage = Path(temporary) / "stage"
        contents = stage / "Arumu.app/Contents"
        (contents / "MacOS").mkdir(parents=True)
        (contents / "Resources").mkdir()
        shutil.copy(binary, contents / "MacOS/arumu")
        (contents / "MacOS/arumu").chmod(0o755)

        iconset = Path(temporary) / "arumu.iconset"
        iconset.mkdir()
        for size in (16, 32, 128, 256, 512):
            for scale, suffix in ((1, ""), (2, "@2x")):
                pixels = size * scale
                run("sips", "-z", pixels, pixels, ROOT / "resources/icon.png",
                    "--out", iconset / f"icon_{size}x{size}{suffix}.png")
        run("iconutil", "-c", "icns", iconset, "-o", contents / "Resources/arumu.icns")

        (contents / "Info.plist").write_bytes(plistlib.dumps({
            "CFBundleExecutable": "arumu",
            "CFBundleIconFile": "arumu",
            "CFBundleIdentifier": "com.arumu.app",
            "CFBundleName": "Arumu",
            "CFBundlePackageType": "APPL",
            "CFBundleShortVersionString": VERSION,
            "CFBundleVersion": VERSION,
            "LSApplicationCategoryType": "public.app-category.developer-tools",
            "NSHighResolutionCapable": True,
        }))
        # An ad-hoc signature: without a developer certificate it is not notarized.
        run("codesign", "--force", "--deep", "--sign", "-", stage / "Arumu.app")
        (stage / "Applications").symlink_to("/Applications")
        run("hdiutil", "create", "-volname", "Arumu", "-srcfolder", stage, "-ov",
            "-format", "UDZO", target)
    return target


def main(args):
    formats = {f.__name__: f for f in (rpm, deb, msi, dmg)}
    if len(args) != 3 or args[0] not in formats:
        sys.exit(__doc__)
    binary, out = Path(args[1]).resolve(), Path(args[2]).resolve()
    if not binary.is_file():
        sys.exit(f"package: no binary at {binary}")
    out.mkdir(parents=True, exist_ok=True)
    built = formats[args[0]](binary, out)
    print(f"package: {built} ({built.stat().st_size / 1e6:.1f} MB)")


if __name__ == "__main__":
    main(sys.argv[1:])
