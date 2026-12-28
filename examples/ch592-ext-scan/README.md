# CH592 extended scanner

Passive extended scanner for `ADV_EXT_IND` + `AUX_ADV_IND` on CH592. It drives
`SoftRunner` through raw HCI (`LE Set Extended Scan Parameters` 0x2041 and
`LE Set Extended Scan Enable` 0x2042), follows `AuxPtr` to the secondary
channel and PHY, and queues `LE Extended Advertising Report` events (subevent
0x0d). With `--features sync` it creates periodic sync from `SyncInfo` and
receives `AUX_SYNC_IND` reports.

The scanner structure, counters and STATS layout are the same as
`examples/ch585-ext-scan`, ported to `family::ch592::Ch592Radio` and the CH592
SysTick clock. On the 26 KiB part it uses the `small-ram` HCI rings,
`opt-level = "s"`, a 6 KiB BSS-to-stack link assert, and constructs
`SoftRunner` in BSS rather than on the stack.

Status: **`board-verified`** for passive extended scanning, AUX follow and
periodic sync on LE 1M/2M secondary (2026-12-28); see below. CI
(23/23) links the default and `sync` images and runs the shared host tests.
Active CH592 gates:
[BACKLOG](../../BACKLOG.md#ch592).
Optional extended-scan scope beyond this fixture:
[Deferred / Parked](../../BACKLOG.md#deferred--parked).

## Build and board run

```sh
cd examples/ch592-ext-scan
cargo build --release
# or: cargo build --release --features sync
```

The target is `riscv32imc-unknown-none-elf`. Re-check both probes per session
before flashing. The 2026-12-28 round used CH592
`1a86:8010:2FC58F06B4A9` (Chip ID `0x92000000`) as scanner and CH585
`1a86:8010:7E238F0602BE` (Family `0x4b`) as `examples/ch585-ext-adv` advertiser;
every image was flashed with `tools/ch5xx-preflight --verify`.

| Round | Scanner ELF SHA-256 | Peer ELF SHA-256 | Result |
| --- | --- | --- | --- |
| Plain 1M | `015e7e53…` | plain `bd277b69…` | 36 reports, 36/36 AUX followed, `secondary_phy=1`, X2a marker matched |
| Plain 2M | `015e7e53…` | `phy-2m` `c0c7fe0c…` | 22 reports, 22/22 AUX followed, `secondary_phy=2`, marker matched |
| Sync 1M | `3c8dd50c…` | `periodic` `edeb1e7a…` | `sync_state=2`, 95 reports / 0 misses, interval 128, `0x0d` interval 128, marker matched |
| Sync 2M | `3c8dd50c…` | `periodic,phy-2m` `7496e0ef…` | `sync_state=2`, 176 reports / 0 misses, interval 128, `0x0d` interval 128, marker matched |

All four 30 s runs finished `stage=3` with `arm_errors=0`, `command_fail=0`,
`stop_fail=0`, `reports_dropped=0`, `last_data_len=128`, `last_sid=0`. A first
2M sync attempt before the periodic peer was stable established no sync and is
retained in the raw evidence alongside the successful retry. Smoke images were
restored with verify (`ch592-peripheral` `faf13f4a…`, `ch585-rf-smoke`
`ee55458a…`). Raw dumps and full hashes are local-only under
`local-docs/results/ch592-ext-scan-20261228/observations.md`.

## Counters

The 30 s run parks and exposes `STATS` (52 words), `EVENT_DATA`, `REPORT_DATA`,
`SYNC_DATA` and `RUN_SECONDS_SYM` with `strip = false`. Symbol addresses and
the STATS index table follow `examples/ch585-ext-scan/README.md` (`MAGIC` is
`0x4558_5331`). The 2026-12-28 round read those symbols from the stopped CH592
via `probe-rs read` on probe `1a86:8010:2FC58F06B4A9` and checked them against
the `examples/ch585-ext-scan/tools/run.py` evaluation rules; a future automated
CH592 runner would need the same symbol/index constants and a CH592 smoke
image for restoration. Read STATS after `stage=3`: live reads during an active
run returned an inconsistent `RUN_US` word once.

## Non-claims

- Passive 1M primary only; no active scan / `AUX_SCAN_REQ`, no
  connectable/scannable extended sets.
- Single fixed-600 µs AUX packet; long AuxPtr offsets, ACAD, `AUX_CHAIN_IND`
  chains and directed/anonymous on-air paths are code-only.
- Receive-only sync: no PAwR, no periodic advertiser list on air, no
  connection coexistence. No nRF sniffer or Android peer cross-check, and no
  measured runtime peak stack headroom beyond the 6 KiB link-time assert.
