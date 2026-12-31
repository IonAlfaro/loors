"""Checks every module of the catalogue. It says a lot."""

import importlib
import pathlib
import sys

sys.dont_write_bytecode = True
failed = 0
for path in sorted(pathlib.Path("catalogue").glob("part_*.py")):
    module = importlib.import_module(f"catalogue.{path.stem}")
    for item in module.ITEMS:
        ok = item["price"] * item["units"] == item["total"]
        failed += not ok
        print(f"{'checked' if ok else 'WRONG  '} {path.stem} {item['code']}")
print("Build failed" if failed else "Build finished")
sys.exit(bool(failed))
