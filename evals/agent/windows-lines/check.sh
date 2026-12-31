#!/usr/bin/env bash
# The line is there, and the file still has the line endings and the accents it had.
cd "$1" && python3 - <<'PY'
import sys

sys.dont_write_bytecode = True
sys.path.insert(0, ".")
from invoice import invoice

data = open("invoice.py", "rb").read()
lines = [line.split() for line in invoice(10).splitlines()]
good = lines == [["Subtotal:", "10.00"], ["Tax:", "2.10"], ["Total:", "12.10"]]
kept = data.count(b"\n") == data.count(b"\r\n") and "señal".encode() in data
sys.exit(not (good and kept))
PY
