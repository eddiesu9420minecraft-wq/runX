'use strict';
// Checks the grammar with the TextMate engine VS Code itself uses (vscode-textmate + Oniguruma).
const test = require('node:test');
const assert = require('node:assert');
const fs = require('fs');
const path = require('path');

let vsctm;
let oniguruma;
try {
  vsctm = require('vscode-textmate');
  oniguruma = require('vscode-oniguruma');
} catch {
  // 尚未安裝開發相依套件時略過（npm install 後才會執行）。
}

async function loadGrammar(file, scope) {
  const wasm = fs.readFileSync(require.resolve('vscode-oniguruma/release/onig.wasm')).buffer;
  await oniguruma.loadWASM(wasm);
  const registry = new vsctm.Registry({
    onigLib: Promise.resolve({
      createOnigScanner: (p) => new oniguruma.OnigScanner(p),
      createOnigString: (s) => new oniguruma.OnigString(s),
    }),
    loadGrammar: async (s) =>
      s === scope ? vsctm.parseRawGrammar(fs.readFileSync(path.join(__dirname, '..', 'syntaxes', file), 'utf8'), file) : null,
  });
  return registry.loadGrammar(scope);
}

function tokenize(grammar, text) {
  const out = [];
  let state = vsctm.INITIAL;
  for (const line of text.split('\n')) {
    const r = grammar.tokenizeLine(line, state);
    for (const t of r.tokens) {
      const s = line.slice(t.startIndex, t.endIndex);
      if (s.trim()) out.push([s, t.scopes[t.scopes.length - 1]]);
    }
    state = r.ruleStack;
  }
  return out;
}

const has = (tokens, text, scope) => tokens.some(([t, s]) => t === text && s === scope);

test('runX syntax highlighting', { skip: !vsctm }, async () => {
  const g = await loadGrammar('runx.tmLanguage.json', 'source.runx');
  const src = fs.readFileSync(path.join(__dirname, '../../../examples/v002_acceptance.rux'), 'utf8');
  const t = tokenize(g, src + '\n// 註解\nf(string s) {\n    io.print("a\\n")\n}\n--run add(1, 2)\n');
  const expect = [
    ['--init', 'keyword.control.directive.init.runx'],
    ['using', 'keyword.other.using.runx'],
    ['shell', 'entity.name.namespace.library.runx'],
    ['main', 'entity.name.function.declaration.runx'],
    ['add', 'entity.name.function.declaration.runx'],
    ['a', 'variable.parameter.runx'],
    ['->', 'keyword.operator.arrow.runx'],
    ['return', 'keyword.control.return.runx'],
    ['--run', 'keyword.control.directive.run.runx'],
    ['shell', 'support.function.builtin.shell.runx'],
    ['--main', 'keyword.control.directive.runx'],
    ['--end', 'keyword.control.directive.runx'],
    ['print', 'support.function.library.runx'],
    ['100', 'constant.numeric.integer.runx'],
    ['// 註解', 'comment.line.double-slash.runx'],
    ['\\n', 'constant.character.escape.runx'],
    ['s', 'variable.parameter.runx'],
    ['string', 'storage.type.runx'],
  ];
  for (const [text, scope] of expect) {
    assert.ok(has(t, text, scope), `${text} should be ${scope}; got ${JSON.stringify(t.filter(([x]) => x === text))}`);
  }
  // 呼叫 add(...) 不應被當成宣告
  assert.ok(has(t, 'add', 'entity.name.function.call.runx'));
});

test('runx.toml syntax highlighting', { skip: !vsctm }, async () => {
  const g = await loadGrammar('runx-toml.tmLanguage.json', 'source.runx-toml');
  const t = tokenize(g, '[build]\nauto_run = true\nturbo = 1\n');
  assert.ok(has(t, 'build', 'entity.name.section.toml'));
  assert.ok(has(t, 'auto_run', 'support.type.property-name.runx-toml'));
  assert.ok(has(t, 'turbo', 'invalid.deprecated.unknown-key.runx-toml'));
});

test('runX v0.0.3 control flow highlighting', { skip: !vsctm }, async () => {
  const g = await loadGrammar('runx.tmLanguage.json', 'source.runx');
  const src = fs.readFileSync(path.join(__dirname, '../../../examples/v003_acceptance.rux'), 'utf8');
  const t = tokenize(
    g,
    src +
      '\nis_even(int n) -> bool {\n    if n % 2 == 0 && !false || n != 1 {\n        return true\n    } else if n >= 3 {\n        x -= 1\n    }\n' +
      '    while n > 0 {\n        break\n    }\n    for k in 1..=n {\n        continue\n    }\n    return n <= 2\n}\nelse {\n'
  );
  const expect = [
    ['int', 'storage.type.runx'],
    ['counter', 'variable.other.global.declaration.runx'],
    ['bool', 'storage.type.return.runx'],
    ['if', 'keyword.control.conditional.runx'],
    ['else', 'keyword.control.conditional.runx'],
    ['while', 'keyword.control.loop.runx'],
    ['for', 'keyword.control.loop.runx'],
    ['in', 'keyword.control.loop.runx'],
    ['k', 'variable.other.loop.runx'],
    ['break', 'keyword.control.flow.runx'],
    ['continue', 'keyword.control.flow.runx'],
    ['true', 'constant.language.boolean.runx'],
    ['false', 'constant.language.boolean.runx'],
    ['==', 'keyword.operator.comparison.runx'],
    ['!=', 'keyword.operator.comparison.runx'],
    ['>=', 'keyword.operator.comparison.runx'],
    ['<=', 'keyword.operator.comparison.runx'],
    ['<', 'keyword.operator.comparison.runx'],
    ['>', 'keyword.operator.comparison.runx'],
    ['&&', 'keyword.operator.logical.runx'],
    ['||', 'keyword.operator.logical.runx'],
    ['!', 'keyword.operator.logical.runx'],
    ['..', 'keyword.operator.range.runx'],
    ['..=', 'keyword.operator.range.runx'],
    ['%', 'keyword.operator.arithmetic.runx'],
    ['+=', 'keyword.operator.assignment.compound.runx'],
    ['-=', 'keyword.operator.assignment.compound.runx'],
    ['is_even', 'entity.name.function.declaration.runx'],
    ['factorial', 'entity.name.function.declaration.runx'],
  ];
  for (const [text, scope] of expect) {
    assert.ok(has(t, text, scope), `${text} should be ${scope}; got ${JSON.stringify(t.filter(([x]) => x === text))}`);
  }
  // keywords followed by `{` are never function declarations
  for (const kw of ['if', 'else', 'while', 'for']) {
    assert.ok(!has(t, kw, 'entity.name.function.declaration.runx'), kw);
  }
});

test('runX v0.2 keywords: const, extern, struct, arrays', { skip: !vsctm }, async () => {
  const g = await loadGrammar('runx.tmLanguage.json', 'source.runx');
  const t = tokenize(
    g,
    'const int MAX = 10\nextern "kernel32" GetTickCount64() -> int\nstruct Point {\n    int x\n}\n--main\n    int[] xs = [1, 2]\n    io.print(array.len(xs))\n--end\n'
  );
  for (const [text, scope] of [
    ['const', 'storage.modifier.runx'],
    ['extern', 'storage.modifier.runx'],
    ['struct', 'storage.type.struct.runx'],
    ['Point', 'entity.name.type.struct.runx'],
    ['array', 'support.class.library.runx'],
    ['len', 'support.function.library.runx'],
    ['[', 'punctuation.section.brackets.runx'],
  ]) {
    assert.ok(has(t, text, scope), `${text} should be ${scope}: ${JSON.stringify(t)}`);
  }
});
