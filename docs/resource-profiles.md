---
created_at: "2027-01-01T11:42:56+08:00"
updated_at: "2027-01-01T12:33:03+08:00"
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
| `hci-packet-128` | 128-byte HCI packets including the four-byte ACL header, giving 124 payload bytes instead of 251. |
| `ll-packet-128` | Selects `small-ram,hci-packet-128`, caps LL buffers at 124 plaintext bytes plus MIC and sizes the queued and pending TX ACL payloads to 124 bytes. |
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
packet count while retaining its MTU. Keep full queues for throughput and
multiple links. The size profile uses opt-level s and one codegen unit.
These settings are opt-in pending CH585 radio timing and load tests.

| Image | Flash (B) | Static RAM (B) | Highcode (B) | Fixed main frame (B) |
| --- | ---: | ---: | ---: | ---: |
| Parent dee402f, release | 205248 | 55496 | 45476 | 36032 |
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

### CH592 secure GATT

The [244-byte profile](../examples/ch592-secure/README.md#encrypted-244-byte-transfers)
keeps the 12,288 B minimum stack gap. The following release builds used
`identity-adv,fal-filter` and the default 120 s budget. The two control
builds retained 251-byte TX staging with the same 124-byte Host limit.
The four-packet control failed the linker assertion. Its gap comes from
the link map. Only linked images are eligible for board tests.

| Value / Trouble packets | TX staging (B) | Static RAM (B) | Stack gap (B) |
| --- | ---: | ---: | ---: |
| Four bytes / 4 at `bd42936` | 251 | 13,988 | 12,636 |
| 244 bytes / 4, control | 251 | 14,364 | 12,260 |
| 244 bytes / 4 | 124 | 14,108 | 12,516 |
| 244 bytes / 2, control | 251 | 13,860 | 12,764 |
| 244 bytes / 2 | 124 | 13,604 | 13,020 |

The smaller TX slots save 256 B including alignment. Reducing the
Trouble pool from four packets to two saves another 504 B. Both linked
DLE profiles place 4,636 B of code in SRAM. The pool holds reassembled
packets independently of the ACL size. For users constructing `TxAcl`
directly, size its byte array with `ACL_DATA_PACKET_LENGTH`. Selecting
`hci-packet-128` alone leaves this staging array at 251 bytes.
