#!/usr/bin/env python3
"""Mirror the firmware images of every GitHub Release next to the web app.

Browsers can't download release assets from another origin (no CORS on
github.com downloads), so the Pages build copies them into the site:

    <out>/index.json
    <out>/<tag>/babel-bms-<board>.bin

`targets.json` (written by `cargo xtask dist`) adds each image's description
and flash offset. Releases from before BabelBMS (nRF52840 .uf2 files) are
skipped: the web app can't install them.

Needs the `gh` CLI with GH_TOKEN and GITHUB_REPOSITORY set (as in Actions).
Usage: mirror_releases.py <out dir>
"""

import json
import os
import re
import subprocess
import sys
from pathlib import Path

IMAGE = re.compile(r"^babel-bms-(?P<target>[A-Za-z0-9._-]+)\.bin$")


def gh_api(path, binary=False):
    cmd = ["gh", "api", path]
    if binary:
        cmd[2:2] = ["-H", "Accept: application/octet-stream"]
    out = subprocess.run(cmd, check=True, capture_output=True).stdout
    return out if binary else json.loads(out)


def safe(name):
    return re.sub(r"[^A-Za-z0-9._-]", "_", name)


def main():
    out = Path(sys.argv[1])
    repo = os.environ["GITHUB_REPOSITORY"]
    out.mkdir(parents=True, exist_ok=True)

    releases = []
    page = 1
    while True:
        batch = gh_api(f"repos/{repo}/releases?per_page=100&page={page}")
        releases += batch
        if len(batch) < 100:
            break
        page += 1

    index = {"repo": repo, "releases": []}
    for rel in releases:
        if rel.get("draft"):
            continue
        tag = rel["tag_name"]
        assets = {a["name"]: a for a in rel.get("assets", [])}
        described = {}
        if "targets.json" in assets:
            for t in json.loads(gh_api(f"repos/{repo}/releases/assets/{assets['targets.json']['id']}", True)):
                described[t["file"]] = t
        targets = []
        for name, asset in sorted(assets.items()):
            m = IMAGE.match(name)
            if not m:
                continue
            data = gh_api(f"repos/{repo}/releases/assets/{asset['id']}", True)
            rel_dir = out / safe(tag)
            rel_dir.mkdir(exist_ok=True)
            (rel_dir / name).write_bytes(data)
            info = described.get(name, {})
            targets.append(
                {
                    "target": m["target"],
                    "description": info.get("description", ""),
                    "chip": info.get("chip", "esp32s3"),
                    "offset": int(info.get("offset", 0)),
                    "path": f"firmware/{safe(tag)}/{name}",
                }
            )
            print(f"{tag}: {name} ({len(data)} bytes)")
        if targets:
            index["releases"].append(
                {
                    "tag": tag,
                    "name": rel.get("name") or "",
                    "published_at": rel.get("published_at") or "",
                    "prerelease": bool(rel.get("prerelease")),
                    "url": rel["html_url"],
                    "targets": targets,
                }
            )
    index["releases"].sort(key=lambda r: r["published_at"], reverse=True)
    (out / "index.json").write_text(json.dumps(index, indent=1) + "\n")
    print(f"{len(index['releases'])} release(s) with firmware")


if __name__ == "__main__":
    main()
