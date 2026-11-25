// runX Language Support — VS Code 擴充套件。
//
// 設計原則：
// - 不在 TypeScript/JavaScript 中實作 runX；錯誤診斷、建置與執行一律呼叫 runxc。
// - 遵守 Workspace Trust：未受信任的工作區不建置、不執行原生程式或 Shell 指令，
//   而且不使用工作區設定中的 runx.compilerPath（見 package.json 的 restrictedConfigurations）。
// - F5 只是「建置並執行」，不提供原生斷點除錯。
'use strict';

const vscode = require('vscode');
const cp = require('child_process');
const fs = require('fs');
const os = require('os');
const path = require('path');
const {
  analyze,
  signature,
  wordAt,
  scan,
  variableAt,
  visibleAt,
  describeVariable,
  semanticTokens,
  TOKEN_TYPES,
  TOKEN_MODIFIERS,
  LIBRARIES,
  GLOBALS,
  CONTROL,
  TYPES,
} = require('./lib/symbols');
const manifest = require('./lib/manifest');

const MANIFEST = 'runx.toml';
const TARGET_KEY = 'runx.selectedTarget';
let diagnostics;
let statusItem;
let context;

function compilerPath() {
  return vscode.workspace.getConfiguration('runx').get('compilerPath') || 'runxc';
}

function selectedTarget() {
  return context.workspaceState.get(TARGET_KEY, 'native');
}

/** 從檔案所在目錄往上尋找 runx.toml。 */
function findManifest(file) {
  let dir = path.dirname(file);
  for (;;) {
    const candidate = path.join(dir, MANIFEST);
    if (fs.existsSync(candidate)) return candidate;
    const parent = path.dirname(dir);
    if (parent === dir) return null;
    dir = parent;
  }
}

// ───────────── 錯誤診斷（runxc check） ─────────────

function runCheck(args, cwd) {
  return new Promise((resolve) => {
    cp.execFile(compilerPath(), args, { cwd, timeout: 15000, windowsHide: true }, (err, stdout) => {
      if (err && err.code === 'ENOENT') {
        resolve({ error: `runX: cannot find the runxc compiler (${compilerPath()}). Install runxc or set "runx.compilerPath".` });
        return;
      }
      try {
        resolve(JSON.parse(stdout));
      } catch {
        resolve({ diagnostics: [] });
      }
    });
  });
}

function toDiagnostic(d) {
  const line = Math.max(0, (d.line || 1) - 1);
  const col = Math.max(0, (d.column || 1) - 1);
  const range = new vscode.Range(line, col, line, col + Math.max(1, d.length || 1));
  const sev = d.severity === 'warning' ? vscode.DiagnosticSeverity.Warning : vscode.DiagnosticSeverity.Error;
  const message = d.help ? `${d.message}\nhelp: ${d.help}` : d.message;
  const diag = new vscode.Diagnostic(range, message, sev);
  diag.code = d.code;
  diag.source = 'runxc';
  return diag;
}

let reportedMissing = false;
const pending = new Map();

async function checkDocument(doc) {
  if (doc.languageId === 'runx') {
    // 以暫存檔檢查目前（可能尚未儲存）的內容；只做檢查，不產生程式也不執行。
    const tmp = path.join(os.tmpdir(), `runx-vscode-${process.pid}-${path.basename(doc.fileName)}`);
    const file = tmp.endsWith('.rux') ? tmp : `${tmp}.rux`;
    fs.writeFileSync(file, doc.getText(), 'utf8');
    const result = await runCheck(['check', file, '--message-format', 'json'], path.dirname(doc.fileName));
    fs.rmSync(file, { force: true });
    report(doc, result);
  } else if (doc.languageId === 'runx-toml') {
    const result = await runCheck(['check', '--message-format', 'json'], path.dirname(doc.fileName));
    // runx.toml 的錯誤訊息中帶有 `runx.toml:行:列`
    const diags = (result.diagnostics || [])
      .filter((d) => d.code === 'E0300')
      .map((d) => {
        const m = /runx\.toml:(\d+):(\d+)/.exec(d.message);
        return { ...d, line: m ? Number(m[1]) : 1, column: m ? Number(m[2]) : 1 };
      });
    report(doc, { ...result, diagnostics: diags });
  }
}

function report(doc, result) {
  if (result.error) {
    if (!reportedMissing) {
      reportedMissing = true;
      vscode.window.showWarningMessage(result.error);
    }
    return;
  }
  diagnostics.set(doc.uri, (result.diagnostics || []).map(toDiagnostic));
}

function scheduleCheck(doc, delay) {
  if (doc.languageId !== 'runx' && doc.languageId !== 'runx-toml') return;
  clearTimeout(pending.get(doc.uri.toString()));
  pending.set(
    doc.uri.toString(),
    setTimeout(() => checkDocument(doc), delay)
  );
}

// ───────────── 語言功能 ─────────────

function fnAt(doc, position) {
  const w = wordAt(doc.lineAt(position.line).text, position.character);
  if (!w) return null;
  return { w, fn: w.library ? null : analyze(doc.getText()).functions.find((f) => f.name === w.word) };
}

let semanticLegend;

const providers = {
  documentSymbols: {
    provideDocumentSymbols(doc) {
      const { info, globals } = scan(doc.getText());
      const out = [];
      for (const g of globals) {
        const r = new vscode.Range(g.line, g.column, g.line, g.column + g.name.length);
        out.push(new vscode.DocumentSymbol(g.name, `global ${g.type}`, vscode.SymbolKind.Variable, r, r));
      }
      for (const f of info.functions) {
        const range = new vscode.Range(f.line, 0, f.endLine, doc.lineAt(f.endLine).text.length);
        const sel = new vscode.Range(f.line, f.column, f.line, f.column + f.name.length);
        const s = new vscode.DocumentSymbol(f.name, signature(f), vscode.SymbolKind.Function, range, sel);
        s.children = f.params.map((p) => {
          const r = new vscode.Range(f.line, 0, f.line, doc.lineAt(f.line).text.length);
          return new vscode.DocumentSymbol(p.name, p.type, vscode.SymbolKind.Variable, r, r);
        });
        out.push(s);
      }
      for (const m of info.mains) {
        const range = new vscode.Range(m.line, 0, m.endLine, doc.lineAt(m.endLine).text.length);
        out.push(new vscode.DocumentSymbol('--main', 'main block', vscode.SymbolKind.Namespace, range, range));
      }
      for (const r of info.runs) {
        const range = new vscode.Range(r.line, 0, r.line, doc.lineAt(r.line).text.length);
        out.push(new vscode.DocumentSymbol(`--run ${r.target}`, 'run directive', vscode.SymbolKind.Event, range, range));
      }
      return out.sort((a, b) => a.range.start.line - b.range.start.line);
    },
  },

  definition: {
    provideDefinition(doc, position) {
      const v = variableAt(doc.getText(), position.line, position.character);
      if (v) return new vscode.Location(doc.uri, new vscode.Position(v.line, v.column));
      const hit = fnAt(doc, position);
      if (!hit || !hit.fn) return null;
      return new vscode.Location(doc.uri, new vscode.Position(hit.fn.line, hit.fn.column));
    },
  },

  hover: {
    provideHover(doc, position) {
      const hit = fnAt(doc, position);
      if (!hit) return null;
      const { w, fn } = hit;
      const md = new vscode.MarkdownString();
      const v = w.library ? null : variableAt(doc.getText(), position.line, position.character);
      if (v) {
        const d = describeVariable(v);
        md.appendCodeblock(d.code, 'runx');
        md.appendMarkdown(d.text);
      } else if (fn) {
        md.appendCodeblock(signature(fn), 'runx');
        md.appendMarkdown(fn.ret ? `Returns \`${fn.ret}\`` : 'Returns nothing (void)');
      } else if (w.library && LIBRARIES[w.library] && LIBRARIES[w.library][w.word]) {
        const b = LIBRARIES[w.library][w.word];
        md.appendCodeblock(b.signature, 'runx');
        md.appendMarkdown(`${b.doc}\n\nRequires \`--init using ${w.library}\``);
      } else if (!w.library && GLOBALS[w.word]) {
        const g = GLOBALS[w.word];
        md.appendCodeblock(g.signature, 'runx');
        md.appendMarkdown(`${g.doc}\n\nRequires \`--init using ${g.library}\``);
      } else {
        return null;
      }
      return new vscode.Hover(md, new vscode.Range(position.line, w.start, position.line, w.end));
    },
  },

  completion: {
    provideCompletionItems(doc, position) {
      const line = doc.lineAt(position.line).text.slice(0, position.character);
      const lib = /([\p{L}_][\p{L}\p{N}_]*)\.[\p{L}\p{N}_]*$/u.exec(line);
      const items = [];
      if (lib) {
        for (const [name, b] of Object.entries(LIBRARIES[lib[1]] || {})) {
          const it = new vscode.CompletionItem(name, vscode.CompletionItemKind.Method);
          it.detail = b.signature;
          it.documentation = b.doc;
          it.insertText = new vscode.SnippetString(`${name}($1)`);
          items.push(it);
        }
        return items;
      }
      if (/^\s*--init\s+using\s+\S*$/.test(line)) {
        return Object.keys(LIBRARIES).map((l) => new vscode.CompletionItem(l, vscode.CompletionItemKind.Module));
      }
      const info = analyze(doc.getText());
      for (const f of info.functions) {
        const it = new vscode.CompletionItem(f.name, vscode.CompletionItemKind.Function);
        it.detail = signature(f);
        const args = f.params.map((p, i) => `\${${i + 1}:${p.name}}`).join(', ');
        // `--run main` 可以省略無參數函數的括號；一般呼叫必須加括號。
        const isRun = /^\s*--run\s+\S*$/.test(line);
        it.insertText = new vscode.SnippetString(isRun && f.params.length === 0 ? f.name : `${f.name}(${args})`);
        items.push(it);
      }
      for (const kw of [...CONTROL, ...TYPES, 'true', 'false']) {
        items.push(new vscode.CompletionItem(kw, vscode.CompletionItemKind.Keyword));
      }
      // variables in scope at the cursor (globals, parameters, locals, loop variables)
      for (const v of visibleAt(doc.getText(), position.line, position.character)) {
        const it = new vscode.CompletionItem(v.name, vscode.CompletionItemKind.Variable);
        it.detail = describeVariable(v).code;
        it.documentation = describeVariable(v).text;
        items.push(it);
      }
      for (const l of Object.keys(LIBRARIES)) {
        if (l !== 'shell') items.push(new vscode.CompletionItem(l, vscode.CompletionItemKind.Module));
      }
      const shell = new vscode.CompletionItem('shell', vscode.CompletionItemKind.Function);
      shell.detail = GLOBALS.shell.signature;
      shell.documentation = new vscode.MarkdownString(GLOBALS.shell.doc);
      shell.insertText = new vscode.SnippetString('shell("$1")');
      items.push(shell);
      return items;
    },
  },

  semanticTokens: {
    provideDocumentSemanticTokens(doc) {
      const builder = new vscode.SemanticTokensBuilder(semanticLegend);
      for (const [line, start, length, type, mods] of semanticTokens(doc.getText())) {
        builder.push(line, start, length, type, mods);
      }
      return builder.build();
    },
  },

  manifestCompletion: {
    provideCompletionItems(doc, position) {
      const lines = doc.getText().split(/\r?\n/);
      const line = lines[position.line].slice(0, position.character);
      const section = manifest.sectionAt(lines, position.line);
      if (/^\s*target\s*=\s*"?[\w-]*$/.test(line)) {
        return manifest.TARGETS.map((t) => new vscode.CompletionItem(t, vscode.CompletionItemKind.EnumMember));
      }
      if (/^\s*\[?\w*$/.test(line) && line.trim().startsWith('[')) {
        return Object.keys(manifest.KEYS).map((s) => new vscode.CompletionItem(s, vscode.CompletionItemKind.Module));
      }
      if (!section || !manifest.KEYS[section] || line.includes('=')) return [];
      return Object.entries(manifest.KEYS[section]).map(([k, v]) => {
        const it = new vscode.CompletionItem(k, vscode.CompletionItemKind.Property);
        it.documentation = v.doc;
        it.insertText = `${k} = ${v.value}`;
        return it;
      });
    },
  },

  manifestHover: {
    provideHover(doc, position) {
      const lines = doc.getText().split(/\r?\n/);
      const m = /^\s*([A-Za-z_]+)\s*=/.exec(lines[position.line]);
      const section = manifest.sectionAt(lines, position.line);
      if (!m || !section || !manifest.KEYS[section] || !manifest.KEYS[section][m[1]]) return null;
      return new vscode.Hover(new vscode.MarkdownString(`**${section}.${m[1]}**\n\n${manifest.KEYS[section][m[1]].doc}`));
    },
  },
};

// ───────────── 建置與執行 ─────────────

function requireTrust() {
  if (vscode.workspace.isTrusted) return true;
  vscode.window.showWarningMessage(
    'runX: this workspace is not trusted, so runX will not build or run native programs or shell commands. Trust the workspace to enable Build and Run.'
  );
  return false;
}

function runTask(name, args, cwd) {
  const task = new vscode.Task(
    { type: 'runx', command: args[0] || 'compile' },
    vscode.TaskScope.Workspace,
    name,
    'runX',
    new vscode.ProcessExecution(compilerPath(), args, { cwd }),
    []
  );
  task.presentationOptions = { reveal: vscode.TaskRevealKind.Always, clear: true };
  return vscode.tasks.executeTask(task);
}

function waitForTask(execution) {
  return new Promise((resolve) => {
    const sub = vscode.tasks.onDidEndTaskProcess((e) => {
      if (e.execution === execution) {
        sub.dispose();
        resolve(e.exitCode);
      }
    });
  });
}

async function activeRuxFile() {
  const editor = vscode.window.activeTextEditor;
  if (!editor) return null;
  const doc = editor.document;
  if (doc.languageId !== 'runx' && doc.languageId !== 'runx-toml') return null;
  if (doc.isDirty) await doc.save();
  return doc.fileName;
}

/** mode：'build'（依 auto_run）、'buildOnly'、'run' */
async function build(mode) {
  if (!requireTrust()) return;
  const file = await activeRuxFile();
  if (!file) {
    vscode.window.showInformationMessage('runX: open a .rux file or runx.toml first');
    return;
  }
  const target = selectedTarget();
  const targetArgs = target === 'native' ? [] : ['--target', target];
  const toml = findManifest(file);
  if (toml) {
    const cwd = path.dirname(toml);
    const args =
      mode === 'run' ? ['run', ...targetArgs] : mode === 'buildOnly' ? ['build', '--no-run', ...targetArgs] : ['build', ...targetArgs];
    await runTask(`runxc ${args.join(' ')}`, args, cwd);
    return;
  }
  if (!file.endsWith('.rux')) return;
  // 沒有 runx.toml：單檔模式（不會自動執行，Run 時才在編譯成功後執行）
  const cwd = path.dirname(file);
  const stem = path.basename(file, '.rux');
  const isWindowsTarget = target === 'native' ? process.platform === 'win32' : target.endsWith('-windows');
  const exe = path.join(cwd, stem + (isWindowsTarget ? '.exe' : ''));
  const args = [file, '-o', exe, ...targetArgs];
  const exec = await runTask(`runxc ${path.basename(file)}`, args, cwd);
  if (mode !== 'run') return;
  const code = await waitForTask(exec);
  if (code !== 0) return; // 編譯失敗時不執行舊的產物
  const native =
    target === 'native' ||
    target === `${process.arch === 'arm64' ? 'aarch64' : 'x86_64'}-${{ win32: 'windows', linux: 'linux', darwin: 'macos' }[process.platform]}`;
  if (!native) {
    vscode.window.showWarningMessage(`runX: not running the program; it was built for ${target}, which cannot run on this machine`);
    return;
  }
  const run = new vscode.Task(
    { type: 'runx', command: 'exec' },
    vscode.TaskScope.Workspace,
    stem,
    'runX',
    new vscode.ProcessExecution(exe, [], { cwd }),
    []
  );
  run.presentationOptions = { reveal: vscode.TaskRevealKind.Always };
  await vscode.tasks.executeTask(run);
}

async function selectTargetCommand() {
  const picked = await vscode.window.showQuickPick(manifest.TARGETS, {
    placeHolder: `Current: ${selectedTarget()} (native = build.target from runx.toml, or the host platform)`,
  });
  if (!picked) return;
  await context.workspaceState.update(TARGET_KEY, picked);
  updateStatus();
}

function updateStatus() {
  statusItem.text = `$(target) runX: ${selectedTarget()}`;
  statusItem.tooltip = 'runX: select the target platform and CPU architecture';
  statusItem.command = 'runx.selectTarget';
  const doc = vscode.window.activeTextEditor && vscode.window.activeTextEditor.document;
  if (doc && (doc.languageId === 'runx' || doc.languageId === 'runx-toml')) statusItem.show();
  else statusItem.hide();
}

function activate(ctx) {
  context = ctx;
  semanticLegend = new vscode.SemanticTokensLegend(TOKEN_TYPES, TOKEN_MODIFIERS);
  diagnostics = vscode.languages.createDiagnosticCollection('runx');
  statusItem = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 50);
  const runx = { language: 'runx' };
  const toml = { language: 'runx-toml' };
  ctx.subscriptions.push(
    diagnostics,
    statusItem,
    vscode.languages.registerDocumentSymbolProvider(runx, providers.documentSymbols),
    vscode.languages.registerDocumentSemanticTokensProvider(runx, providers.semanticTokens, semanticLegend),
    vscode.languages.registerDefinitionProvider(runx, providers.definition),
    vscode.languages.registerHoverProvider(runx, providers.hover),
    vscode.languages.registerCompletionItemProvider(runx, providers.completion, '.', ' '),
    vscode.languages.registerCompletionItemProvider(toml, providers.manifestCompletion, '"', '['),
    vscode.languages.registerHoverProvider(toml, providers.manifestHover),
    vscode.commands.registerCommand('runx.build', () => build('build')),
    vscode.commands.registerCommand('runx.buildOnly', () => build('buildOnly')),
    vscode.commands.registerCommand('runx.run', () => build('run')),
    vscode.commands.registerCommand('runx.selectTarget', selectTargetCommand),
    vscode.workspace.onDidOpenTextDocument((d) => scheduleCheck(d, 0)),
    vscode.workspace.onDidSaveTextDocument((d) => scheduleCheck(d, 0)),
    vscode.workspace.onDidChangeTextDocument((e) => {
      if (vscode.workspace.getConfiguration('runx').get('diagnostics.onType', true)) scheduleCheck(e.document, 500);
    }),
    vscode.workspace.onDidCloseTextDocument((d) => diagnostics.delete(d.uri)),
    vscode.window.onDidChangeActiveTextEditor(updateStatus)
  );
  vscode.workspace.textDocuments.forEach((d) => scheduleCheck(d, 0));
  updateStatus();
}

function deactivate() {}

module.exports = { activate, deactivate, providers, findManifest };
