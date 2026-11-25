'use strict';
const test = require('node:test');
const assert = require('node:assert');
const fs = require('fs');
const path = require('path');
const { analyze, signature, wordAt } = require('../lib/symbols');

const acceptance = fs.readFileSync(path.join(__dirname, '../../../examples/v002_acceptance.rux'), 'utf8');

test('辨識函數、參數與回傳型別', () => {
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

test('字串中的大括號與註解不影響函數範圍', () => {
  const info = analyze('f(string s) {\n  io.print("}{")  // }\n  io.print(1)\n}\ng -> int {\n  return 1\n}\n');
  assert.deepStrictEqual(info.functions.map((f) => [f.name, f.endLine, f.ret]), [
    ['f', 3, null],
    ['g', 6, 'int'],
  ]);
});

test('Unicode 函數名稱與舊版 --run 區塊', () => {
  const info = analyze('計算(int 值) -> int {\n  return 值\n}\n--run\n  io.print(1)\n--end\n');
  assert.strictEqual(info.functions[0].name, '計算');
  assert.deepStrictEqual(info.functions[0].params, [{ type: 'int', name: '值' }]);
  assert.deepStrictEqual(info.mains, [{ line: 3, endLine: 5 }]);
});

test('呼叫不會被誤認為宣告', () => {
  const info = analyze('--main\n  add(1, 2)\n--end\n');
  assert.strictEqual(info.functions.length, 0);
});

test('wordAt 辨識函式庫前綴', () => {
  assert.deepStrictEqual(wordAt('    io.print(x)', 8), { word: 'print', start: 7, end: 12, library: 'io' });
  assert.strictEqual(wordAt('    add(1, 2)', 5).library, null);
});
