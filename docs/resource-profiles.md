---
created_at: "2027-01-01T11:42:56+08:00"
updated_at: "2027-01-01T17:02:10+08:00"
---

# Firmware resource profiles

## Compare two linked images

Use the [pinned sibling repositories](../.github/workflows/ci.yml) and the
example's Cargo configuration. Run the following from the repository root
with GNU readelf on PATH. Leave both ELFs unstripped.

```sh
cd examples/ch585-trouble-gatt
cargo build --locked --release
cargo build --locked --profile size --features split-highcode,compact-peripheral,host-pool-8
dir=target/riscv32imc-unknown-none-elf
python3 ../../tools/firmware_size.py "$dir/size/ch585-trouble-gatt" --chip ch585 \
  --baseline "$dir/release/ch585-trouble-gatt" \
  --require-highcode ch585_trouble_gatt::advertise_channel \
  --require-highcode wchble::ll::link::connection_event \
  --max-flash 163840 --max-static-ram 25600
```

The JSON report includes the ELF SHA-256, byte counts and optional signed
deltas (current minus baseline). Exit codes are 0 for success, 1 for budget
violations and 2 for invalid input or failed placement checks. CI uses
the same tool for CH573, CH582, CH585 and CH592.

- Flash spans the zero-based load image including holes, initialized data
  and code copied to SRAM at boot.
- Static RAM includes the copied code, data, BSS, alignment and any
  reservation above the stack (including CH573 Central DMA). Highcode
  measures the full startup copy between linker symbols.
- The stack gap runs from `_ebss` to `_stack_start`. Use `--min-stack-gap`
  to set a lower bound and `--max-highcode` to limit the SRAM code budget.
  The gap still has to hold live stack frames, pinned futures and interrupts.
- Optional `--main-frame` requires llvm-objdump. It recognizes the fixed
  stack decrements in the measured CH585 GATT main prologues and fails
  closed for unknown forms. Measure peak stack usage on hardware separately.
- Repeat `--require-highcode` for each exact demangled function name.
  It checks all emitted instances. Callees, inlining and on-air deadlines
  need additional checks.

## Independent controls

| Library selection | Effect |
| --- | --- |
| Default controller | Two links, four command slots, 16 events and five RX packets per link, five shared ACL credits, four controller-to-Host entries |
| `single-link` | One scheduler and HCI slot, two command slots. Leaves queue depth and radio placement unchanged. |
| `hci-compact` | Four events and one RX packet per link, one shared ACL credit and two controller-to-Host entries. Leaves packet width unchanged. |
| `hci-compact-2tx` | Compact queues with two shared ACL credits and two TX slots per link. Leaves link count and packet width unchanged. |
| `hci-packet-128` | 128-byte HCI packets including the four-byte ACL header, giving 124 payload bytes instead of 251. |
| `ch592-tifs` | CH592 response path in SRAM with the bulk LL in Flash. Preserves the normal privacy cache and control FIFO policy. |
| `small-ram` | Compatible preset with compact queues, one link unless `dual-link` is set, smaller privacy storage and chip-specific placement and packet limits. |

`single-link` conflicts with `dual-link` and `multi-link`. Four-link
`multi-link` needs full queues. Cargo unifies dependency features, so adding
`hci-compact` to a dependency already using `small-ram` keeps the preset.
Review the resolved features with `cargo tree -e features -i wchble`.

## CH585 GATT

`split-highcode` moves main into Flash. The single-peripheral advertising
exchange stays in SRAM from ADV through SCAN_RSP. `compact-peripheral`
selects `single-link,hci-compact`. `host-pool-8` halves Trouble's default
packet count while retaining its MTU. Keep full queues for latency-sensitive
traffic and multiple links. The size profile uses opt-level s and one codegen
unit. All resource reductions remain opt-in.

| Image | Flash (B) | Static RAM (B) | Highcode (B) | Fixed main frame (B) |
| --- | ---: | ---: | ---: | ---: |
| Baseline dee402f, release | 205248 | 55496 | 45476 | 36032 |
| Updated default, release | 205300 | 55548 | 45528 | 36016 |
| Split only, release | 205916 | 37360 | 27340 | 36016 |
| Split + compact, release | 198592 | 35200 | 25768 | 22784 |
| Split + compact, size | 149528 | 26540 | 17108 | 20272 |
| Split + compact + pool 8, size | 149524 | 25508 | 17108 | 20272 |
| Same with privacy, size | 252852 | 28284 | 18276 | 22032 |

The `hogp,split-highcode` and `cp,privacy,split-highcode` images linked
under `--profile size` with full HCI queues at 303932 and 299124 Flash bytes.
Their original release configurations still exceed the link budget. These
figures describe specific builds. Recheck each compiler and feature set.

### CH585 board results for PR #131

Rust 1.95.0, HAL `68df425`, data `69a3786` and Trouble `3aa6fd2` were
pinned for the comparison. A used ancestor `dee402f`. B through F used
`bd42936` and correspond to the next five rows above, ending at pool 8.
Each image passed three boots of three CoreBluetooth GATT cycles (54 cycles
in the planned matrix). Each cycle completed five reads, thirteen writes
and ten notifications. The first E download hit an external timeout before
a verified boot. Its replacement passed with the same ELF. Bidirectional
captures covered every image with gaps. Calibrated T_IFS and peak stack
usage remain unmeasured. Full CodeFlash and DataFlash readback matched the
originals after restoration.

The load test serialized a four-byte Write Request and its matching
notification for over 300 s per run. The client unsubscribed for a readback
every 30 s. L0 used release defaults plus `long-run`. L1 used the size
profile with `long-run,split-highcode,compact-peripheral,host-pool-8`.
The interval was 30 ms, ATT MTU 124 and effective DLE 247 octets each way.

| Run order | Completed / attempted | Transactions/s | Notification RTT p50 / p95 (ms) |
| --- | ---: | ---: | ---: |
| L0 | 4895 / 4895 | 16.304 | 59.938 / 62.535 |
| L1 | 2446 / 2446 | 8.143 | 119.917 / 149.354 |
| L1 repeat | 2465 / 2465 | 8.206 | 119.910 / 122.559 |
| L0 repeat | 4911 / 4911 | 16.357 | 59.945 / 62.226 |

No supervision loss or RX backpressure was reported. In the reverse-order
LE 1M captures, the response usually followed the write by one event on both
images. The notification shared the response event in 4861/4877 matched L0
samples. It followed two events later in 2407/2446 L1 samples. Multiple
settings changed together, so these runs cannot isolate the pool's effect.

### Two-credit candidate

One ACL credit forces Trouble to wait for completion of the Write Response
before it can queue the notification. The native Trouble fixture caps the
same controller build at one and two credits and withholds the first ACK.
With two, the LL sees a queued notification when choosing the More Data bit
on the response. This makes same-event delivery possible. Radio scheduling
and the peer still determine the observed latency.

Build the L2 candidate from `examples/ch585-trouble-gatt` with
`cargo build --locked --profile size --features long-run,split-highcode,paired-tx,host-pool-8`.
`paired-tx` selects `compact-peripheral` plus `hci-compact-2tx`. Relative to
L1, the linked image uses 149736 B Flash (+212), 25596 B static RAM (+88),
17196 B highcode (+88, included in static RAM) and a 20800 B fixed main
frame (+528). Only 4 B remain under the 25600 B static RAM budget. This
candidate has **no board result yet**. Keep L0 as the latency reference.

## CH592 board check

A CH592 board and Linux BlueZ ran the [reconnect client](../examples/ch592-trouble-adv/tools/reconnect.py)
with `--scan-rsp --cycles 3 --wait-close 40`. All three images used
`short-run,scan-rsp,phy-peer` and four-byte GATT values.

| Library features in addition to ch592,controller | Static RAM (B) | Highcode (B) | Scan responses / allowed | RX backpressure | Retransmissions |
| --- | ---: | ---: | ---: | ---: | ---: |
| small-ram-highcode | 14324 | 3752 | 26/26 | 0 | 0 |
| small-ram-highcode,hci-packet-128 | 13040 | 3708 | 31/31 | 0 | 1 |
| ch592-tifs,single-link,hci-compact,hci-packet-128 | 14672 | 3956 | 18/18 | 3 | 2 |

For row two append `wchble/hci-packet-128` to the example features.
For row three replace the example's `small-ram-highcode` dependency feature
with the four listed features in a separate build. The full privacy cache
costs RAM. Keeping full-width HCI in that configuration failed the example's
11 KiB stack-gap assertion.

Each run reached the parked state, completed six reads, three writes, three
notifications and three disconnects, with no GATT errors, supervision
timeouts, late TX or bridge failures. The last link used LE 1M. Its effective
RX limit was 251 bytes for row one and 124 for rows two and three. These
short runs cover reconnects and small transfers. Larger values, sustained
traffic, encrypted operation and over-the-air timing need separate tests.
