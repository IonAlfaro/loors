'use strict';
// 250 ms, doubling each time, capped at 4 s.
function backoff(attempt) {
  return Math.min(250 * 2 ** (attempt - 1), 4000);
}
module.exports = { backoff };
