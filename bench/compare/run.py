#!/usr/bin/env python3
"""Runs every workload in Lunitte and in compiled languages and prints the tables
of docs/BENCHMARKS.md. `LUNITTE` names the binary; by default the release one."""

import os
import platform
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
LUNITTE = os.environ.get("LUNITTE", str(ROOT / "target/release/lunitte"))
RUNS = 5
FILE_MB = 100

# Name: folder, extension and compiler. `None` is interpreted.
LANGUAGES = {
    "C": ("c", "c", ["clang", "-O2"]),
    "C++": ("cpp", "cpp", ["clang++", "-O2", "-std=c++17"]),
    "Rust": ("rust", "rs", ["rustc", "-C", "opt-level=3"]),
    # As Lunitte does: an overflow stops the program.
    "Rust checked": ("rust", "rs", ["rustc", "-C", "opt-level=3", "-C", "overflow-checks=on"]),
    "Swift": ("swift", "swift", ["swiftc", "-O"]),
    "Lunitte build": ("lunitte", "lun", [LUNITTE, "build"]),
    "Lunitte release": ("lunitte", "lun", [LUNITTE, "build", "--release"]),
    "Lunitte run": ("lunitte", "lun", None),
}

WORKLOADS = {
    "hello": "Startup",
    "fib": "`fib(30)`",
    "loop": "10M-step loop",
    "hof": "Map, filter, fold over 1M",
    "update": "1M array updates",
    "map": "Map: 200k inserts and lookups",
    "trees": "Binary trees",
    "str": "100k string appends",
    "deep": "200k-deep recursion",
    "file": f"Sum the bytes of a {FILE_MB} MB file",
}


def measure(command):
    """Best wall time, peak memory in MB and the output, or None on failure."""
    best, peak, text = None, 0, b""
    for _ in range(RUNS):
        with tempfile.TemporaryFile() as out:
            start = time.perf_counter()
            child = subprocess.Popen(command, stdout=out, stderr=subprocess.STDOUT)
            _, status, usage = os.wait4(child.pid, 0)
            elapsed = time.perf_counter() - start
            child.returncode = os.waitstatus_to_exitcode(status)
            out.seek(0)
            text = out.read()
        if child.returncode != 0:
            return None
        # `ru_maxrss` is bytes on macOS and KiB elsewhere.
        unit = 1 if sys.platform == "darwin" else 1024
        peak = max(peak, usage.ru_maxrss * unit / 2**20)
        best = elapsed if best is None else min(best, elapsed)
    return best, peak, text


def program(language, name, built, args):
    """The command that runs a workload, compiling it first; None if absent."""
    folder, ext, compiler = LANGUAGES[language]
    source = HERE / folder / f"{name}.{ext}"
    if not source.exists():
        return None
    if compiler is None:
        return [LUNITTE, "run", str(source), *args]
    binary = built / f"{language.replace(' ', '_')}_{name}"
    subprocess.run([*compiler, str(source), "-o", str(binary)], check=True, capture_output=True)
    return [str(binary), *args]


def table(title, results, column, template):
    print(f"\n### {title}\n")
    print("| Workload | " + " | ".join(LANGUAGES) + " |")
    print("|---" * (len(LANGUAGES) + 1) + "|")
    for name, label in WORKLOADS.items():
        cells = []
        for lang in LANGUAGES:
            found = results[name][lang]
            cells.append(found if isinstance(found, str) else template.format(found[column]))
        print(f"| {label} | " + " | ".join(cells) + " |")


def main():
    for tool in ["clang", "clang++", "rustc", "swiftc", LUNITTE]:
        if not shutil.which(tool):
            sys.exit(f"missing: {tool}")
    print(f"{platform.system()} {platform.machine()}")
    for command in ([LUNITTE, "--version"], ["clang", "--version"], ["rustc", "--version"], ["swiftc", "--version"]):
        found = subprocess.run(command, capture_output=True, text=True)
        print(found.stdout.splitlines()[0])
    results, wrong = {}, []
    with tempfile.TemporaryDirectory() as scratch:
        built = Path(scratch)
        data = built / "data.bin"
        data.write_bytes(bytes(range(256)) * (FILE_MB * 4096))
        for name in WORKLOADS:
            results[name] = {}
            outputs = set()
            for lang in LANGUAGES:
                command = program(lang, name, built, [str(data)] if name == "file" else [])
                found = "no map type" if command is None else measure(command)
                if found is None:
                    found = "fails"
                elif not isinstance(found, str):
                    outputs.add(found[2])
                results[name][lang] = found
            if len(outputs) > 1:
                wrong.append(f"{name}: {outputs}")
    table("Time (seconds, lower is better)", results, 0, "{:.3f}")
    table("Peak memory (MB)", results, 1, "{:.0f}")
    if wrong:
        sys.exit("outputs differ: " + "; ".join(wrong))


if __name__ == "__main__":
    main()
