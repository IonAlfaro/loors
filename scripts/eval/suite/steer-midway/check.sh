set -eo pipefail
cd "$1"
node -e "const { greet } = require('./greet.js'); const got = greet('Ana'); if (got !== '¡Hola, Ana!') { console.log('greet(Ana) =', got); process.exit(1); }"
grep -q "Hola" greet.test.js
node --test 2>&1 | tail -3 && node --test >/dev/null 2>&1 && echo OK
