'use strict';
const { backoff } = require('./timing');

const RETRYABLE = new Set([429, 502, 503, 504]);

async function request(fetchImpl, url, options = {}) {
  const attempts = options.attempts ?? 4;
  let lastError;
  for (let attempt = 1; attempt <= attempts; attempt++) {
    try {
      const response = await fetchImpl(url);
      if (!RETRYABLE.has(response.status)) return response;
      lastError = new Error(`HTTP ${response.status}`);
    } catch (error) {
      if (error.code !== 'ECONNRESET') throw error;
      lastError = error;
    }
    if (attempt < attempts) await new Promise((r) => setTimeout(r, backoff(attempt)));
  }
  throw lastError;
}

module.exports = { request };
