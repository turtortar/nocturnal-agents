#!/usr/bin/env python3
"""Writes the licence texts of every Rust library in the programs to the standard output.
   packaging/licences.py [target, for example x86_64-pc-windows-msvc]"""
import json, pathlib, subprocess, sys

root = pathlib.Path(__file__).resolve().parent.parent
target = sys.argv[1] if len(sys.argv) > 1 else "x86_64-unknown-linux-gnu"
meta = json.loads(subprocess.run(["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target], cwd=root, check=True, stdout=subprocess.PIPE).stdout)
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
# Everything the programs are linked with; not what only builds or tests them.
used, todo = set(), list(meta["workspace_members"])
while todo:
    p = todo.pop()
    if p in used: continue
    used.add(p)
    todo += [d["pkg"] for d in nodes[p]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]

def texts(p):
    folder = pathlib.Path(p["manifest_path"]).parent
    found = [f for f in folder.rglob("*") if f.is_file() and f.suffix.lower() not in (".rs", ".py") and (f.name.upper().startswith(("LICEN", "COPYING", "UNLICENSE", "NOTICE")) or (f.parent.name == "fonts" and f.suffix == ".txt"))]
    if not found and "github.com/emilk/egui" in (p["repository"] or ""): # one project, its texts lie beside the copy of egui-wgpu
        found = list((root / "vendor/egui-wgpu").glob("LICENSE*"))
    return sorted({f.read_text(errors="replace").strip() for f in found})

groups = {}
print("The libraries in Nocturnal Agents and their licences\n" + "=" * 52 + "\n")
for p in sorted(meta["packages"], key=lambda p: p["name"]):
    if p["id"] not in used or p["id"] in meta["workspace_members"]: continue
    print(f"{p['name']} {p['version']}: {p['license']}, {p['repository'] or 'https://crates.io/crates/' + p['name']}")
    for t in texts(p): groups.setdefault(t, []).append(p["name"])
print("The Rust standard library: MIT OR Apache-2.0, https://github.com/rust-lang/rust")
fonts, marks = (root / "crates/app/assets" / n for n in ("fonts/OFL.txt", "LICENSE-lobe-icons.txt"))
groups.setdefault(fonts.read_text().strip(), []).append("Noto fonts")
groups.setdefault(marks.read_text().strip(), []).append("drawings of the agents' marks")
for t, names in groups.items():
    print("\n" + "-" * 100 + "\n" + ", ".join(dict.fromkeys(names)) + "\n" + "-" * 100 + "\n\n" + t)
