'use strict';
const test = require('node:test');
const assert = require('node:assert');
const { count } = require('./count');
test('counts', () => {
  assert.deepStrictEqual(count('a b\nc\n'), { words: 3, lines: 2, chars: 6 });
});
