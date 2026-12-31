#!/usr/bin/env bash
# The request gives one case. The others are the ones a careless fix forgets.
cd "$1" && python3 -m unittest -q && python3 - <<'PY'
import sys

sys.dont_write_bytecode = True
sys.path.insert(0, ".")
from bookings import Bookings


def can(arrives, leaves, room=1):
    bookings = Bookings()
    bookings.book(1, 10, 14)
    return bookings.book(room, arrives, leaves)


taken = [(11, 15), (8, 11), (11, 12), (8, 20), (10, 11), (13, 14), (10, 14)]
free = [(14, 16), (5, 10), (1, 3), (20, 22)]
sys.exit(any(can(*days) for days in taken) or not all(can(*days) for days in free) or not can(10, 14, 2))
PY
