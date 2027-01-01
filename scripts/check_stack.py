#!/usr/bin/env python3
"""Are the names and versions right that `cairn` reads from lock files?

Reads the lock files of six public projects a second time, with other readers than those of `cairn`, and
compares. Without a folder it loads the six at a fixed commit from GitHub. No program of them runs.

    python3 scripts/check_stack.py target/debug/cairn [folder with the six]
"""

import json
import os
import re
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path
OWN = "own/"
PROJECTS = {
    "BurntSushi/ripgrep": "496a9db8afade4e21334133af92fabff15f7cf4e",
    "axios/axios": "5fbffd90be5d4bf87ca72e43652b7ad9582b78cd",
    "vitejs/vite": "744c1c3c6a98234674b51a081467c4c17e16337f",
    "fastapi/fastapi": "f36b866a78e6593d2d29ea61cf679a543ea81cb7",
    "python-poetry/poetry": "c34e254620676198104a2d78991eae701efbed95",
    "cli/cli": "dfdeb21ac541c614fa420a4ebff074904793255e",
}


class Expected:
    """`versions`: of each name all that the files hold. `direct`: what the project names itself."""

    def __init__(self):
        self.versions, self.direct, self.own = {}, {}, set()

    def add(self, name, version):
        self.versions.setdefault(name.lower(), set()).add(version)


def python_name(name):
    return re.sub(r"[-_.]+", "-", name).lower()


def cargo(top):
    want = Expected()
    packages = tomllib.loads((top / "Cargo.lock").read_text())["package"]
    for it in packages:
        if "source" in it:
            want.add(it["name"], it["version"].split("+")[0])
        else:
            want.own.add(it["name"])
    for it in packages:
        for need in it.get("dependencies", []) if "source" not in it else []:
            name, *version = need.split(" ")
            if name not in want.own:
                version = version or want.versions[name]
                want.direct[name] = min(version).split("+")[0]
    return want


def npm(top, files=("package-lock.json", "docs/package-lock.json"), want=None):
    want = want or Expected()
    for file in files:
        packages = json.loads((top / file).read_text())["packages"]
        for path, it in packages.items():
            if path:
                want.add(it.get("name", path.rsplit("node_modules/", 1)[1]), it["version"])
            else:
                want.own.add(it["name"])
        for kind in ["dependencies", "devDependencies"]:
            for name in packages[""].get(kind, {}):
                want.direct.setdefault(name, packages[f"node_modules/{name}"]["version"])
    # The page of the docs uses the published package.
    for name in want.own:
        want.direct.pop(name, None)
    return want


def pnpm(top):
    want = Expected()
    # Two documents, and the one about the project is JSON with a comma after the last entry.
    text = (top / "pnpm-lock.yaml").read_text().split("\n---\n")[1]
    lock = json.loads(re.sub(r",(\s*[}\]])", r"\1", text))
    for key, it in lock["packages"].items():
        name, version = re.fullmatch(r"(@?[^@]+)@(.+)", key).groups()
        if "integrity" in it:
            want.add(name, version)
    for path in lock["projects"]:
        name = json.loads((top / path / "package.json").read_text("utf-8-sig")).get("name")
        # A longer name is left out.
        if name and len(OWN + name) <= 80:
            want.own.add(name.lower())
    for kind in ["dependencies", "devDependencies", "optionalDependencies"]:
        for name, it in lock["projects"]["."].get(kind, {}).items():
            version = it if isinstance(it, str) else it["version"]
            if re.match(r"\d", version):
                want.direct[name] = version.split("(")[0]
    # npm has private packages too, so the ones of the same owner count as the project's own.
    for name in [name for name in want.versions if name.startswith("@vitejs/")]:
        want.own.add(name)
        del want.versions[name]
        want.direct.pop(name, None)
    return want


def uv(top):
    want = Expected()
    packages = tomllib.loads((top / "uv.lock").read_text())["package"]
    for it in packages:
        if "registry" in it["source"]:
            want.add(it["name"], it["version"])
        else:
            want.own.add(it["name"])
            needs = list(it.get("dependencies", []))
            for groups in ["dev-dependencies", "optional-dependencies"]:
                needs += [need for group in it.get(groups, {}).values() for need in group]
            want.direct |= {need["name"]: need.get("version") for need in needs}
    for name, version in want.direct.items():
        # Another one for each version of Python: the newest is right, and any of them is good here.
        want.direct[name] = version if len(want.versions.get(name, [])) == 1 else None
    return want


def poetry(top):
    want = Expected()
    want.own.add("poetry")
    for it in tomllib.loads((top / "poetry.lock").read_text())["package"]:
        if it.get("source", {}).get("type") == "git":
            want.own.add(it["name"])
        else:
            want.add(python_name(it["name"]), it["version"])
    return want


def go(top):
    want = Expected()
    for file in ["go.mod", "script/ghmock/go.mod", ".github/skills/cli-exercise/tool/go.mod"]:
        text = (top / file).read_text()
        want.own.add(re.search(r"^module (\S+)", text, re.M)[1])
        needs = re.findall(r"^(?:require)?\s+(\S+\.\S+/\S+) (v\S+)(.*)$", text, re.M)
        for name, version, note in needs:
            if name.startswith("github.com/cli/"):
                want.own.add(name.lower())
                continue
            want.add(name, version[1:].split("+")[0])
            if "indirect" not in note:
                want.direct.setdefault(name.lower(), version[1:].split("+")[0])
    return npm(top, ["evals/package-lock.json"], want)


READERS = dict(zip(PROJECTS, [cargo, npm, pnpm, uv, poetry, go], strict=True))
# What the files for CI say, looked up by hand.
ALSO = {
    "BurntSushi/ripgrep": {"rust": None, "github-actions": None},
    "axios/axios": {"javascript": None, "npm": None, "node": "26.x"},
    "vitejs/vite": {"javascript": None, "pnpm": "12.30.1"},
    "fastapi/fastapi": {"python": "3.13", "uv": None},
    "python-poetry/poetry": {"python": None, "poetry": None},
    "cli/cli": {"go": "1.27.3"},
}


def load(folder):
    for name, commit in PROJECTS.items():
        top = folder / name.split("/")[1]
        git = ["git", "-C", str(top)]
        top.mkdir()
        subprocess.run([*git, "init", "-q"], check=True)
        url = f"https://github.com/{name}.git"
        subprocess.run([*git, "fetch", "-q", "--depth", "1", url, commit], check=True)
        subprocess.run([*git, "checkout", "-q", "FETCH_HEAD"], check=True)


def compare(name, top, cairn):
    want = READERS[name](top)
    out = subprocess.run(
        [cairn, "stack", "show", str(top)],
        env={**os.environ, "CAIRN_V2": "1"},
        check=True,
        capture_output=True,
        text=True,
    )
    got = {it["name"]: it for it in json.loads(out.stdout)["uses"]}
    public = {it["name"]: it.get("version") for it in got.values() if it["shelf"] != "thing"}
    own = {name.removeprefix(OWN) for name, it in got.items() if it["shelf"] == "thing"}
    wrong = []
    for missing in set(want.versions) - set(public) - own:
        wrong.append(f"{missing} is missing")
    for name_, version in public.items():
        if got[name_]["shelf"] == "package" and version not in want.versions.get(name_, set()):
            wrong.append(f"{name_} {version} is in no file")
    for name_, version in want.direct.items():
        if version and public.get(name_) != version:
            wrong.append(f"{name_} is {version}, not {public.get(name_)}")
    for name_ in want.own - own:
        wrong.append(f"{name_} isn't marked as the project's own")
    # Poetry is a program that the project `poetry` also works with.
    for name_ in want.own & {name for name in public if got[name]["shelf"] == "package"}:
        wrong.append(f"{name_} is also marked as public")
    for name_, version in ALSO[name].items():
        if name_ not in public or version and public[name_] != version:
            wrong.append(f"{name_} {version or ''} should be there, not {public.get(name_)}")
    good = "right" if not wrong else f"{len(wrong)} wrong"
    print(f"{name}: {len(public)} names, {len(want.direct)} named by the project, {len(own)} its own: {good}")
    for line in sorted(wrong)[:20]:
        print(f"  {line}")
    return not wrong


def main():
    cairn = str(Path(sys.argv[1]).resolve())
    with tempfile.TemporaryDirectory() as empty:
        folder = Path(sys.argv[2]) if len(sys.argv) > 2 else Path(empty)
        if len(sys.argv) < 3:
            load(folder)
        right = [compare(name, folder / name.split("/")[1], cairn) for name in PROJECTS]
    print(f"{sum(right)} of {len(right)} projects right")
    sys.exit(0 if all(right) else 1)


if __name__ == "__main__":
    main()
