#!/usr/bin/env python3
"""Writes THIRD-PARTY-LICENSES.txt for a Blueteeth release (docs/packaging.md):
every crate compiled into the given programs for the given target, with its
licence expression and the licence files the crate ships; then what else is
built in: the font of the tray's pop-up.

    third-party-licenses.py --target TRIPLE --out FILE MANIFEST...

MANIFEST is each program's Cargo.toml (service/Cargo.toml, tray/Cargo.toml).
Uses `cargo metadata` (from the local registry cache after a build; no
network needed then) and only the Python standard library.
"""

import argparse
import json
import os
import subprocess
import sys

LICENSE_PREFIXES = ("license", "licence", "copying", "notice", "unlicense", "copyright")


def crates(manifest, target):
    """The (name, version, licence, folder) of every normal dependency of
    the root package in `manifest`, built for `target`."""
    out = subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--locked",
         "--manifest-path", manifest, "--filter-platform", target],
        check=True, capture_output=True, text=True,
    ).stdout
    meta = json.loads(out)
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    root = meta["resolve"]["root"]
    seen, todo = set(), [root]
    while todo:
        current = todo.pop()
        for dep in nodes[current]["deps"]:
            normal = any(k["kind"] is None for k in dep["dep_kinds"])
            if normal and dep["pkg"] not in seen:
                seen.add(dep["pkg"])
                todo.append(dep["pkg"])
    for pid in seen:
        p = packages[pid]
        if p["source"] is None:
            continue  # a part of Blueteeth itself
        yield (p["name"], p["version"], p.get("license") or "(no licence given)",
               os.path.dirname(p["manifest_path"]))


def licence_files(folder):
    found = []
    for name in sorted(os.listdir(folder)):
        path = os.path.join(folder, name)
        if os.path.isfile(path) and name.lower().startswith(LICENSE_PREFIXES):
            found.append(path)
    return found


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--target", required=True)
    parser.add_argument("--out", required=True)
    parser.add_argument("manifests", nargs="+")
    args = parser.parse_args()

    all_crates = {}
    for manifest in args.manifests:
        for name, version, licence, folder in crates(manifest, args.target):
            all_crates[(name, version)] = (licence, folder)

    with open(args.out, "w", encoding="utf-8", newline="\n") as out:
        out.write("Blueteeth: licences of the third-party crates built into it\n")
        out.write(f"Target: {args.target}; {len(all_crates)} crates.\n")
        out.write("Blueteeth itself: GPL-3.0-only, see LICENSE.txt and LICENSE-EXCEPTION.txt.\n\n")
        for (name, version), (licence, folder) in sorted(all_crates.items()):
            out.write("=" * 78 + "\n")
            out.write(f"{name} {version}\nLicence: {licence}\n")
            files = licence_files(folder)
            if not files:
                out.write("(The crate ships no licence file; its licence is the expression above.)\n")
            for path in files:
                out.write("-" * 78 + f"\n{os.path.basename(path)}:\n\n")
                with open(path, encoding="utf-8", errors="replace") as text:
                    out.write(text.read().rstrip() + "\n")
            out.write("\n")
        # tray/assets/README.md: letters of the pop-up.
        font = os.path.join(os.path.dirname(os.path.abspath(__file__)),
                            "..", "tray", "assets", "Inter-OFL.txt")
        out.write("=" * 78 + "\nInter (typeface, in the tray's pop-up)\nLicence: OFL-1.1\n")
        with open(font, encoding="utf-8") as text:
            out.write("-" * 78 + "\n" + text.read().rstrip() + "\n")
    print(f"{args.out}: {len(all_crates)} crates", file=sys.stderr)


if __name__ == "__main__":
    main()
