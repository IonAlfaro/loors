'use strict';
const test = require('node:test');
const assert = require('node:assert');
const { createCart, addItem, total, applyCoupon } = require('../src/cart');

test('SAVE10 takes 10% off the subtotal, shipping unchanged', () => {
  const cart = addItem(createCart(), 'book', 20, 2);
  applyCoupon(cart, 'SAVE10');
  assert.strictEqual(total(cart), 41);
});
test('FREESHIP removes shipping', () => {
  const cart = addItem(createCart(), 'book', 20, 2);
  applyCoupon(cart, 'FREESHIP');
  assert.strictEqual(total(cart), 40);
});
test('a second coupon replaces the first', () => {
  const cart = addItem(createCart(), 'book', 20, 2);
  applyCoupon(cart, 'FREESHIP');
  applyCoupon(cart, 'SAVE10');
  assert.strictEqual(total(cart), 41);
});
test('invalid coupon throws', () => {
  const cart = createCart();
  assert.throws(() => applyCoupon(cart, 'BOGUS'), /Invalid coupon/);
});
test('existing behaviour kept', () => {
  assert.strictEqual(total(addItem(createCart(), 'lamp', 120)), 120);
});
