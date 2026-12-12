'use strict';

function validEmail(value) {
  if (typeof value !== 'string') return false;
  const trimmed = value.trim();
  if (trimmed.length > 254) return false;
  return /^[^\s@]+@[^\s@]+\.[^\s@]{2,}$/.test(trimmed);
}

function createOrder(user, items) {
  if (!validEmail(user.email)) throw new Error('Invalid email');
  if (!Array.isArray(items) || items.length === 0) throw new Error('Empty order');
  return { to: user.email, items: items.slice() };
}

module.exports = { createOrder };
