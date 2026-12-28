# wchble BLE bring-up backlog

Updated 2026-12-28. Open checkboxes here are **active product-readiness
gates only**. Deferred, hardware-blocked and non-blocking follow-ups live in
[Deferred / Parked](#deferred--parked) without open checkboxes. Do not retry
away failures or retroactively change archived results. Stage status follows
merged PRs; a PR that lands code is not the same as a milestone gate closing.

Product-readiness tiers and per-chip grades:
[docs/support-matrix.md](docs/support-matrix.md). Per-capability evidence:
[docs/ble-capability-parity.md](docs/ble-capability-parity.md).

## How to read these docs

| Need | Read |
| --- | --- |
| Chip / feature, code and example entry | [Chip and family navigation](FAMILIES.md) |
| Hardware / readiness summary | [Support matrix](docs/support-matrix.md) |
| Capability evidence grades | [BLE capability parity](docs/ble-capability-parity.md) |
| Active acceptance gates | [Active product-readiness gates](#active-product-readiness-gates) below |
| Deferred / parked work | [Deferred / Parked](#deferred--parked) |
| Stage definitions / delivery order | Local `local-docs/ch57x-ble-roadmap.md` or `local-docs/ch585-ble-role-roadmap.md` (optional, separate repository) |
| Whether a gate passed | Dated `local-docs/results/*` (not in the main repo); cite path/SHA only |
| User-facing “what works” | Root `README.md` and example READMEs |

Letter namespaces collide — always qualify them:

- CH573 P1 is PHY primitives; CH585 P1 is broadcasting. P4 also differs.
- **Phase 1** A1/A2/B1/B2/C1 ≠ **Issue #9** A1/A2/B1/B2 (PR #10/#12) ≠
  roadmap/baseline **C1** central (`examples/ch585-central`, PR #2).
- BACKLOG **Phase 1** (central HOGP closed loop) ≠ roadmap **P1** Broadcaster.
- Peripheral HOGP keyboard (PR #7 / X4b) ≠ central HOGP host (PR #35 / `hogp`).

## Current baseline

The connected CH57x bring-up board is **CH573**, with recorded probe
`1a86:8010:5CED8F06E1D2`; verify the target and probe for each session.
A CH572 backend stub or historical plan does not identify the connected board
or authorize CH572 hardware work.

The current CH592 board is on WCH-Link probe `1a86:8010:2FC58F06B4A9`
(`probe-rs info`: family CH59X, Chip ID `0x92000000`, detected CH592;
re-checked 2026-12-22). The package variant and LED/button pins are not yet
recorded. The older CH592 record naming `F93D8F067E10` is untrusted because
that probe now maps to CH585.

- **CH592 support status (2026-12-28):** LE 1M Trouble Host GATT in
  `examples/ch592-trouble-adv` is board-verified with a CH585 central and
  Android (PR #67, `b317f58`). Passive extended scan, AUX follow and periodic
  sync on 1M/2M secondary are board-verified (PR #70). RF smoke and the
  connect-only peripheral remain board-verified with the residuals below.
  Still open for Basic Peripheral: reconnect count, 30-minute Host budget,
  peer receipt after a naturally lost TX completion, failed stops, and
  connect-only peripheral connection-event items. Unverified for Secure /
  Central: LE 2M connection (`code`), DLE, security/privacy, central role;
  dual role is not enabled. See `examples/ch592-trouble-adv/README.md` and
  `examples/ch592-ext-scan/README.md`.
- **CH582M / CH583 status (2026-12-27).** The
  [CH582M P2 GATT fixture](examples/ch582-peripheral/README.md) passed
  discovery, read/write, notification, reconnect, and the sustained
  connection test with Linux BlueZ (PR #68). nRF Sniffer confirmed normal
  disconnect ACK timing on CH582M. Intermittent disconnect timeouts remain
  under investigation; a second peer type and a ≥30-minute long run are not
  recorded. CH583M board validation remains open.
- **Done (bring-up):** CH573 RF smoke + FamilyCaps; ADV_NONCONN_IND on
  37/38/39 with nRF sniffer and macOS; CH585 P2/P3/P4 and roadmap C1 central
  board-verified; CH585 Phase 1 controller/HOGP code in PR #35 (gates still
  open below). See example READMEs for contracts and evidence boundaries.
  Raw captures stay local.

See [`examples/ch585-trouble-gatt/README.md`](examples/ch585-trouble-gatt/README.md)
for the GATT contract, test commands, counters and detailed validation
boundaries.

---

## Active product-readiness gates

Unchecked items below are the only open acceptance work that blocks a
product-readiness tier. Tier definitions:
[docs/support-matrix.md](docs/support-matrix.md#product-readiness-tiers).

### Library-wide / Peripheral readiness

These three items close Basic Peripheral (and therefore Secure Peripheral)
on every chip that shares the SoftRunner / link path, notably CH585 and
CH32V208.

- [ ] **Issue #9 — TX timeout quiescence / hardware single-instance ownership
  audit**, plus the advertising `advDelay` distribution check. Needs evidence
  first; do not change code without a reproduction.
- [ ] **Supervision-timeout recovery on hardware.** Merge of the peripheral
  walk-away case and the central `peer-vanish` gap: Mac/Android peers normally
  end with `LL_TERMINATE_IND`, so on-air supervision expiry is covered only by
  unit tests. Record a controlled silent-peer (or withheld-ACK) run that
  expires supervision, reports the Host reason, recovers advertising, and
  restores a subsequent connection. Evidence of terminate-path closes does
  not close this gate.
- [ ] **≥30-minute sustained long-run stability.** Longest recorded CH585 hold
  in backlog evidence is 360 s; CH582M longest hold is 275.6 s. Need a finite
  long-run image (≥30 minutes suggested) with measured client hold/traffic,
  firmware timing, supervision/late/error counters, reconnect and safe
  recovery. Building a long-budget image is not on-device acceptance.

### CH585 Central & Dual-role (HOGP)

Phase 1 controller/HOGP **code landed in PR #35**; milestone **open**.
PASS (archived): B1, B2, C2, C3, A3; A1 initiator policy 1 on hardware; A2
offline ledger fixture. Local scoreboard (not in git):
`local-docs/results/phase1-status-20261125.md`.

Open gates (each is PASS/FAIL on a recorded image; common evidence rule:
`elf_sha256`, scripted peer + firmware counters, capture where named,
`errors=[]`, `TX_LATE=0`, no supervision expiry, smoke restored):

- [ ] **Scan policy 0 Filter_Duplicates on hardware (Phase 1 A1 / Issue #9
  B6).** Policy 0 applies Filter_Duplicates by device address and ignores
  directed advertising not addressed to this scanner. Policy 1 FAL filtering
  and directed TargetA delivery were observed on CH585
  (`local-docs/results/ch585-scan-filter-20261210/`,
  `…/ch585-scan-filter-20261211/`). Policy 0 repeated suppression is still
  unproven on the bench (four-slot cache eviction not directly traced).
- [ ] **Initiator handling of resolved identity addresses (Issue #9 B6b).**
  With resolution enabled, advertising reports use Address_Type 0x02/0x03,
  but LE Create Connection accepts only 0x00/0x01 and examples match AdvA
  raw. Needs initiator-side identity matching. No current example enables
  resolution, so this is latent but still an active Central gate.
- [ ] **Peripheral-initiated L2CAP Connection Parameter Update response
  (Phase 1 C1).** Code is in tree; still needs a peer that actually requests
  parameters (#30 evidence).
- [ ] **Real-device HOGP parameter-request clause (Phase 1 D1).** HOGP host
  (`hogp` / #29) is in tree; remaining D1 work is peer-limited evidence for
  the parameter-request clause (other D1 clauses have partial evidence).
- [ ] **CP reverse connect order (peripheral first, then central).** Starting
  the phone after the Mac link failed: the fixture advertises ~11 s after
  boot while the app's scan budget is ~10 s and a live link leaves ~2.8%
  scan duty. Needs a longer scan budget or denser background policy.
- [ ] **CP Create Connection Cancel with a live link.** Command gate and
  initiator teardown are covered offline; hardware only exercised the
  no-target scan timeout.
- [ ] **Two-link ACL credit end-to-end streaming (Phase 1 A2 / X3.3).**
  Controller ledger landed in PR #35 and is covered offline; hardware
  streaming (≥10k fragments both ways across two handles) is still missing.
- [ ] **1P+1C CP regression after the scan-window change.** The CP pump now
  honors the Host's scan window/interval instead of a fixed 6 ms window.
  Re-run Mac + phone 1P+1C acceptance before treating this as a shared-code
  improvement.

Archived from this set: **CP inbound existing-bond reconnect** (one-line
X3.5c item) — superseded by Phase 1 C3 bonded-reconnect PASS evidence.

1P+3C remains `host-tested` / `peer-limited` (CH585) or `SRAM-limited`
(CH32V208); see Deferred.

### CH32V208

- [ ] **HOGP / LESC central on board + crate-split re-run.**
  `examples/ch32v208-cp-gatt --features hogp` builds/links after
  `codegen-units = 1` (2026-12-19 split); board not verified. The dual-role
  crate split and the single-link peripheral split of 2026-12-19 have not
  been re-run on the board. Library-level long-run and supervision-timeout
  recovery are the shared items above. Probe
  `1a86:8010:7E238F0602BE`. Evidence root:
  `local-docs/results/ch32v208-parity-20261216/`.

### CH592

- [ ] **Connect-only peripheral residuals.** `examples/ch592-peripheral`
  advertises, answers `SCAN_REQ`, and has closed connections in firmware
  counters. Connection-event T_IFS still has only two 148 µs air samples
  from an earlier image; most events were empty in the 2026-12-25 run; the
  run-limit terminate has not closed a board connection. See
  `examples/ch592-peripheral/README.md`.
- [ ] **Basic Peripheral gaps on the Trouble Host image.** Reconnect count,
  30-minute Host budget, peer receipt after a naturally lost TX completion,
  and failed stops remain unverified on
  `examples/ch592-trouble-adv` (LE 1M GATT board-verified in PR #67).

### CH582M / CH583M

- [ ] **CH582M intermittent disconnect timeouts; second peer type; CH583M
  board run.** Trouble GATT discovery/read/write/notify/reconnect passed
  with Linux BlueZ only (PR #68); longest hold 275.6 s. Root cause of
  intermittent disconnect timeouts is unknown. Need a second peer type
  (not only BlueZ) and a recorded long run. CH583M has no board run
  (shares `ch583` backend). See
  [examples/ch582-peripheral/README.md](examples/ch582-peripheral/README.md).

### CH573 (paused)

Work is paused. Two open Basic Peripheral items remain:

- [ ] **Intermittent connection failures, disconnect panics, reconnect and
  deadline expiry.** Causes of intermittent failures and historical
  disconnect panics are unknown; reconnect and deadline expiry remain
  unverified. 2026-12-22 host tests on Trouble `3aa6fd2` cover
  `Connection::next()` / `GattConnection::next()` across disconnect without
  panic, but do not close the board gap. Evidence notes:
  `local-docs/results/ch573-p5-next-20261222/` (local).
- [ ] **Host notification after an unconfirmed stop (`StopTimeout`).** Since
  `91387c3` the example parks on an unconfirmed stop (shared stop-confirm
  rule). Review fixes notify the Host with Disconnection Complete `0x1f` and
  are host-tested; the path has not been observed on hardware and is not
  board-injectable with the current stop hook. See
  [CH573 P4 / P5 notes](#ch573-p4--experimental-delivery-and-remaining-acceptance).

---

## Phase 1 gate definitions (CH585 Central HOGP)

Retained as the binary acceptance contract for the Central & Dual-role gates
above. Full prose for each lettered gate (A1–D1) matches the 2026-11-24
milestone: every named gate passes on the recorded image, or the milestone
fails. Out of Phase 1: 2M corroboration and DTM, Service Changed, L0
extraction, OTA, periodic/PAwR/ISO and other optional features.

End state: flash the recorded image and reproduce a bonded HID mouse
end-to-end plus a central+peripheral dual-link round, with evidence archived.
This is engineering-grade real-device bring-up, not a certification claim.

---

## Archived / completed (removed from open gates)

These were open checkboxes on `main` @ `2d23a3c` and are no longer active
gates:

| Former item | Disposition |
| --- | --- |
| CH573 PR #62 review-fix board re-run | Passed 2026-12-22 on macOS and Android; remaining panic/connect issues stay under the CH573 active gates |
| CH573 P5 “record image hash / commands / probe…” | Recording is standard practice across later rounds |
| CH573 P5 “proposed budget ≤8 hours” | 2026-12-05 milestone budget proposal; stale |
| One-off `wlink flash` silence (2026-12-06) | Not reproduced on re-flash |
| CSA #2 and bidirectional DLE acceptance | Hardware passed (algorithm 2, bidirectional 132-byte PDUs); keyed post-encryption `LL_LENGTH_*` capture only was left — not treated as a remaining gate |
| P3 historical 120 s joint failure | Superseded by later P3 ten-cycle and 360 s runs |
| Historical phone LL-control/ACK stalls | Recheck only if reproduced on a current image |
| Unexplained short-run freeze (2026-11-11) | 25 s one-off; five later runs clean |
| Bond records keyed only by peer identity | Superseded by local-identity bond/ATT store (see completed X4b / S3 work) |
| Host poll budget in security windows | Phase 1 A3 on the hogp matrix already PASS; historical HID figure is not current status |
| “Periodic advertising / SYNC / PAwR untouched” | Periodic adv + sync board-verified on CH585 and CH32V208; CH592 sync in PR #70; only PAwR remains (Deferred) |

Also removed: the superseded CH592 status paragraph that still said “Host and
GATT are not started”, and the status line that listed extended scanning as
unverified (superseded by PR #70).

---

## CH573 P4 — experimental delivery and remaining acceptance

The optional local execution plan `local-docs/ch573-p5-current-stage.md` is
the current CH573 workstream entry; `local-docs/ch573-current-stage.md` is
the P4 historical snapshot. This BACKLOG remains authoritative for open
defects; the local plans are not distributed with this repository.

**P4 accepted (2026-12-05)** under the revised criterion: one established
connection that is maintained is sufficient. Default image (`3eb3332c…55ca`)
held 60 s: 1/1 accepted, `first_anchor=1`, `connect_fail=0`, `supervision=0`,
peer termination 0x13. Evidence:
`local-docs/results/ch573-p4-bounded-20261205/p4-single-hold2/` (not tracked).

Earlier repeated-run / first-window observations are historical quality
follow-ups and no longer block P4; they are summarized under Deferred.

**P5 (started 2026-12-05):** Host example `examples/ch573-trouble-adv` —
macOS and Android GATT discover/read/write/notify board-verified
(2026-12-17/18). Android advertisement visibility root cause was SCAN_RSP
(2026-12-18). Active open items are the two CH573 gates above. Work paused.

---

## Passed capability highlights (index)

Not open gates. Pointers only; details live in example READMEs and
`local-docs/results/*`.

- **CH585:** P3 connect/hold; P4 Trouble Host GATT (macOS/Android); C1
  central; LESC/bonding/privacy; CSA #2 / DLE; LE 2M peripheral subset;
  dual-role 1P+1C; extended/periodic advertising and scan/sync; DTM;
  peripheral HID. Phase 1 HOGP code in PR #35.
- **CH32V208:** LinkRadio + NUS GATT; LESC/bonding/privacy/FAL; LE 2M/DLE;
  central short-run; CP dual-role (pre-split); extended scan/sync/adv; DTM;
  encrypted HID keyboard.
- **CH592:** RF smoke; connect-only peripheral (with residuals); LE 1M Trouble
  GATT (PR #67); extended scan + periodic sync (PR #70).
- **CH582M:** Trouble GATT vs BlueZ (PR #68); CH583M unverified.
- **CH573:** RF smoke; Observer; P3b SCAN_REQ; P4 single-hold; P5 Trouble
  GATT (paused).
- **Issue #9:** A1/A2/B1–B5/B7–B10 closed; B6/B6b residues are active above.
- **X6b boot manager + A/B slots:** PR #31; X6c secure DFU deferred (slot
  size).

---

## Extended scanning — capability-parity Phase 2 (2026-12-12)

Merged in PR #57. SoftRunner extended scanning is `board-verified` on CH585
(2026-12-12), CH32V208 (2026-12-16) and CH592 (PR #70, 2026-12-28) for the
fixture's passive AUX / periodic-sync envelope. Active CH592 connect-only /
Basic Peripheral residuals are under
[Active product-readiness gates](#ch592). Remaining extended-scan scope
(AUX chain on air, active `AUX_SCAN_REQ`, CH573 code-only, etc.) is Deferred.

---

## Deferred / Parked

No open checkboxes in this section. These items are explicitly deferred,
hardware-blocked, optional, or non-blocking. Revisit only when a product
need, hardware or size scheme unblocks them.

**CH573 P4 historical quality follow-ups (non-blocking since 2026-12-05
P4 accept):** first-window misses / late TX vs vendor baseline; RAM/Flash
placement and always-on counters; repeated multi-platform connect cycles;
CH585 fake-central address fix; invalid-LL SN/NESN review; Host CID /
malformed ATT review; longer diagnostic windows / parallel HCI flake.

**CH32V208 bring-up residues:** local close at the cap; real stop-failure
injection; one-off entropy-gate boot failure after erase.

**Library-wide long-term:** driver-owned fixed DMA workspace (evaluate RAM,
copy and T_IFS cost per chip).

**CH573 small-ram regression coverage:** gated single-link backpressure,
lifecycle/reset, ACL credit recovery and generation-reuse cases.

**Phone acceptance options:** deeper per-platform rounds; classify
uncontrolled phone connection/discovery failures from evidence.

**Sniffer tooling:** whole-run connection following intermittency; orderly
sniffer shutdown.

**2M remaining scope:** 1M-only peer fallback, Coded PHY, Central-side PHY
(`pp`/`cp` keep both bits clear).

**Service-layer stress / old phone notes:** silent burst drops by design;
long-write peer dependence; UART throughput stress; certain Android models'
UART-echo supervision symptom (interval hypothesis rejected; controller RX
behavior still unexplained).

**Timing / resources / observability:** calibrated air timing; Host
scheduling WCET / stack headroom; physical-run queue/credit diagnostics.

**Reproducible builds:** sibling Trouble/HAL checkout provenance; original
V208 example locked-build drift.

**Central short rounds / test constants:** short C1 rounds are not
multi-minute stability; test-only AA/CRCInit; Android CCCD synthesis note.

**iOS security round:** backlogged 2026-11-12 by project decision; no iOS
client in-tree.

**Security / bonding hardening:** single Android green-run depth; air
capture of post-delete rejection; multi-bond / resolving list; bond write
scheduling; GATT database fingerprint for client ATT records; shared
bond-store module extraction; LTK at rest.

**HID platform limits / extensions:** stock Android privileged GATT;
explicit Android HID connect trigger; **LESC key-agreement RF-pump
starvation** (can expire peer supervision during non-preemptible P-256 —
parked with HID hardening, not promoted to Secure Peripheral gate);
macOS `bond_wipe` stall; macOS HID audit limits; Report Map beyond
keyboard; encrypted ATT capture decode; pump duplication vs L0.

**Dual-link / multi-link extensions:** concurrent new pairing rejected by
design; CC / MultiCentPeri out of scope; CH585 1P+3C board round
(`peer-limited`); four-link ACL credits; concurrent Create Connection out of
phase; V208/CH592/CH573 four links (`SRAM-limited` on V208).

**Extended scan remaining scope:** AUX chain follow on air; active extended
scan; CH592 remaining (active scan, chains, connectable/scannable sets,
PAwR coexistence, sniffer/Android cross-check, stack headroom); CH573
extended scanning code-only.

**Periodic advertising remaining scope:** train + connection coexistence;
advertiser list on air / duplicate filtering; Sync Lost / Create Sync
deadline edges; RX window vs SCA / miss drift; PAwR.

**DTM remaining scope:** UART/USB H4 HCI transport; vendor `0xFFxx`
extensions; Coded PHY DTM; CH573 1M DTM board gate.

**OTA / DFU:** secure image 345,384 B exceeds the 216 KiB slot — BLE DFU
deferred until a size scheme (feature-dieted carrier or vendor fixed-LIB
layout); abandon lab-only/CRC-only DFU; park cannot advertise DFU.

**Extended advertising extra corroboration:** 2M nRF Connect manual
corroboration; `scan_req_rx` observation.

---

## Explicitly outside current milestones

Multiple connections beyond accepted 1P+1C, Coded PHY, ISO/LE Audio,
direction finding, LE Power Control, connection subrating, and product
profiles beyond HOGP are future scope decisions, not compatibility claims.
Proprietary 2.4G and LE Coded where hardware lacks it are out of scope per
the support matrix.
