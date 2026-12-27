# CH592 connect-only peripheral

Finite LE 1M peripheral for the CH592. It is a port of
[`examples/ch585-peripheral`](../ch585-peripheral/README.md): legacy `ADV_IND`
on channels 37/38/39, `CONNECT_IND`, and the shared link engine
(`src/ll/link.rs`) through `Ch592Radio`. There is no HCI Host, GATT database,
pairing, or encryption. ATT requests other than Exchange MTU get Request Not
Supported. The advertised name is `wch592-p3` and the address is
`c1:ff:ee:00:00:92` (random).

The default image runs for 60 seconds, then stops the radio and parks.
`--features long-run` runs for 360 seconds. `main` stays in flash. The
advertising loop, `run_connection`, and the shared link hot paths stay in
RAM. A flash-resident advertising loop missed `CONNECT_IND`. `memcpy` and
`memset` are placed in RAM by `ram-mem.x`.

The release profile uses `opt-level = "s"` to limit SRAM use. In the
2026-12-22 build, `opt-level = 3` overflowed SRAM by 6536 bytes of `.bss`.
The link requires at least 6 KiB between `_ebss` and `_stack_start`. The
measured connection frames sum to 4288 bytes. With Rust 1.95.0, `cc49cc7` left 5464 bytes with the
64-row trace. Reducing the trace to 32 rows frees 1024 bytes and leaves
6488 bytes with the same assertion and radio code. This is the stack
space available at link time. `build.rs` passes `ram-mem.x` before
`link.x`.

## Build and run

```sh
cd examples/ch592-peripheral
cargo build --release
swiftc -O tools/central.swift -o /tmp/ch592-p3-central
```

Confirm the probe and chip before flashing. The CH592 probe is
`1a86:8010:2FC58F06B4A9`, Chip ID `0x92000000`.

```sh
ELF=target/riscv32imc-unknown-none-elf/release/ch592-peripheral
probe-rs info --probe 1a86:8010:2FC58F06B4A9
probe-rs download --probe 1a86:8010:2FC58F06B4A9 --chip CH592 --verify $ELF
probe-rs reset --probe 1a86:8010:2FC58F06B4A9 --chip CH592
```

`STATS` is a 65-word counter block. Slots 0–63 follow the CH585 peripheral
runner except where this example assigns its own counters. Slot 10 counts
valid `SCAN_REQ` frames. Slot 61 counts run-limit terminate requests. Slot
62 counts connection responses without completion evidence. Slot 64 counts
connection responses rejected as late when entry to `transmit` was more than
150 µs after the RX end. Slot 47 is the channel map and slot 63 is
`STAT_BRIDGE_FAIL`.

`TRACE` keeps the first 16 rows and the latest 16 subsequent rows. Each row
still holds eight 32-bit words. `STATS[39]` counts rows written and
`STATS[40]` counts tail overwrites.

Read the block after the image parks. Reads on a running board can freeze
advertising, and reset clears the block. The address is build-specific.
The 2026-12-25 image below has `STATS` at `0x20004b5c`.

## Response path

The legacy `ADV_IND` uses a fixed scan-only advertising filter
(Core 5.4 Vol 6 Part B §4.3.2) with an empty Filter Accept List. The
example ignores scan requests and accepts valid `CONNECT_IND` requests.
Include discovery data in the advertisement itself.
Before an RX arm, the CH592 backend selects RX in BB AUTOCFG, clears the TX
trigger and redirects the previous TX DMA pointer to cleared SRAM.
On data channels, the backend installs the staged response after RX
completes. The link treats a fresh LLE completion in the TX phase as a
local TX result and uses a CRC-valid peer NESN for acknowledgement.
Silicon validation of the receive-phase TX gate and response timing
remains open.

## Board result for the 32-row trace

The default 60-second image was built from `cc49cc7` with the trace change
later committed as `480e8e6`. Its ELF SHA-256 was
`bc5eb886182c119192eb92bf23f48446d241f110d49aac862e21c5a8b9cd1611`.
Five CH585 LE 1M connection trials succeeded on the first attempt. Each
returned a CRC-good ATT Exchange MTU Response with MTU 23 and closed on
central termination. The peripheral parked at 60 seconds with LLE CMD 0.
The trace retained its opening rows and rolling tail after 28 overwrites.
This run did not measure peak stack use.

The historical results below describe earlier images that preloaded responses.

## Board result, 2026-12-22

Probe `1a86:8010:2FC58F06B4A9`, Chip ID `0x92000000`. Sniffer serial
`8D4391AA608D9EE4`. Raw logs and captures are local-only.

### Peripheral T_IFS (SCAN_REQ end to SCAN_RSP start)

Image: 60 s ELF sha256
`903df8d24d7076c08f620ba3137a6be14cba704be5970cf5c1c092322e5ed73e`, flash
verified. Wide capture, four runs.

- 8 samples: 147, 147, 148, 148, 148, 148, 148, 148 us. All were `SCAN_RSP`
  headers `0x44`, length 17, CRC good, on the request channel.
- 19 board-addressed requests were captured and 8 have a same-channel
  `SCAN_RSP`. The sniffer left the channel for the other 11. Firmware
  counters recorded 28 accepted requests and 28 completed response waits.

## Board result, 2026-12-25

Initiator: CH585, local central image, not in this repository. Initiator
random address `c1:ff:ee:00:00:21`. Peripheral address `c1:ff:ee:00:00:92`.
CH592 probe `1a86:8010:2FC58F06B4A9`, Chip ID `0x92000000`.

Earlier image `cd362b60`: several runs connected, held, and closed with
reason 8. Those are firmware counters. Connection-event T_IFS has two on-air
samples, both 148 us, from follow capture run207 on an earlier image. Later
follow captures decoded 0 connection data packets. Most connection events
were empty on the board counters. The cause is not located.

Review image, 60 s ELF sha256
`b33cf35591916014016c590271504a0bda3f470a55ec4dedade8db88faa722a4`. A local
note records that hash and the symbols `_ebss` `0x20004f90`, `_stack_start`
`0x20006800`, gap 6256 bytes. The saved run265 flash log is empty, and that
note is timestamped before commit `6795ea6`. Those files do not show a
rebuild or a flash verify after that commit. The gap is a link-time value.
The local notes attribute run265 to this earlier image.

The image after that stop change rebuilt as ELF sha256
`c3dc88e18b5352bc1d553180f4525c667239fde202a2f38f3c3f0516f51301fe`.
`_ebss` and `_stack_start` are unchanged, and the 6 KiB link assert passed.
That image was not flashed.

In run265, CH592 counted 1 connection, 128 events, 15 received
PDUs, 15 connection response waits, 0 late, 8 accepted scan requests, 8
finished scan response waits, slot 62 = 23, slot 64 = 0, slot 61 = 0,
close reason 8, duration 3836271 µs, and stage 9. Slot 62 equals the 15
connection response waits plus the 8 scan response waits. The CH585 counted
1 connection and 1 disconnect. Close
reason 8 is the supervision timeout. The run-limit terminate did not run.
These are firmware counters, not an air capture.

The earlier review image `abd2b303` is run263. Its slot 62 counted only
connection waits.

## Limits

- No GATT, no Android run, no 2M, no DLE.
- The two 148 µs connection-event T_IFS samples are from the historical
  image. T_IFS was not measured on the 32-row image.
- The run-limit terminate is host-tested through the shared API and has not
  closed a board connection.
- advDelay was not measured as a distribution.
- The 32-row image was exercised with LE 1M ATT MTU exchange and central
  termination. The full `long-run` duration was not measured.
- The package and LED pins of this board are still unrecorded.
