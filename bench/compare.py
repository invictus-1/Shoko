"""Packs and unpacks every kind of file from kinds.py with several packers: size, time to pack, time to unpack. Everything unpacked is compared
with the original, byte for byte. Only on a quiet PC are the times worth anything; the sizes always are.

    python bench/compare.py <folder of kinds.py> <empty folder to work in> [--only code,photos] [--with "Shoko 7z,7-Zip 9"] [--rounds 2]
"""
import argparse, hashlib, json, os, pathlib, subprocess, sys, time
HERE = pathlib.Path(__file__).resolve().parent
SHOKO = HERE.parent / 'target/release/shoko.exe'
SEVEN = pathlib.Path(r'C:\Program Files\NVIDIA Corporation\NVIDIA App\7z.exe')        # a 64-bit 7-Zip 26.01, only used, never changed
QUIET = 0x08000000; LIMIT = 300; LOW = 0


def shoko(how, end, *more): return end, lambda a, d: [SHOKO, how, '--quiet', *more, a, d], lambda a, o: [SHOKO, 'extract', a, '--to', o, '--direct', '--quiet']
def seven(end, *more): return end, lambda a, d: [SEVEN, 'a', '-bso0', '-bsp0', *more, a, d], lambda a, o: [SEVEN, 'x', '-y', '-bso0', '-bsp0', f'-o{o}', a]


TRIAL = HERE / 'format-trial/target/release/format-trial.exe'
TOOLS = {
    'Shoko zip': shoko('zip', '.zip'), 'Shoko fast': shoko('fast', '.tar.zst'), 'Shoko fast 19': shoko('fast', '.tar.zst', '--level', '19'), 'Shoko 7z': shoko('7z', '.7z'),
    '7-Zip zip': seven('.zip', '-tzip'), '7-Zip': seven('.7z', '-t7z'), '7-Zip 9': seven('.7z', '-t7z', '-mx9'),
    'Ours quick': ('.trial', lambda a, d: [TRIAL, 'a', '2', a, d], lambda a, o: [TRIAL, 'x', a, o]), 'Ours strong': ('.trial', lambda a, d: [TRIAL, 'a', '3', a, d], lambda a, o: [TRIAL, 'x', a, o]),
}


def timed(cmd):
    t = time.perf_counter(); r = subprocess.run([str(c) for c in cmd], capture_output=True, stdin=subprocess.DEVNULL, timeout=LIMIT, creationflags=QUIET | LOW); s = time.perf_counter() - t
    if r.returncode: sys.exit(f'{cmd[0]} ended with {r.returncode}: {(r.stderr or r.stdout).decode("utf-8", "replace")[:300]}')
    return s


def sums(folder): return {str(f.relative_to(folder)): hashlib.blake2b(f.read_bytes()).hexdigest() for f in folder.rglob('*') if f.is_file()}


def root(out, kind):
    """Some put the folder itself into the archive, some only what is in it."""
    return out / kind if (out / kind).is_dir() and len(list(out.iterdir())) == 1 else out


if __name__ == '__main__':
    p = argparse.ArgumentParser(); p.add_argument('kinds', type=pathlib.Path); p.add_argument('work', type=pathlib.Path); p.add_argument('--only'); p.add_argument('--with', dest='tools'); p.add_argument('--rounds', type=int, default=1); p.add_argument('--low', action='store_true', help='lets everything else on the PC go first; then only the sizes count'); a = p.parse_args()
    if a.low: LOW = 0x40
    a.work.mkdir(parents=True, exist_ok=True)
    if any(a.work.iterdir()): sys.exit(f'{a.work} is not empty')
    kinds = a.only.split(',') if a.only else sorted(d.name for d in a.kinds.iterdir() if d.is_dir()); tools = a.tools.split(',') if a.tools else list(TOOLS); rows = []
    print(f'{"kind":10} {"packer":14} {"size":>8} {"pack":>8} {"unpack":>8}', flush=True)
    for kind in kinds:
        d = (a.kinds / kind).resolve(); want = sums(d); whole = sum(f.stat().st_size for f in d.rglob('*') if f.is_file())        # reading it all also warms the cache alike for all
        for name in tools:
            end, make, take = TOOLS[name]; pack, unpack = [], []
            for n in range(a.rounds):
                f = a.work.resolve() / f'{kind} {name} {n}{end}'; out = a.work.resolve() / f'{kind} {name} {n} out'
                pack.append(timed(make(f, d))); unpack.append(timed(take(f, out)))
                if sums(root(out, kind)) != want: sys.exit(f'{name} did not give {kind} back as it was')
            rows.append(dict(kind=kind, packer=name, whole=whole, size=f.stat().st_size, pack=min(pack), unpack=min(unpack)))
            print(f'{kind:10} {name:14} {100 * rows[-1]["size"] / whole:7.1f}% {min(pack):7.2f}s {min(unpack):7.2f}s', flush=True)
    (a.work / 'results.json').write_text(json.dumps(rows, indent=1), 'utf-8')
