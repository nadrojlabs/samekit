#!/usr/bin/env python3
"""Point the Homebrew tap's cask and formula at a new SameKit release.

Usage: bump-homebrew-tap.py <tap-dir> <version> <checksums.txt>

Rewrites `version`, the release URLs, and every sha256 from the release's checksums.txt.
Fails, changing nothing, if any expected file is missing from the checksums.
"""

import re
import sys
from pathlib import Path


def load_checksums(path: Path) -> dict[str, str]:
    sums = {}
    for line in path.read_text().splitlines():
        parts = line.split()
        if len(parts) == 2:
            sums[parts[1].lstrip("*")] = parts[0]
    return sums


def need(sums: dict[str, str], name: str) -> str:
    if name not in sums:
        sys.exit(f"bump-homebrew-tap: {name} is not in checksums.txt")
    return sums[name]


def bump_cask(text: str, version: str, sums: dict[str, str]) -> str:
    text, n = re.subn(r'^(\s*version )"[^"]+"', rf'\g<1>"{version}"', text, count=1, flags=re.M)
    if n != 1:
        sys.exit("bump-homebrew-tap: no version line in the cask")
    for label, name in (("arm", "SameKit-macos-arm64.app.zip"), ("intel", "SameKit-macos-x86_64.app.zip")):
        text, n = re.subn(rf'({label}:\s*)"[0-9a-f]{{64}}"', rf'\g<1>"{need(sums, name)}"', text, count=1)
        if n != 1:
            sys.exit(f"bump-homebrew-tap: no {label} sha256 in the cask")
    return text


def bump_formula(text: str, version: str, sums: dict[str, str]) -> str:
    text, n = re.subn(r'^(\s*version )"[^"]+"', rf'\g<1>"{version}"', text, count=1, flags=re.M)
    if n != 1:
        sys.exit("bump-homebrew-tap: no version line in the formula")
    lines = text.splitlines(keepends=True)
    pending = None  # archive name whose sha256 line comes next
    urls = 0
    for i, line in enumerate(lines):
        url = re.match(r'(\s*url ")(.*/releases/download/)v[^/]+/([^"]+)(".*)', line, flags=re.S)
        if url:
            lines[i] = f"{url.group(1)}{url.group(2)}v{version}/{url.group(3)}{url.group(4)}"
            pending = url.group(3)
            urls += 1
            continue
        sha = re.match(r'(\s*sha256 )"[0-9a-f]{64}"(.*)', line, flags=re.S)
        if sha and pending:
            lines[i] = f'{sha.group(1)}"{need(sums, pending)}"{sha.group(2)}'
            pending = None
    if urls == 0 or pending:
        sys.exit("bump-homebrew-tap: formula URLs and sha256 lines don't line up")
    return "".join(lines)


def main() -> None:
    if len(sys.argv) != 4:
        sys.exit(__doc__)
    tap, version, checksums = Path(sys.argv[1]), sys.argv[2].lstrip("v"), Path(sys.argv[3])
    if not re.fullmatch(r"\d+\.\d+\.\d+", version):
        sys.exit(f"bump-homebrew-tap: {version!r} is not a release version")
    sums = load_checksums(checksums)
    cask, formula = tap / "Casks/samekit.rb", tap / "Formula/samekit-cli.rb"
    new_cask = bump_cask(cask.read_text(), version, sums)
    new_formula = bump_formula(formula.read_text(), version, sums)
    cask.write_text(new_cask)
    formula.write_text(new_formula)
    print(f"bump-homebrew-tap: cask and formula now at {version}")


if __name__ == "__main__":
    main()
