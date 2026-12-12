'use strict';

const SHIPPING = 5;
const FREE_SHIPPING_FROM = 100;

function createCart() {
  return { items: [] };
}

function addItem(cart, name, price, quantity = 1) {
  if (price < 0 || quantity <= 0) throw new Error('Invalid item');
  const existing = cart.items.find((item) => item.name === name);
  if (existing) existing.quantity += quantity;
  else cart.items.push({ name, price, quantity });
  return cart;
}

function subtotal(cart) {
  return cart.items.reduce((sum, item) => sum + item.price * item.quantity, 0);
}

function shipping(cart) {
  const sub = subtotal(cart);
  return sub === 0 || sub >= FREE_SHIPPING_FROM ? 0 : SHIPPING;
}

function total(cart) {
  return Math.round((subtotal(cart) + shipping(cart)) * 100) / 100;
}

module.exports = { createCart, addItem, subtotal, shipping, total };
