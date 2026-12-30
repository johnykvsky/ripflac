#!/usr/bin/env python3
"""Writes the licenses of everything that is built into the program.

cargo-about finds the libraries and refuses licenses that about.toml does not list.
Where it has only a template without names, this takes the real files instead.
"""

import json
import re
import subprocess
import sys
from pathlib import Path

LICENSE_FILE = re.compile(r"(licen[cs]e|copying|copyright|notice)", re.IGNORECASE)
MIT_BODY = Path("LICENSE").read_text().split("\n\n", 2)[2].strip()


def mit(owner):
    return f"MIT License\n\nCopyright (c) {owner}\n\n{MIT_BODY}"


def own_files(folder):
    """The license files a package brings along, also those of code inside it."""
    files = [f for f in folder.rglob("*") if f.is_file() and LICENSE_FILE.match(f.name)]
    return [f for f in sorted(files) if f.suffix in ("", ".txt", ".md") or "-" in f.name]


def read(path):
    return path.read_text(encoding="utf-8", errors="replace")


def main(target):
    command = ["cargo", "about", "generate", "--locked", "--format", "json"]
    found = json.loads(subprocess.run(command, check=True, stdout=subprocess.PIPE).stdout)

    texts = {}  # The text, and who uses it.

    def add(text, user):
        text = text.replace("\r\n", "\n").strip()
        texts.setdefault(text, set()).add(user)

    fonts = None
    for license in found["licenses"]:
        for used in license["used_by"]:
            crate = used["crate"]
            user = f"{crate['name']} {crate['version']}"
            folder = Path(crate["manifest_path"]).parent
            if crate["name"] == "epaint_default_fonts":
                fonts = (folder / "fonts", user)
            if crate["name"] == "riprust":
                continue
            if license.get("source_path"):
                add(license["text"], user)
            elif files := own_files(folder):
                for file in files:
                    add(read(file), user)
            else:
                # Only the name of the license is known, and who wrote the package.
                people = [re.sub(r"\s*<.*?>", "", a) for a in crate.get("authors") or []]
                if license["id"] != "MIT" or not people:
                    sys.exit(f"{user} has no license text")
                add(mit(", ".join(people)), user)

    notes = sorted(fonts[0].glob("*.txt")) if fonts else []
    if not notes:
        sys.exit("The licenses of the egui fonts are not where they were")
    for file in notes:
        add(read(file), f"{fonts[1]} (fonts)")
    # These two are in the program, but no package has their notice.
    add(mit("2020-2021 Phosphor Icons"), "Phosphor Icons (font)")
    add(mit("The Rust Project Contributors"), "Rust standard library")

    line = "=" * 80
    parts = ["riprust contains the software and fonts below, under these licenses."]
    for text, users in sorted(texts.items(), key=lambda item: sorted(item[1])):
        parts.append(f"{line}\n" + "\n".join(sorted(users)) + f"\n{line}\n\n{text}")
    Path(target).write_text("\n\n".join(parts) + "\n", encoding="utf-8")


main(sys.argv[1])
