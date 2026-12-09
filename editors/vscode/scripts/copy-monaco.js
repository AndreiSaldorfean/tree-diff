// Copies the parts of Monaco the diff webview needs into media/monaco: the
// AMD loader, the editor core and its worker. Languages, language services
// and translations are left out (the view highlights with tree-sitter).
const fs = require('fs');
const path = require('path');

const src = path.dirname(require.resolve('monaco-editor/package.json')) + '/min/vs';
const dst = path.join(__dirname, '..', 'media', 'monaco', 'vs');
const skip = (rel) => /^(basic-languages|language)(\/|$)/.test(rel) || /^nls\.messages\./.test(rel);

fs.rmSync(path.dirname(dst), { recursive: true, force: true });
(function copy(dir) {
  for (const e of fs.readdirSync(path.join(src, dir), { withFileTypes: true })) {
    const rel = path.join(dir, e.name).split(path.sep).join('/');
    if (skip(rel)) continue;
    if (e.isDirectory()) copy(rel);
    else {
      fs.mkdirSync(path.join(dst, dir), { recursive: true });
      fs.copyFileSync(path.join(src, rel), path.join(dst, rel));
    }
  }
})('');
