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
    name: { value: '"MyApp"', doc: 'Project name (required).' },
    version: { value: '"0.0.1"', doc: 'Project version. Default: "0.0.1".' },
    entry: { value: '"main.rux"', doc: 'Entry source file, relative to the directory of runx.toml. Default: "main.rux".' },
  },
  build: {
    target: {
      value: '"native"',
      doc: 'Compilation target: ' + TARGETS.map((t) => `\`${t}\``).join(', ') + '. Default: "native" (the host platform).',
    },
    output: { value: '"build/app.exe"', doc: 'Output path, relative to the directory of runx.toml. Default: "build/<name>".' },
    optimization: {
      value: '2',
      doc: 'Optimization level: 0 = Cranelift `none`, 1 = `speed`, 2 = `speed_and_size`. Default: 2.',
    },
    auto_run: {
      value: 'false',
      doc: 'Whether `runxc build` runs the native executable after a successful build. Default: false, so programs never run by accident.',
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
