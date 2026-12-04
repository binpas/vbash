# SPDX-License-Identifier: GPL-3.0-only
import sys
import tomllib
from pathlib import Path


def load(path):
    with path.open("rb") as file:
        return tomllib.load(file)


def main():
    root = Path(__file__).resolve().parents[1]
    members = load(root / "Cargo.toml")["workspace"]["members"]
    locked = {entry["name"]: entry["version"] for entry in load(root / "Cargo.lock")["package"]
              if "source" not in entry}
    release = load(root / "crates/app/Cargo.toml")["package"]["version"]
    errors = []
    for member in members:
        manifest = f"{member}/Cargo.toml"
        package = load(root / manifest)["package"]
        name = package["name"]
        if package["version"] != release:
            errors.append(f"{manifest}: {name} is {package['version']}; expected {release}")
        if locked.get(name) != release:
            errors.append(f"Cargo.lock: {name} is {locked.get(name, 'missing')}; expected {release}")
    if errors:
        sys.exit("\n".join(errors))


if __name__ == "__main__":
    main()
