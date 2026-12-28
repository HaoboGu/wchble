//! CH582 Trouble GATT secure peripheral on the `ch583` backend.
//!
//! LE 2M PHY, DLE and CSA #2 are always advertised. The default build adds
//! LESC bonding in DataFlash and RPA privacy. The radio loop follows
//! `ch582-peripheral`; the Host and persistence wiring follow
//! `ch585-trouble-gatt` and `ch32v208-trouble-gatt`.
#![no_std]
#![no_main]

use ch5xx_hal as hal;
use core::cell::Cell;
use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Waker};
use hal::{
    gpio::{Level, Output, Speed},
    rcc,
    time::Hertz,
};
use qingke_rt::entry;
use static_cell::StaticCell;
use wchble::crypto::Aes128;
use wchble::hci::connection::{ConnectionInfo, RadioRequest};
use wchble::hci::link::{LinkExtras, RunnerHost};
use wchble::hci::SoftRunner;
use wchble::ll::conn::{ConnectParams, PeripheralConnection};
#[cfg(feature = "secure")]
use wchble::ll::ctrl::FEATURE_LE_ENCRYPTION;
use wchble::ll::ctrl::{
    feature_bits, FEATURE_LE_2M_PHY, FEATURE_LE_CSA2, FEATURE_LE_DATA_LENGTH_EXTENSION,
};
use wchble::ll::link::{self, Control, LinkHost, RxResult, X1Snapshot};
#[cfg(feature = "secure")]
use wchble::rf::family::ch583::Ch583DataFlash;
use wchble::rf::family::ch583::{Ch583Radio, LLE_BASE};
use wchble::rf::regs::{self, lle};
use wchble::rf::txrx::{DmaBuf, MAX_PDU, RX_DMA_MIN};
use wchble::rf::{new_radio_with_dma, LinkRadio, PhyMode, Radio, Response};
#[cfg(feature = "secure")]
use wchble::storage::bond::{decode_bonds, encode_bonds, PersistedBond, MAX_BONDS, MAX_PAYLOAD};
#[cfg(feature = "secure")]
use wchble::storage::DualCopyStore;
use wchble::time::{ExtendingTicks, InstantUs, TickRate};
use {panic_halt as _, portable_atomic as _};

#[cfg(feature = "secure")]
mod bond;
#[cfg(feature = "secure")]
#[allow(dead_code)]
mod client_att;
mod host;
#[cfg(feature = "privacy")]
mod privacy;
#[cfg(feature = "secure")]
mod rng;
mod time_driver;

#[cfg(feature = "secure")]
use embassy_crypto_rustcrypto as _;

#[cfg(feature = "secure")]
type BondStore = DualCopyStore<Ch583DataFlash>;
#[cfg(not(feature = "secure"))]
type BondStore = ();

// Software AES-128 for LL CCM: the CH582/CH583 AES block is not verified.
type Session = link::Session<Aes128>;
// LESC key agreement nests several P-256 frames under the connection loop,
// so the session lives in static storage instead of the connection frame.
static mut SESSION: core::mem::MaybeUninit<Session> = core::mem::MaybeUninit::uninit();

static SCRATCH: StaticCell<DmaBuf<RX_DMA_MIN>> = StaticCell::new();
static RX: StaticCell<DmaBuf<RX_DMA_MIN>> = StaticCell::new();
static ADV: StaticCell<DmaBuf<64>> = StaticCell::new();
static RSP: StaticCell<DmaBuf<64>> = StaticCell::new();
static DATA: StaticCell<DmaBuf<MAX_PDU>> = StaticCell::new();
static SOFT: StaticCell<SoftRunner> = StaticCell::new();

#[no_mangle]
#[used]
pub static RUN_SECONDS: u32 = if cfg!(feature = "long-run") { 360 } else { 120 };

/// `rpa-fast` rotates the RPA quickly; production privacy keeps 900 s.
const RPA_TIMEOUT_SECS: u32 = if cfg!(feature = "rpa-fast") { 5 } else { 900 };

const STAT_ADV_CRC_ERR: usize = 64;
const TRACE_ROWS: usize = 8;
const TRACE_WORDS: usize = 5;
const SEC_MAGIC: u32 = 0x5332_3538;

#[no_mangle]
static mut STATS: [u32; 65] = [0; 65];
#[no_mangle]
static mut HOST_STATS: [u32; host::HOST_STATS_WORDS] = [0; host::HOST_STATS_WORDS];
#[no_mangle]
static mut TRACE: [u32; TRACE_ROWS * TRACE_WORDS] = [0; TRACE_ROWS * TRACE_WORDS];
#[no_mangle]
static mut SECURE_STATS: [u32; 16] = [0; 16];
#[no_mangle]
static mut SEC_DIAG: [u32; 8] = [0; 8];
#[no_mangle]
static mut PERIPHERAL_ADDRESS: [u32; 2] = [0; 2];

const DIAG_DISCONNECT_REASON: usize = 0;
const DIAG_DISCONNECT_COUNT: usize = 1;
const DIAG_SLOW_POLLS: usize = 2;
const DIAG_SKIPPED_EVENTS: usize = 3;
const DIAG_START_REQ_QUEUED: usize = 4;
const DIAG_START_RSP_QUEUED: usize = 5;
const DIAG_HCI_FAILURE: usize = 6;
const DIAG_BAD_PDU: usize = 7;

#[cfg(feature = "secure")]
const LOCAL_FEATURES: [u8; 8] = feature_bits(&[
    FEATURE_LE_ENCRYPTION,
    FEATURE_LE_DATA_LENGTH_EXTENSION,
    FEATURE_LE_2M_PHY,
    FEATURE_LE_CSA2,
]);
#[cfg(not(feature = "secure"))]
const LOCAL_FEATURES: [u8; 8] = feature_bits(&[
    FEATURE_LE_DATA_LENGTH_EXTENSION,
    FEATURE_LE_2M_PHY,
    FEATURE_LE_CSA2,
]);

macro_rules! words {
    ($array:ident, $get:ident, $put:ident, $inc:ident) => {
        fn $get(i: usize) -> u32 {
            // SAFETY: single-threaded firmware.
            unsafe {
                core::ptr::addr_of!($array)
                    .cast::<u32>()
                    .add(i)
                    .read_volatile()
            }
        }
        fn $put(i: usize, v: u32) {
            // SAFETY: single-threaded firmware.
            unsafe {
                core::ptr::addr_of_mut!($array)
                    .cast::<u32>()
                    .add(i)
                    .write_volatile(v)
            }
        }
        fn $inc(i: usize) {
            $put(i, $get(i).wrapping_add(1));
        }
    };
}

words!(STATS, get, put, inc);
words!(SECURE_STATS, sec_get, sec_put, sec_inc);
words!(SEC_DIAG, diag_get, diag_put, diag_inc);

fn set_peripheral_address(address: &[u8; 6]) {
    let words = [
        u32::from_le_bytes([address[0], address[1], address[2], address[3]]),
        u32::from_le_bytes([address[4], address[5], 0, 0]),
    ];
    // SAFETY: single-threaded firmware.
    unsafe {
        let dst = core::ptr::addr_of_mut!(PERIPHERAL_ADDRESS).cast::<u32>();
        dst.add(0).write_volatile(words[0]);
        dst.add(1).write_volatile(words[1]);
    }
}

fn diag_disconnect(reason: u8) {
    diag_put(DIAG_DISCONNECT_REASON, u32::from(reason));
    diag_inc(DIAG_DISCONNECT_COUNT);
}

fn reg(base: usize, offset: usize) -> u32 {
    unsafe { regs::read(base, offset) }
}
fn reached(now: u32, deadline: u32) -> bool {
    now.wrapping_sub(deadline) as i32 >= 0
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LedState {
    Advertising,
    Connected,
    Fault,
    Complete,
}

struct StatusLed<'d> {
    pin: Output<'d>,
    state: Option<LedState>,
    epoch: u32,
    on: bool,
}

impl<'d> StatusLed<'d> {
    fn new(pin: Output<'d>) -> Self {
        Self {
            pin,
            state: None,
            epoch: 0,
            on: false,
        }
    }

    fn update(&mut self, now: u32, state: LedState) {
        if self.state != Some(state) {
            self.state = Some(state);
            self.epoch = now;
        }
        let elapsed = now.wrapping_sub(self.epoch);
        let on = match state {
            LedState::Advertising => elapsed % 2_000_000 < 100_000,
            LedState::Connected => {
                let phase = elapsed % 1_000_000;
                phase < 80_000 || (200_000..280_000).contains(&phase)
            }
            LedState::Fault => {
                let phase = elapsed % 1_000_000;
                phase < 80_000
                    || (160_000..240_000).contains(&phase)
                    || (320_000..400_000).contains(&phase)
            }
            LedState::Complete => elapsed % 2_000_000 < 500_000,
        };
        if on != self.on {
            self.pin
                .set_level(if on { Level::Low } else { Level::High });
            self.on = on;
        }
    }
}

struct Clock {
    ticks: Cell<ExtendingTicks>,
    rate: TickRate,
}
impl InstantUs for Clock {
    fn now_us(&self) -> u32 {
        // CH58x SysTick is only 32 bits. This polling executor has one clock
        // owner and samples continuously, including all deadline waits.
        let mut ticks = self.ticks.get();
        let elapsed = ticks.sample(hal::pac::SYSTICK.cntl().read().cntl());
        self.ticks.set(ticks);
        self.rate.micros(elapsed)
    }
    fn delay_us(&self, us: u32) {
        let start = self.now_us();
        while self.now_us().wrapping_sub(start) < us {
            core::hint::spin_loop();
        }
    }
}

/// Rolling trace: the first half keeps the earliest rows, the second half
/// keeps the most recent ones.
#[allow(clippy::too_many_arguments)]
fn trace_at(now_us: u32, kind: u32, event: u16, channel: u8, header: u8, len: u8, a: u32, b: u32) {
    let count = get(39) as usize;
    let row = if count < TRACE_ROWS {
        count
    } else {
        TRACE_ROWS / 2 + count % (TRACE_ROWS / 2)
    };
    let words = [
        now_us,
        (kind << 16) | u32::from(event),
        (u32::from(channel) << 16) | (u32::from(header) << 8) | u32::from(len),
        a,
        b,
    ];
    for (i, word) in words.into_iter().enumerate() {
        // SAFETY: single-threaded firmware.
        unsafe {
            core::ptr::addr_of_mut!(TRACE)
                .cast::<u32>()
                .add(row * TRACE_WORDS + i)
                .write_volatile(word)
        }
    }
    put(39, (count + 1) as u32);
    if count >= TRACE_ROWS {
        inc(40);
    }
}

fn fault_park(led: &mut StatusLed<'_>, clock: &Clock) -> ! {
    loop {
        led.update(clock.now_us(), LedState::Fault);
        clock.delay_us(10_000);
    }
}

/// A stop that does not confirm idle may leave DMA running, so park.
fn stop(radio: &mut Ch583Radio, clock: &Clock, led: &mut StatusLed<'_>) {
    if !radio.stop(clock) {
        inc(22);
        put(2, 0xee);
        fault_park(led, clock);
    }
}

struct Stores {
    bonds: BondStore,
    att: BondStore,
}

struct Extra<'a, F: Future> {
    app: Pin<&'a mut F>,
    app_stats: &'a host::HostStats,
    clock: &'a Clock,
    stores: &'a mut Stores,
    idle_until: &'a Cell<Option<(u32, u32)>>,
    poll_app_in_gap: &'a Cell<bool>,
}

impl<F: Future> LinkExtras for Extra<'_, F> {
    type Aes = Aes128;

    fn local_features(&self) -> [u8; 8] {
        LOCAL_FEATURES
    }

    fn allows_feature_request(&self) -> bool {
        true
    }

    fn stat_inc(&mut self, slot: usize) {
        inc(slot);
    }

    fn stat_put(&mut self, slot: usize, value: u32) {
        put(slot, value);
    }

    fn stat_get(&self, slot: usize) -> u32 {
        get(slot)
    }

    fn sec_inc(&mut self, slot: usize) {
        sec_inc(slot);
    }

    fn sec_put(&mut self, slot: usize, value: u32) {
        sec_put(slot, value);
    }

    fn trace(
        &mut self,
        now_us: u32,
        kind: u32,
        event: u16,
        channel: u8,
        header: u8,
        len: u8,
        a: u32,
        b: u32,
    ) {
        trace_at(now_us, kind, event, channel, header, len, a, b);
    }

    fn diag_acl_raw(&mut self, _llid: u8, _payload: &[u8], _ciphertext: bool) {}

    fn diag_acl_plain(&mut self, _llid: u8, _payload: &[u8]) {}

    fn diag_control_opcode(&mut self, _opcode: u8) {}

    fn note_bad_pdu(&mut self, header: u8, len: usize) {
        if diag_get(DIAG_BAD_PDU) == 0 {
            diag_put(
                DIAG_BAD_PDU,
                1 | (u32::from(header) << 8) | ((len as u32) << 16),
            );
        }
    }

    fn note_rx_frame(&mut self, _len: usize) {}

    fn note_rx_oversize(&mut self) {}

    fn note_start_req_queued(&mut self) {
        diag_inc(DIAG_START_REQ_QUEUED);
    }

    fn note_start_rsp_queued(&mut self) {
        diag_inc(DIAG_START_RSP_QUEUED);
    }

    fn diag_skipped_event(&mut self) {
        diag_inc(DIAG_SKIPPED_EVENTS);
    }

    fn resolve_peer(&mut self, soft: &mut SoftRunner, info: &mut ConnectionInfo) {
        // A resolved identity is the only case where Peer_RPA is valid, and
        // the resolution runs here, on the idle path, before the Host sees it.
        #[cfg(feature = "privacy")]
        if info.peer_address_type != 0 && wchble::ll::privacy::is_resolvable(info.peer_address) {
            info.peer_rpa = Some(info.peer_address);
            let started = self.clock.now_us();
            info.peer_identity = soft
                .resolve_pending_peer()
                .or_else(|| soft.resolve_peer(info.peer_address, true))
                .or_else(|| bond::resolve_identity(info.peer_address))
                .or_else(|| bond::resolve_identity_boot(info.peer_address));
            privacy::note_resolve(self.clock.now_us().wrapping_sub(started));
        }
        #[cfg(not(feature = "privacy"))]
        let _ = (soft, info);
    }

    fn published_connection(&mut self, soft: &mut SoftRunner) {
        #[cfg(feature = "privacy")]
        privacy::note_connection(soft);
        #[cfg(not(feature = "privacy"))]
        let _ = soft;
    }

    fn publish_x1(&mut self, snapshot: &X1Snapshot) {
        publish_x1(snapshot);
    }

    fn idle_gap(&mut self, soft: &mut SoftRunner, deadline: u32, until: u32) {
        if self.poll_app_in_gap.get() {
            flush_bonds(
                &mut self.stores.bonds,
                &mut self.stores.att,
                self.clock,
                Some(deadline),
            );
            idle(soft, self.app.as_mut(), self.app_stats, self.clock, until);
        } else {
            self.idle_until.set(Some((deadline, until)));
        }
    }

    fn after_close(&mut self, soft: &mut SoftRunner) {
        #[cfg(feature = "privacy")]
        privacy::snapshot(soft);
        #[cfg(not(feature = "privacy"))]
        let _ = soft;
        flush_bonds(
            &mut self.stores.bonds,
            &mut self.stores.att,
            self.clock,
            None,
        );
    }

    fn on_disconnect_request(&mut self, reason: u8) {
        diag_disconnect(reason);
    }

    fn pre_iteration(&mut self) {
        time_driver::advance(self.clock.now_us());
    }
}

fn publish_x1(x: &X1Snapshot) {
    use host::{
        x1_put, X1_ADV_CHSEL, X1_ALGORITHM, X1_EVENT_COUNTER, X1_FEATURE_EXCHANGE,
        X1_HOST_FRAGMENTS, X1_HOST_PACKETS_SEGMENTED, X1_INIT_CHSEL, X1_LAST_ERROR,
        X1_LENGTH_REQ_RX, X1_LENGTH_REQ_TX, X1_LENGTH_RSP_RX, X1_LENGTH_RSP_TX, X1_MAGIC,
        X1_MAGIC_INDEX, X1_MAX_RX_PDU, X1_MAX_TX_PDU, X1_RX_OCTETS, X1_RX_OVER_27, X1_RX_PDUS,
        X1_RX_TIME, X1_TX_OCTETS, X1_TX_OVER_27, X1_TX_PDUS, X1_TX_TIME, X1_VERSION,
        X1_VERSION_INDEX,
    };
    x1_put(X1_MAGIC_INDEX, X1_MAGIC);
    x1_put(X1_VERSION_INDEX, X1_VERSION);
    x1_put(X1_ALGORITHM, u32::from(x.algorithm));
    x1_put(X1_EVENT_COUNTER, u32::from(x.event_counter));
    x1_put(X1_ADV_CHSEL, u32::from(x.adv_chsel));
    x1_put(X1_INIT_CHSEL, u32::from(x.init_chsel));
    x1_put(X1_LENGTH_REQ_RX, x.length_req_rx);
    x1_put(X1_LENGTH_RSP_RX, x.length_rsp_rx);
    x1_put(X1_LENGTH_REQ_TX, x.length_req_tx);
    x1_put(X1_LENGTH_RSP_TX, x.length_rsp_tx);
    x1_put(X1_TX_OCTETS, u32::from(x.tx_octets));
    x1_put(X1_RX_OCTETS, u32::from(x.rx_octets));
    x1_put(X1_TX_TIME, u32::from(x.tx_time));
    x1_put(X1_RX_TIME, u32::from(x.rx_time));
    x1_put(X1_MAX_TX_PDU, u32::from(x.max_tx_pdu));
    x1_put(X1_MAX_RX_PDU, u32::from(x.max_rx_pdu));
    x1_put(X1_RX_OVER_27, x.rx_over_27);
    x1_put(X1_TX_OVER_27, x.tx_over_27);
    x1_put(X1_HOST_PACKETS_SEGMENTED, x.host_packets_segmented);
    x1_put(X1_HOST_FRAGMENTS, x.host_fragments);
    x1_put(X1_TX_PDUS, x.tx_pdus);
    x1_put(X1_RX_PDUS, x.rx_pdus);
    x1_put(X1_FEATURE_EXCHANGE, u32::from(x.feature_exchange));
    x1_put(X1_LAST_ERROR, x.last_error);
    use host::{
        phy_put, PHY_CHANGES, PHY_IND_COUNTER, PHY_IND_INSTANT, PHY_IND_M2S, PHY_IND_S2M,
        PHY_INVALID, PHY_REQ_RX, PHY_REQ_TX, PHY_RSP_RX, PHY_RSP_TX, PHY_RX, PHY_TX, PHY_UPDATE_RX,
    };
    phy_put(PHY_TX, u32::from(x.phy_tx));
    phy_put(PHY_RX, u32::from(x.phy_rx));
    phy_put(PHY_REQ_TX, x.phy_req_tx);
    phy_put(PHY_REQ_RX, x.phy_req_rx);
    phy_put(PHY_RSP_TX, x.phy_rsp_tx);
    phy_put(PHY_RSP_RX, x.phy_rsp_rx);
    phy_put(PHY_UPDATE_RX, x.phy_update_rx);
    phy_put(PHY_CHANGES, x.phy_changes);
    phy_put(PHY_INVALID, x.phy_invalid);
    phy_put(PHY_IND_M2S, u32::from(x.phy_ind.0));
    phy_put(PHY_IND_S2M, u32::from(x.phy_ind.1));
    phy_put(PHY_IND_INSTANT, u32::from(x.phy_ind_instant));
    phy_put(PHY_IND_COUNTER, u32::from(x.phy_ind_counter));
}

fn host_snapshot(stats: &host::HostStats) {
    for i in 0..host::HOST_STATS_WORDS {
        unsafe {
            core::ptr::addr_of_mut!(HOST_STATS)
                .cast::<u32>()
                .add(i)
                .write_volatile(stats.word(i));
        }
    }
}

#[cfg(feature = "secure")]
fn save_guard_us() -> u32 {
    // CH582/CH583 sector erase is 16 ms typical and 30 ms maximum, so a save
    // inside a connection gap waits for a window that covers that bound.
    let observed = bond::value(bond::STAT_MAX_SAVE_US) + 2_000;
    observed.max(32_000)
}

#[cfg(feature = "secure")]
fn record_save_time(clock: &Clock, started: u32) {
    let took = clock.now_us().wrapping_sub(started);
    bond::set(bond::STAT_LAST_SAVE_US, took);
    bond::observe_max(bond::STAT_MAX_SAVE_US, took);
}

#[cfg(feature = "privacy")]
fn persist_irk(store: &mut BondStore, irk: &[u8; 16], bonds: &[PersistedBond]) -> bool {
    let mut payload = [0u8; MAX_PAYLOAD];
    let Ok(len) = encode_bonds(&bond::local_identity(), irk, bonds, &mut payload) else {
        return false;
    };
    for _ in 0..2 {
        bond::bump(bond::STAT_SAVE_ATTEMPTS);
        if store.save(&payload[..len]).is_ok() {
            bond::bump(bond::STAT_SAVE_OK);
            return true;
        }
        bond::bump(bond::STAT_SAVE_FAIL);
    }
    false
}

#[cfg(not(feature = "secure"))]
fn flush_bonds(_: &mut BondStore, _: &mut BondStore, _: &Clock, _: Option<u32>) {}

#[cfg(feature = "secure")]
fn flush_bonds(
    store: &mut BondStore,
    att_store: &mut BondStore,
    clock: &Clock,
    deadline: Option<u32>,
) {
    let signals = bond::signals();
    let att_signals = client_att::signals();
    if signals.writes_blocked.get() || signals.wipe_pending_restart.get() {
        if signals.take_pending().is_some() {
            bond::bump(bond::STAT_BLOCKED_SAVES);
        }
        att_signals.discard_pending();
    }
    if let Some(deadline) = deadline {
        if reached(clock.now_us().wrapping_add(save_guard_us()), deadline) {
            bond::bump(bond::STAT_DEFERRED);
            return;
        }
    }
    if att_signals.wipe.take() {
        att_signals.discard_pending();
        let started = clock.now_us();
        match att_store.erase_all() {
            Ok(()) => client_att::bump(client_att::STAT_SAVE_OK),
            Err(_) => {
                client_att::bump(client_att::STAT_SAVE_FAIL);
                client_att::set(client_att::STAT_LAST_ERROR, 1);
            }
        }
        record_save_time(clock, started);
        return;
    }
    if att_signals.delete.take() {
        att_signals.discard_pending();
        let started = clock.now_us();
        match att_store.clear() {
            Ok(()) => client_att::bump(client_att::STAT_SAVE_OK),
            Err(_) => {
                client_att::bump(client_att::STAT_SAVE_FAIL);
                client_att::set(client_att::STAT_LAST_ERROR, 2);
            }
        }
        record_save_time(clock, started);
        return;
    }
    if signals.wipe.take() {
        signals.discard_pending();
        let started = clock.now_us();
        bond::bump(bond::STAT_CLEAR_REQUESTS);
        match store.erase_all() {
            Ok(()) => {
                bond::bump(bond::STAT_CLEAR_OK);
                signals.wipe_pending_restart.set(true);
                bond::set_local_irk(&[0; 16]);
                #[cfg(feature = "privacy")]
                privacy::set_flag(privacy::FLAG_WIPE_PENDING);
            }
            Err(_) => {
                bond::bump(bond::STAT_CLEAR_FAIL);
                bond::set(bond::STAT_LAST_ERROR, 1);
            }
        }
        record_save_time(clock, started);
        att_signals.wipe.set(true);
        return;
    }
    if signals.delete.take() {
        signals.discard_pending();
        let started = clock.now_us();
        bond::bump(bond::STAT_CLEAR_REQUESTS);
        match store.clear() {
            Ok(()) => bond::bump(bond::STAT_CLEAR_OK),
            Err(_) => {
                bond::bump(bond::STAT_CLEAR_FAIL);
                bond::set(bond::STAT_LAST_ERROR, 1);
            }
        }
        record_save_time(clock, started);
        att_signals.delete.set(true);
        return;
    }
    if signals.fault.take() {
        #[cfg(feature = "bond-fault")]
        {
            let mut payload = [0u8; MAX_PAYLOAD];
            let started = clock.now_us();
            match store.load(&mut payload) {
                Ok(Some(len)) => match store.save_with_fault(&payload[..len], len / 2) {
                    Err(wchble::storage::StoreError::Injected) => {
                        bond::bump(bond::STAT_FAULT_INJECTED)
                    }
                    _ => bond::bump(bond::STAT_SAVE_FAIL),
                },
                _ => bond::bump(bond::STAT_SAVE_FAIL),
            }
            record_save_time(clock, started);
        }
        #[cfg(not(feature = "bond-fault"))]
        bond::bump(bond::STAT_SAVE_FAIL);
        return;
    }
    if let Some(snapshot) = signals.take_pending() {
        let mut records = [PersistedBond::empty(); MAX_BONDS];
        let mut count = 0usize;
        for entry in &snapshot {
            if count == MAX_BONDS {
                break;
            }
            records[count] = bond::from_bond(entry);
            count += 1;
        }
        let mut payload = [0u8; MAX_PAYLOAD];
        let len = match encode_bonds(
            &bond::local_identity(),
            &bond::local_irk(),
            &records[..count],
            &mut payload,
        ) {
            Ok(len) => len,
            Err(_) => {
                bond::bump(bond::STAT_SAVE_FAIL);
                bond::set(bond::STAT_LAST_ERROR, 2);
                return;
            }
        };
        bond::bump(bond::STAT_SAVE_ATTEMPTS);
        let started = clock.now_us();
        match store.save(&payload[..len]) {
            Ok(()) => {
                bond::bump(bond::STAT_SAVE_OK);
                if deadline.is_none() {
                    bond::bump(bond::STAT_SAVE_ON_DISCONNECT);
                }
            }
            Err(_) => {
                bond::bump(bond::STAT_SAVE_FAIL);
                bond::set(bond::STAT_LAST_ERROR, 3);
            }
        }
        record_save_time(clock, started);
        return;
    }
    let Some(snapshot) = att_signals.take_pending() else {
        return;
    };
    let mut records = [client_att::ClientAttRecord::empty(); client_att::MAX_CLIENT_ATT];
    let mut count = 0usize;
    for record in &snapshot {
        if count == client_att::MAX_CLIENT_ATT {
            break;
        }
        records[count] = *record;
        count += 1;
    }
    let mut payload = [0u8; client_att::MAX_PAYLOAD];
    let len = match client_att::encode_client_att(
        &bond::local_identity(),
        &records[..count],
        &mut payload,
    ) {
        Ok(len) => len,
        Err(_) => {
            client_att::bump(client_att::STAT_SAVE_FAIL);
            client_att::set(client_att::STAT_LAST_ERROR, 3);
            return;
        }
    };
    client_att::bump(client_att::STAT_SAVE_ATTEMPTS);
    let started = clock.now_us();
    match att_store.save(&payload[..len]) {
        Ok(()) => client_att::bump(client_att::STAT_SAVE_OK),
        Err(_) => {
            client_att::bump(client_att::STAT_SAVE_FAIL);
            client_att::set(client_att::STAT_LAST_ERROR, 4);
        }
    }
    record_save_time(clock, started);
}

#[inline(never)]
fn poll_host<F: Future>(future: Pin<&mut F>) -> bool {
    let mut cx = Context::from_waker(Waker::noop());
    future.poll(&mut cx).is_ready()
}

// Keep HCI dispatch temporaries off the stack during a Host poll.
#[inline(never)]
fn pump_controller(soft: &mut SoftRunner) {
    soft.pump_once();
}

fn idle<F: Future>(
    soft: &mut SoftRunner,
    mut future: Pin<&mut F>,
    stats: &host::HostStats,
    clock: &Clock,
    until: u32,
) {
    for _ in 0..4 {
        time_driver::advance(clock.now_us());
        let before = clock.now_us();
        if reached(before.wrapping_add(2_000), until) {
            break;
        }
        pump_controller(soft);
        if let Some(failure) = soft.last_command_failure() {
            diag_put(DIAG_HCI_FAILURE, failure);
        }
        if poll_host(future.as_mut()) {
            inc(63);
        }
        let took = clock.now_us().wrapping_sub(before);
        // Pairing-window polls may hold LESC P-256; boot polls with no live
        // link cannot starve a connection, so they are not measured.
        #[cfg(feature = "secure")]
        let pairing = matches!(
            stats.word(host::STAT_SECURITY),
            host::SECURITY_REQUESTED | host::SECURITY_PAIRED
        );
        #[cfg(not(feature = "secure"))]
        let pairing = false;
        if soft.any_link_connected() {
            let slot = if pairing { 60 } else { 61 };
            if took > get(slot) {
                put(slot, took);
            }
        }
        if took > 100_000 {
            diag_inc(DIAG_SLOW_POLLS);
        }
        if reached(clock.now_us(), until) {
            inc(62);
            break;
        }
    }
    host_snapshot(stats);
}

#[inline(never)]
fn init_soft() -> &'static mut SoftRunner {
    let dst = SOFT.uninit().as_mut_ptr();
    // SAFETY: StaticCell provides unique, uninitialized writable storage here.
    unsafe {
        SoftRunner::new_in_place(dst);
        &mut *dst
    }
}

/// One advertising-window RX through the shared link receive. The engine stays
/// running after a packet when a response is primed; the caller must stop it.
#[allow(clippy::too_many_arguments)]
#[link_section = ".highcode"]
#[inline(never)]
fn receive_adv<F: Future>(
    radio: &mut Ch583Radio,
    clock: &Clock,
    soft: &mut SoftRunner,
    app: Pin<&mut F>,
    app_stats: &host::HostStats,
    stores: &mut Stores,
    rx: &mut DmaBuf<RX_DMA_MIN>,
    channel: u8,
    until: u32,
    expires: u32,
    led: &mut StatusLed<'_>,
) -> Option<link::Received> {
    let mut arm_times = [0; 2];
    // SAFETY: `rx` is a static DMA buffer. A miss after arm stops the engine.
    // An early miss, before the window is armed, does not. A packet leaves a
    // primed engine running; the caller stops it.
    let received = {
        let idle_until = Cell::new(None);
        let poll_app_in_gap = Cell::new(false);
        let extras = Extra {
            app,
            app_stats,
            clock,
            stores,
            idle_until: &idle_until,
            poll_app_in_gap: &poll_app_in_gap,
        };
        let mut host = RunnerHost::new(soft, extras);
        unsafe {
            link::receive(
                radio,
                clock,
                &mut host,
                rx,
                until,
                expires,
                700,
                &mut arm_times,
            )
        }
    };
    match received {
        RxResult::Packet(packet) if packet.len <= 40 => {
            if !packet.crc_ok {
                inc(STAT_ADV_CRC_ERR);
                trace_at(
                    clock.now_us(),
                    10,
                    0,
                    channel,
                    rx.0[0],
                    packet.air_len,
                    packet.end,
                    0,
                );
            }
            Some(packet)
        }
        RxResult::Packet(_) => {
            inc(9);
            stop(radio, clock, led);
            None
        }
        RxResult::Missed => None,
        RxResult::Stopped => {
            inc(22);
            put(2, 0xee);
            fault_park(led, clock);
        }
    }
}

// End the LL step's stack frame before running the Host in the idle gap.
#[inline(never)]
unsafe fn step_connection<F: Future>(
    session: &mut Session,
    host: &mut RunnerHost<'_, Extra<'_, F>>,
    radio: &mut Ch583Radio,
    clock: &Clock,
    rx: &mut DmaBuf<RX_DMA_MIN>,
    tx: &mut DmaBuf<MAX_PDU>,
    finish: u32,
) -> Control {
    unsafe { link::step_budget(session, host, radio, clock, rx, tx, finish) }
}

// Constructing Session creates a large temporary. Keep it out of the function
// that polls the Host in the link idle gap, where that storage would otherwise
// remain part of the active stack frame.
#[inline(never)]
unsafe fn init_session(
    session: *mut Session,
    soft: &mut SoftRunner,
    params: ConnectParams,
    end: u32,
    began: u32,
) {
    let mut enc_rsp_random = [0u8; 12];
    soft.fill_random(&mut enc_rsp_random);
    session.write(Session::new(
        params,
        soft.ll.adv.chsel,
        end,
        began,
        enc_rsp_random,
        LOCAL_FEATURES,
    ));
}

#[allow(clippy::too_many_arguments)]
#[inline(never)]
fn run_connection<F: Future>(
    radio: &mut Ch583Radio,
    clock: &Clock,
    soft: &mut SoftRunner,
    app: Pin<&mut F>,
    app_stats: &host::HostStats,
    stores: &mut Stores,
    rx: &mut DmaBuf<RX_DMA_MIN>,
    tx: &mut DmaBuf<MAX_PDU>,
    params: ConnectParams,
    end: u32,
    finish: u32,
    led: &mut StatusLed<'_>,
) {
    let began = clock.now_us();
    // SAFETY: single-threaded. Each connection overwrites the previous session
    // before it is used, and the radio is stopped whenever this returns.
    let session = unsafe {
        let slot = core::ptr::addr_of_mut!(SESSION).cast::<Session>();
        init_session(slot, soft, params, end, began);
        &mut *slot
    };
    #[cfg(feature = "privacy")]
    if soft.ll.adv.random_addr && wchble::ll::privacy::is_resolvable(soft.ll.adv.own_addr) {
        session.set_own_rpa(soft.ll.adv.own_addr);
    }
    let idle_until = Cell::new(None);
    let poll_app_in_gap = Cell::new(false);
    let extras = Extra {
        app,
        app_stats,
        clock,
        stores,
        idle_until: &idle_until,
        poll_app_in_gap: &poll_app_in_gap,
    };
    let mut host = RunnerHost::new(soft, extras);
    radio.set_aa_crc(params.access_addr, params.crc_init);
    put(2, 3);
    put(37, 0);
    // An expired run budget must not wrap into a near-2^32 us window. Pass a
    // zero remainder so the scheduler still reserves a full T_terminate.
    let budget = if reached(began, finish) {
        0
    } else {
        finish.wrapping_sub(began)
    };
    let (terminate_at, finish) =
        link::budget_schedule(began, budget, params.timeout, params.interval);
    let mut terminating = false;
    loop {
        led.update(clock.now_us(), LedState::Connected);
        if !terminating && reached(clock.now_us(), terminate_at) {
            session.request_owner_terminate(&mut host, clock.now_us());
            terminating = true;
        }
        // SAFETY: rx/tx are static cells; StopTimeout parks without reuse.
        match unsafe { step_connection(session, &mut host, radio, clock, rx, tx, finish) } {
            Control::Continue => {
                if let Some((deadline, mut until)) = idle_until.take() {
                    if !terminating && reached(until, terminate_at) {
                        until = terminate_at;
                    }
                    // Re-enter the callback only after the deeper LL stack
                    // has unwound, and keep the real RF deadline.
                    poll_app_in_gap.set(true);
                    host.idle_gap(deadline, until);
                    poll_app_in_gap.set(false);
                }
            }
            Control::Closed(_) | Control::Reset => {
                put(2, 2);
                return;
            }
            Control::Finish => {
                // Cap reached before a terminate PDU was queued.
                if !link::close_session(&mut host, radio, clock, &*session, 0x16) {
                    inc(22);
                    put(2, 0xee);
                    fault_park(led, clock);
                }
                put(2, 2);
                return;
            }
            Control::StopTimeout => {
                inc(22);
                put(2, 0xee);
                fault_park(led, clock);
            }
        }
    }
}

enum AdvOutcome {
    Continue,
    #[cfg(feature = "privacy")]
    EndEvent,
    Connect(ConnectParams, u32),
}

// The advertising scheduler and Host polling can run from flash; only the
// short receive/turnaround path in `receive_adv` stays in SRAM.
#[allow(clippy::too_many_arguments)]
#[inline(never)]
fn advertise_on_channel<F: Future>(
    radio: &mut Ch583Radio,
    clock: &Clock,
    soft: &mut SoftRunner,
    mut app: Pin<&mut F>,
    app_stats: &host::HostStats,
    stores: &mut Stores,
    adv: &[u8],
    rsp: &[u8],
    rx: &mut DmaBuf<RX_DMA_MIN>,
    channel: u8,
    finish: u32,
    led: &mut StatusLed<'_>,
) -> AdvOutcome {
    let own_addr = soft.ll.adv.own_addr;
    let random_addr = soft.ll.adv.random_addr;
    radio.set_channel(channel).unwrap();
    inc(3);
    // SAFETY: `tx_basic` completes the DMA, starts none on `Late`, or stops
    // the engine on error; the frame only has to live for the call.
    if unsafe { radio.tx_basic(clock, adv, 10_000, None) }.is_err() {
        inc(5);
        stop(radio, clock, led);
        return AdvOutcome::Continue;
    }
    inc(4);
    let Some(packet) = receive_adv(
        radio,
        clock,
        soft,
        app.as_mut(),
        app_stats,
        stores,
        rx,
        channel,
        clock.now_us().wrapping_add(600),
        finish,
        led,
    ) else {
        return AdvOutcome::Continue;
    };
    let pdu = &rx.0[..packet.len];
    if soft.ll.adv.validate_scan_req(pdu, packet.crc_ok) {
        let scanner = [pdu[2], pdu[3], pdu[4], pdu[5], pdu[6], pdu[7]];
        if soft.scan_request_allowed(scanner, pdu[0] & 0x40 != 0) {
            inc(10);
            // CH583 sends this in software, so allow the backend's TX setup
            // lead before its scheduled start.
            let start = packet.end.wrapping_add(radio.response_lead_us());
            // SAFETY: `rsp_buf` is static and unchanged.
            match unsafe { radio.respond(clock, rsp, start) } {
                Ok(Response::Completed) => inc(11),
                Ok(Response::Unconfirmed) => inc(62),
                Err(_) => inc(12),
            }
        }
        stop(radio, clock, led);
    } else if pdu[0] & 0x0f == 5 {
        stop(radio, clock, led);
        inc(13);
        match ConnectParams::parse(pdu, packet.crc_ok, own_addr, random_addr) {
            Ok(params) => {
                #[cfg(feature = "privacy")]
                {
                    let started = clock.now_us();
                    let accepted = soft.admit_connection(params.peer_addr, params.peer_random);
                    privacy::note_admit(clock.now_us().wrapping_sub(started));
                    if !accepted {
                        return AdvOutcome::EndEvent;
                    }
                }
                inc(14);
                put(45, u32::from(params.interval));
                put(46, u32::from(params.hop));
                put(
                    47,
                    u32::from_le_bytes(params.channel_map[..4].try_into().unwrap()),
                );
                put(48, u32::from(params.channel_map[4]));
                let conn = PeripheralConnection::new(params, packet.end, false);
                put(49, conn.event_start_us());
                put(50, u32::from(params.win_size) * 1250);
                put(53, u32::from(conn.channel()));
                trace_at(
                    clock.now_us(),
                    1,
                    0,
                    channel,
                    pdu[0],
                    pdu[1],
                    params.access_addr,
                    packet.end,
                );
                return AdvOutcome::Connect(params, packet.end);
            }
            Err(error) => {
                inc(9);
                stop(radio, clock, led);
                trace_at(
                    clock.now_us(),
                    2,
                    0,
                    channel,
                    pdu[0],
                    pdu[1],
                    error as u32,
                    packet.end,
                );
            }
        }
    } else {
        inc(9);
        stop(radio, clock, led);
    }
    AdvOutcome::Continue
}

#[allow(clippy::too_many_arguments)]
fn advertise<F: Future>(
    radio: &mut Ch583Radio,
    clock: &Clock,
    soft: &mut SoftRunner,
    mut app: Pin<&mut F>,
    app_stats: &host::HostStats,
    stores: &mut Stores,
    adv_buf: &mut DmaBuf<64>,
    rsp_buf: &mut DmaBuf<64>,
    rx: &mut DmaBuf<RX_DMA_MIN>,
    data_buf: &mut DmaBuf<MAX_PDU>,
    finish: u32,
    led: &mut StatusLed<'_>,
) {
    let mut rng = clock.now_us() | 1;
    while !reached(clock.now_us(), finish) {
        led.update(clock.now_us(), LedState::Advertising);
        if let Some(request) = soft.bridge.take_radio_request() {
            match request {
                RadioRequest::Reset => {
                    stop(radio, clock, led);
                    soft.bridge.reset_finished();
                    soft.reset_radio_stopped();
                    put(2, 2);
                }
                RadioRequest::Disconnect { reason } => diag_disconnect(reason),
            }
        }
        flush_bonds(&mut stores.bonds, &mut stores.att, clock, None);
        #[cfg(feature = "privacy")]
        {
            bond::signals().rl_ready.set(
                bond::rl_expected()
                    .iter()
                    .all(|&(kind, address, irk)| soft.privacy_has_peer(kind, address, &irk)),
            );
            soft.poll_privacy(clock.now_us());
        }
        let Some(adv_len) = soft.build_adv_pdu(&mut adv_buf.0) else {
            idle(
                soft,
                app.as_mut(),
                app_stats,
                clock,
                clock.now_us().wrapping_add(5_000),
            );
            continue;
        };
        let Some(rsp_len) = soft.ll.adv.build_scan_rsp(&mut rsp_buf.0) else {
            inc(63);
            put(2, 0xe3);
            fault_park(led, clock);
        };
        let channel_map = soft.ll.adv.channel_map;
        let event_start = clock.now_us();
        radio.set_phy(PhyMode::Rate1m, PhyMode::Rate1m);
        radio.set_aa_crc(0x8e89_bed6, 0x55_5555);
        for channel in [37u8, 38, 39] {
            if channel_map & (1 << (channel - 37)) == 0 {
                continue;
            }
            if reached(clock.now_us(), finish) {
                break;
            }
            match advertise_on_channel(
                radio,
                clock,
                soft,
                app.as_mut(),
                app_stats,
                stores,
                &adv_buf.0[..adv_len],
                &rsp_buf.0[..rsp_len],
                rx,
                channel,
                finish,
                led,
            ) {
                AdvOutcome::Continue => {}
                #[cfg(feature = "privacy")]
                AdvOutcome::EndEvent => break,
                AdvOutcome::Connect(params, end) => {
                    run_connection(
                        radio,
                        clock,
                        soft,
                        app.as_mut(),
                        app_stats,
                        stores,
                        rx,
                        data_buf,
                        params,
                        end,
                        finish,
                        led,
                    );
                    stop(radio, clock, led);
                    radio.set_phy(PhyMode::Rate1m, PhyMode::Rate1m);
                    radio.set_aa_crc(0x8e89_bed6, 0x55_5555);
                    break;
                }
            }
        }
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        let interval_us = soft.adv_interval_us() + rng % 10_001;
        let next = event_start.wrapping_add(interval_us);
        while !reached(clock.now_us(), next) && !reached(clock.now_us(), finish) {
            idle(soft, app.as_mut(), app_stats, clock, next);
            if !soft.adv_enabled() {
                break;
            }
        }
    }
}

/// Seed the controller DRBG from ADC temperature noise and give the Host a
/// second stream drawn from it. Refuses a stuck converter.
#[cfg(feature = "secure")]
#[inline(never)]
fn seed_entropy(adc_peri: hal::Peri<'_, hal::peripherals::ADC>, soft: &mut SoftRunner) -> bool {
    use wchble::rand::EntropyPool;
    let mut pool = EntropyPool::new();
    let mut adc = hal::adc::Adc::new(adc_peri, hal::adc::Config::default());
    let mut temperature = adc.enable_temperature();
    let mut values = [0u32; 32];
    let mut distinct = 0usize;
    let mut count = 0u32;
    let mut min = u32::MAX;
    let mut max = 0u32;
    for _ in 0..128 {
        if let Ok(value) = adc.blocking_read(&mut temperature) {
            let value = u32::from(value);
            pool.add_sample(value);
            pool.add_sample(hal::pac::SYSTICK.cntl().read().cntl());
            count += 1;
            min = min.min(value);
            max = max.max(value);
            if !values[..distinct].contains(&value) && distinct < values.len() {
                values[distinct] = value;
                distinct += 1;
            }
        }
    }
    let entropy_ok = count >= 64 && max.wrapping_sub(min) >= 2 && distinct >= 4;
    if !entropy_ok {
        return false;
    }
    let seed = pool.seed();
    let _ = soft.set_entropy_seed(&seed);
    // Advance the controller stream, then seed the Host from fresh output.
    let mut host_seed = [0u8; 32];
    soft.fill_random(&mut host_seed);
    rng::seed(&host_seed);
    sec_put(
        1,
        1 | (1 << 8) | (u32::from(rng::seeded()) << 9) | (u32::from(soft.entropy_seeded()) << 10),
    );
    true
}

/// Load persisted bonds and client-ATT state, and under `privacy` the local IRK.
#[cfg(feature = "secure")]
#[inline(never)]
fn load_stores(
    store: &mut BondStore,
    att_store: &mut BondStore,
    clock: &Clock,
) -> Option<[u8; 16]> {
    #[allow(unused_mut, unused_variables)]
    let mut privacy_irk: Option<[u8; 16]> = None;
    #[cfg(feature = "secure")]
    {
        bond::set(0, bond::BOND_MAGIC);
        bond::set(1, 1);
        client_att::set(client_att::STAT_MAGIC, client_att::CATT_MAGIC);
        client_att::set(client_att::STAT_VERSION, client_att::CATT_VERSION);
        let mut boot_bonds = [PersistedBond::empty(); MAX_BONDS];
        let mut local_irk = [0u8; 16];
        let mut payload = [0u8; MAX_PAYLOAD];
        let read_started = clock.now_us();
        match store.load(&mut payload) {
            Ok(Some(len)) => {
                match decode_bonds(&payload[..len], &bond::local_identity(), &mut boot_bonds) {
                    Ok(Some(decoded)) => {
                        local_irk = decoded.local_irk;
                        bond::set(bond::STAT_LOAD_RESULT, bond::LOAD_VALID);
                        bond::set(bond::STAT_RECORDS_LOADED, decoded.bonds.len() as u32);
                        bond::set(
                            bond::STAT_WINNER_SLOT,
                            store.active_slot().unwrap_or(0) as u32,
                        );
                        bond::set(bond::STAT_WINNER_SEQ, store.seq());
                        bond::set_boot_bonds(decoded.bonds);
                    }
                    Ok(None) => {
                        bond::set(bond::STAT_LOAD_RESULT, bond::LOAD_FOREIGN);
                        bond::bump(bond::STAT_IDENTITY_MISMATCH);
                    }
                    Err(_) => bond::set(bond::STAT_LOAD_RESULT, bond::LOAD_CORRUPT),
                }
            }
            Ok(None) => bond::set(bond::STAT_LOAD_RESULT, bond::LOAD_NONE),
            Err(_) => {
                bond::set(bond::STAT_LOAD_RESULT, bond::LOAD_IO);
                bond::set(bond::STAT_LAST_ERROR, 4);
            }
        }
        let mut boot_att = [client_att::ClientAttRecord::empty(); client_att::MAX_CLIENT_ATT];
        let mut att_payload = [0u8; client_att::MAX_PAYLOAD];
        match att_store.load(&mut att_payload) {
            Ok(Some(len)) => match client_att::decode_client_att(
                &att_payload[..len],
                &bond::local_identity(),
                &mut boot_att,
            ) {
                Ok(Some(count)) => {
                    client_att::set(client_att::STAT_LOAD_RESULT, client_att::LOAD_VALID);
                    client_att::set(client_att::STAT_RECORDS_LOADED, count as u32);
                    client_att::set_boot_records(&boot_att[..count]);
                }
                Ok(None) => {
                    client_att::set(client_att::STAT_LOAD_RESULT, client_att::LOAD_FOREIGN);
                    client_att::bump(client_att::STAT_IDENTITY_MISMATCH);
                }
                Err(_) => client_att::set(client_att::STAT_LOAD_RESULT, client_att::LOAD_CORRUPT),
            },
            Ok(None) => client_att::set(client_att::STAT_LOAD_RESULT, client_att::LOAD_NONE),
            Err(_) => {
                client_att::set(client_att::STAT_LOAD_RESULT, client_att::LOAD_IO);
                client_att::set(client_att::STAT_LAST_ERROR, 5);
            }
        }
        bond::set(
            bond::STAT_BOOT_READ_US,
            clock.now_us().wrapping_sub(read_started),
        );
        #[cfg(feature = "privacy")]
        {
            let load = bond::value(bond::STAT_LOAD_RESULT);
            let records = bond::value(bond::STAT_RECORDS_LOADED);
            if matches!(
                load,
                bond::LOAD_IO | bond::LOAD_CORRUPT | bond::LOAD_FOREIGN
            ) {
                bond::signals().writes_blocked.set(true);
                privacy::set_flag(privacy::FLAG_WRITES_BLOCKED);
                local_irk = [0; 16];
            } else if load == bond::LOAD_VALID && local_irk != [0; 16] {
                // Same identity key across the reboot.
            } else {
                if load == bond::LOAD_VALID && records > 0 {
                    privacy::set_flag(privacy::FLAG_IRK_MISSING);
                }
                let mut fresh = [0u8; 16];
                rng::fill(&mut fresh);
                local_irk = fresh;
                if !persist_irk(store, &local_irk, bond::boot_bonds()) {
                    privacy::set_flag(privacy::FLAG_IRK_UNPERSISTED);
                    local_irk = [0; 16];
                    bond::set(bond::STAT_LAST_ERROR, 6);
                }
            }
            bond::set_rl_expected(bond::boot_bonds());
            if local_irk != [0; 16] {
                privacy_irk = Some(local_irk);
            }
        }
        bond::set_local_irk(&local_irk);
    }
    privacy_irk
}

#[entry]
fn main() -> ! {
    // Leave a stack watermark for SWD inspection after the finite run. The
    // linker leaves this interval unused and the loop never touches this frame.
    unsafe {
        core::arch::asm!(
            "la {ptr}, _ebss",
            "li {mark}, 0x5aa55aa5",
            "2:",
            "bgeu {ptr}, sp, 3f",
            "sw {mark}, 0({ptr})",
            "addi {ptr}, {ptr}, 4",
            "j 2b",
            "3:",
            ptr = out(reg) _,
            mark = out(reg) _,
            options(nostack),
        );
    }
    let p = hal::init(rcc::Config::hse_nearest(Hertz(60_000_000)).into());
    let mut led = StatusLed::new(Output::new(p.PB4, Level::High, Speed::Low));
    // HSE/PLL nominal is more accurate than the RC-referenced delay estimate.
    let hz = hal::rcc::clocks().sysclk.0;
    let clock = Clock {
        ticks: Cell::new(ExtendingTicks::new(hal::pac::SYSTICK.cntl().read().cntl())),
        rate: TickRate::new(hz).unwrap(),
    };
    put(0, 0x5335_3832);
    put(1, 1);
    put(2, 1);
    put(35, hz);
    sec_put(0, SEC_MAGIC);
    sec_put(1, 1);
    let scratch = SCRATCH.init(DmaBuf::zeroed());
    let rx = RX.init(DmaBuf::zeroed());
    let adv_buf = ADV.init(DmaBuf::zeroed());
    let rsp_buf = RSP.init(DmaBuf::zeroed());
    let data_buf = DATA.init(DmaBuf::zeroed());
    let mut radio = new_radio_with_dma(&mut scratch.0).unwrap();
    if radio.init(&clock).is_err() {
        put(2, 0xe1);
        fault_park(&mut led, &clock);
    }
    radio.set_phy(PhyMode::Rate1m, PhyMode::Rate1m);
    stop(&mut radio, &clock, &mut led);
    clock.delay_us(500_000);
    let controller = wchble::hci::new();
    let soft = init_soft();
    #[cfg(feature = "secure")]
    if !seed_entropy(p.ADC, soft) {
        put(2, 0xe2);
        fault_park(&mut led, &clock);
    }
    soft.set_le_features(LOCAL_FEATURES);
    soft.ll.adv.chsel = true;
    #[cfg(feature = "secure")]
    let mut stores = Stores {
        bonds: DualCopyStore::new(Ch583DataFlash, Ch583DataFlash::BOND_SLOTS),
        att: DualCopyStore::new(Ch583DataFlash, Ch583DataFlash::CLIENT_ATT_SLOTS),
    };
    #[cfg(not(feature = "secure"))]
    let mut stores = Stores { bonds: (), att: () };
    #[cfg(feature = "secure")]
    let privacy_irk = load_stores(&mut stores.bonds, &mut stores.att, &clock);
    #[cfg(not(feature = "secure"))]
    let privacy_irk = None;
    let stack = host::init(
        controller,
        host::RANDOM_ADDRESS,
        privacy_irk,
        RPA_TIMEOUT_SECS,
    );
    set_peripheral_address(&host::RANDOM_ADDRESS);
    run_radio(
        &mut radio,
        &clock,
        &mut led,
        &mut stores,
        soft,
        &stack,
        adv_buf,
        rsp_buf,
        rx,
        data_buf,
    )
}

#[allow(clippy::too_many_arguments)]
#[inline(never)]
fn run_radio(
    radio: &mut Ch583Radio,
    clock: &Clock,
    led: &mut StatusLed<'_>,
    stores: &mut Stores,
    soft: &mut SoftRunner,
    stack: &host::HostStack,
    adv_buf: &mut DmaBuf<64>,
    rsp_buf: &mut DmaBuf<64>,
    rx: &mut DmaBuf<RX_DMA_MIN>,
    data_buf: &mut DmaBuf<MAX_PDU>,
) -> ! {
    let app_stats = host::HostStats::new();
    let mut app = core::pin::pin!(host::run(stack, &app_stats));
    let budget = *core::hint::black_box(&RUN_SECONDS) * 1_000_000;
    let started = clock.now_us();
    let finish = started.wrapping_add(budget);
    put(2, 2);
    advertise(
        radio,
        clock,
        soft,
        app.as_mut(),
        &app_stats,
        stores,
        adv_buf,
        rsp_buf,
        rx,
        data_buf,
        finish,
        led,
    );
    stop(radio, clock, led);
    flush_bonds(&mut stores.bonds, &mut stores.att, clock, None);
    host_snapshot(&app_stats);
    #[cfg(feature = "privacy")]
    privacy::publish(soft);
    put(32, clock.now_us().wrapping_sub(started));
    put(33, reg(LLE_BASE, lle::CMD));
    put(34, reg(LLE_BASE, lle::MODE));
    put(2, 9);
    loop {
        led.update(clock.now_us(), LedState::Complete);
        clock.delay_us(10_000);
    }
}
