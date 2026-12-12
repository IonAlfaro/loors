'use strict';
const test = require('node:test');
const assert = require('node:assert');
const { isValidEmail } = require('../validation');
test('isValidEmail keeps its rules', () => {
  assert.strictEqual(isValidEmail('a@b.io'), true);
  assert.strictEqual(isValidEmail('  a@b.io  '), true);
  assert.strictEqual(isValidEmail('a@b.c'), false);
  assert.strictEqual(isValidEmail('a b@c.io'), false);
  assert.strictEqual(isValidEmail(42), false);
  assert.strictEqual(isValidEmail('x'.repeat(250) + '@b.io'), false);
});
