'use strict';
const test = require('node:test');
const assert = require('node:assert');
const fs = require('fs');
const path = require('path');
const { analyze, signature, wordAt } = require('../lib/symbols');

const acceptance = fs.readFileSync(path.join(__dirname, '../../../examples/v002_acceptance.rux'), 'utf8');

test('finds functions, parameters and return types', () => {
  const info = analyze(acceptance);
  assert.deepStrictEqual(
    info.functions.map((f) => [f.name, signature(f), f.line, f.endLine]),
    [
      ['main', 'main()', 4, 6],
      ['add', 'add(int a, int b) -> int', 8, 10],
    ]
  );
  assert.deepStrictEqual(info.libraries, ['io', 'string', 'shell']);
  assert.deepStrictEqual(info.runs.map((r) => r.target), ['main', 'shell("echo 5")']);
  assert.strictEqual(info.mains.length, 1);
  assert.strictEqual(info.mains[0].line, 15);
});

test('braces in strings and comments do not affect function ranges', () => {
  const info = analyze('f(string s) {\n  io.print("}{")  // }\n  io.print(1)\n}\ng -> int {\n  return 1\n}\n');
  assert.deepStrictEqual(info.functions.map((f) => [f.name, f.endLine, f.ret]), [
    ['f', 3, null],
    ['g', 6, 'int'],
  ]);
});

test('Unicode function names and the legacy --run block', () => {
  const info = analyze('計算(int 值) -> int {\n  return 值\n}\n--run\n  io.print(1)\n--end\n');
  assert.strictEqual(info.functions[0].name, '計算');
  assert.deepStrictEqual(info.functions[0].params, [{ type: 'int', name: '值' }]);
  assert.deepStrictEqual(info.mains, [{ line: 3, endLine: 5 }]);
});

test('calls are not mistaken for declarations', () => {
  const info = analyze('--main\n  add(1, 2)\n--end\n');
  assert.strictEqual(info.functions.length, 0);
});

test('wordAt detects library prefixes', () => {
  assert.deepStrictEqual(wordAt('    io.print(x)', 8), { word: 'print', start: 7, end: 12, library: 'io' });
  assert.strictEqual(wordAt('    add(1, 2)', 5).library, null);
});
