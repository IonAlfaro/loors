# 400 modules that talk about uploads and attempts. The old copy in dist/, which git ignores,
# has another number.
python3 - <<'PY'
import pathlib

words = ["album", "camera", "cloud", "disk", "face", "filter", "frame", "print", "share", "thumb"]
for number in range(400):
    word = words[number % 10]
    folder = pathlib.Path("photos") / word
    folder.mkdir(parents=True, exist_ok=True)
    (folder / f"{word}_{number:03}.py").write_text(
        f'"""Step {number} of {word}: uploads and retries are counted elsewhere."""\n\n'
        f"UPLOAD_SIZE = {number * 10}\nMAX_ITEMS = {number}\n\n\n"
        f"def {word}_{number}(photo, attempts=None):\n    return photo, attempts, MAX_ITEMS\n",
        newline="\n",
    )
for root, tries in (("photos", 7), ("dist/photos", 4)):
    folder = pathlib.Path(root) / "transport"
    folder.mkdir(parents=True)
    (folder / "patience.py").write_text(
        f'"""How long we insist when a photo does not arrive."""\n\nGIVE_UP_AFTER = {tries}\n',
        newline="\n",
    )
    (folder / "send.py").write_text(
        "from .patience import GIVE_UP_AFTER\n\n\n"
        "def upload(photo, put):\n"
        "    for _ in range(GIVE_UP_AFTER):\n"
        "        if put(photo):\n            return True\n    return False\n",
        newline="\n",
    )
PY
