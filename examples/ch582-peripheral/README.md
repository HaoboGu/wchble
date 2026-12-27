# CH582 single-link GATT Peripheral

Finite LE 1M peripheral image using the CH582 backend's shared link engine,
soft HCI bridge, and a minimal Trouble GATT server. It advertises on channels
37/38/39, accepts one connection at a time, and serves a small unencrypted
database for up to 60 seconds (`long-run` extends this to 360 seconds).

The local name is `wch582-p2` and the random-static address is
`C1:FF:EE:00:00:82`. The vendor service UUID is
`00001000-b0cd-11ec-871f-d45ddf138840`; its `00001001-b0cd-11ec-871f-d45ddf138840`
characteristic supports Read, Write Request, and Notify. The value is a
four-byte little-endian `u32`; writing updates the value and echoes a
notification when the client has enabled its CCCD. GAP exposes the local name
and appearance. The image uses a single-link/small-RAM HCI configuration,
128-byte HCI buffers, and a 27-byte packet pool. The fixture supports
unencrypted GATT at ATT MTU 23.
Embassy time advances at each cooperative Host poll so Trouble's timer-based
operations progress without a separate executor.

The image waits 500 ms after radio initialization, runs for 60 seconds, then
stops and parks. PB4 is used as an active-low status LED: slow pulses indicate
advertising, double pulses indicate a connection, triple pulses indicate a
fatal radio/stop error, and a long pulse pattern indicates normal completion.
The active-low polarity and connected double pulse were visually confirmed on
the CH582M; the other state patterns still need confirmation. LED updates
occur in the outer event loop, not between packet reception and a timed
response. The image keeps the advertising loop, connection pump, and
time-critical shared-link paths in RAM. `long-run` extends the run to 360
seconds.

## Build and run

Place `ch5xx-hal`, its `ch5xx-metapac` workspace, and the Trouble checkout
beside this repository. Trouble must be at revision
`3aa6fd27b89cd5fc35f5c9b4f0c7f66795a14f70`, matching the CH585 Trouble GATT
example.

```sh
cd examples/ch582-peripheral
cargo build --locked --release
```

With the authorized CH582M attached through WCH-Link:

```sh
ELF=target/riscv32imc-unknown-none-elf/release/ch582-peripheral
wlink --chip CH582 flash "$ELF"
wlink reset --chip CH582
```

From a Linux BLE central, scan for `wch582-p2` and connect to
`C1:FF:EE:00:00:82`, for example with `bluetoothctl`:

```text
scan le
devices
connect C1:FF:EE:00:00:82
```

### Collect a diagnostic snapshot

Record HCI traffic throughout the test. Wait for the firmware to park
(the completion LED pattern) before attaching with DMI. Read the whole
`DEBUG_LOG` SRAM symbol once, using the address and size from the exact
flashed ELF. Save the raw bytes alongside the HCI capture. The default
run is 60 seconds, or 360 with `long-run`.

`riscv64-elf-nm -S "$ELF"` lists the address and size of `DEBUG_LOG`.
Version 2 is 3,224 bytes, encoded as little-endian 32-bit words.

| Word offset | Contents |
| ---: | --- |
| 0–4 | Magic `0x35383244`, version, byte size, completion flag, total LL closes |
| 5–69 | Link and controller counters |
| 70–85 | GATT counters |
| 86–125 | First eight LL closes in order, five words per close |
| 126–765 | First 64 trace rows and rolling last 64 trace rows, five words per row |
| 766–805 | Exchange row from each retained close event, or zeros if unavailable |

The completion flag becomes 1 after the radio stops and the counters are
final. A close row has kind 6, a reason in payload word A, and a connection
duration in microseconds in payload word B. Each trace or close row contains
time in microseconds, kind/event, channel/header/length, A, and B. Kind/event
occupies bits 31:16/15:0. Channel/header/length occupies bits 23:16/15:8/7:0.
For a CRC-valid kind 3 row, B has the TX header in bits 7:0, the CRC-valid
flag in bit 8, and the LL transmit success flag in bit 9. The CH582 backend
reports transmit success after the local TX completion flag is set.

## P2 board status

The CH582M image passed P2 functional testing with one Linux BlueZ
adapter. Eight cold-start runs on the 60-second build (SHA-256
`eeef95ca60d4a118ee51ca81db2fede467d88b7c4fb206b6b73fe802feb4d290`)
completed discovery, characteristic read and write, notification, read-back,
and reconnect with read-back. All 16 central-initiated disconnects reported
HCI reason `0x16`. The post-run snapshots recorded LL reason `0x13`, the
expected ACK sequence, and local TX completion for each close.

The 360-second board-test build (SHA-256
`1f6ddf930b098e130f665c9713a002edd2efb3f8a70dea91bd61ae4ddf28c390`)
held the first connection for 275.644 seconds at a 48.75 ms interval, zero
peripheral latency, and a 420 ms supervision timeout. The link stayed up
through 90 seconds of idle and 36 successful reads at five-second intervals.
BlueZ D-Bus read latency was 133 ms median, 249 ms P95, and 271 ms maximum.
Both local disconnects reported `0x16` and the written value survived
reconnect. Across both links, the board recorded 6,013 connection events,
285 late TX attempts, 1,279 retransmit decisions, zero supervision
timeouts, and zero GATT errors.

Earlier images showed intermittent disconnect reasons `0x08` and `0x22`.
Neither occurred in the eight cold-start runs or the sustained connection
test above. A later retest after synchronizing with `main` completed GATT
operations and reconnect, with BlueZ reporting `0x08` on the first close and
`0x16` on the second. The retained exchanges recorded LL reason `0x13` and
local TX completion with the expected ACK header for both. The timeout cause
and CH583M board validation remain open.

### Timing and earlier board results

An ESP32-C5 capture at 4 MS/s measured 156 µs from the end of SCAN_REQ to
SCAN_RSP with the previous 120 µs software command delay. With the current
114 µs command delay, the measured gaps were 147.25 µs on channel 39 and
148.75 µs on channel 37.

The nRF Sniffer followed the CH582M data channels across three additional
BlueZ GATT and reconnect runs. All six local disconnects returned `0x16`.
Five complete, CRC-valid LL_TERMINATE_IND and peripheral Empty PDU ACK
pairs had the expected NESN and 146–151 µs end-to-start gaps. Across all
three captures, 517 adjacent CRC-valid central-to-peripheral packet pairs
in the same event and channel measured 144–155 µs.

The earlier connect-only fixture passed advertising, connect, hold,
disconnect, and re-advertise. Its corrected near-budget test completed a
peripheral-initiated termination with HCI reason `0x13`.
