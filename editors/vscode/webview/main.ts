// Webview side of the tree-diff diff editor: mounts the shared renderer
// (the Monaco-based editable view, or the plain one if Monaco can't load)
// and relays messages to and from the extension host.

import type * as Monaco from 'monaco-editor';
import { DiffView, EditableDiffView, FileView, HunkAction, Side, mount, moveView } from '../../../packages/diff-view/src/index';

declare function acquireVsCodeApi(): {
  postMessage(m: unknown): void;
  getState(): unknown;
  setState(s: unknown): void;
};

type AmdRequire = {
  (deps: string[], ok: (...mods: unknown[]) => void, err?: (e: unknown) => void): void;
  config(c: unknown): void;
};

const vscode = acquireVsCodeApi();
const app = document.getElementById('app')!;
let view: DiffView | EditableDiffView | undefined;
let options = { lineHeight: 19, tabSize: 4, collapseUnchanged: false, contextLines: 3 };
let state = (vscode.getState() as { target?: unknown; top?: { side: Side; line: number } } | undefined) ?? {};

// ---------------------------------------------------------------- Monaco

let monacoReady: Promise<typeof Monaco | undefined> | undefined;
// Monaco is only loaded when editing is enabled
const loadMonaco = () => (monacoReady ??= new Promise((resolve) => {
  const base = (window as unknown as { MONACO_BASE?: string }).MONACO_BASE;
  const req = (window as unknown as { require?: AmdRequire }).require;
  if (!base || !req) return resolve(undefined);
  // Monaco's worker only serves optional features; it falls back to the main
  // thread when the webview refuses to start it.
  (self as unknown as { MonacoEnvironment: unknown }).MonacoEnvironment = {
    getWorkerUrl: () =>
      `data:text/javascript;charset=utf-8,${encodeURIComponent(`self.MonacoEnvironment={baseUrl:'${base}/../'};importScripts('${base}/base/worker/workerMain.js');`)}`,
  };
  req.config({ paths: { vs: base } });
  req(['vs/editor/editor.main'], () => resolve((window as unknown as { monaco: typeof Monaco }).monaco), () => resolve(undefined));
}));

// ---------------------------------------------------------------- rendering

function message(text: string, cls = '') {
  view?.destroy();
  view = undefined;
  app.innerHTML = '';
  const div = document.createElement('div');
  div.className = `msg ${cls}`;
  div.textContent = text;
  app.appendChild(div);
}

function header(model: FileView, labels?: { old: string; new: string }) {
  if (!labels) return undefined;
  const oldPath = model.old_path ?? '(new file)';
  const newPath = model.new_path ?? '(deleted)';
  return { old: `${oldPath} · ${labels.old}`, new: `${newPath} · ${labels.new}` };
}

const css = (name: string) => getComputedStyle(document.body).getPropertyValue(name).trim();

let rendering = Promise.resolve();

interface RenderMsg {
  view: FileView;
  /** stage / revert buttons for each changed block */
  actions?: HunkAction[];
  /** move diff: the view of the file the code moved out of */
  source?: FileView;
  reveal?: { side: Side; line: number };
  labels?: { old: string; new: string };
  editable?: boolean;
  text?: string;
}

function render(m: RenderMsg): Promise<void> {
  // renders are serialised: mounting Monaco is async
  rendering = rendering.then(async () => {
    let model: FileView | undefined = m.view;
    if (m.source) {
      model = moveView(m.source, m.view);
      if (!model) {
        message('The moved code is no longer in both files.');
        vscode.postMessage({ type: 'unmatched' });
        return;
      }
    }
    if (view && view instanceof EditableDiffView !== !!m.editable) {
      // the editable setting changed: remount with the other renderer
      view.destroy();
      view = undefined;
    }
    if (view) {
      if (view instanceof DiffView) view.setActions(m.actions);
      view.setHeader(header(model, m.labels));
      view.update(model);
      if (m.reveal) view.reveal(m.reveal.side, m.reveal.line);
      return;
    }
    const monaco = m.editable ? await loadMonaco() : undefined;
    app.innerHTML = '';
    document.body.style.setProperty('--td-tab-size', String(options.tabSize));
    const common = {
      lineHeight: options.lineHeight,
      collapseUnchanged: options.collapseUnchanged,
      contextLines: options.contextLines,
      reveal: m.reveal ?? state.top,
      header: header(model, m.labels),
      onOpen: (side: Side, line: number) => vscode.postMessage({ type: 'open', side, line }),
      onNavigate: (target: unknown) => vscode.postMessage({ type: 'navigate', target }),
      onScroll: (top: { side: Side; line: number }) => {
        state = { ...state, top };
        postTop(top);
      },
    };
    if (monaco) {
      view = new EditableDiffView(app, model, {
        ...common,
        monaco,
        text: m.text,
        editable: !!m.editable,
        tabSize: options.tabSize,
        fontFamily: css('--vscode-editor-font-family') || undefined,
        fontSize: parseFloat(css('--vscode-editor-font-size')) || undefined,
        onEdit: (changes) => vscode.postMessage({ type: 'edit', changes }),
        onSave: () => vscode.postMessage({ type: 'save' }),
      });
    } else {
      view = mount(app, model, {
        ...common,
        actions: m.actions,
        onAction: (action, hunk) => vscode.postMessage({ type: 'hunk', action, hunk }),
      });
    }
    view.focus();
    vscode.postMessage({ type: 'mounted', renderer: monaco ? 'monaco' : 'plain' });
  });
  return rendering;
}

let topTimer: ReturnType<typeof setTimeout> | undefined;
function postTop(top: { side: Side; line: number }) {
  clearTimeout(topTimer);
  // called every scroll frame: persist and report once scrolling settles
  topTimer = setTimeout(() => {
    vscode.setState(state);
    vscode.postMessage({ type: 'top', ...top });
  }, 150);
}

window.addEventListener('message', (e: MessageEvent) => {
  const m = e.data;
  switch (m.type) {
    case 'render':
      void render(m);
      break;
    case 'setText':
      void rendering.then(() => {
        if (view instanceof EditableDiffView) view.setText(m.text);
      });
      break;
    case 'reset':
      state = { target: state.target };
      rendering = rendering.then(() => {
        view?.destroy();
        view = undefined;
      });
      break;
    case 'state':
      state = { ...state, target: m.target };
      vscode.setState(state);
      break;
    case 'options': {
      const before = JSON.stringify(options);
      options = { ...options, ...m };
      if (view && before !== JSON.stringify(options)) view.setCollapseUnchanged(options.collapseUnchanged);
      document.body.style.setProperty('--td-tab-size', String(options.tabSize));
      break;
    }
    case 'theme':
      document.body.setAttribute('style', `${m.css} --td-tab-size: ${options.tabSize};`);
      break;
    case 'next':
      view?.next();
      break;
    case 'prev':
      view?.prev();
      break;
    case 'collapse':
      options.collapseUnchanged = m.value;
      view?.setCollapseUnchanged(m.value);
      break;
    case 'reveal':
      view?.reveal(m.side, m.line);
      break;
    case 'empty':
      void rendering.then(() => message(m.message));
      break;
    case 'error':
      void rendering.then(() => message(`tree-diff failed:\n${m.message}`, 'error'));
      break;
  }
});

vscode.postMessage({ type: 'ready' });
