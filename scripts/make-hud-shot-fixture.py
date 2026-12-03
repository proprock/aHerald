#!/usr/bin/env python3
"""Writes the HUD screenshot fixtures (docs/hud-protocol.md, "Screenshot"; AH-347).

An independent reference of the wire format: aHerald's decoder must read `reply.txt` back into
`frame.pgm`, and the firmware's encoder must produce `reply.txt` byte for byte from `frame.pgm`.

    python3 scripts/make-hud-shot-fixture.py tests/fixtures/hud/shot
"""
import base64
import json
import sys
import zlib
from pathlib import Path

WIDTH, HEIGHT, SHOT_ID = 158, 120, 7
CHUNK_BYTES = 2304
GREYS = (0, 85, 170, 255)


def pixels():
    """Grey levels 0-3, row by row: noise on top, white below with two boxes."""
    seed = 12345
    rows = []
    for y in range(HEIGHT):
        row = []
        for x in range(WIDTH):
            if y < 80:
                seed = (seed * 1103515245 + 12345) & 0x7FFFFFFF
                row.append((seed >> 16) & 3)
            elif 90 <= y < 110 and 20 <= x < 60:
                row.append(0)
            elif 90 <= y < 110 and 100 <= x < 140:
                row.append(1)
            else:
                row.append(3)
        rows.append(row)
    return rows


def pack(rows):
    """Four pixels a byte, the first in the top two bits; padding bits white, as Canvas::clear."""
    stride = (WIDTH + 3) // 4
    out = bytearray(b"\xff" * (stride * HEIGHT))
    for y, row in enumerate(rows):
        for x, level in enumerate(row):
            shift = (3 - x % 4) * 2
            index = y * stride + x // 4
            out[index] = (out[index] & ~(3 << shift)) | (level << shift)
    return bytes(out)


def rle1(data):
    """The canonical encoder: a run of 3 to 129 equal bytes is a run packet, the rest literals."""
    out = bytearray()
    literal = bytearray()

    def flush():
        if literal:
            out.append(len(literal) - 1)
            out.extend(literal)
            literal.clear()

    i = 0
    while i < len(data):
        run = 1
        while i + run < len(data) and run < 129 and data[i + run] == data[i]:
            run += 1
        if run >= 3:
            flush()
            out.append(0x80 + run - 2)
            out.append(data[i])
            i += run
        else:
            literal.append(data[i])
            i += 1
            if len(literal) == 128:
                flush()
    flush()
    return bytes(out)


def frame(obj):
    text = json.dumps(obj, separators=(",", ":"))
    return f"AHUD1 {zlib.crc32(text.encode()):08x} {text}\n"


def main(directory):
    directory = Path(directory)
    directory.mkdir(parents=True, exist_ok=True)
    rows = pixels()
    raw = pack(rows)
    encoded = rle1(raw)
    chunks = [encoded[i : i + CHUNK_BYTES] for i in range(0, len(encoded), CHUNK_BYTES)]
    crc = f"{zlib.crc32(raw):08x}"
    reply = "".join(
        frame(
            {
                "shot": {
                    "id": SHOT_ID,
                    "w": WIDTH,
                    "h": HEIGHT,
                    "enc": "rle1",
                    "crc": crc,
                    "i": i,
                    "n": len(chunks),
                    "d": base64.b64encode(chunk).decode(),
                }
            }
        )
        for i, chunk in enumerate(chunks)
    )
    for line in reply.splitlines(keepends=True):
        assert len(line) <= 4096, len(line)
    (directory / "reply.txt").write_text(reply)
    (directory / "request.txt").write_text(frame({"shot": SHOT_ID}))
    pgm = f"P5\n{WIDTH} {HEIGHT}\n255\n".encode() + bytes(GREYS[v] for row in rows for v in row)
    (directory / "frame.pgm").write_bytes(pgm)
    print(f"{len(raw)} raw bytes, {len(encoded)} encoded, {len(chunks)} chunks, crc {crc}")


if __name__ == "__main__":
    main(sys.argv[1] if len(sys.argv) > 1 else "tests/fixtures/hud/shot")
