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
  Diagnostic: class {},
  DiagnosticSeverity: { Error: 0, Warning: 1 },
  SymbolKind: { Function: 11, Variable: 12, Namespace: 2, Event: 23 },
  CompletionItemKind: { Method: 1, Function: 2, Keyword: 13, Module: 8, Property: 9, EnumMember: 19 },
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
  const kinds = calls.providers.map((p) => p.join(':'));
  for (const k of ['symbols:runx', 'definition:runx', 'hover:runx', 'completion:runx', 'completion:runx-toml', 'hover:runx-toml']) {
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
