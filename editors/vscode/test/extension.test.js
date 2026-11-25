'use strict';
// Loads the extension against a mocked vscode API and checks commands, Workspace Trust and language features.
// (This does not run inside real VS Code; UI behaviour still needs a manual check.)
const test = require('node:test');
const assert = require('node:assert');
const Module = require('module');

const calls = { commands: {}, tasks: [], warnings: [], providers: [] };
class Position {
  constructor(line, character) {
    Object.assign(this, { line, character });
  }
}
class Range {
  constructor(a, b, c, d) {
    this.start = new Position(a, b);
    this.end = new Position(c, d);
  }
}
class MarkdownString {
  constructor(v = '') {
    this.value = v;
  }
  appendCodeblock(c) {
    this.value += `\n${c}\n`;
    return this;
  }
  appendMarkdown(m) {
    this.value += m;
    return this;
  }
}
const vscodeMock = {
  Position,
  Range,
  MarkdownString,
  Location: class {
    constructor(uri, pos) {
      Object.assign(this, { uri, pos });
    }
  },
  Hover: class {
    constructor(contents, range) {
      Object.assign(this, { contents, range });
    }
  },
  CompletionItem: class {
    constructor(label, kind) {
      Object.assign(this, { label, kind });
    }
  },
  SnippetString: class {
    constructor(value) {
      this.value = value;
    }
  },
  DocumentSymbol: class {
    constructor(name, detail, kind, range) {
      Object.assign(this, { name, detail, kind, range, children: [] });
    }
  },
  SemanticTokensLegend: class {
    constructor(types, modifiers) {
      Object.assign(this, { types, modifiers });
    }
  },
  SemanticTokensBuilder: class {
    constructor(legend) {
      Object.assign(this, { legend, data: [] });
    }
    push(...t) {
      this.data.push(t);
    }
    build() {
      return { data: this.data };
    }
  },
  Diagnostic: class {},
  DiagnosticSeverity: { Error: 0, Warning: 1 },
  SymbolKind: { Function: 11, Variable: 12, Namespace: 2, Event: 23 },
  CompletionItemKind: { Method: 1, Function: 2, Variable: 5, Keyword: 13, Module: 8, Property: 9, EnumMember: 19 },
  StatusBarAlignment: { Left: 1 },
  TaskScope: { Workspace: 2 },
  TaskRevealKind: { Always: 1 },
  Task: class {
    constructor(def, scope, name, source, exec) {
      Object.assign(this, { def, name, exec });
    }
  },
  ProcessExecution: class {
    constructor(cmd, args, opts) {
      Object.assign(this, { cmd, args, opts });
    }
  },
  languages: {
    createDiagnosticCollection: () => ({ set() {}, delete() {}, dispose() {} }),
    registerDocumentSymbolProvider: (s, p) => calls.providers.push(['symbols', s.language]),
    registerDocumentSemanticTokensProvider: (s, p, legend) => calls.providers.push(['semantic', s.language, legend]),
    registerDefinitionProvider: (s) => calls.providers.push(['definition', s.language]),
    registerHoverProvider: (s) => calls.providers.push(['hover', s.language]),
    registerCompletionItemProvider: (s) => calls.providers.push(['completion', s.language]),
  },
  commands: { registerCommand: (id, fn) => (calls.commands[id] = fn) },
  window: {
    createStatusBarItem: () => ({ show() {}, hide() {}, dispose() {} }),
    showWarningMessage: (m) => calls.warnings.push(m),
    showInformationMessage: () => {},
    onDidChangeActiveTextEditor: () => ({}),
    activeTextEditor: null,
  },
  workspace: {
    isTrusted: false,
    textDocuments: [],
    getConfiguration: () => ({ get: (k, d) => d }),
    onDidOpenTextDocument: () => ({}),
    onDidSaveTextDocument: () => ({}),
    onDidChangeTextDocument: () => ({}),
    onDidCloseTextDocument: () => ({}),
  },
  tasks: { executeTask: async (t) => calls.tasks.push(t), onDidEndTaskProcess: () => ({ dispose() {} }) },
};

const origLoad = Module._load;
Module._load = function (request, ...rest) {
  if (request === 'vscode') return vscodeMock;
  return origLoad.call(this, request, request === 'vscode' ? [] : rest[0], rest[1]);
};
const ext = require('../extension');

function doc(text, languageId = 'runx') {
  const lines = text.split('\n');
  return {
    languageId,
    uri: 'file:///x.rux',
    fileName: 'x.rux',
    isDirty: false,
    getText: () => text,
    lineAt: (i) => ({ text: lines[i] }),
  };
}

test('registers all commands and language features on activation', () => {
  ext.activate({ subscriptions: { push() {} }, workspaceState: { get: (k, d) => d, update: async () => {} } });
  for (const id of ['runx.build', 'runx.buildOnly', 'runx.run', 'runx.selectTarget']) {
    assert.ok(calls.commands[id], id);
  }
  const kinds = calls.providers.map((p) => p.slice(0, 2).join(':'));
  const semantic = calls.providers.find((p) => p[0] === 'semantic');
  assert.deepStrictEqual(semantic[2].types, ['variable', 'parameter']);
  assert.deepStrictEqual(semantic[2].modifiers, ['declaration', 'readonly', 'static']);
  for (const k of ['symbols:runx', 'semantic:runx', 'definition:runx', 'hover:runx', 'completion:runx', 'completion:runx-toml', 'hover:runx-toml']) {
    assert.ok(kinds.includes(k), k);
  }
});

test('untrusted workspaces never build or run', async () => {
  vscodeMock.workspace.isTrusted = false;
  for (const id of ['runx.build', 'runx.buildOnly', 'runx.run']) await calls.commands[id]();
  assert.strictEqual(calls.tasks.length, 0);
  assert.strictEqual(calls.warnings.length, 3);
  assert.match(calls.warnings[0], /not trusted/);
});

const src = '--init using io\nadd(int a, int b) -> int {\n    return a + b\n}\nmain {\n    io.print(add(1, 2))\n}\n--run main\n';

test('outline, go to definition and hover', () => {
  const d = doc(src);
  const symbols = ext.providers.documentSymbols.provideDocumentSymbols(d);
  assert.deepStrictEqual(symbols.map((s) => s.name), ['add', 'main', '--run main']);
  assert.deepStrictEqual(symbols[0].children.map((c) => c.name), ['a', 'b']);
  const def = ext.providers.definition.provideDefinition(d, new Position(5, 15));
  assert.deepStrictEqual([def.pos.line, def.pos.character], [1, 0]);
  const hover = ext.providers.hover.provideHover(d, new Position(5, 15));
  assert.match(hover.contents.value, /add\(int a, int b\) -> int/);
  const lib = ext.providers.hover.provideHover(d, new Position(5, 8));
  assert.match(lib.contents.value, /io\.print/);
});

test('completion: functions, library members and --run', () => {
  const d = doc(src + '    io.\n--run \n');
  const all = ext.providers.completion.provideCompletionItems(d, new Position(5, 4));
  const add = all.find((i) => i.label === 'add');
  assert.strictEqual(add.insertText.value, 'add(${1:a}, ${2:b})');
  assert.ok(all.some((i) => i.label === 'shell'));
  const members = ext.providers.completion.provideCompletionItems(d, new Position(8, 7));
  assert.deepStrictEqual(members.map((i) => i.label), ['print', 'write']);
  const run = ext.providers.completion.provideCompletionItems(d, new Position(9, 6));
  assert.strictEqual(run.find((i) => i.label === 'main').insertText.value, 'main');
});

test('runx.toml completion and hover', () => {
  const d = doc('[project]\nname = "a"\n\n[build]\ntarget = "\n\nauto_run = false\n', 'runx-toml');
  const keys = ext.providers.manifestCompletion.provideCompletionItems(d, new Position(2, 0));
  assert.deepStrictEqual(keys.map((k) => k.label), ['name', 'version', 'entry']);
  const targets = ext.providers.manifestCompletion.provideCompletionItems(d, new Position(4, 10));
  assert.ok(targets.some((t) => t.label === 'aarch64-linux'));
  const hover = ext.providers.manifestHover.provideHover(d, new Position(6, 2));
  assert.match(hover.contents.value, /auto_run/);
});

// ───────────── v0.0.3 ─────────────

const v3 = [
  '--init using io', //            0
  'int counter = 0', //            1
  'bump(int by) {', //             2
  '    for i in 0..by {', //       3
  '        counter += i', //       4
  '    }', //                      5
  '}', //                          6
  '--main', //                     7
  '    bool done = false', //      8
  '    ', //                       9
  '--end', //                      10
].join('\n');

test('v0.0.3: hover and go to definition for variables', () => {
  const d = doc(v3);
  const hover = ext.providers.hover.provideHover(d, new Position(4, 10));
  assert.match(hover.contents.value, /int counter/);
  assert.match(hover.contents.value, /Global variable, declared on line 2/);
  const loop = ext.providers.hover.provideHover(d, new Position(4, 20));
  assert.match(loop.contents.value, /Loop variable \(read-only\)/);
  const def = ext.providers.definition.provideDefinition(d, new Position(4, 10));
  assert.deepStrictEqual([def.pos.line, def.pos.character], [1, 4]);
  const param = ext.providers.definition.provideDefinition(d, new Position(3, 18));
  assert.deepStrictEqual([param.pos.line, param.pos.character], [2, 9]);
});

test('v0.0.3: completion offers keywords and variables in scope', () => {
  const d = doc(v3);
  const items = ext.providers.completion.provideCompletionItems(d, new Position(9, 4));
  const labels = items.map((i) => i.label);
  for (const kw of ['if', 'else', 'while', 'for', 'in', 'break', 'continue', 'bool', 'true', 'false']) {
    assert.ok(labels.includes(kw), kw);
  }
  const vars = items.filter((i) => i.kind === vscodeMock.CompletionItemKind.Variable).map((i) => i.label).sort();
  assert.deepStrictEqual(vars, ['counter', 'done']);
  // inside the loop body: the parameter and the loop variable as well
  const inLoop = ext.providers.completion
    .provideCompletionItems(d, new Position(4, 8))
    .filter((i) => i.kind === vscodeMock.CompletionItemKind.Variable)
    .map((i) => i.label)
    .sort();
  assert.deepStrictEqual(inLoop, ['by', 'counter', 'i']);
});

test('v0.0.3: outline lists globals and semantic tokens mark them', () => {
  const d = doc(v3);
  const symbols = ext.providers.documentSymbols.provideDocumentSymbols(d);
  assert.deepStrictEqual(symbols.map((s) => s.name), ['counter', 'bump', '--main']);
  assert.strictEqual(symbols[0].kind, vscodeMock.SymbolKind.Variable);
  const tokens = ext.providers.semanticTokens.provideDocumentSemanticTokens(d).data;
  assert.deepStrictEqual(tokens[0], [1, 4, 7, 0, 5]); // declaration + static (global)
  assert.ok(tokens.some(([l, c, , , m]) => l === 4 && c === 19 && m === 2)); // read-only loop variable
});
