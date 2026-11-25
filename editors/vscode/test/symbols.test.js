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

// ───────────── v0.0.3: variables and scopes ─────────────

const { scan, variableAt, visibleAt, semanticTokens, describeVariable } = require('../lib/symbols');
const scoped = [
  '--init using io', //                      0
  'int counter = 0', //                      1
  'bool on = true', //                       2
  'bump(int by) {', //                       3
  '  counter += by', //                      4
  '  for i in 0..by {', //                   5
  '    int t = i', //                        6
  '    if on {', //                          7
  '      int deep = t', //                   8
  '    }', //                                9
  '  }', //                                  10
  '}', //                                    11
  '--run bump(counter)', //                  12
  '--main', //                               13
  '  int counter = 5', //                    14
  '  io.print(counter)', //                  15
  '--end', //                                16
].join('\n');

test('globals are recognized at the top level only', () => {
  const r = scan(scoped);
  assert.deepStrictEqual(
    r.globals.map((g) => [g.name, g.type, g.line, g.column]),
    [
      ['counter', 'int', 1, 4],
      ['on', 'bool', 2, 5],
    ]
  );
});

test('references resolve like the compiler scopes them', () => {
  const at = (line, col) => {
    const d = variableAt(scoped, line, col);
    return d && `${d.kind}:${d.name}@${d.line}`;
  };
  assert.strictEqual(at(4, 3), 'global:counter@1');
  assert.strictEqual(at(4, 14), 'param:by@3');
  assert.strictEqual(at(5, 15), 'param:by@3'); // the range end after `..`
  assert.strictEqual(at(6, 12), 'loop:i@5');
  assert.strictEqual(at(7, 8), 'global:on@2');
  assert.strictEqual(at(8, 18), 'local:t@6');
  assert.strictEqual(at(12, 12), 'global:counter@1'); // --run argument
  assert.strictEqual(at(15, 12), 'local:counter@14'); // the local shadows the global
  assert.strictEqual(at(15, 5), null); // `print` is a library member
  assert.match(describeVariable(variableAt(scoped, 6, 12)).text, /read-only/);
});

test('visible variables follow block scopes', () => {
  const names = (line, col) => visibleAt(scoped, line, col).map((d) => `${d.kind}:${d.name}`).sort();
  assert.deepStrictEqual(names(8, 6), ['global:counter', 'global:on', 'local:t', 'loop:i', 'param:by'].sort());
  // after the loop body: `i` and `t` are gone
  assert.deepStrictEqual(names(11, 0), ['global:counter', 'global:on', 'param:by'].sort());
  // --main: its own scope plus the globals; the local declared on line 14 is visible from line 15
  assert.deepStrictEqual(names(14, 2), ['global:counter', 'global:on']);
  assert.deepStrictEqual(
    visibleAt(scoped, 15, 2).map((d) => `${d.kind}:${d.name}`).sort(),
    ['global:on', 'local:counter']
  );
});

test('semantic tokens mark globals, parameters and loop variables', () => {
  const tokens = semanticTokens(scoped);
  // [line, start, length, type (0 variable / 1 parameter), modifiers (1 declaration | 2 readonly | 4 static)]
  assert.deepStrictEqual(tokens[0], [1, 4, 7, 0, 1 | 4]);
  assert.ok(tokens.some((t) => t[0] === 3 && t[3] === 1 && t[4] === 1));
  assert.ok(tokens.some((t) => t[0] === 6 && t[1] === 12 && t[4] === 2));
  assert.ok(!tokens.some((t) => t[0] === 15 && t[1] === 5));
});

test('control-flow lines are not functions', () => {
  const info = analyze('--main\n  if x {\n  }\n--end\nf {\n}\nelse {\n}\nwhile true {\n}\n--run f\n');
  assert.deepStrictEqual(info.functions.map((f) => f.name), ['f']);
});
