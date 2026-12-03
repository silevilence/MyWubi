"""Run local release checks before approval, then recheck the prepared version before packaging."""
import argparse
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

from release_contract import SCOPES, version
from release_metadata import prepare


ROOT = Path(__file__).resolve().parents[1]


def run(*args):
    print("+", " ".join(map(str, args)), flush=True)
    subprocess.run(args, cwd=ROOT, check=True)


def preflight(scope, tag=None, previous_android_code=None):
    platforms = SCOPES[scope]
    if previous_android_code is not None and (not tag or "android" not in platforms):
        raise ValueError("--previous-android-code requires --tag and Android in scope")
    if tag and "android" in platforms and previous_android_code is None:
        raise ValueError("Pass --previous-android-code from the last public android-update.json")
    if tag:
        version(tag)
        with TemporaryDirectory() as directory:
            metadata = prepare(ROOT, "refs/tags/" + tag, Path(directory), scope)
        if previous_android_code is not None and int(metadata["version_code"]) <= previous_android_code:
            raise ValueError(f"Android versionCode must exceed the last published value {previous_android_code}")

    compiler = subprocess.check_output(["rustc", "--version"], cwd=ROOT, text=True).split()
    if compiler[1] != "1.99.1":
        raise ValueError(f"Release CI uses Rust 1.99.1. The active compiler is {compiler[1]}")
    packages = ["-p", "core_engine", "-p", "personal_input"]
    if "windows" in platforms:
        if sys.platform != "win32":
            raise ValueError("Run the Windows release checks on a Windows host")
        for target in ("x86_64-pc-windows-msvc", "i686-pc-windows-msvc"):
            libdir = subprocess.check_output(
                ["rustc", "--print", "target-libdir", "--target", target], cwd=ROOT, text=True
            ).strip()
            if not any(Path(libdir).glob("libstd-*.rlib")):
                raise ValueError(f"Missing Rust standard library for {target}")
        packages += ["-p", "model_ipc"]
    if "android" in platforms:
        packages += ["-p", "mywubi_android"]
    run("cargo", "fmt", "--all", "--", "--check")
    run("cargo", "clippy", *packages, "--all-targets", "--locked", "--", "-D", "warnings")
    if not tag:
        run(sys.executable, "-m", "unittest", "discover", "-s", "scripts", "-p", "test_*.py")
        tests = ["--workspace"] if "windows" in platforms else packages
        run("cargo", "test", *tests, "--locked")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--scope", required=True, choices=SCOPES)
    parser.add_argument("--tag", help="Check the prepared release metadata and lints after version edits")
    parser.add_argument("--previous-android-code", type=int, help="versionCode in the last public Android update manifest")
    args = parser.parse_args()
    try:
        preflight(args.scope, args.tag, args.previous_android_code)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"Release preflight failed: {error}")
    print("Release preflight passed.")
