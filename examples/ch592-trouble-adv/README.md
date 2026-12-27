# ch592-trouble-adv

CH592 Host bring-up image. A `SoftRunner` controller plus Trouble Host drives
legacy advertising and a small GATT server. This is the `small-ram` path used
by `ch573-trouble-adv`, on the 26 KiB CH592.

The advertising loop sends legacy connectable and scannable `ADV_IND`.
Trouble requests the scan-only advertising filter (policy `0x01`). The
controller enables advertising only with an empty Filter Accept List,
so all scan requests are filtered and valid `CONNECT_IND` requests remain
eligible. Put discovery data in `ADV_IND`. The controller rejects policies
`0x00`, `0x02` and `0x03` with HCI status `0x11`. After Reset, configure
policy `0x01` again before enabling advertising. Enabling with another
policy or a nonempty list returns `0x0c`.

The CH592 RX path selects RX in BB AUTOCFG, clears the TX trigger and
redirects the previous TX DMA pointer before arming RX.
On data channels it installs the staged response after RX, then waits for
LLE completion in the TX phase. After a confirmed stop, any submitted
response is eligible for a CRC-valid peer NESN ACK. A missing hardware
completion keeps the PDU queued unless the peer acknowledges it.

The connection budget reserves one supervision timeout plus four connection
intervals before the 30-minute cap to request `LL_TERMINATE_IND`. The peer
gets reason `0x13` and a peer ACK closes locally with `0x16`. A running
`T_terminate` may extend past the cap and expires with `0x22`. If the cap is
reached before a terminate PDU is queued, the example falls back to a local
close. The task parks if the radio cannot confirm idle.

CH592 is QingKe V4C. The current HAL selects the V3C runtime, which writes
`CORECFGR` `0x25`. On this board that leaves `mstatus.MIE` set after a CSR
`0x800` mask. The example writes the vendor value `0x1f` before `hal::init`.

## Build

```sh
cd examples/ch592-trouble-adv
cargo build --release
```

The target is `riscv32imac-unknown-none-elf`.

## Board result for the register fixes through 591ef5e

CH592 probe `1a86:8010:2FC58F06B4A9`, Chip ID `0x92000000`, with a OnePlus
CPH2411 central on LE 1M. The six attempts produced five accepted links, all with the
requested parameters (48.75 ms interval, latency 0, 5 s supervision timeout).
All five connected and completed service discovery. The phone and board
each recorded five successful GATT reads and five writes.
The board recorded 39/40 RX hits in the first eight events and 787/804
across the five links. An RX hit required a clock capture and CRC-good RX.

The board image used the same AUTOCFG and RFEND clear masks as the register
fixes. Its diagnostic ELF SHA-256 was
`58e4d4cacd13e966fe53640954ec0aad5a1e4ffbf4430c4cb03ce93c252b89c2`.
Each link recorded a local `0x16` close at the five-second diagnostic cap.
The production ELF for these register fixes was built separately.

## Board results for response handling and scan filtering

A CH585 central connected to the production CH592 image for `a6522f0` on
LE 1M and completed three GATT cycles. CH592 recorded six reads and three
writes. The production ELF SHA-256 was
`239f22e41d7fd3fb30be0af820ca1c0ccd4393ceb3ef8268f99252d66687ae69`.

A separate diagnostic image missed the same response deadline on three
connections. The CH585 receiver observed no clock capture or response in
those windows and retransmitted with the same NESN. The next response
matched the staged PDU and advanced the central's NESN. With a five-second
budget in a diagnostic build, two links closed locally with `0x16` after a
peer ACK and one closed with `0x22` when the central withheld the ACK.

The production image for `cc49cc7` completed three LE 1M connections with
the CH585 central, with six GATT reads and three writes. Its ELF SHA-256
was `78704ef5d60a220d4bb3528d2ba709ab00bcdf5e1247236e69cee5cc9a3abed3`.
In a separate run of the same scan-filter logic before the final review,
CH585 sent 70 addressed `SCAN_REQ` frames and detected no matching
`SCAN_RSP` in 70 receive windows. The CH592 counted 369 advertisements
and zero HCI command failures. The scanner cannot show whether each
request reached the CH592.

## Board regression for failed responses and reconnects

A CH585 central ran five trials per group on LE 1M. In each group, five
connected on the first attempt and five connected within the allowance of
two retries. No connection retries were needed. Each group completed ten
GATT reads and five writes.

The groups used the `cc49cc7` production image and three diagnostic
variants for the following cases:

- Late response. On each link the central saw no response sync in the
  affected event. Its NESN stayed unchanged until it received the
  CRC-good retransmission in the next event.
- Missing completion as seen by the link layer. The diagnostic variant
  replaced the backend's `Completed` result for an ATT Read Response with
  `Unconfirmed` at the link-layer boundary. The central received the
  response with good CRC in all five trials, advanced NESN, and saw no
  repeat of that response in the next event.
- Supervision timeout. After the first GATT cycle the central stopped
  transmitting for about two seconds. Both ends recorded `0x08`. Four
  fresh connections then completed GATT and normal central termination.

## Historical result, 2026-12-25

An earlier image accepted `CONNECT_IND` from a CH585 central and then
closed with supervision timeout `0x08`. The board counted 25 RX packets
over 133 events and zero GATT reads and writes. ELF SHA-256
`15ca3ba99032b0459e9a5a1f49e1cbb1d322a65edcae7e8e9485bab23be169a7`.

## CI coverage

The [CI workflow](../../.github/workflows/ci.yml) runs shared Host library
tests and native Trouble, secure and HID fixtures. The shared LL tests
simulate a missing completion, peer ACK, supervision timeout and a fresh
session with a fake radio. CI also links nine release example configurations
across CH585, CH592, CH573 and CH32V208, including the CH592 and CH573
`small-ram` Host examples. The firmware jobs finish at linking.

## Limits

Board coverage is limited to LE 1M. LE 2M, DLE, the 30-minute duration,
failed stops and CH592 as an active scanner remain unverified. Peer receipt
with a naturally missing hardware completion also remains unverified. The
CH585 receiver verified CRC and PDU bytes in the sampled responses. An LLE
completion indicates a local hardware event. Peer acknowledgment depends
on receiving a valid NESN.
