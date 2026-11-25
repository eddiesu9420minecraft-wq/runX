// runX 原始碼的輕量結構分析（大綱、跳轉、Hover、補全、語意標記用）。
// 這裡只辨識函數、變數宣告與作用域，不做型別檢查、編譯或執行；
// 真正的錯誤診斷一律交給 runxc（`runxc check --message-format json`）。
'use strict';

const IDENT = '[\\p{L}_][\\p{L}\\p{N}_]*';
const TYPES = ['int', 'bool', 'string'];
const CONTROL = ['if', 'else', 'while', 'for', 'in', 'break', 'continue', 'return'];
const KEYWORDS = new Set([...CONTROL, 'using', ...TYPES, 'void', 'true', 'false']);
const LIBRARIES = {
  io: {
    print: { signature: 'io.print(x)', doc: 'Prints an int, bool or string followed by a newline.' },
    write: { signature: 'io.write(x)', doc: 'Prints an int, bool or string without a newline.' },
  },
  string: {
    len: { signature: 'string.len(string s) -> int', doc: 'Length of the string in UTF-8 bytes.' },
  },
  shell: {},
};
const GLOBALS = {
  shell: {
    library: 'shell',
    signature: 'shell(string command) -> int',
    doc:
      'Runs the command with the system shell (Windows: cmd.exe; Linux / macOS: /bin/sh) when the compiled program runs, ' +
      'waits for it and returns its exit code. If `--run shell(…)` fails, the program exits with that code.\n\n' +
      '⚠️ The command is passed to the shell as-is. Never put untrusted text into it (shell injection).',
  },
};

const FN_DECL = new RegExp(
  `^(\\s*)(${IDENT})\\s*(?:\\(([^)]*)\\))?\\s*(?:->\\s*(${IDENT}))?\\s*\\{`,
  'u'
);
const PARAM = new RegExp(`^\\s*(${IDENT})\\s+(${IDENT})\\s*$`, 'u');

/** 移除字串字面值與註解，避免其中的 `{` `}` 影響括號計算。 */
function stripLine(line) {
  let out = '';
  let inStr = false;
  for (let i = 0; i < line.length; i++) {
    const c = line[i];
    if (inStr) {
      if (c === '\\') {
        i++;
        out += '  ';
        continue;
      }
      if (c === '"') inStr = false;
      out += ' ';
      continue;
    }
    if (c === '"') {
      inStr = true;
      out += ' ';
      continue;
    }
    if (c === '/' && line[i + 1] === '/') break;
    out += c;
  }
  return out;
}

/**
 * 分析原始碼。
 * @returns {{functions: Array, mains: Array, runs: Array, libraries: string[]}}
 */
function analyze(text) {
  const lines = text.split(/\r?\n/);
  const functions = [];
  const mains = [];
  const runs = [];
  const libraries = [];
  let open = null; // 目前所在的函數
  let depth = 0;
  let mainStart = -1;

  for (let i = 0; i < lines.length; i++) {
    const raw = lines[i];
    const line = stripLine(raw);
    const trimmed = line.trim();

    if (open) {
      for (const c of line) {
        if (c === '{') depth++;
        else if (c === '}') depth--;
      }
      if (depth <= 0) {
        open.endLine = i;
        open = null;
      }
      continue;
    }
    if (mainStart >= 0) {
      if (/^--end\b/.test(trimmed)) {
        mains.push({ line: mainStart, endLine: i });
        mainStart = -1;
      }
      continue;
    }

    let m;
    if ((m = /^--init\s+using\s+(\S+)/u.exec(trimmed))) {
      libraries.push(m[1]);
    } else if (/^--main\s*$/.test(trimmed) || /^--run\s*$/.test(trimmed)) {
      mainStart = i;
    } else if (/^--run\s+\S/u.test(trimmed)) {
      // stripLine 保持字元位置不變，只在註解處截斷，因此可以用它的長度從原文取出程式碼部分。
      const code = raw.slice(0, line.length).trim();
      runs.push({ line: i, target: code.replace(/^--run\s+/u, ''), column: raw.indexOf('--run') });
    } else if ((m = FN_DECL.exec(line)) && !KEYWORDS.has(m[2])) {
      const params = [];
      if (m[3] !== undefined && m[3].trim() !== '') {
        for (const p of m[3].split(',')) {
          const pm = PARAM.exec(p);
          if (pm) params.push({ type: pm[1], name: pm[2] });
        }
      }
      const fn = {
        name: m[2],
        params,
        ret: m[4] || null,
        line: i,
        column: m[1].length,
        endLine: i,
      };
      functions.push(fn);
      depth = 0;
      for (const c of line) {
        if (c === '{') depth++;
        else if (c === '}') depth--;
      }
      if (depth > 0) open = fn;
    }
  }
  if (open) open.endLine = lines.length - 1;
  if (mainStart >= 0) mains.push({ line: mainStart, endLine: lines.length - 1 });
  return { functions, mains, runs, libraries };
}

/** 函數簽章文字，例如 `add(int a, int b) -> int`。 */
function signature(fn) {
  const params = fn.params.map((p) => `${p.type} ${p.name}`).join(', ');
  return `${fn.name}(${params})${fn.ret ? ` -> ${fn.ret}` : ''}`;
}

/** 取得 `text` 第 `col` 個字元位置上的識別字（以及它前面是否為 `<lib>.`）。 */
function wordAt(lineText, col) {
  const re = new RegExp(IDENT, 'gu');
  let m;
  while ((m = re.exec(lineText))) {
    if (col >= m.index && col <= m.index + m[0].length) {
      const before = lineText.slice(0, m.index);
      const lib = /([\p{L}_][\p{L}\p{N}_]*)\.$/u.exec(before);
      return { word: m[0], start: m.index, end: m.index + m[0].length, library: lib ? lib[1] : null };
    }
  }
  return null;
}

// ───────────── variables and scopes (v0.0.3) ─────────────

const DECL = new RegExp(`^(\\s*)(${TYPES.join('|')})\\s+(${IDENT})\\s*=(?!=)`, 'u');
const FOR_VAR = new RegExp(`^\\s*for\\s+(${IDENT})\\s+in\\b`, 'u');
const TOKEN = new RegExp(`${IDENT}|[{}]`, 'gu');

/**
 * Scope-aware scan of the variables in a runX program.
 *
 * Mirrors the compiler's scoping rules: globals are visible everywhere (in a
 * global initializer only the earlier globals); every function and the
 * `--main` block start a new scope; every `{ … }` opens a nested scope; a
 * `for` variable lives in its loop body and is read-only; a declaration is
 * visible from the next line on.
 *
 * @param {string} text
 * @param {{line: number, character: number}} [cursor] capture the variables visible here
 */
function scan(text, cursor) {
  const lines = text.split(/\r?\n/);
  const info = analyze(text);
  const fnAt = new Map(info.functions.map((f) => [f.line, f]));
  const owner = new Array(lines.length).fill(null); // 'fn' | 'main' | null (top level)
  for (const f of info.functions) for (let i = f.line; i <= f.endLine; i++) owner[i] = 'fn';
  for (const m of info.mains) for (let i = m.line; i <= m.endLine; i++) owner[i] = 'main';

  const globals = [];
  const decls = [];
  const refs = [];
  const globalScope = new Map();
  for (let i = 0; i < lines.length; i++) {
    if (owner[i]) continue;
    const code = stripLine(lines[i]);
    const m = DECL.exec(code);
    if (m && !globalScope.has(m[3])) {
      const column = code.indexOf(m[3], m[1].length + m[2].length);
      const d = { name: m[3], type: m[2], kind: 'global', line: i, column };
      globals.push(d);
      decls.push(d);
      globalScope.set(d.name, d);
    }
  }

  let scopes = []; // innermost last; each a Map name → decl
  let pending = []; // declared by the next `{` (parameters, loop variable)
  let visible = null;
  const snapshot = (globalLimit) => {
    const seen = new Map();
    for (const g of globals) if (globalLimit === undefined || g.line < globalLimit) seen.set(g.name, g);
    for (const s of scopes) for (const [n, d] of s) seen.set(n, d);
    return [...seen.values()];
  };
  const resolve = (name, globalLimit) => {
    for (let k = scopes.length - 1; k >= 0; k--) if (scopes[k].has(name)) return scopes[k].get(name);
    const g = globalScope.get(name);
    return g && (globalLimit === undefined || g.line < globalLimit) ? g : null;
  };

  for (let i = 0; i < lines.length; i++) {
    const raw = lines[i];
    const code = stripLine(raw);
    const trimmed = code.trim();
    const atCursor = cursor && cursor.line === i;
    const block = info.mains.find((m) => m.line === i || m.endLine === i);
    if (block && /^--(main|run|end)\b/u.test(trimmed)) {
      if (atCursor && !visible) visible = snapshot();
      scopes = block.line === i && !/^--end\b/u.test(trimmed) ? [new Map()] : [];
      continue;
    }
    const fn = fnAt.get(i);
    if (fn) {
      scopes = [];
      const paren = code.indexOf('(');
      let from = paren;
      pending = fn.params.map((p) => {
        const typeAt = code.indexOf(p.type, from);
        const column = code.indexOf(p.name, typeAt + p.type.length);
        from = column + p.name.length;
        return { name: p.name, type: p.type, kind: 'param', line: i, column, fn: fn.name };
      });
    }
    const loop = FOR_VAR.exec(code);
    if (loop) {
      const column = code.indexOf(loop[1], code.indexOf('for') + 3);
      pending.push({ name: loop[1], type: 'int', kind: 'loop', line: i, column });
    }
    const declMatch = DECL.exec(code);
    let local = null;
    if (declMatch && owner[i]) {
      const column = code.indexOf(declMatch[3], declMatch[1].length + declMatch[2].length);
      local = { name: declMatch[3], type: declMatch[2], kind: 'local', line: i, column };
      decls.push(local);
    }
    const globalDecl = !owner[i] && declMatch ? globals.find((g) => g.line === i) || null : null;
    const limit = globalDecl ? i : undefined;
    const isRun = /^--run\s/u.test(trimmed);

    TOKEN.lastIndex = 0;
    let t;
    while ((t = TOKEN.exec(code))) {
      if (atCursor && !visible && t.index >= cursor.character) visible = snapshot(limit);
      const word = t[0];
      if (word === '{') {
        const scope = new Map();
        for (const d of pending) {
          scope.set(d.name, d);
          decls.push(d);
        }
        pending = [];
        scopes.push(scope);
        continue;
      }
      if (word === '}') {
        scopes.pop();
        continue;
      }
      if (KEYWORDS.has(word)) continue;
      const after = code.slice(t.index + word.length);
      const before = code.slice(0, t.index);
      // function calls, library names and members, directives
      if (/^\s*[(.]/u.test(after) || /(?<!\.)\.\s*$/u.test(before) || /--$/u.test(before)) continue;
      const range = { line: i, start: t.index, end: t.index + word.length };
      const own = [local, globalDecl, ...pending].find((d) => d && d.name === word && d.column === t.index);
      if (own) {
        refs.push({ ...range, decl: own, declaration: true });
      } else if (!(isRun && t.index < code.indexOf('('))) {
        const d = resolve(word, limit);
        if (d) refs.push({ ...range, decl: d, declaration: false });
      }
    }
    if (atCursor && !visible) visible = snapshot(limit);
    if (local && scopes.length) scopes[scopes.length - 1].set(local.name, local);
  }
  return { globals, decls, refs, visible, info };
}

/** The variable declaration referenced at a position, or null. */
function variableAt(text, line, character) {
  const r = scan(text).refs.find((x) => x.line === line && character >= x.start && character <= x.end);
  return r ? r.decl : null;
}

/** Variables visible at a position (inner declarations shadow outer ones). */
function visibleAt(text, line, character) {
  return scan(text, { line, character }).visible || [];
}

const KIND_TEXT = {
  global: 'Global variable',
  local: 'Local variable',
  param: 'Parameter',
  loop: 'Loop variable (read-only)',
};

/** Hover text for a variable declaration. */
function describeVariable(d) {
  return { code: `${d.type} ${d.name}`, text: `${KIND_TEXT[d.kind]}, declared on line ${d.line + 1}` };
}

/** Semantic token types / modifiers used by `semanticTokens`. */
const TOKEN_TYPES = ['variable', 'parameter'];
const TOKEN_MODIFIERS = ['declaration', 'readonly', 'static'];

/**
 * Semantic tokens for variables: `[line, start, length, typeIndex, modifierBits]`.
 * Globals carry the `static` modifier, loop variables `readonly`.
 */
function semanticTokens(text) {
  return scan(text)
    .refs.sort((a, b) => a.line - b.line || a.start - b.start)
    .map((r) => {
      let mods = 0;
      if (r.declaration) mods |= 1;
      if (r.decl.kind === 'loop') mods |= 2;
      if (r.decl.kind === 'global') mods |= 4;
      return [r.line, r.start, r.end - r.start, r.decl.kind === 'param' ? 1 : 0, mods];
    });
}

module.exports = {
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
  KEYWORDS,
  CONTROL,
  TYPES,
};
