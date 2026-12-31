# 60 modules with 100 items each. One total is wrong, in the middle of 6,000 lines.
python3 - <<'PY'
import pathlib

folder = pathlib.Path("catalogue")
folder.mkdir()
(folder / "__init__.py").write_text("")
for part in range(60):
    lines = ["ITEMS = ["]
    for number in range(100):
        price, units = 3 + (part * 7 + number) % 90, 1 + number % 12
        total = price * units + (10 if (part, number) == (31, 47) else 0)
        code = f"P{part:02}-{number:03}"
        lines.append(f'    {{"code": "{code}", "price": {price}, "units": {units}, "total": {total}}},')
    (folder / f"part_{part:02}.py").write_text("\n".join(lines + ["]", ""]), newline="\n")
PY
