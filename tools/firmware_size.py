#!/usr/bin/env python3
"""Measure linked WCH firmware with GNU readelf. All sizes are bytes."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys

# RAM origin and length. These examples use the standard zero-based CODEFLASH.
RAM = {
    "ch573": (0x20003800, 18 * 1024),
    "ch582": (0x20000000, 32 * 1024),
    "ch585": (0x20000000, 128 * 1024),
    "ch592": (0x20000000, 26 * 1024),
}


def layout(text, chip, required=()):
    """Use LMA for flash (including holes), VMA and linker bounds for SRAM."""
    base, capacity = RAM[chip]
    end = base + capacity
    symbols = {}
    functions = {}
    loads = []
    sections = []
    for line in text.splitlines():
        fields = line.split(None, 7)
        if not fields:
            continue
        if line.lstrip().startswith("[") and "]" in line:
            section = line.split("]", 1)[1].split()
            if len(section) >= 7 and "A" in section[6]:
                sections.append((int(section[2], 16), int(section[4], 16)))
        elif fields[0] == "LOAD":
            # Offset, VirtAddr, PhysAddr, FileSiz, MemSiz, flags, alignment.
            loads.append(tuple(int(x, 16) for x in fields[2:6]))
        elif len(fields) == 8 and fields[0].endswith(":") and fields[6] != "UND":
            name = fields[7]
            if name in ("_highcode_vma_start", "_highcode_vma_end", "_ebss", "_stack_start"):
                symbols[name] = int(fields[1], 16)
            elif fields[3] == "FUNC" and name in required:
                functions.setdefault(name, []).append((int(fields[1], 16), int(fields[2], 0)))
    try:
        start = symbols["_highcode_vma_start"]
        hot_end = symbols["_highcode_vma_end"]
        bss_end = symbols["_ebss"]
        stack = symbols["_stack_start"]
    except KeyError as exc:
        raise ValueError(f"missing linker symbol {exc} (use the unstripped ELF)") from exc
    if not (base == start <= hot_end <= bss_end <= stack <= end):
        raise ValueError("invalid RAM layout or incorrect chip")
    if not loads or min((p for _, p, n, _ in loads if n), default=None) != 0:
        raise ValueError("expected a zero-based flash image")
    flash = 0
    for vma, lma, filesz, memsz in loads:
        if filesz > memsz:
            raise ValueError("invalid load segment")
        if filesz:
            flash = max(flash, lma + filesz)
    # A single BSS PT_LOAD can include the gap before a top-of-RAM DMA
    # region. Check actual allocated sections for stack collisions.
    if not sections:
        raise ValueError("missing allocated sections")
    top = stack
    for vma, memsz in sections:
        if vma >= 0x20000000 and memsz:
            if vma < base or vma + memsz > end:
                raise ValueError("RAM segment outside chip")
            if vma >= stack:
                top = max(top, vma + memsz)
            elif vma + memsz > bss_end:
                raise ValueError("RAM segment overlaps the stack gap")
    # A DMA region may be reserved above the stack (CH573 Central).
    if (end - top) >= 16:
        raise ValueError("unexpected unused RAM above stack, check chip selection")
    for name in required:
        if not functions.get(name):
            raise ValueError(f"missing highcode function {name}")
        for addr, size in functions[name]:
            if not (size > 0 and start <= addr and addr + size <= hot_end):
                raise ValueError(f"{name} outside highcode")
    gap = stack - bss_end
    return dict(flash=flash, static_ram=capacity - gap, highcode=hot_end - start,
                stack_gap=gap, reserved_above_stack=end - stack)


def main_reservation(disassembly):
    """Decode the large two-part RV32 prologue used by CH585 GATT.

    Only count explicit fixed decrements. Later alignment, nested calls and
    interrupts can require more stack. Refuse unfamiliar compiler output.
    """
    lines = disassembly.split("<main>:", 1)
    if len(lines) != 2:
        raise ValueError("missing main disassembly")
    ops = [line.split(":", 1)[1].replace(",", " ").split()
           for line in lines[1].splitlines() if ":" in line]
    if not ops or ops[0][:3] != ["addi", "sp", "sp"] or len(ops[0]) != 4:
        raise ValueError("unknown main entry")
    spill = -int(ops[0][3])
    i = 1
    while i < len(ops) and ops[i][:1] == ["sw"] and ops[i][-1].endswith("(sp)"):
        i += 1
    if i + 2 < len(ops) and ops[i + 2] == ["sub", "sp", "sp", "a0"]:
        first, second = ops[i:i + 2]
        if first[:-1] == ["lui", "a0"] and second[:-1] == ["addi", "a0", "a0"]:
            extra = (int(first[-1]) << 12) + int(second[-1])
        elif first[:-1] == ["li", "a0"] and second[:-1] == ["slli", "a0", "a0"]:
            extra = int(first[-1]) << int(second[-1])
        else:
            raise ValueError("unknown main stack adjustment")
        if spill > 0 and extra > 0:
            return spill + extra
    raise ValueError("unsupported main prologue")


def report(path, chip, required=(), *, main_frame=False):
    result = subprocess.run(
        ["readelf", "-W", "-l", "-s", "-S", "--demangle=rust", str(path.resolve())],
        env={**os.environ, "LC_ALL": "C"}, check=True, capture_output=True, text=True,
    )
    row = layout(result.stdout, chip, required)
    if main_frame:
        asm = subprocess.check_output(
            ["llvm-objdump", "-d", "--no-show-raw-insn", "--no-print-imm-hex",
             "--disassemble-symbols=main", str(path.resolve())], text=True,
        )
        row["main_fixed_frame"] = main_reservation(asm)
        if row["main_fixed_frame"] > row["stack_gap"]:
            raise ValueError("main frame alone exceeds the stack gap")
    return row


def violations(row, limits):
    for key, limit in limits.items():
        if limit is None:
            continue
        if key == "stack_gap":
            if row[key] < limit:
                yield f"{key} {row[key]} below {limit}"
        elif row[key] > limit:
            yield f"{key} {row[key]} exceeds {limit}"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("elf", type=Path)
    parser.add_argument("--chip", choices=RAM, required=True)
    parser.add_argument("--baseline", type=Path, help="ELF for signed deltas (current minus baseline)")
    parser.add_argument("--main-frame", action="store_true",
                        help="estimate fixed CH585 GATT main reservation with llvm-objdump")
    parser.add_argument("--max-flash", type=int)
    parser.add_argument("--max-static-ram", type=int)
    parser.add_argument("--max-highcode", type=int)
    parser.add_argument("--min-stack-gap", type=int, help="linker gap, not runtime stack headroom")
    parser.add_argument("--require-highcode", action="append", default=[], metavar="FUNCTION",
                        help="require every instance of this demangled Rust function in RAM")
    args = parser.parse_args()
    try:
        row = report(args.elf, args.chip, args.require_highcode, main_frame=args.main_frame)
        result = dict(chip=args.chip, sha256=hashlib.sha256(args.elf.read_bytes()).hexdigest(),
                      bytes=row)
        if args.baseline:
            old = report(args.baseline, args.chip, main_frame=args.main_frame)
            result["delta_bytes"] = {key: value - old[key] for key, value in row.items()}
        limits = dict(flash=args.max_flash, static_ram=args.max_static_ram,
                      highcode=args.max_highcode, stack_gap=args.min_stack_gap)
        result["violations"] = list(violations(row, limits))
        print(json.dumps(result, indent=2))
        return int(bool(result["violations"]))
    except (OSError, ValueError, subprocess.CalledProcessError) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    sys.exit(main())
