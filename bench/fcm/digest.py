"""Hash of a load's outputs: PNG files count only their image (header and
pixels), since Blender and GIMP write times and dates in their metadata;
every other file counts whole. python3 digest.py DIR"""
import hashlib, os, struct, sys, zlib


def png_image(data):
    header, pixels, rest = b"", b"", data[8:]
    while rest:
        size = struct.unpack(">I", rest[:4])[0]
        kind, body = rest[4:8], rest[8:8 + size]
        if kind == b"IHDR":
            header = body
        elif kind == b"IDAT":
            pixels += body
        rest = rest[12 + size:]
    return header + zlib.decompress(pixels)


total = hashlib.sha256()
for root, _, names in sorted(os.walk(sys.argv[1])):
    for name in sorted(names):
        path = os.path.join(root, name)
        data = open(path, "rb").read()
        if data.startswith(b"\x89PNG\r\n\x1a\n"):
            data = png_image(data)
        total.update(os.path.relpath(path, sys.argv[1]).encode() + b"\0" + hashlib.sha256(data).digest())
print(total.hexdigest()[:16])
