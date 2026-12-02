"""Fingerprint local Windows release files, or receive those exact bytes from a draft."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import time

from release_contract import TAG, required


def filenames(tag):
    version = tag[1:]
    expected = required("windows", tag) | {f"MyWubi-components-vulkan-{version}-windows-x86_64.zip"}
    return expected, expected | {f"MyWubi-{version}-delta.nupkg"}


def fingerprint(hashes):
    lines = "".join(f"{hashes[name]}  {name}\n" for name in sorted(hashes))
    return hashlib.sha256(lines.encode()).hexdigest()


def local(directory, tag):
    needed, allowed = filenames(tag)
    paths = {p.name: p for p in directory.iterdir() if p.name in allowed and p.is_file()}
    if missing := needed - paths.keys():
        raise ValueError(f"missing Windows assets: {sorted(missing)}")
    hashes = {}
    for name, path in paths.items():
        with path.open("rb") as stream:
            hashes[name] = hashlib.file_digest(stream, "sha256").hexdigest()
    return fingerprint(hashes)


def receive(directory, tag, expected):
    if not re.fullmatch(r"[a-f0-9]{64}", expected):
        raise ValueError("invalid candidate fingerprint")
    needed, allowed = filenames(tag)
    draft_id = int(os.environ["DRAFT_ID"])
    endpoint = f"repos/{os.environ['GITHUB_REPOSITORY']}/releases/{draft_id}"
    deadline = time.monotonic() + 40 * 60
    while time.monotonic() < deadline:
        release = json.loads(subprocess.check_output(["gh", "api", endpoint]))
        if not release["draft"] or release["tag_name"] != tag:
            raise ValueError("expected a draft for this tag")
        hashes = {a["name"]: a["digest"].removeprefix("sha256:") for a in release["assets"]
                  if a["name"] in allowed and a["state"] == "uploaded" and a.get("digest")}
        if needed <= hashes.keys() and fingerprint(hashes) == expected:
            directory.mkdir()
            patterns = [arg for name in sorted(hashes) for arg in ("--pattern", name)]
            subprocess.run(["gh", "release", "download", tag, "--dir", str(directory), *patterns], check=True)
            if local(directory, tag) != expected:
                raise ValueError("downloaded asset set differs from the accepted candidate")
            return
        time.sleep(10)
    raise TimeoutError("the accepted Windows assets did not arrive in this draft")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["fingerprint", "receive"])
    parser.add_argument("directory", type=Path)
    parser.add_argument("tag")
    parser.add_argument("expected", nargs="?")
    args = parser.parse_args()
    if not TAG.fullmatch(args.tag):
        parser.error("expected a stable release tag")
    if args.action == "fingerprint":
        print(local(args.directory, args.tag))
    elif args.expected:
        receive(args.directory, args.tag, args.expected)
    else:
        parser.error("receive requires the accepted fingerprint")
