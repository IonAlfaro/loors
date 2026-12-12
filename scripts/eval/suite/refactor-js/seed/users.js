'use strict';

function isValidEmail(email) {
  if (typeof email !== 'string') return false;
  const trimmed = email.trim();
  if (trimmed.length > 254) return false;
  return /^[^\s@]+@[^\s@]+\.[^\s@]{2,}$/.test(trimmed);
}

function createUser(name, email) {
  if (!name) throw new Error('Name required');
  if (!isValidEmail(email)) throw new Error('Invalid email');
  return { name, email: email.trim().toLowerCase() };
}

module.exports = { createUser };
