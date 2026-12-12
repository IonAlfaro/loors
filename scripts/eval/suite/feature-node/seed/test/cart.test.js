'use strict';
const test = require('node:test');
const assert = require('node:assert');
const { createCart, addItem, total } = require('../src/cart');

test('adds shipping under 100', () => {
  const cart = addItem(createCart(), 'book', 20, 2);
  assert.strictEqual(total(cart), 45);
});

test('free shipping from 100', () => {
  const cart = addItem(createCart(), 'lamp', 120);
  assert.strictEqual(total(cart), 120);
});
