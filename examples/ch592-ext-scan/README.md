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

Status: **code-only**. CI links the default and `sync` images and runs the
shared host tests; no CH592 board round has been run, so on-air reception and
timing are unverified. Open gates are in
[BACKLOG](../BACKLOG.md#extended-scanning--capability-parity-phase-2-2026-12-12).

## Build

```sh
cd examples/ch592-ext-scan
cargo build --release
# or: cargo build --release --features sync
```

The target is `riscv32imc-unknown-none-elf`. A future board round must
re-check the CH592 probe (`1a86:8010:2FC58F06B4A9`, Chip ID `0x92000000`) and
the advertiser peer probe before flashing.

## Counters

The 30 s run parks and exposes `STATS` (52 words), `EVENT_DATA`, `REPORT_DATA`,
`SYNC_DATA` and `RUN_SECONDS_SYM` with `strip = false`. Symbol addresses and
the STATS index table follow `examples/ch585-ext-scan/README.md`; a CH592
runner will need matching symbol/index constants and a CH592 smoke image for
restoration. `MAGIC` is `0x4558_5331`.

## Non-claims

- No CH592 on-air result, image SHA-256, peer receipt or capture. No calibrated
  arm lead, window bound, 2M secondary timing, or capture-reload behaviour on
  this chip; the timing constants come from the CH585/V208 examples.
- Passive 1M primary only; no active scan / `AUX_SCAN_REQ`, no
  connectable/scannable extended sets.
- Single fixed-600 µs AUX packet; long AuxPtr offsets, ACAD, `AUX_CHAIN_IND`
  chains and directed/anonymous on-air paths are code-only.
- Receive-only sync: no PAwR, no periodic advertiser list on air, no
  connection coexistence.
