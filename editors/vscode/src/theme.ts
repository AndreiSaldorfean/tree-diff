// Resolves the active colour theme's token colours for tree-diff's syntax
// classes, so the webview diff is highlighted like a normal editor.
//
// Webviews get the theme's *UI* colours as CSS variables, but not its
// TextMate token colours, so we read the theme file ourselves.

import * as fs from 'fs';
import * as path from 'path';
import * as vscode from 'vscode';

interface Rule {
  scope?: string | string[];
  settings?: { foreground?: string; fontStyle?: string };
}

/** tree-diff syntax class -> TextMate scopes to try, most specific first. */
const SCOPES: Record<string, string[]> = {
  kw: ['keyword', 'storage.type', 'storage.modifier'],
  ctl: ['keyword.control', 'keyword'],
  fn: ['entity.name.function', 'support.function'],
  mac: ['entity.name.function.macro', 'entity.name.function.preprocessor', 'entity.name.function'],
  ty: ['entity.name.type', 'support.type', 'entity.name.class', 'storage.type'],
  str: ['string.quoted', 'string'],
  esc: ['constant.character.escape'],
  num: ['constant.numeric'],
  com: ['comment'],
  var: ['variable', 'variable.other'],
  par: ['variable.parameter', 'variable'],
  prop: ['variable.other.property', 'variable.other.member', 'support.variable.property', 'variable'],
  const: ['variable.other.constant', 'constant.other', 'constant'],
  bi: ['constant.language', 'variable.language'],
  attr: ['entity.other.attribute-name', 'meta.attribute'],
  op: ['keyword.operator'],
  punc: ['punctuation'],
  lbl: ['entity.name.label'],
};

/** CSS declarations (`--td-s-kw: #569cd6; ...`) for the active theme. */
export function themeCss(): string {
  const rules = [...loadThemeRules(), ...userRules()];
  const vars: string[] = [];
  for (const [cls, scopes] of Object.entries(SCOPES)) {
    for (const scope of scopes) {
      const hit = match(rules, scope);
      if (hit?.foreground) {
        vars.push(`--td-s-${cls}: ${hit.foreground};`);
        if (cls === 'com' && hit.fontStyle?.includes('italic')) vars.push('--td-s-com-style: italic;');
        break;
      }
    }
  }
  return vars.join(' ');
}

/** The rule whose selector matches `scope` most specifically (later rules win ties). */
function match(rules: Rule[], scope: string): { foreground?: string; fontStyle?: string } | undefined {
  let best: Rule | undefined;
  let bestLen = -1;
  for (const r of rules) {
    if (!r.settings?.foreground) continue;
    const sels = Array.isArray(r.scope) ? r.scope : (r.scope ?? '').split(',');
    for (let sel of sels) {
      sel = sel.trim();
      // descendant selectors ("meta.x string") need context we don't have
      if (!sel || sel.includes(' ')) continue;
      if ((scope === sel || scope.startsWith(sel + '.')) && sel.length >= bestLen) {
        best = r;
        bestLen = sel.length;
      }
    }
  }
  return best?.settings;
}

function userRules(): Rule[] {
  const custom = vscode.workspace.getConfiguration('editor').get<{ textMateRules?: Rule[] }>('tokenColorCustomizations');
  return custom?.textMateRules ?? [];
}

function loadThemeRules(): Rule[] {
  const id = vscode.workspace.getConfiguration('workbench').get<string>('colorTheme');
  for (const ext of vscode.extensions.all) {
    const themes = ext.packageJSON?.contributes?.themes as { id?: string; label?: string; path: string }[] | undefined;
    const t = themes?.find((t) => t.id === id || t.label === id);
    if (t) {
      try {
        return readTheme(path.join(ext.extensionPath, t.path), 0);
      } catch {
        return [];
      }
    }
  }
  return [];
}

function readTheme(file: string, depth: number): Rule[] {
  if (depth > 5 || !file.endsWith('.json')) return [];
  const json = parseJsonc(fs.readFileSync(file, 'utf8')) as { include?: string; tokenColors?: Rule[] | string };
  const base = json.include ? readTheme(path.join(path.dirname(file), json.include), depth + 1) : [];
  const own = Array.isArray(json.tokenColors) ? json.tokenColors : [];
  return [...base, ...own];
}

/** JSON with comments and trailing commas, as theme files are written. */
export function parseJsonc(text: string): unknown {
  let out = '';
  let i = 0;
  while (i < text.length) {
    const c = text[i];
    if (c === '"') {
      let j = i + 1;
      while (j < text.length && text[j] !== '"') j += text[j] === '\\' ? 2 : 1;
      out += text.slice(i, j + 1);
      i = j + 1;
    } else if (c === '/' && text[i + 1] === '/') {
      while (i < text.length && text[i] !== '\n') i++;
    } else if (c === '/' && text[i + 1] === '*') {
      i = text.indexOf('*/', i + 2);
      i = i < 0 ? text.length : i + 2;
    } else {
      out += c;
      i++;
    }
  }
  return JSON.parse(out.replace(/,(\s*[}\]])/g, '$1'));
}
