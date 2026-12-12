'use strict';
const test = require('node:test');
const assert = require('node:assert');
const { createUser } = require('./users');
const { createOrder } = require('./orders');

test('users validate email', () => {
  assert.strictEqual(createUser('Ana', ' Ana@Example.com ').email, 'ana@example.com');
  assert.throws(() => createUser('Ana', 'nope'), /Invalid email/);
});

test('orders validate email', () => {
  assert.deepStrictEqual(createOrder({ email: 'a@b.io' }, ['x']).items, ['x']);
  assert.throws(() => createOrder({ email: 'a@b' }, ['x']), /Invalid email/);
});
