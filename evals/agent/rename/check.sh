#!/usr/bin/env bash
cd "$1" && ! grep -rqw "calc" --include=*.py . && python3 -m unittest -q 2>/dev/null
