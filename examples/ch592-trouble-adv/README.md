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
CPH2411 central on LE 1M. Five matching links (48.75 ms interval, latency 0,
5 s supervision timeout) connected and completed service discovery. The
phone and board each recorded five successful GATT reads and five writes.
The board recorded 39/40 RX hits in the first eight events and 787/804
across the five links. An RX hit required a clock capture and CRC-good RX.

The board image used the same AUTOCFG and RFEND clear masks as the register
fixes. Its diagnostic ELF SHA-256 was
`58e4d4cacd13e966fe53640954ec0aad5a1e4ffbf4430c4cb03ce93c252b89c2`.
Each link recorded a local `0x16` close at the five-second diagnostic cap.
The production ELF for these register fixes was built separately.

## Board result for the response handling changes

A CH585 central connected to the production CH592 image on LE 1M and
completed three GATT cycles. CH592 recorded six reads and three writes.
The production ELF SHA-256 was
`239f22e41d7fd3fb30be0af820ca1c0ccd4393ceb3ef8268f99252d66687ae69`.

A separate diagnostic image missed the same response deadline on three
connections. The CH585 receiver observed no clock capture or response in
those windows and retransmitted with the same NESN. The next response
matched the staged PDU and advanced the central's NESN. In five-second
budget runs the peripheral closed with `0x16` after a confirmed peer ACK
and with `0x22` when the central withheld the ACK.

## Historical result, 2026-12-25

An earlier image accepted `CONNECT_IND` from a CH585 central and then
closed with supervision timeout `0x08`. The board counted 25 RX packets
over 133 events and zero GATT reads and writes. ELF SHA-256
`15ca3ba99032b0459e9a5a1f49e1cbb1d322a65edcae7e8e9485bab23be169a7`.

## Limits

Board coverage is limited to LE 1M. LE 2M, DLE, the 30-minute duration,
failed stops and active scanning remain unverified. The CH585 receiver
verified CRC and PDU bytes in the sampled responses. An LLE completion
indicates a local hardware event. Peer acknowledgment still depends on
receiving a valid NESN.
