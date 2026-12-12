#!/usr/bin/env node
'use strict';
const fs = require('node:fs');
const { count } = require('./count');

const file = process.argv[2];
if (!file) {
  console.error('usage: cli.js <file>');
  process.exit(2);
}
const result = count(fs.readFileSync(file, 'utf8'));
console.log(`${result.lines} ${result.words} ${result.chars} ${file}`);
