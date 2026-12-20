#!/usr/bin/env python3
"""Import data from an upstream NatroMacro (AutoHotkey) checkout.

Usage: python3 -I tools/import_upstream.py /path/to/NatroMacro

* every bitmap defined in nm_image_assets/**/bitmaps.ahk and lib/Walk.ahk
  (Gdip_BitmapFromBase64 and solid Gdip_CreateBitmap+GraphicsClear fills)
  is written to assets/bitmaps/<key>.png, where <key> is the AHK map path
  joined with dots, e.g. bitmaps["hive"]["day"] -> hive.day.png
* paths/*.ahk and patterns/*.ahk are copied verbatim to paths/ and patterns/
  (they are executed by the built-in AHK-subset interpreter)
"""
import base64, os, re, shutil, struct, sys, zlib

SRC = sys.argv[1]
DST = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
OUT = os.path.join(DST, "assets", "bitmaps")

key_re = r'((?:[A-Za-z_][A-Za-z0-9_]*)(?:\[(?:"[^"]*"|\d+)\])*)'
b64_re = re.compile(key_re + r'\s*:=\s*Gdip_BitmapFromBase64\("([^"]+)"\)')
create_re = re.compile(key_re + r'\s*:=\s*Gdip_CreateBitmap\(\s*(\d+)\s*,\s*(\d+)\s*\)')
clear_re = re.compile(r'Gdip_GraphicsClear\(\s*\w+\s*,\s*(0x[0-9A-Fa-f]+)\s*\)')

def norm_key(k):
    root = k.split("[", 1)[0]
    parts = re.findall(r'\[("([^"]*)"|(\d+))\]', k)
    segs = [] if root == "bitmaps" else [root]
    for _, s, n in parts:
        segs.append(s if s else n)
    return ".".join(segs).replace("/", "_").replace(" ", "_")

def solid_png(w, h, argb):
    a, r, g, b = (argb >> 24) & 255, (argb >> 16) & 255, (argb >> 8) & 255, argb & 255
    row = b"\x00" + bytes([r, g, b, a]) * w
    raw = row * h
    def chunk(t, d):
        c = struct.pack(">I", len(d)) + t + d
        return c + struct.pack(">I", zlib.crc32(t + d) & 0xffffffff)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b""))

def write(key, data):
    p = os.path.join(OUT, key + ".png")
    with open(p, "wb") as f:
        f.write(data)

def process(path, prefix=""):
    text = open(path, encoding="utf-8-sig", errors="replace").read()
    n = 0
    for m in b64_re.finditer(text):
        write(prefix + norm_key(m.group(1)), base64.b64decode(m.group(2)))
        n += 1
    lines = text.splitlines()
    for i, line in enumerate(lines):
        m = create_re.search(line)
        if not m:
            continue
        c = clear_re.search(line) or (i + 1 < len(lines) and clear_re.search(lines[i + 1]))
        if not c:
            continue
        write(prefix + norm_key(m.group(1)), solid_png(int(m.group(2)), int(m.group(3)), int(c.group(1), 16)))
        n += 1
    return n

def main():
    if os.path.isdir(OUT):
        shutil.rmtree(OUT)
    os.makedirs(OUT)
    total = 0
    for root, _, files in os.walk(os.path.join(SRC, "nm_image_assets")):
        for f in files:
            if f == "bitmaps.ahk":
                total += process(os.path.join(root, f))
    total += process(os.path.join(SRC, "lib", "Walk.ahk"))
    # inline images used by the generated walk scripts (nm_PathVars)
    main_src = open(os.path.join(SRC, "submacros", "natro_macro.ahk"), encoding="utf-8-sig").read()
    m = re.search(r'static pBMCannon := Gdip_BitmapFromBase64\("([^"]+)"\)', main_src)
    if m:
        write("pathcannon", base64.b64decode(m.group(1))); total += 1
    m = re.search(r'static pBMR := Gdip_BitmapFromBase64\("([^"]+)"\)', main_src)
    if m:
        write("pathreset", base64.b64decode(m.group(1))); total += 1
    for d in ("paths", "patterns"):
        dst = os.path.join(DST, d)
        os.makedirs(dst, exist_ok=True)
        for f in sorted(os.listdir(os.path.join(SRC, d))):
            if f.endswith(".ahk"):
                shutil.copyfile(os.path.join(SRC, d, f), os.path.join(dst, f))
    print(f"wrote {total} bitmaps")

main()
