#!/usr/bin/env python3
"""Writes the files of tests/formats, so that none comes from anywhere else.

`valid` files must pass `lunitte inspect`. `corrupted` ones are a valid file
damaged afterwards: cut short, a byte changed, a length that no longer holds.
`malformed` ones were written wrong from the start."""

import struct
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent / "tests" / "formats"


def change(data, at, new):
    return data[:at] + new + data[at + len(new) :]


def png():
    def chunk(kind, data):
        covered = kind + data
        return struct.pack(">I", len(data)) + covered + struct.pack(">I", zlib.crc32(covered))

    signature = b"\x89PNG\r\n\x1a\n"
    header = chunk(b"IHDR", struct.pack(">IIBBBBB", 2, 2, 8, 0, 0, 0, 0))
    pixels = chunk(b"IDAT", zlib.compress(b"\0\x10\x20\0\x30\x40", 9))
    end = chunk(b"IEND", b"")
    gray = signature + header + pixels + end
    text = signature + header + chunk(b"tEXt", b"Title\0corpus") + pixels + end
    return {
        "valid": {"gray.png": gray, "with_text_chunk.png": text},
        "corrupted": {
            "header_crc.png": change(gray, 16, b"\0\0\0\x03"),
            "pixel_bit.png": change(gray, 45, bytes([gray[45] ^ 1])),
            "cut_short.png": gray[:-20],
        },
        "malformed": {
            "no_header_chunk.png": signature + pixels + end,
            "no_end_chunk.png": signature + header + pixels,
            "huge_length.png": signature + header + b"\xff\xff\xff\xf0IDAT" + end,
            "wrong_signature.png": change(gray, 0, b"\x89JPG"),
        },
    }


def zip_archive(entries, comment=b""):
    body, directory = b"", b""
    for name, data in entries:
        # version, flags, method, time and date, crc, sizes, name and extra length
        common = struct.pack("<HHHIIIIHH", 20, 0, 0, 0x00210000, zlib.crc32(data), len(data), len(data), len(name), 0)
        directory += b"PK\x01\x02" + struct.pack("<H", 20) + common + struct.pack("<HHHII", 0, 0, 0, 0, len(body)) + name
        body += b"PK\x03\x04" + common + name + data
    end = struct.pack("<HHHHIIH", 0, 0, len(entries), len(entries), len(directory), len(body), len(comment))
    return body + directory + b"PK\x05\x06" + end + comment


def zips():
    two = zip_archive([(b"a.txt", b"hola\n"), (b"dir/b.txt", b"mundo\n")])
    end = two.rindex(b"PK\x05\x06")
    directory = two.index(b"PK\x01\x02")
    return {
        "valid": {"two_entries.zip": two, "with_comment.zip": zip_archive([(b"a", b"x")], b"corpus")},
        "corrupted": {
            "cut_short.zip": two[:-12],
            "directory_offset.zip": change(two, end + 16, struct.pack("<I", directory + 7)),
            "entry_count.zip": change(two, end + 10, struct.pack("<H", 9)),
            "local_header.zip": change(two, 2, b"\x09\x09"),
        },
        "malformed": {
            "no_end_record.zip": two[:end],
            "entry_outside.zip": change(two, directory + 42, b"\x00\x00\x00\x7f"),
            "huge_sizes.zip": change(two, directory + 20, b"\xf0\xff\xff\x7f\xf0\xff\xff\x7f"),
        },
    }


def riff(kind, chunks, order, magic):
    body = kind
    for name, data in chunks:
        body += name + struct.pack(order + "I", len(data)) + data + b"\0" * (len(data) % 2)
    return magic + struct.pack(order + "I", len(body)) + body


def wav():
    fmt = (b"fmt ", struct.pack("<HHIIHH", 1, 1, 8000, 8000, 1, 8))
    data = (b"data", bytes(range(9)))
    mono = riff(b"WAVE", [fmt, data], "<", b"RIFF")
    return {
        "valid": {"mono.wav": mono},
        "corrupted": {
            "cut_short.wav": mono[:-4],
            "chunk_size.wav": change(mono, 40, struct.pack("<I", 4000)),
        },
        "malformed": {
            "not_wave.wav": change(mono, 8, b"AVI "),
            "short_fmt.wav": riff(b"WAVE", [(b"fmt ", b"\x01\0\x01\0"), data], "<", b"RIFF"),
        },
    }


def aiff():
    # 8000 Hz as an 80-bit float.
    rate = b"\x40\x0b\xfa\0\0\0\0\0\0\0"
    comm = (b"COMM", struct.pack(">HIH", 1, 8, 8) + rate)
    sound = (b"SSND", bytes(16))
    mono = riff(b"AIFF", [comm, sound], ">", b"FORM")
    return {
        "valid": {"mono.aiff": mono},
        "corrupted": {
            "cut_short.aiff": mono[:-5],
            "chunk_size.aiff": change(mono, 16, struct.pack(">I", 9000)),
        },
        "malformed": {
            "short_comm.aiff": riff(b"AIFF", [(b"COMM", b"\0\x01"), sound], ">", b"FORM"),
        },
    }


def elf():
    def section(kind, offset, size):
        return struct.pack("<IIQQQQIIQQ", 0, kind, 0, 0, offset, size, 0, 0, 1, 0)

    ident = b"\x7fELF\x02\x01\x01\0" + bytes(8)
    header = struct.pack("<HHIQQQIHHHHHH", 2, 62, 1, 0x400000, 0, 64, 0, 64, 56, 0, 64, 2, 0)
    whole = ident + header + section(0, 0, 0) + section(1, 192, 4) + b"\x90\x90\x90\xc3"
    return {
        "valid": {"two_sections.elf": whole},
        "corrupted": {
            "cut_short.elf": whole[:100],
            "section_count.elf": change(whole, 60, struct.pack("<H", 500)),
            "section_offset.elf": change(whole, 40, struct.pack("<Q", 1 << 40)),
        },
        "malformed": {
            "class_32_bit.elf": change(whole, 4, b"\x01"),
            "big_endian.elf": change(whole, 5, b"\x02"),
        },
    }


def mp4():
    def box(kind, data):
        return struct.pack(">I", 8 + len(data)) + kind + data

    brand = box(b"ftyp", b"isom\0\0\x02\0isom")
    movie = box(b"moov", box(b"mvhd", bytes(100)))
    clip = brand + movie + box(b"mdat", b"frames")
    long = brand + struct.pack(">I", 1) + b"mdat" + struct.pack(">Q", 22) + b"frames"
    return {
        "valid": {"clip.mp4": clip, "64_bit_size.mp4": long},
        "corrupted": {
            "cut_short.mp4": clip[:-3],
            "box_size.mp4": change(clip, len(brand) + 8, struct.pack(">I", 5000)),
        },
        "malformed": {
            "size_below_header.mp4": brand + struct.pack(">I", 3) + b"free",
            "64_bit_overflow.mp4": brand + struct.pack(">I", 1) + b"mdat" + b"\xff" * 8,
        },
    }


def text():
    plain = "# Corpus\n\nniño, café, 日本\n".encode()
    return {
        "valid": {"notes.md": plain, "empty.txt": b""},
        "corrupted": {
            "cut_in_a_character.txt": plain[:-2],
            "stray_byte.txt": change(plain, 4, b"\xff"),
        },
        "malformed": {
            "utf16.txt": "\ufeffhola".encode("utf-16-le"),
            "latin1.txt": "café".encode("latin-1"),
        },
    }


FORMATS = {"png": png, "zip": zips, "wav": wav, "aiff": aiff, "elf": elf, "mp4": mp4, "text": text}


def main():
    for name, build in FORMATS.items():
        for kind, files in build().items():
            folder = ROOT / name / kind
            folder.mkdir(parents=True, exist_ok=True)
            for file, data in files.items():
                (folder / file).write_bytes(data)


if __name__ == "__main__":
    main()
