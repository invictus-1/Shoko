"""Makes one folder for each kind of file that matters, to compare archive formats on. The same every time (fixed seeds).

    python bench/kinds.py <folder> [megabytes for each kind]

Made up, or public things every Windows PC has: Windows' own wallpapers and system files, and open source code that cargo fetched.
Nothing personal goes in, and nothing leaves the PC.
"""
import concurrent.futures as cf, io, json, math, os, pathlib, random, shutil, struct, sys, time, wave, zipfile
import numpy as np
from PIL import Image

WEB = pathlib.Path(r'C:\Windows\Web'); SYS = pathlib.Path(r'C:\Windows\System32'); CRATES = pathlib.Path.home() / '.cargo/registry/src'
CODE = {'.rs', '.c', '.h', '.cpp', '.hpp', '.toml', '.md', '.json', '.js', '.ts', '.py', '.txt', '.html', '.css', '.yml'}


def pictures():
    """Windows' own wallpapers, large ones, always in the same order."""
    return sorted((p for p in WEB.rglob('*') if p.suffix.lower() in ('.jpg', '.jpeg', '.png') and p.stat().st_size > 150_000), key=str)


def crop(rng, side_w, side_h):
    im = Image.open(rng.choice(pictures())).convert('RGB')
    grow = max(side_w / im.width, side_h / im.height, 1)
    if grow > 1: im = im.resize((math.ceil(im.width * grow), math.ceil(im.height * grow)), Image.LANCZOS)
    x, y = rng.randint(0, im.width - side_w), rng.randint(0, im.height - side_h)
    return im.crop((x, y, x + side_w, y + side_h))


def grain(im, seed, much):
    a = np.asarray(im, np.int16); n = np.random.default_rng(seed).normal(0, much, a.shape)
    return Image.fromarray(np.clip(a + n, 0, 255).astype(np.uint8))


def fill(to, want, make):
    """Calls make(i) for name and content until the folder holds enough."""
    have = i = 0
    while have < want:
        name, data = make(i); f = to / name; f.parent.mkdir(parents=True, exist_ok=True); f.write_bytes(data); have += len(data); i += 1


def code(to, want):
    have = 0
    for crate in sorted(CRATES.glob('*/*'), key=lambda p: p.name):
        for f in sorted(crate.rglob('*')):
            if f.suffix.lower() in CODE and f.is_file() and f.stat().st_size < 2_000_000:
                d = to / crate.name / f.relative_to(crate)
                if len(str(d)) > 240: continue
                d.parent.mkdir(parents=True, exist_ok=True); shutil.copyfile(f, d); have += d.stat().st_size
        if have >= want: return


def tables(to, want):
    rng = random.Random(1); names = [''.join(rng.choices('abcdefghijklmnoprstuvw', k=rng.randint(4, 9))) for _ in range(3000)]
    def make(i):
        t = 1_700_000_000 + i * 90_000; rows = []
        if i % 3 == 0:
            rows.append('id,time,name,city,amount,rate,active')
            for n in range(60_000):
                t += rng.randint(1, 40); rows.append(f'{i * 60_000 + n},{t},{rng.choice(names)},{rng.choice(names[:200])},{rng.gauss(120, 45):.2f},{rng.random():.4f},{rng.random() < .8}')
            return f'table {i}.csv', '\n'.join(rows).encode()
        if i % 3 == 1:
            for n in range(30_000):
                t += rng.randint(1, 9); rows.append(json.dumps({'ts': t, 'level': rng.choice(['info', 'info', 'info', 'warn', 'error']), 'module': rng.choice(names[:60]), 'user': rng.randint(1, 5000), 'ms': round(rng.expovariate(.05), 2), 'msg': ' '.join(rng.choices(names, k=5))}))
            return f'log {i}.jsonl', '\n'.join(rows).encode()
        # A table of numbers as programs keep it: a fixed length for each row.
        g = np.random.default_rng(i); n = 100_000; a = np.zeros(n, dtype=[('id', '<u4'), ('t', '<u8'), ('x', '<f4'), ('y', '<f4'), ('kind', 'u1'), ('n', '<u2')])
        a['id'] = np.arange(n); a['t'] = t + np.cumsum(g.integers(1, 50, n)); a['x'] = np.cumsum(g.normal(0, .1, n)); a['y'] = np.cumsum(g.normal(0, .1, n)); a['kind'] = g.integers(0, 9, n); a['n'] = g.poisson(30, n)
        return f'records {i}.bin', a.tobytes()
    fill(to, want, make)


def photos(to, want):
    rng = random.Random(2); real = [p for p in pictures() if p.suffix.lower() != '.png']
    def make(i):
        if i < len(real): return f'real {i}.jpg', real[i].read_bytes()
        out = io.BytesIO(); grain(crop(rng, 3000, 2000), i, rng.uniform(1, 5)).save(out, 'JPEG', quality=rng.choice([82, 88, 92, 95]), subsampling=rng.choice([0, 2, 2]), progressive=rng.random() < .25)
        return f'photo {i}.jpg', out.getvalue()
    fill(to, want, make)


def textures(to, want):
    rng = random.Random(3)
    def make(i):
        out = io.BytesIO(); kind = i % 6; side = rng.choice([1024, 2048]); im = crop(rng, side, side)
        if kind == 5:        # a normal map, from the picture's brightness as height
            h = np.asarray(im.convert('L'), np.float32); gy, gx = np.gradient(h); z = np.full_like(h, 16); k = np.sqrt(gx * gx + gy * gy + z * z)
            im = Image.fromarray(((np.dstack((-gx / k, -gy / k, z / k)) * .5 + .5) * 255).astype(np.uint8))
        if kind == 4: im.save(out, 'TGA'); return f'raw {i}.tga', out.getvalue()
        # With all its smaller steps behind it, as games keep them.
        px = 'DXT1' if kind in (0, 1, 5) else 'DXT5'; body = b''; head = b''
        im = im.convert('RGBA'); im.putalpha(im.convert('L'))
        while im.width >= 4:
            o = io.BytesIO(); im.save(o, 'DDS', pixel_format=px); head = head or o.getvalue()[:128]; body += o.getvalue()[128:]; im = im.resize((im.width // 2, im.height // 2), Image.BOX)
        return f'texture {i}.dds', head + body
    fill(to, want, make)


def shapes(to, want):
    """3D things: points, normals and places on the picture as decimals, and which points make a triangle."""
    def make(i):
        g = np.random.default_rng(1000 + i); n = 300; u, v = np.meshgrid(np.linspace(0, 1, n), np.linspace(0, 1, n)); h = sum(g.normal() / f * np.sin(f * 6 * u + g.random() * 6) * np.cos(f * 5 * v + g.random() * 6) for f in range(1, 12)) + g.normal(0, .002, (n, n))
        gy, gx = np.gradient(h, 1 / n); k = np.sqrt(gx * gx + gy * gy + 1)
        verts = np.dstack((u * 10, v * 10, h, -gx / k, -gy / k, 1 / k, u, v)).astype('<f4').reshape(-1, 8)
        a = (np.arange(n - 1)[:, None] * n + np.arange(n - 1)).ravel(); idx = np.stack((a, a + 1, a + n, a + 1, a + n + 1, a + n), 1).astype('<u4')
        return f'shape {i}.mesh', struct.pack('<4sII', b'MESH', len(verts), idx.size) + verts.tobytes() + idx.tobytes()
    fill(to, want, make)


def sound(to, want):
    def make(i):
        g = np.random.default_rng(2000 + i); rate = 48000; secs = 25; t = np.arange(rate * secs) / rate; left = np.zeros_like(t); right = np.zeros_like(t); scale = [220 * 2 ** (s / 12) for s in (0, 2, 3, 5, 7, 8, 10, 12, 15)]
        for beat in np.arange(0, secs - 2, .25):
            for _ in range(g.integers(1, 4)):
                f = scale[g.integers(len(scale))] * g.choice([.5, 1, 2]); s = int(beat * rate); d = t[:rate * 2]; tone = sum(np.sin(2 * np.pi * f * h * d + g.random() * 6) / h ** 1.6 for h in range(1, 8)) * np.exp(-d * g.uniform(1.5, 5)) * g.uniform(.03, .1); p = g.random()
                left[s:s + len(d)] += tone * p; right[s:s + len(d)] += tone * (1 - p)
        both = np.stack((left, right), 1) + g.normal(0, .0008, (len(t), 2)); both = np.clip(both, -1, 1); o = io.BytesIO()
        with wave.open(o, 'wb') as w:
            w.setnchannels(2); w.setframerate(rate)
            if i % 3: w.setsampwidth(2); w.writeframes((both * 32000).astype('<i2').tobytes())
            else: w.setsampwidth(3); w.writeframes((both * 8_000_000).astype('<i4').view(np.uint8).reshape(-1, 4)[:, :3].tobytes())
        return f'sound {i}.wav', o.getvalue()
    fill(to, want, make)


def programs(to, want):
    have = 0
    for f in sorted(SYS.glob('*.dll'), key=lambda p: p.name.lower()):
        try: n = f.stat().st_size
        except OSError: continue
        if not 300_000 < n < 12_000_000: continue
        try: shutil.copyfile(f, to / f.name)
        except OSError: continue
        have += n
        if have >= want: return


def documents(to, want):
    """Files that are zips inside, as Word and others write them, and pictures of screens."""
    rng = random.Random(4); words = [''.join(rng.choices('aeiounrstlmdkpbg', k=rng.randint(2, 10))) for _ in range(9000)]
    def make(i):
        o = io.BytesIO()
        if i % 4 == 3:
            a = np.full((1400, 2200, 3), rng.randint(225, 255), np.uint8)
            for _ in range(900):
                x, y, w, h = rng.randint(0, 2100), rng.randint(0, 1380), rng.randint(3, 90), rng.randint(2, 18); a[y:y + h, x:x + w] = [rng.randint(0, 255)] * 3
            im = Image.fromarray(a); im.paste(crop(rng, 700, 500), (rng.randint(0, 1400), rng.randint(0, 800))); im.save(o, 'PNG'); return f'screen {i}.png', o.getvalue()
        xml = ''.join(f'<w:p><w:pPr><w:pStyle w:val="Normal"/></w:pPr><w:r><w:rPr><w:sz w:val="22"/></w:rPr><w:t>{" ".join(rng.choices(words, k=rng.randint(20, 90)))}.</w:t></w:r></w:p>' for _ in range(rng.randint(500, 3000)))
        with zipfile.ZipFile(o, 'w', zipfile.ZIP_DEFLATED, compresslevel=rng.choice([6, 6, 9])) as z:
            z.writestr('word/document.xml', '<?xml version="1.0"?><w:document>' + xml + '</w:document>')
            for n in range(rng.randint(0, 2)):
                p = io.BytesIO(); grain(crop(rng, 1200, 800), i * 9 + n, 2).save(p, 'JPEG', quality=88); z.writestr(zipfile.ZipInfo(f'word/media/image{n}.jpeg'), p.getvalue())
        return f'document {i}.docx', o.getvalue()
    fill(to, want, make)


def copies(to, want):
    """A folder with older states of the same work in it: whole copies, and copies with small changes."""
    rng = random.Random(5); g = np.random.default_rng(5); base = []
    for f in sorted(SYS.glob('*.dll'), key=lambda p: p.name.lower(), reverse=True):
        if 500_000 < f.stat().st_size < 5_000_000 and sum(len(b) for _, b in base) < want / 5: base.append((f.name, f.read_bytes()))
    for state in range(5):
        for name, data in base:
            if state and rng.random() < .4:
                d = bytearray(data)
                for _ in range(rng.randint(1, 6)): at = rng.randrange(len(d)); d[at:at + rng.randint(0, 300)] = g.integers(0, 256, rng.randint(1, 900), np.uint8).tobytes()
                data = bytes(d)
            f = to / f'state {state}' / name; f.parent.mkdir(exist_ok=True); f.write_bytes(data)


KINDS = [code, tables, photos, textures, shapes, sound, programs, documents, copies]


def one(name, root, mb):
    t = time.time(); to = pathlib.Path(root) / name; to.mkdir(parents=True); globals()[name](to, mb * 1_000_000)
    fs = [f for f in to.rglob('*') if f.is_file()]; return f'{name:10} {sum(f.stat().st_size for f in fs) / 1e6:7.1f} MB  {len(fs):6} files  {time.time() - t:5.1f} s'


if __name__ == '__main__':
    root = pathlib.Path(sys.argv[1]); mb = int(sys.argv[2]) if len(sys.argv) > 2 else 100
    if root.exists() and any(root.iterdir()): sys.exit(f'{root} is not empty')
    with cf.ProcessPoolExecutor(6) as pool:
        for job in cf.as_completed([pool.submit(one, k.__name__, str(root), mb) for k in KINDS]): print(job.result(), flush=True)
