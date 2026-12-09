import { execFile, ChildProcess } from 'child_process';
import * as os from 'os';
import * as path from 'path';
import * as fs from 'fs';
import * as vscode from 'vscode';
import { Comparison, Report, ViewsReport } from './model';

const MAX_BUFFER = 512 * 1024 * 1024;

export function exec(
  cmd: string,
  args: string[],
  cwd: string,
  track?: (p: ChildProcess) => void,
  stdin?: string,
): Promise<string> {
  return new Promise((resolve, reject) => {
    const p = execFile(cmd, args, { cwd, maxBuffer: MAX_BUFFER, env: { ...process.env, NO_COLOR: '1' } }, (err, stdout, stderr) => {
      if (err) {
        const e = err as NodeJS.ErrnoException & { killed?: boolean };
        if (e.code === 'ENOENT') {
          reject(new Error(`'${cmd}' not found. Install tree-diff or set "treeDiff.path".`));
        } else if (e.killed) {
          reject(new CancelledError());
        } else if (/unexpected argument '--(views|unstaged|stdin-path|view-file)'/.test(stderr)) {
          reject(new Error(`The tree-diff binary at '${cmd}' is older than this extension. Reinstall it (\`cargo install --path .\` in the tree-diff repo) or point "treeDiff.path" at a newer build.`));
        } else {
          reject(new Error((stderr || err.message).trim()));
        }
      } else {
        resolve(stdout);
      }
    });
    if (stdin !== undefined) {
      p.stdin?.on('error', () => undefined);
      p.stdin?.end(stdin);
    }
    track?.(p);
  });
}

export class CancelledError extends Error {
  constructor() {
    super('cancelled');
  }
}

/** Resolves the tree-diff binary: the setting, then ~/.cargo/bin, then PATH. */
export function binary(): string {
  const configured = vscode.workspace.getConfiguration('treeDiff').get<string>('path', 'tree-diff');
  if (configured !== 'tree-diff') return configured.replace(/^~(?=$|\/)/, os.homedir());
  const cargo = path.join(os.homedir(), '.cargo', 'bin', process.platform === 'win32' ? 'tree-diff.exe' : 'tree-diff');
  return fs.existsSync(cargo) ? cargo : 'tree-diff';
}

function tuneArgs(): string[] {
  const cfg = vscode.workspace.getConfiguration('treeDiff');
  return ['--min-fragment', String(cfg.get('minFragment', 12)), '--fuzzy', String(cfg.get('fuzzy', 0.65))];
}

export class Runner {
  private current: ChildProcess | undefined;

  constructor(private readonly root: string) {}

  async report(cmp: Comparison): Promise<Report> {
    this.current?.kill();
    // --max-report-lines 0: we show code through VS Code's own diff editor,
    // so skip embedding it in the JSON.
    const args = [...cmp.args, '--json', '--max-report-lines', '0', ...tuneArgs()];
    const out = await exec(binary(), args, this.root, (p) => (this.current = p));
    return JSON.parse(out) as Report;
  }

  /**
   * Side-by-side views for `files` (whole-changeset analysis, so moves from
   * other files are still detected). `buffer` replaces one working-tree file
   * with unsaved editor content.
   */
  async views(cmp: Comparison, files: string[], buffer?: { path: string; text: string }, track?: (p: ChildProcess) => void): Promise<ViewsReport> {
    const args = [...cmp.args, '--views', ...files.flatMap((f) => ['--view-file', f]), ...tuneArgs()];
    if (buffer) args.push('--stdin-path', buffer.path);
    const out = await exec(binary(), args, this.root, track, buffer?.text);
    return JSON.parse(out) as ViewsReport;
  }

  async html(cmp: Comparison): Promise<string> {
    const file = path.join(os.tmpdir(), `tree-diff-${process.pid}-${Date.now()}.html`);
    try {
      await exec(binary(), [...cmp.args, '--html', file, ...tuneArgs()], this.root);
      return await fs.promises.readFile(file, 'utf8');
    } finally {
      fs.promises.rm(file, { force: true }).catch(() => undefined);
    }
  }
}

export async function gitRoot(dir: string): Promise<string | undefined> {
  try {
    return (await exec('git', ['rev-parse', '--show-toplevel'], dir)).trim();
  } catch {
    return undefined;
  }
}
