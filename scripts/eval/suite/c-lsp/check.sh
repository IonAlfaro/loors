set -eo pipefail
W=$(mktemp -d); cp -r "$1"/. "$W"; cp hidden/hidden.c "$W"/
cd "$W" && cc -Wall -Werror -o hidden hidden.c mathx.c && ./hidden
cc -Wall -Werror -o app main.c mathx.c && ./app | grep -qx 10 && echo OK
