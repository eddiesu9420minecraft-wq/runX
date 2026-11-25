// runX 原始碼的輕量結構分析（大綱、跳轉、Hover、補全用）。
// 這裡只辨識函數宣告與執行指令的位置，不做編譯或執行；
// 真正的錯誤診斷一律交給 runxc（`runxc check --message-format json`）。
'use strict';

const IDENT = '[\\p{L}_][\\p{L}\\p{N}_]*';
const KEYWORDS = new Set(['return', 'using', 'int', 'string', 'void']);
const LIBRARIES = {
  io: {
    print: { signature: 'io.print(x)', doc: 'Prints an int or string followed by a newline.' },
    write: { signature: 'io.write(x)', doc: 'Prints an int or string without a newline.' },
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

module.exports = { analyze, signature, wordAt, LIBRARIES, GLOBALS, KEYWORDS };
