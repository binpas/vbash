#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Bundles the GStreamer plugins vbash uses, and every library they and vbash need, beside the vbash executable.

    gst_bundle.py windows EXE --gst C:/gstreamer [--crt DIR]
    gst_bundle.py linux EXE [--patchelf PATH]
    gst_bundle.py macos EXE --gst /Library/Frameworks/GStreamer.framework/Versions/1.0

EXE is vbash already placed in its package: the Windows folder, `AppDir/usr/bin/vbash`, or
`vbash.app/Contents/MacOS/vbash`. The layout must match `crates/engine/src/gst_runtime.rs`:

    windows  EXE's folder: the DLLs and gst-plugin-scanner.exe; lib/gstreamer-1.0: the plugins
    linux    usr/lib: the libraries; usr/lib/gstreamer-1.0: the plugins; usr/libexec/gstreamer-1.0: the scanner
    macos    Contents/Frameworks: the libraries; Contents/PlugIns: the plugins; Contents/MacOS: the scanner;
             Contents/Resources: the marker and licenses. codesign accepts code files directly in the code
             folders, but no subfolders there ("bundle format unrecognized"), and data only in Resources.

The license texts of everything bundled go to licenses/ beside the libraries (macOS: Contents/Resources).
"""

import argparse
import platform
import re
import shutil
import struct
import subprocess
import sys
from pathlib import Path

# The plugins vbash loads (see `vbash --check-media`): playback, the common containers, H.264/AAC recording.
# fdkaac stays out: its license does not allow combining it with GPL software. Recording uses avenc_aac.
PLUGINS = ["app", "audioconvert", "audioparsers", "audioresample", "coreelements", "deinterlace", "isomp4", "libav",
           "playback", "typefindfunctions", "videoconvertscale", "videofilter", "videoparsersbad", "volume", "x264",
           "ogg", "wavparse", "matroska", "avi", "id3demux", "vorbis", "opus", "pbtypes"]
# The camera source of each OS.
CAMERA = {"windows": "mediafoundation", "linux": "video4linux2", "macos": "applemedia"}
MARKER = "vbash-bundle.txt"


def copy(source: Path, target: Path) -> None:
    target.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(source, target, follow_symlinks=True)
    target.chmod(target.stat().st_mode | 0o200)


# Windows: a PE import reader, so the bundle can be built on any OS.

def pe_imports(path: Path) -> list[str]:
    data = path.read_bytes()
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe:pe + 4] != b"PE\0\0":
        raise ValueError(f"{path} is not a PE file")
    sections, optional_size = struct.unpack_from("<H", data, pe + 6)[0], struct.unpack_from("<H", data, pe + 20)[0]
    optional = pe + 24
    directories = optional + (112 if struct.unpack_from("<H", data, optional)[0] == 0x20B else 96)
    table = [struct.unpack_from("<IIII", data, optional + optional_size + 40 * k + 8) for k in range(sections)]

    def offset(rva: int) -> int:
        for virtual_size, address, raw_size, raw in table:
            if address <= rva < address + max(virtual_size, raw_size):
                return rva - address + raw
        raise ValueError(f"{path}: address {rva:#x} is outside every section")

    def name(rva: int) -> str:
        start = offset(rva)
        return data[start:data.index(b"\0", start)].decode()

    names = []
    # Imports: 20-byte descriptors with the DLL name at +12. Delay imports: 32-byte descriptors, the name at +4.
    for directory, size, at in ((1, 20, 3), (13, 32, 1)):
        rva = struct.unpack_from("<I", data, directories + 8 * directory)[0]
        if not rva:
            continue
        position = offset(rva)
        while any(entry := struct.unpack_from(f"<{size // 4}I", data, position)):
            names.append(name(entry[at]))
            position += size
    return names


# The Visual C++ runtime may be shipped beside an application; everything else not in GStreamer's bin is Windows'.
CRT = re.compile(r"^(vcruntime140(_1)?|msvcp140(_\w+)?|concrt140|vccorlib140)\.dll$", re.I)


def bundle_windows(exe: Path, gst: Path, crt: Path | None) -> list[Path]:
    prefix = exe.parent
    available = {f.name.lower(): f for f in (gst / "bin").glob("*.dll")}
    if crt:
        available.update({f.name.lower(): f for f in crt.glob("*.dll") if CRT.match(f.name)})
    plugins = prefix / "lib" / "gstreamer-1.0"
    roots = [exe]
    for plugin in PLUGINS + [CAMERA["windows"]]:
        target = plugins / plugin_file("windows", plugin)
        copy(gst / "lib" / "gstreamer-1.0" / target.name, target)
        roots.append(target)
    scanner = prefix / "gst-plugin-scanner.exe"
    copy(gst / "libexec" / "gstreamer-1.0" / scanner.name, scanner)
    roots.append(scanner)
    bundled, missing, pending = set(), set(), list(roots)
    while pending:
        for dependency in pe_imports(pending.pop()):
            source = available.get(dependency.lower())
            if source is None:
                if CRT.match(dependency):
                    missing.add(dependency.lower())
                continue
            if source.name.lower() in bundled:
                continue
            bundled.add(source.name.lower())
            copy(source, prefix / source.name)
            pending.append(prefix / source.name)
    if missing:
        sys.exit(f"The Visual C++ runtime is needed but not given: {', '.join(sorted(missing))}; pass --crt DIR")
    licenses = gst / "share" / "licenses"
    if licenses.is_dir():
        shutil.copytree(licenses, prefix / "licenses" / "gstreamer", dirs_exist_ok=True)
    return roots


# Linux: ldd lists every library a file loads. Exclude base/driver libraries, not optional distro integrations.

SYSTEM = re.compile(r"^(linux-vdso|ld-linux.*|libc|libm|libmvec|libdl|libpthread|librt|libresolv|libutil|libanl|libgcc_s|"
                    r"libstdc\+\+|libGL\w*|libEGL|libOpenGL|libgbm|libdrm\w*|libvulkan|libX[\w-]+|libxcb[\w-]*|"
                    r"libxkbcommon[\w-]*|libwayland-\w+|libasound|libpulse[\w-]*|libjack|libpipewire[\w.-]*|libudev|"
                    r"libsystemd|libdbus-1|libfontconfig|libfreetype|libexpat|libz|libuuid|libmount|libblkid|"
                    r"libcap)\.so")


def ldd(path: Path) -> dict[str, Path]:
    found = {}
    for line in subprocess.run(["ldd", str(path)], capture_output=True, text=True, check=True).stdout.splitlines():
        if line.rstrip().endswith("=> not found"):
            sys.exit(f"{path}: {line.split()[0]} not found")
        match = re.match(r"\s*(\S+) => (/\S+)", line)
        # Some distributions name the loader by its path: compare file names.
        name = match and Path(match.group(1)).name
        if name and not SYSTEM.match(name):
            found[name] = Path(match.group(2))
    return found


def pkg_config(variable: str) -> Path:
    return Path(subprocess.run(["pkg-config", f"--variable={variable}", "gstreamer-1.0"],
                               capture_output=True, text=True, check=True).stdout.strip())


def bundle_linux(exe: Path, patchelf: str) -> list[Path]:
    prefix = exe.parent.parent
    lib, plugins_dir = prefix / "lib", prefix / "lib" / "gstreamer-1.0"
    sources, rpaths = {}, {exe: "$ORIGIN/../lib"}
    for plugin in PLUGINS + [CAMERA["linux"]]:
        target = plugins_dir / plugin_file("linux", plugin)
        copy(pkg_config("pluginsdir") / target.name, target)
        rpaths[target] = "$ORIGIN/.."
    scanner = prefix / "libexec" / "gstreamer-1.0" / "gst-plugin-scanner"
    copy(pkg_config("pluginscannerdir") / scanner.name, scanner)
    rpaths[scanner] = "$ORIGIN/../../lib"
    for root in list(rpaths):
        for name, source in ldd(root).items():
            sources[name] = source
    for name, source in sources.items():
        copy(source, lib / name)
        rpaths[lib / name] = "$ORIGIN"
    for path, rpath in rpaths.items():
        subprocess.run([patchelf, "--set-rpath", rpath, str(path)], check=True)
    copy_linux_licenses(list(sources.values()) + [pkg_config("pluginsdir") / p.name for p in plugins_dir.glob("*.so")],
                        prefix / "share" / "licenses")
    return list(rpaths)


def copy_linux_licenses(files: list[Path], target: Path) -> None:
    """Copies the license files of the packages that own `files`, through dpkg (Debian, Ubuntu) or pacman (Arch)."""
    packages = set()
    for file in files:
        if shutil.which("dpkg"):
            result = subprocess.run(["dpkg", "-S", str(file.resolve())], capture_output=True, text=True)
            packages.update(line.split(":")[0] for line in result.stdout.splitlines())
        elif shutil.which("pacman"):
            result = subprocess.run(["pacman", "-Qqo", str(file.resolve())], capture_output=True, text=True)
            packages.update(result.stdout.split())
    for package in sorted(packages):
        for source in (Path("/usr/share/doc") / package / "copyright", Path("/usr/share/licenses") / package):
            if source.is_file():
                copy(source, target / package / source.name)
            elif source.is_dir():
                shutil.copytree(source, target / package, dirs_exist_ok=True, ignore_dangling_symlinks=True)


# macOS: otool lists a Mach-O file's libraries; GStreamer.framework's are renamed to @rpath, the app's own copies.
# The framework's files are universal; each copy keeps only this Mac's architecture, as vbash has only that one.

def otool(option: str, path: Path) -> list[str]:
    """otool's output without its header lines (`FILE:`, and `FILE (architecture X):` per slice of a universal
    file), and without the repeats of the other slices."""
    lines = subprocess.run(["otool", option, str(path)], capture_output=True, text=True, check=True).stdout.splitlines()
    return list(dict.fromkeys(line for line in lines if line[:1].isspace() or not line.endswith(":")))


def otool_libraries(path: Path) -> list[str]:
    own = set(otool("-D", path))
    names = (line.strip().split(" (")[0] for line in otool("-L", path))
    return [n for n in dict.fromkeys(names) if n not in own and not n.startswith(("/System/", "/usr/lib/"))]


def rpaths_of(path: Path) -> list[str]:
    lines = subprocess.run(["otool", "-l", str(path)], capture_output=True, text=True, check=True).stdout.splitlines()
    return list(dict.fromkeys(line.split()[1] for k, line in enumerate(lines) if line.strip().startswith("path ")
                              and "LC_RPATH" in "".join(lines[max(0, k - 2):k])))


def thin(path: Path) -> None:
    """Keeps only this Mac's architecture of a universal file."""
    arch = platform.machine()
    archs = subprocess.run(["lipo", "-archs", str(path)], capture_output=True, text=True, check=True).stdout.split()
    if len(archs) > 1 and arch in archs:
        slice_ = path.with_name(path.name + ".thin")
        subprocess.run(["lipo", "-thin", arch, str(path), "-output", str(slice_)], check=True)
        slice_.replace(path)


def bundle_macos(exe: Path, gst: Path) -> list[Path]:
    contents = exe.parent.parent
    lib, plugins_dir = contents / "Frameworks", contents / "PlugIns"
    rpaths = {exe: "@executable_path/../Frameworks"}
    for plugin in PLUGINS + [CAMERA["macos"]]:
        target = plugins_dir / plugin_file("macos", plugin)
        copy(gst / "lib" / "gstreamer-1.0" / target.name, target)
        rpaths[target] = "@loader_path/../Frameworks"
    scanner = exe.parent / "gst-plugin-scanner"
    copy(gst / "libexec" / "gstreamer-1.0" / scanner.name, scanner)
    rpaths[scanner] = "@loader_path/../Frameworks"
    pending, renames = list(rpaths), {}
    while pending:
        file = pending.pop()
        thin(file)
        for name in otool_libraries(file):
            base = Path(name).name
            renames.setdefault(file, []).append((name, f"@rpath/{base}"))
            target = lib / base
            if target not in rpaths:
                source = gst / "lib" / base
                if not source.exists():
                    sys.exit(f"{file.name} needs {name}, which is not in {gst / 'lib'}")
                copy(source, target)
                rpaths[target] = "@loader_path"
                pending.append(target)
    for file, rpath in rpaths.items():
        command = ["install_name_tool"]
        if file.suffix == ".dylib":
            command += ["-id", f"@rpath/{file.name}"]
        for old, new in renames.get(file, []):
            command += ["-change", old, new]
        existing = rpaths_of(file)
        for old in existing:
            if old != rpath:
                command += ["-delete_rpath", old]
        if rpath not in existing:
            command += ["-add_rpath", rpath]
        subprocess.run(command + [str(file)], check=True)
        # install_name_tool breaks signatures, and arm64 runs only signed code: sign each file ad hoc. Not vbash
        # itself: signing an app's main executable signs the app, which needs all of this signed first.
        if file != exe:
            subprocess.run(["codesign", "--force", "--sign", "-", str(file)], check=True)
    licenses = gst / "share" / "licenses"
    if licenses.is_dir():
        shutil.copytree(licenses, contents / "Resources" / "licenses" / "gstreamer", dirs_exist_ok=True)
    return list(rpaths)


def plugin_file(os_name: str, plugin: str) -> str:
    return {"windows": f"gst{plugin}.dll", "linux": f"libgst{plugin}.so", "macos": f"libgst{plugin}.dylib"}[os_name]


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("os", choices=["windows", "linux", "macos"])
    parser.add_argument("exe", type=Path, nargs="?")
    parser.add_argument("--gst", type=Path, help="GStreamer's prefix (Windows, macOS)")
    parser.add_argument("--crt", type=Path, help="a folder with the Visual C++ runtime DLLs (Windows)")
    parser.add_argument("--patchelf", default="patchelf")
    parser.add_argument("--list", action="store_true", help="print the plugin files, relative to GStreamer's prefix")
    args = parser.parse_args()
    if args.list:
        print("\n".join(f"lib/gstreamer-1.0/{plugin_file(args.os, p)}" for p in PLUGINS + [CAMERA[args.os]]))
        return
    if args.os != "linux" and args.gst is None:
        parser.error(f"--gst is required for {args.os}")
    if args.exe is None or not args.exe.is_file():
        sys.exit(f"{args.exe} does not exist")
    if args.os == "windows":
        files = bundle_windows(args.exe, args.gst, args.crt)
        plugins = args.exe.parent / "lib" / "gstreamer-1.0"
        marker = plugins / MARKER
    elif args.os == "linux":
        files = bundle_linux(args.exe, args.patchelf)
        plugins = args.exe.parent.parent / "lib" / "gstreamer-1.0"
        marker = plugins / MARKER
    else:
        files = bundle_macos(args.exe, args.gst)
        plugins = args.exe.parent.parent / "PlugIns"
        marker = args.exe.parent.parent / "Resources" / MARKER
    marker.parent.mkdir(parents=True, exist_ok=True)
    marker.write_text("GStreamer bundled for vbash by packaging/gst_bundle.py. Plugins:\n"
                      + "".join(f"{p.name}\n" for p in sorted(plugins.iterdir()) if p.name != MARKER))
    print(f"Bundled GStreamer beside {args.exe}: {len(files)} files with their libraries")


if __name__ == "__main__":
    main()
