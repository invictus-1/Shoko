"""Collects the licence texts of everything built into Shoko.exe and its setup.

Run after changing dependencies:  python build-support/notices.py
"""
import json, pathlib, subprocess

root = pathlib.Path(__file__).resolve().parent.parent
meta = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", "x86_64-pc-windows-msvc"], cwd=root))
packages = {p["id"]: p for p in meta["packages"]}
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
todo = [i for i, p in packages.items() if p["name"] in ("shoko-app", "shoko-setup")]
used = set()
while todo:
    at = todo.pop()
    if at not in used:
        used.add(at)
        todo += [d["pkg"] for d in nodes[at]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]

texts, missing = {}, []
for package in sorted((packages[i] for i in used if packages[i]["source"] or "vendor" in pathlib.Path(packages[i]["manifest_path"]).parts), key=lambda p: p["name"]):
    folder = pathlib.Path(package["manifest_path"]).parent
    label = f'{package["name"]} {package["version"]} ({package["license"]})'
    files = [f for f in sorted(folder.rglob("*")) if f.is_file() and len(f.relative_to(folder).parts) <= 2
             and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "COPYRIGHT"))]
    if not files:
        missing.append(label)
    for f in files:
        text = "\n".join(line.rstrip() for line in f.read_text("utf-8", "replace").strip().splitlines())
        texts.setdefault(text, []).append(label)

out = "Shoko is built with the work of many people. Thank you.\n"
for text, labels in sorted(texts.items(), key=lambda t: t[1][0].lower()):
    out += "\n" + "=" * 80 + "\n" + "\n".join(dict.fromkeys(labels)) + "\n" + "-" * 80 + "\n" + text + "\n"
# Its package has no licence file, and its notice on GitHub names whose work is in it.
out += "\n" + "=" * 80 + """
lepton_jpeg (Apache-2.0, see its text above), Copyright (c) Microsoft Corporation. It includes parts of:
Dropbox Lepton (Apache-2.0), https://github.com/dropbox/lepton
libwebp (BSD-3-Clause), https://github.com/webmproject/libwebp
uncmpJPG (BSD-2-Clause), http://packjpg.encode.su/?page_id=178
"""
if missing:
    out += "\n" + "=" * 80 + "\nAlso used, under the licence named beside each:\n" + "\n".join(missing) + "\n"
(root / "assets" / "third-party.txt").write_text(out, "utf-8", newline="\n")
print(f"{len(used)} packages, {len(texts)} texts, {len(missing)} without a licence file")
