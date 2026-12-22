#!/usr/bin/env bash
cd "$1" && [ "$(python3 greet.py Ana)" = "Hello, Ana!" ] && [ "$(python3 greet.py --upper Ana)" = "HELLO, ANA!" ]
