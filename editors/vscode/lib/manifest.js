// runx.toml 的設定說明（補全與 Hover 用）。驗證本身由 runxc 負責。
'use strict';

const TARGETS = [
  'native',
  'x86_64-windows',
  'aarch64-windows',
  'x86_64-linux',
  'aarch64-linux',
  'x86_64-macos',
  'aarch64-macos',
];

const KEYS = {
  project: {
    name: { value: '"MyApp"', doc: '專案名稱（必填）。' },
    version: { value: '"0.0.1"', doc: '專案版本。預設 "0.0.1"。' },
    entry: { value: '"main.rux"', doc: '入口原始碼，相對於 runx.toml 所在目錄。預設 "main.rux"。' },
  },
  build: {
    target: {
      value: '"native"',
      doc: '編譯目標：' + TARGETS.map((t) => `\`${t}\``).join('、') + '。預設 "native"（目前平台）。',
    },
    output: { value: '"build/app.exe"', doc: '編譯產物路徑，相對於 runx.toml 所在目錄。預設 "build/<name>"。' },
    optimization: {
      value: '2',
      doc: '最佳化等級：0 = Cranelift `none`、1 = `speed`、2 = `speed_and_size`。預設 2。',
    },
    auto_run: {
      value: 'false',
      doc: '`runxc build` 成功建立原生執行檔後是否自動執行它。預設 false，避免意外執行程式。',
    },
  },
};

/** 找出第 `line` 行所在的 [section]。 */
function sectionAt(lines, line) {
  for (let i = line; i >= 0; i--) {
    const m = /^\s*\[([A-Za-z_]+)\]\s*$/.exec(lines[i]);
    if (m) return m[1];
  }
  return null;
}

module.exports = { KEYS, TARGETS, sectionAt };
