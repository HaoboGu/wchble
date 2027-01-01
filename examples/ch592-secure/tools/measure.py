"""Validate a parked CH592 secure DLE run without exporting keys or raw SRAM."""

import argparse
import hashlib
import json
from pathlib import Path
import struct
import subprocess

BASE = 0x20000000
RAM = 26 * 1024
PAINT = bytes.fromhex("a55aa55a")
WORDS = 58


def symbols(elf):
    text = subprocess.check_output(["llvm-nm", "-S", str(elf.resolve())], text=True)
    result = {}
    for line in text.splitlines():
        fields = line.split()
        if len(fields) == 4 and fields[3] in ("_ebss", "_stack_start", "STATS"):
            name = fields[3]
            if name in result:
                raise ValueError(f"duplicate symbol {name}")
            result[name] = int(fields[0], 16) - BASE, int(fields[1], 16)
    if len(result) != 3:
        raise ValueError("expected an unstripped secure ELF")
    return result


def check_code(elf, ram):
    # Reject aliased CodeFlash reads and stale snapshots from different layouts.
    sections = subprocess.check_output(["readelf", "-WS", str(elf.resolve())], text=True)
    image = elf.read_bytes()
    found = 0
    required = [".highcode", ".highcode_mem"]
    for line in sections.splitlines():
        fields = line.partition("]")[2].split()
        if fields and fields[0] in (".highcode", ".highcode_mem"):
            if not required or fields[0] != required.pop(0) or len(fields) < 5:
                raise ValueError("unexpected SRAM code section")
            addr, offset, size = (int(v, 16) for v in fields[2:5])
            start = addr - BASE
            if (start != found or not size or start + size > RAM
                    or ram[start:start + size] != image[offset:offset + size]):
                raise ValueError("SRAM code differs from ELF")
            found += size
    if required:
        raise ValueError("missing SRAM code")
    return found


def snapshot(ram, layout):
    stats, size = layout["STATS"]
    start = layout["_ebss"][0]
    end = layout["_stack_start"][0]
    if (len(ram) != RAM or end != RAM or size != 4 * WORDS
            or not 0 <= stats < stats + size <= start < end
            or end - start < 12288 or start % 4 or stats % 4):
        raise ValueError("unexpected CH592 secure DLE layout")
    words = struct.unpack_from(f"<{WORDS}I", ram, stats)
    if words[0] != 3:
        raise ValueError(f"not parked successfully (stage {words[0]})")
    cursor = start
    while cursor < end and ram[cursor:cursor + 4] == PAINT:
        cursor += 4
    if cursor in (start, end):
        raise ValueError("missing, exhausted or untouched stack paint")
    return words, dict(stack_gap=end - start, painted_peak=end - cursor,
                       untouched=cursor - start, static_ram=start)


def audit(w, connections, writes, seconds, packets, enroll):
    if not (writes >= connections >= 1 and seconds in (30, 120, 360, 1860) and packets in (2, 4)):
        raise ValueError("invalid run parameters")
    errors = []
    expected = {
        2: int(not enroll), 3: connections, 4: connections, 5: 0x13,
        6: int(enroll), 7: connections, 8: connections - int(enroll),
        9: connections + writes, 10: writes, 11: 0,
        12: connections, 13: connections, 16: connections, 17: 0, 18: 0, 20: 0, 21: 0, 22: 0, 24: 0,
        29: connections, 30: 0, 33: 1, 42: 0, 43: 0, 46: 247, 47: writes,
        48: 0, 50: 0, 51: 0, 52: 0, 53: packets, 55: w[54],
    }
    for index, target in expected.items():
        if w[index] != target:
            errors.append(f"STATS[{index}]={w[index]}, expected {target}")
    if w[1] not in ((1, 2) if enroll else (2,)):
        errors.append("unexpected storage boot state")
    if w[26] and not (enroll and w[26] == 0x202802):
        errors.append("unexpected HCI command failure")
    if not seconds * 1_000_000 <= w[39] < (seconds + 3) * 1_000_000:
        errors.append("unexpected firmware duration")
    if not 0 < w[49] <= packets:
        errors.append("invalid packet high-water mark")
    # Each read response (249 B) and notification or write (251 B) needs
    # at least two continuation fragments at the 124-byte ACL ceiling.
    if w[44] < 2 * (w[9] + writes) or w[45] < 2 * writes:
        errors.append("insufficient continuation fragments")
    if w[54] < w[44] + w[9] + writes or not (w[14] and w[15]):
        errors.append("missing ACL or encryption evidence")
    return errors


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("elf", type=Path)
    parser.add_argument("ram", type=Path, help="one private 26 KiB snapshot from 0x20000000")
    parser.add_argument("--connections", type=int, default=1)
    parser.add_argument("--writes", type=int, required=True, help="verified client exchanges")
    parser.add_argument("--seconds", type=int, required=True, help="firmware budget in seconds")
    parser.add_argument("--packets", type=int, choices=(2, 4), required=True)
    parser.add_argument("--enroll", action="store_true", help="expect one pairing on the first link")
    args = parser.parse_args()
    try:
        ram = args.ram.read_bytes()
        code = check_code(args.elf, ram)
        words, sizes = snapshot(ram, symbols(args.elf))
        errors = audit(words, args.connections, args.writes, args.seconds, args.packets, args.enroll)
    except (OSError, ValueError, subprocess.CalledProcessError) as exc:
        parser.error(str(exc))
    print(json.dumps({
        "elf_sha256": hashlib.sha256(args.elf.read_bytes()).hexdigest(),
        "bytes": {**sizes, "highcode": code},
        "storage_boot": words[1], "loaded": words[2], "verified_bonds": words[33],
        "ltk_requests": words[12], "ltk_replies": words[13], "peer_rpa_hits": words[25],
        "encrypted_tx": words[14], "encrypted_rx": words[15], "mic_failures": words[17],
        "host_errors": words[11], "security_errors": words[18], "timeouts": words[22],
        "late_tx": words[20], "bridge_failures": words[24], "last_close": words[5],
        "connections": words[3], "pairings": words[6], "bonded": words[8],
        "reads": words[9], "writes": words[10], "notifications": words[47],
        "mtu": words[46], "pool_capacity": words[53], "pool_peak": words[49],
        "tx_outstanding": words[52], "tx_rejected": words[51], "pool_live": words[48],
        "allocation_failures": words[50], "tx_cont": words[44], "rx_cont": words[45],
        "tx_staged": words[54], "tx_acked": words[55], "backpressure": words[23],
        "duplicates": words[56], "retries": words[57], "firmware_us": words[39],
        "errors": errors,
    }, indent=2))
    return int(bool(errors))


if __name__ == "__main__":
    raise SystemExit(main())
