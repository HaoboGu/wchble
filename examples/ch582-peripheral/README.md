# CH582 shared-link peripheral test

Finite LE 1M peripheral test for the CH582 backend's `LinkRadio` implementation
and the shared link engine. It sends legacy connectable advertisements on
channels 37/38/39, answers scan requests, accepts `CONNECT_IND`, then exchanges
connection events for up to 60 seconds. It is a link-layer test, not a BLE
Host or GATT implementation; it only answers ATT Exchange MTU and explicitly
rejects unsupported ATT requests. The advertised name is `wch582-p3` and the
random-static address is `c1:ff:ee:00:00:82`.

The image waits 500 ms after radio initialization, runs for 60 seconds, then
stops and parks. It keeps the advertising loop, connection pump, and
time-critical shared-link paths in RAM. `long-run` extends the run to 360
seconds.

## Build and run

Place `ch5xx-hal` and its `ch5xx-metapac` workspace beside this checkout.

```sh
cd examples/ch582-peripheral
cargo build --release
```

With the authorized CH582M attached through WCH-Link:

```sh
ELF=target/riscv32imc-unknown-none-elf/release/ch582-peripheral
wlink --chip CH582 flash "$ELF"
```

From a Linux BLE central, scan for `wch582-p3` and connect to
`C1:FF:EE:00:00:82`, for example with `bluetoothctl`:

```text
scan le
devices
connect C1:FF:EE:00:00:82
```

`STATS` and `TRACE` in the ELF retain link diagnostics. The default run lasts
60 seconds; reading target memory while the test is active halts the radio, so
collect those values after the image parks.

## CH582M board result, 2026-12-26

The image was built and flashed to the CH582M. Linux BlueZ discovered
`wch582-p3` at `C1:FF:EE:00:00:82`; `bluetoothctl connect` succeeded and
reported `Connected: yes`. The connection remained active until the image's
60-second run budget ended. This is initial on-air evidence for advertising,
connection establishment, and sustained LL exchange with a Linux central.

The HCI trace confirms the eventual disconnect but is not an over-air packet
capture, so exact connection-event T_IFS and RX-capture timing remain
unmeasured. CH583M remains unverified.
