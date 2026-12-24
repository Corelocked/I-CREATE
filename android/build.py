"""Builds iCreate for Android: python android/build.py [--abi arm64|x86_64] [--check]

Needs the Android SDK with build tools, a platform and the NDK, and a JDK. Uses them directly,
without Gradle, as there is nothing to resolve or download.

--check builds everything but the native library, for which the NDK is not needed.
The signing key is read from ICREATE_KEYS, a folder with release.jks and password.txt. It has to
stay the same: Android only installs an update if it is signed like the version before.
"""

import argparse
import os
import re
import shutil
import subprocess
import sys
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
HERE = ROOT / "android"
ABIS = {
    "arm64": ("arm64-v8a", "aarch64-linux-android"),
    "x86_64": ("x86_64", "x86_64-linux-android"),
}
MIN_API = 28


def run(*command, **options):
    command = [str(part) for part in command]
    done = subprocess.run(command, **options)
    if done.returncode != 0:
        sys.exit(f"failed: {' '.join(command[:3])} ...")
    return done


def newest(folder, what):
    versions = [f for f in folder.glob("*") if re.match(r"(android-)?\d", f.name)]
    if not versions:
        sys.exit(f"{what} is missing: there is nothing in {folder}")
    return max(versions, key=lambda f: [int(n) for n in re.findall(r"\d+", f.name)])


def sdk_folder():
    usual = Path(os.environ.get("LOCALAPPDATA", Path.home())) / "Android" / "Sdk"
    return Path(os.environ.get("ANDROID_HOME") or usual)


def tool(folder, name):
    for ending in (".exe", ".bat", ""):
        if (folder / (name + ending)).is_file():
            return folder / (name + ending)
    sys.exit(f"{name} is missing in {folder}")


def java_tool(name):
    home = os.environ.get("JAVA_HOME")
    if home:
        return tool(Path(home) / "bin", name)
    return shutil.which(name) or sys.exit(f"there is no {name}. Install a JDK")


def native_library(sdk, target, out):
    ndk = newest(sdk / "ndk", "the NDK")
    host = next((ndk / "toolchains" / "llvm" / "prebuilt").iterdir())
    env = dict(os.environ)
    name = target.upper().replace("-", "_")
    env[f"CARGO_TARGET_{name}_LINKER"] = str(tool(host / "bin", "clang"))
    # The page size is for devices from 2025 on, which refuse to load anything else.
    env[f"CARGO_TARGET_{name}_RUSTFLAGS"] = " ".join([
        f"-Clink-arg=--target={target}{MIN_API}",
        "-Clink-arg=-Wl,-z,max-page-size=16384",
        "-Clink-arg=-Wl,--build-id",
    ])
    built = ROOT / "target-android"
    run("cargo", "build", "--release", "--locked", "-p", "platform-android",
        "--target", target, "--target-dir", built, cwd=ROOT, env=env)
    library = built / target / "release" / "libplatform_android.so"
    run(tool(host / "bin", "llvm-strip"), "-o", out, library)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--abi", choices=ABIS, default="arm64")
    parser.add_argument("--check", action="store_true")
    options = parser.parse_args()
    home = os.environ.get("JAVA_HOME")
    if home and not (Path(home) / "bin").is_dir():
        print(f"JAVA_HOME is ignored, as there is no Java in {home}")
        del os.environ["JAVA_HOME"]
    abi, target = ABIS[options.abi]
    version = re.search(r'^version = "(\d+)\.(\d+)\.(\d+)"', (ROOT / "Cargo.toml").read_text(), re.M)
    major, minor, patch = map(int, version.groups())
    name = f"{major}.{minor}.{patch}"

    sdk = sdk_folder()
    tools = newest(sdk / "build-tools", "the build tools")
    android = newest(sdk / "platforms", "the platform") / "android.jar"
    work = HERE / "build" / options.abi
    shutil.rmtree(work, ignore_errors=True)
    classes = work / "classes"
    classes.mkdir(parents=True)

    run(tool(tools, "aapt2"), "compile", "--dir", HERE / "res", "-o", work / "res.zip")
    run(tool(tools, "aapt2"), "link", "-I", android, "--manifest", HERE / "AndroidManifest.xml",
        "--version-code", major * 10000 + minor * 100 + patch, "--version-name", name,
        "-o", work / "plain.apk", work / "res.zip")
    run(java_tool("javac"), "-Xlint:all,-options", "-Werror", "-source", "11", "-target", "11",
        "-classpath", android, "-d", classes, *sorted((HERE / "java").rglob("*.java")))
    run(tool(tools, "d8"), "--release", "--min-api", MIN_API, "--lib", android, "--output", work,
        *sorted(classes.rglob("*.class")))
    if options.check:
        print("everything but the native library is fine")
        return

    library = work / "libplatform_android.so"
    native_library(sdk, target, library)
    with zipfile.ZipFile(work / "plain.apk", "a") as apk:
        apk.write(work / "classes.dex", "classes.dex", zipfile.ZIP_DEFLATED)
        # Loaded right from the file, which only works if it is not compressed.
        apk.write(library, f"lib/{abi}/{library.name}", zipfile.ZIP_STORED)
    run(tool(tools, "zipalign"), "-f", "-P", "16", "4", work / "plain.apk", work / "aligned.apk")

    keys = Path(os.environ.get("ICREATE_KEYS") or sys.exit("ICREATE_KEYS is not set"))
    result = HERE / "build" / f"iCreate-{name}-{options.abi}.apk"
    run(tool(tools, "apksigner"), "sign", "--ks", keys / "release.jks",
        "--ks-pass", f"file:{keys / 'password.txt'}", "--out", result, work / "aligned.apk")
    run(tool(tools, "apksigner"), "verify", result)
    print(f"{result} ({result.stat().st_size / 1e6:.1f} MB)")


if __name__ == "__main__":
    main()
