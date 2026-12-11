"""Compares the lines tree-diff shows as moved with git's --color-moved (on `git show -w`).
usage: cargo build --release --example movescan
       python3 scripts/move_oracle.py <repo> target/release/examples/movescan <rev>...
       DETAIL=1 N=40 python3 scripts/move_oracle.py ... <rev>   # list the lines that differ"""
import re, subprocess, sys, collections
repo, scan, revs = sys.argv[1], sys.argv[2], sys.argv[3:]
ESC = re.compile(r'\x1b\[[0-9;]*m')

def git_moved(rev):
    # moved lines get the moved colours (magenta/cyan/etc), plain del/add get red/green
    cfg = ['-c', 'color.diff.oldMoved=blue', '-c', 'color.diff.newMoved=yellow',
           '-c', 'color.diff.oldMovedAlternative=blue', '-c', 'color.diff.newMovedAlternative=yellow',
           '-c', 'color.diff.old=red', '-c', 'color.diff.new=green']
    out = subprocess.run(['git', '-C', repo] + cfg + ['show', '--first-parent', '-M', '-w', '--format=', '--color=always',
        '--color-moved=blocks', '--color-moved-ws=ignore-all-space', rev], capture_output=True).stdout.decode('utf8', 'replace')
    moved, removed, added = set(), 0, 0
    old = new = None; ol = nl = 0; header = False
    for raw in out.split('\n'):
        line = ESC.sub('', raw)
        if line.startswith('diff --git'):
            header = True; continue
        if line.startswith('@@'):
            header = False
        if header and line.startswith('--- '):
            old = None if line[4:] == '/dev/null' else line[6:]
            continue
        if header and line.startswith('+++ '):
            new = None if line[4:] == '/dev/null' else line[6:]
            continue
        m = re.match(r'@@ -(\d+)(?:,\d+)? \+(\d+)', line)
        if m:
            ol, nl = int(m.group(1)), int(m.group(2)); continue
        if not line: continue
        c = line[0]
        if c == '-':
            removed += 1
            if '\x1b[34m' in raw: moved.add(('old', old, ol))
            ol += 1
        elif c == '+':
            added += 1
            if '\x1b[33m' in raw: moved.add(('new', new, nl))
            nl += 1
        elif c == ' ':
            ol += 1; nl += 1
    return moved, removed, added

res = subprocess.run([scan, repo] + revs, capture_output=True).stdout.decode()
ours = collections.defaultdict(set); times = {}
cur = None
for l in res.split('\n'):
    if l.startswith('T '):
        _, cur, ms = l.split(' '); times[cur] = int(ms)
    elif l.startswith('M '):
        _, side, rest = l.split(' ', 2)
        f, n = rest.rsplit(' ', 1)
        ours[cur].add((side, f, int(n)))
tot_g = tot_hit = tot_extra = 0
for r in revs:
    g, rem, add = git_moved(r)
    o = ours[r]
    hit = len(g & o)
    tot_g += len(g); tot_hit += hit; tot_extra += len(o - g)
    print(f"{r[:10]} {times.get(r,0):>6}ms  -{rem:<5} +{add:<5} git-moved {len(g):>5}  found {hit:>5} ({100*hit/max(1,len(g)):3.0f}%)  ours-only {len(o-g):>5}")
print(f"TOTAL git-moved {tot_g} found {tot_hit} ({100*tot_hit/max(1,tot_g):.0f}%) ours-only {tot_extra}")

import os
if os.environ.get('DETAIL'):
    def text(side, f, n):
        rev = revs[0] + ('^' if side == 'old' else '')
        key = (rev, f)
        if key not in cache:
            cache[key] = subprocess.run(['git','-C',repo,'show',f'{rev}:{f}'],capture_output=True).stdout.decode('utf8','replace').split('\n')
        ls = cache[key]
        return ls[n-1] if 0 < n <= len(ls) else '?'
    cache = {}
    g, _, _ = git_moved(revs[0]); o = ours[revs[0]]
    def show(title, s):
        print('==', title, len(s))
        for side, f, n in sorted(s, key=lambda x: (x[0], x[1] or '', x[2]))[:int(os.environ.get('N','60'))]:
            print(f'{side} {f}:{n}: {text(side,f,n)[:110]}')
    show('missed', g - o); show('ours-only', o - g)
