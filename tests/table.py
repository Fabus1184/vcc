#!/usr/bin/env python3
"""Builds the programs in the README's table through the model and updates the table.

    tests/table.py                        everything, as often as the table says
    tests/table.py lisp chess -n 4        only these, four builds each
    tests/table.py --model claude-haiku-5-5 --try    leave the README alone

Every cost goes to costs.csv, so that `tests/table.py --costs` can add them up.
"""
import argparse, collections, concurrent.futures, csv, datetime, hashlib, io, json, pathlib, re, subprocess, sys, tarfile, urllib.request, zipfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
TESTS, OUT, README, COSTS = ROOT / 'tests', ROOT / 'target/table', ROOT / 'README.md', ROOT / 'costs.csv'
# Sources that are not ours: address, folder in the archive, hash over the files used.
BIG = {
    'cJSON': ('https://github.com/DaveGamble/cJSON/archive/refs/tags/v1.7.18.tar.gz', r'[^/]+/(cJSON\.[ch])', '21a3f4fc9ca410611885a6c54041b1277e76ac27a4e8c9fb251153ad7dcaba28'),
    'zlib': ('https://github.com/madler/zlib/archive/refs/tags/v1.2.11.tar.gz', r'[^/]+/([^/]+\.[ch])', '66e1ffa48ddb42f2a53a0b7cdb6b257837e7f8613a783a600e0e7c981be2ba38'),
    'chibicc': ('https://github.com/rui314/chibicc/archive/90d1f7f199cc55b13c7fdb5839d1409806633fdb.tar.gz', r'[^/]+/((?:include/|test/)?[^/]+\.[ch])', '96612c02bdcb1a9d2d672b3cbb3523112f999ed56af889a1b51a321455c38abf'),
    'Doom': ('https://github.com/ozkl/doomgeneric/archive/e257a09527062bfb986b6e5e0780839b6cbd5b71.tar.gz', r'[^/]+/doomgeneric/(?!doomgeneric_|.*(?:allegro|sdl).*\.c|gusconf\.c|mus2mid\.c|icon\.c)([^/]+\.[ch])', '7b0c36c4b7040e23e42acd7ca1605c3a3bf5a6d9d0e858ac55b5932054651440'),
    'Lua': ('https://www.lua.org/ftp/lua-5.4.9.tar.gz', r'[^/]+/src/(?!luac\.c)([^/]+\.[ch])', 'e40bfbe8e4be43ba8e8273f1cfb0fabd7caa94bfdbdbb247030201671a50bdd6'),
}


# Free levels, pictures and sounds for Doom: address, file in the archive, its hash.
FREEDOOM = ('https://github.com/freedoom/freedoom/releases/download/v0.13.0/freedoom-0.13.0.zip', 'freedoom-0.13.0/freedoom1.wad', '7323bcc168c5a45ff10749b339960e98314740a734c30d4b9f3337001f9e703d')


def freedoom():
    url, name, sha = FREEDOOM
    file = OUT / 'src/freedoom1.wad'
    if not file.exists():
        print('fetching', url)
        with urllib.request.urlopen(url, timeout=60) as r, zipfile.ZipFile(io.BytesIO(r.read())) as z:
            file.write_bytes(z.read(name))
    if hashlib.sha256(file.read_bytes()).hexdigest() != sha:
        sys.exit(f'{file} is not the one this script knows')
    return file


def digest(folder):
    h = hashlib.sha256()
    for f in sorted(folder.rglob('*.[ch]')):
        h.update(str(f.relative_to(folder)).encode() + b'\0' + f.read_bytes())
    return h.hexdigest()


def fetch(name):
    url, wanted, sha = BIG[name]
    folder = OUT / 'src' / name
    if not folder.exists():
        print('fetching', url)
        with urllib.request.urlopen(url, timeout=60) as r, tarfile.open(fileobj=io.BytesIO(r.read())) as tar:
            folder.mkdir(parents=True)
            for m in tar:
                if m.isfile() and (found := re.fullmatch(wanted, m.name)):
                    (folder / found[1]).parent.mkdir(parents=True, exist_ok=True)
                    (folder / found[1]).write_bytes(tar.extractfile(m).read())
    if digest(folder) != sha:
        sys.exit(f'{folder} is not the {name} this script knows')
    return folder


def run(program, *args, folder=TESTS):
    """Exit code and output in a sandbox: no network, no home, no API key."""
    try:
        r = subprocess.run(['timeout', '20', 'prlimit', '--as=2000000000', '--cpu=10', '--fsize=10000000', '--core=0',
                            'bwrap', '--clearenv', '--unshare-all', '--die-with-parent', '--ro-bind', '/usr', '/usr', '--symlink', 'usr/lib', '/lib',
                            '--symlink', 'usr/lib64', '/lib64', '--tmpfs', '/tmp', '--ro-bind', folder, '/tests', '--chdir', '/tests',
                            '--ro-bind', program, '/prog', '/prog', *args], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=30)
        return r.returncode, r.stdout
    except subprocess.TimeoutExpired:
        return None, b''


def compiles_alike(program, src):
    """A compiler: it must write the same assembly as when gcc builds it, for its tests and for itself."""
    reference = OUT / 'chibicc.gcc'
    subprocess.run(['gcc', '-w', '-o', reference, *sorted(src.glob('*.c'))], check=True)
    files = sorted(src.glob('*.c')) + sorted(src.glob('test/*.c'))
    with concurrent.futures.ThreadPoolExecutor(4) as pool:
        output = lambda f: [run(p, '-S', '-o', '-', '-Iinclude', '-Itest', str(f.relative_to(src)), folder=src) for p in (reference, program)]
        # One of them contains the time, and between the two runs a new second may begin.
        same = lambda f: any(a == b and a[0] == 0 for a, b in (output(f) for _ in range(3)))
        return all(pool.map(same, files))


def job(name):
    """What to compile, and whether the result is right."""
    if name == 'cJSON':
        src = fetch(name)
        want = (TESTS / 'cjson/main.expected').read_bytes()
        return [src / 'cJSON.c', TESTS / 'cjson/main.c', f'-I{src}', '-lm'], lambda p: run(p) == (0, want)
    if name == 'zlib':
        src = fetch(name)
        want = (TESTS / 'zlib/main.expected').read_bytes()
        return [*sorted(src.glob('*.c')), TESTS / 'zlib/main.c', f'-I{src}', '-DHAVE_UNISTD_H'], lambda p: run(p) == (0, want)
    if name == 'chibicc':
        src = fetch(name)
        return sorted(src.glob('*.c')), lambda p: compiles_alike(p, src)
    if name == 'Doom':
        src, wad = fetch(name), freedoom()
        want = (TESTS / 'doom/main.expected').read_bytes()
        flags = [f'-I{src}', '-DNORMALUNIX', '-DLINUX', '-D_DEFAULT_SOURCE', '-lm']
        seen = lambda p: b''.join(l for l in run(p, '-iwad', wad.name, folder=wad.parent)[1].splitlines(True) if l[:1].isdigit())
        return [*sorted(src.glob('*.c')), TESTS / 'doom/main.c', *flags], lambda p: seen(p) == want
    if name == 'Lua':
        scripts = sorted((TESTS / 'lua').glob('*.lua'))
        return [*sorted(fetch(name).glob('*.c')), '-lm'], lambda p: all(run(p, s.name, folder=TESTS / 'lua')[1] == s.with_suffix('.expected').read_bytes() for s in scripts)
    t = TESTS / name
    read = lambda end, default: t.with_suffix(end).read_text().split() if t.with_suffix(end).exists() else default
    want = int(read('.exit', ['0'])[0]), t.with_suffix('.expected').read_bytes()
    return [t.with_suffix('.c'), *read('.flags', [])], lambda p: run(p) == want


def build(name, i, o):
    level = ['-O0', '-O2'][i % 2]
    files, right = job(name)
    out = OUT / o.model.replace('/', '_') / f'{name}.{i}'
    out.parent.mkdir(parents=True, exist_ok=True)
    out.unlink(missing_ok=True)
    r = subprocess.run([ROOT / 'target/release/vcc', *files, '-o', out, level, '--model', o.model, '--json', *o.vcc], capture_output=True, text=True, cwd=ROOT)
    if r.stderr:  # with VCC_LOG
        out.with_suffix(f'.{i}.log').write_text(r.stderr)
    try:
        j = json.loads(r.stdout)
    except ValueError:
        sys.exit(r.stdout + r.stderr)
    errors = ' '.join(str(e) for e in j['errors'])
    # No answer from the API says nothing about the model.
    result = 'right' if j['ok'] and right(out) else 'lost' if re.search(r'HTTP \d|could not reach|could not read the reply|_API_KEY', errors) else 'wrong'
    out.with_suffix(f'.{i}.json').write_text(json.dumps(j))
    if 'cost' in j:
        with open(COSTS, 'a', newline='') as f:
            csv.writer(f).writerow([datetime.datetime.now().isoformat(' ', 'seconds'), o.model, name, level, j['calls'], j['tokens_in'], j['tokens_out'], f"{j['cost']:.6f}", result])
    print(f"{name} {level} {result}  ${j.get('cost', 0):.5f}  {j.get('seconds', 0):.0f} s  {errors[:200]}", flush=True)
    return name, result, j


def costs():
    total = collections.Counter()
    for row in csv.reader(open(COSTS)) if COSTS.exists() else []:
        total[row[1]] += float(row[7])
    for model, c in total.items():
        print(f'{model}: ${c:.4f} so far')


def money(c):
    return f'${c:.5f}' if c < .001 else f'${c:.4f}' if c < .01 else f'${c:.3f}' if c < .1 else f'${c:.2f}'


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('names', nargs='*')
    p.add_argument('-n', type=int, help='builds of each program')
    p.add_argument('-j', type=int, default=4, help='builds at the same time')
    p.add_argument('--model', default='deepseek/deepseek-v4.1-flash-1214')
    p.add_argument('--try', action='store_true', dest='dry', help='do not change the README')
    p.add_argument('--need', type=int, default=0, metavar='N', help='fail with fewer than N right builds')
    p.add_argument('--costs', action='store_true', help='only show what all builds have cost')
    o, o.vcc = p.parse_known_args()
    if o.costs:
        return costs()
    readme = README.read_text()
    row = re.compile(r'^\| (\[`?(\w+)[^|]*) \| ([\d,]+) \| \d+/(\d+) \|[^|]*\|[^|]*\|([^|\n]*)\|$', re.M)
    rows = {m[2]: m for m in row.finditer(readme)}
    names = o.names or list(rows)
    # Not every small program has a row.
    if unknown := set(names) - set(rows) - {p.stem for p in TESTS.glob('*.c')}:
        sys.exit(f'unknown: {", ".join(unknown)}')
    for name in set(names) & set(BIG):
        fetch(name)
    todo = [(name, i) for name in names for i in range(o.n or (int(rows[name][4]) if name in rows else 1))]
    done = collections.defaultdict(list)
    with concurrent.futures.ThreadPoolExecutor(o.j) as pool:
        for name, result, j in pool.map(lambda t: build(*t, o), todo):
            if result != 'lost':
                done[name].append((result, j))

    def update(m):
        runs = done.get(m[2])
        if not runs:
            return m[0]
        right = sum(r == 'right' for r, _ in runs)
        mean = lambda key: sum(j[key] for _, j in runs) / len(runs)
        s = mean('seconds')
        note = m[5].strip() if right < len(runs) else ''
        return f"| {m[1]} | {len(runs[0][1]['functions']):,} | {right}/{len(runs)} | {money(mean('cost'))} | {f'{s:.0f} s' if s < 100 else f'{s / 60:.0f} min' if s > 300 else f'{s:.0f} s'} | {note + ' ' if note else ''}|"

    new = row.sub(update, README.read_text())
    print('\n'.join(m[0] for m in row.finditer(new) if m[2] in names))
    good = sum(r == 'right' for v in done.values() for r, _ in v)
    print(good, 'of', sum(map(len, done.values())), 'right')
    costs()
    if not o.dry:
        new = re.sub(r'(Every build is one `vcc` call with ).*?(, no cherry-picking)', rf'\1`{o.model}`\2', new)
        README.write_text(new)
    if good < o.need:
        sys.exit(f'only {good} right, {o.need} needed')


main()
