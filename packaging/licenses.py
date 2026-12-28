"""実行ファイルに含まれるクレートのライセンスを、1 つのファイルにまとめる。"""

import json
import pathlib
import subprocess
import sys

target = sys.argv[1]
meta = json.loads(
    subprocess.check_output(["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target])
)
for package in sorted(meta["packages"], key=lambda p: (p["name"], p["version"])):
    if package["source"] is None:
        continue
    print(f"==== {package['name']} {package['version']}（{package['license']}）")
    folder = pathlib.Path(package["manifest_path"]).parent
    for file in sorted(folder.iterdir()):
        if file.is_file() and file.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "COPYRIGHT")):
            print(f"---- {file.name}\n{file.read_text(errors='replace')}")
