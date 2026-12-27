//! CH582 finite LE 1M peripheral: connection pump on the shared link engine.
//! The HCI bridge runs Trouble's minimal, unencrypted GATT server.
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
use wchble::crypto::{AesEngine, AesEngineError};
use wchble::hci::link::{AesFromKey, LinkExtras, RunnerHost};
use wchble::hci::SoftRunner;
use wchble::ll::conn::{ConnectParams, PeripheralConnection};
use wchble::ll::link::{self, Control, LinkHost, RxResult, Session, X1Snapshot};
use wchble::rf::family::ch583::{Ch583Radio, LLE_BASE};
use wchble::rf::regs::{self, lle};
use wchble::rf::txrx::{DmaBuf, MAX_PDU, RX_DMA_MIN};
use wchble::rf::{new_radio_with_dma, LinkRadio, PhyMode, Radio};
use wchble::time::{ExtendingTicks, InstantUs, TickRate};
use {panic_halt as _, portable_atomic as _};

mod diagnostics;
mod gatt;
mod time_driver;

use diagnostics::{get, inc, put, trace_at};

static SCRATCH: StaticCell<DmaBuf<RX_DMA_MIN>> = StaticCell::new();
static RX: StaticCell<DmaBuf<RX_DMA_MIN>> = StaticCell::new();
static ADV: StaticCell<DmaBuf<64>> = StaticCell::new();
static RSP: StaticCell<DmaBuf<64>> = StaticCell::new();
static DATA: StaticCell<DmaBuf<MAX_PDU>> = StaticCell::new();
static SOFT: StaticCell<SoftRunner> = StaticCell::new();

#[no_mangle]
#[used]
pub static RUN_SECONDS: u32 = if cfg!(feature = "long-run") { 360 } else { 60 };

const STAT_ADV_CRC_ERR: usize = 64;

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

fn trace(clock: &Clock, kind: u32, event: u16, channel: u8, header: u8, len: u8, a: u32, b: u32) {
    trace_at(clock.now_us(), kind, event, channel, header, len, a, b);
}

fn trace_word(bytes: &[u8]) -> u32 {
    let mut word = [0; 4];
    let len = bytes.len().min(word.len());
    word[..len].copy_from_slice(&bytes[..len]);
    u32::from_le_bytes(word)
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

/// One advertising-window RX through the shared link receive. The engine stays
/// running after a packet when a response is primed; the caller must stop it.
#[link_section = ".highcode"]
#[inline(never)]
fn receive_adv<F: Future>(
    radio: &mut Ch583Radio,
    clock: &Clock,
    soft: &mut SoftRunner,
    mut app: Pin<&mut F>,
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
        let poll_app_in_gap = Cell::new(true);
        let extras = Extra {
            app: app.as_mut(),
            clock,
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

struct NoEncryption;

impl AesEngine for NoEncryption {
    fn encrypt_block(&mut self, _block: &mut [u8; 16]) -> Result<(), AesEngineError> {
        Err(AesEngineError::Timeout)
    }
}

impl AesFromKey for NoEncryption {
    fn from_key(_key: &[u8; 16]) -> Self {
        Self
    }
}

struct Extra<'a, F: Future> {
    app: Pin<&'a mut F>,
    clock: &'a Clock,
    idle_until: &'a Cell<Option<u32>>,
    poll_app_in_gap: &'a Cell<bool>,
}

impl<F: Future> LinkExtras for Extra<'_, F> {
    type Aes = NoEncryption;

    fn local_features(&self) -> [u8; 8] {
        [0; 8]
    }

    fn allows_feature_request(&self) -> bool {
        false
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

    fn sec_inc(&mut self, _slot: usize) {}

    fn sec_put(&mut self, _slot: usize, _value: u32) {}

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

    fn diag_acl_raw(&mut self, llid: u8, payload: &[u8], ciphertext: bool) {
        if !ciphertext {
            trace(
                self.clock,
                11,
                get(51) as u16,
                get(52) as u8,
                llid,
                payload.len() as u8,
                trace_word(payload),
                trace_word(payload.get(4..).unwrap_or_default()),
            );
        }
    }

    fn diag_acl_tx(&mut self, llid: u8, payload: &[u8]) {
        trace(
            self.clock,
            12,
            get(51) as u16,
            get(52) as u8,
            llid,
            payload.len() as u8,
            trace_word(payload),
            trace_word(payload.get(4..).unwrap_or_default()),
        );
    }

    fn diag_acl_plain(&mut self, llid: u8, payload: &[u8]) {
        trace(
            self.clock,
            13,
            get(51) as u16,
            get(52) as u8,
            llid,
            payload.len() as u8,
            trace_word(payload),
            trace_word(payload.get(4..).unwrap_or_default()),
        );
    }

    fn diag_control_opcode(&mut self, _opcode: u8) {}

    fn note_bad_pdu(&mut self, _header: u8, _len: usize) {}

    fn note_rx_frame(&mut self, _len: usize) {}

    fn note_rx_oversize(&mut self) {}

    fn note_start_req_queued(&mut self) {}

    fn note_start_rsp_queued(&mut self) {}

    fn diag_skipped_event(&mut self) {}

    fn publish_x1(&mut self, _snapshot: &X1Snapshot) {}

    fn idle_gap(&mut self, soft: &mut SoftRunner, _deadline: u32, until: u32) {
        if self.poll_app_in_gap.get() {
            poll_idle(soft, self.app.as_mut(), self.clock, until);
        } else {
            self.idle_until.set(Some(until));
        }
    }

    fn after_close(&mut self, _soft: &mut SoftRunner) {}

    fn on_disconnect_request(&mut self, _reason: u8) {}

    fn pre_iteration(&mut self) {
        time_driver::advance(self.clock.now_us());
    }
}

fn poll_idle<F: Future>(soft: &mut SoftRunner, mut future: Pin<&mut F>, clock: &Clock, until: u32) {
    for _ in 0..4 {
        time_driver::advance(clock.now_us());
        let before = clock.now_us();
        if reached(before.wrapping_add(2_000), until) {
            break;
        }
        soft.pump_once();
        let mut cx = Context::from_waker(Waker::noop());
        let _ = future.as_mut().poll(&mut cx);
        if reached(clock.now_us(), until) {
            break;
        }
    }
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

#[link_section = ".highcode"]
#[inline(never)]
fn run_connection<F: Future>(
    radio: &mut Ch583Radio,
    clock: &Clock,
    soft: &mut SoftRunner,
    mut app: Pin<&mut F>,
    rx: &mut DmaBuf<RX_DMA_MIN>,
    tx: &mut DmaBuf<MAX_PDU>,
    params: ConnectParams,
    end: u32,
    finish: u32,
    led: &mut StatusLed<'_>,
) {
    let began = clock.now_us();
    let chsel = soft.ll.adv.chsel;
    let idle_until = Cell::new(None);
    let poll_app_in_gap = Cell::new(false);
    let extras = Extra {
        app: app.as_mut(),
        clock,
        idle_until: &idle_until,
        poll_app_in_gap: &poll_app_in_gap,
    };
    let mut host = RunnerHost::new(soft, extras);
    let mut session = Session::new(params, chsel, end, began, [0; 12], [0; 8]);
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
            inc(61);
        }
        // SAFETY: rx/tx are static cells; StopTimeout parks without reuse.
        match unsafe { link::step_budget(&mut session, &mut host, radio, clock, rx, tx, finish) } {
            Control::Continue => {
                if let Some(mut until) = idle_until.take() {
                    if !terminating && reached(until, terminate_at) {
                        until = terminate_at;
                    }
                    // Re-enter the callback only after the deeper LL stack
                    // has unwound, and keep the real RF deadline.
                    poll_app_in_gap.set(true);
                    host.idle_gap(until, until);
                    poll_app_in_gap.set(false);
                }
            }
            Control::Closed(_) | Control::Reset => {
                put(2, 2);
                return;
            }
            Control::Finish => {
                // Cap reached before a terminate PDU was queued.
                if !link::close_session(&mut host, radio, clock, &session, 0x16) {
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

/// Advertising stays in RAM: a flash-resident loop missed the CONNECT_IND.
#[inline(never)]
#[link_section = ".highcode"]
fn advertise<F: Future>(
    radio: &mut Ch583Radio,
    clock: &Clock,
    soft: &mut SoftRunner,
    mut app: Pin<&mut F>,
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
        let Some(adv_len) = soft.build_adv_pdu(&mut adv_buf.0) else {
            poll_idle(
                soft,
                app.as_mut(),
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
        let own_addr = soft.ll.adv.own_addr;
        let random_addr = soft.ll.adv.random_addr;
        let channel_map = soft.ll.adv.channel_map;
        let event_start = clock.now_us();
        radio.set_aa_crc(0x8e89_bed6, 0x55_5555);
        for channel in [37u8, 38, 39] {
            if channel_map & (1 << (channel - 37)) == 0 {
                continue;
            }
            if reached(clock.now_us(), finish) {
                break;
            }
            radio.set_channel(channel).unwrap();
            inc(3);
            // SAFETY: `tx_basic` completes the DMA, starts none on `Late`, or stops
            // the engine on error; the frame only has to live for the call.
            if unsafe { radio.tx_basic(clock, &adv_buf.0[..adv_len], 10_000, None) }.is_err() {
                inc(5);
                stop(radio, clock, led);
                continue;
            }
            inc(4);
            let Some(packet) = receive_adv(
                radio,
                clock,
                soft,
                app.as_mut(),
                rx,
                channel,
                clock.now_us().wrapping_add(600),
                finish,
                led,
            ) else {
                continue;
            };
            let pdu = &rx.0[..packet.len];
            if soft.ll.adv.validate_scan_req(pdu, packet.crc_ok) {
                inc(10);
                // CH583 sends this in software, so allow the backend's TX setup
                // lead before its scheduled start.
                let start = packet.end.wrapping_add(radio.response_lead_us());
                // SAFETY: `rsp_buf` is static and unchanged.
                match unsafe { radio.respond(clock, &rsp_buf.0[..rsp_len], start) } {
                    Ok(()) => {
                        inc(11);
                        if radio.response_unconfirmed() {
                            inc(62);
                        }
                    }
                    Err(_) => inc(12),
                }
                stop(radio, clock, led);
            } else if pdu[0] & 0x0f == 5 {
                stop(radio, clock, led);
                inc(13);
                match ConnectParams::parse(pdu, packet.crc_ok, own_addr, random_addr) {
                    Ok(params) => {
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
                        trace(
                            clock,
                            1,
                            0,
                            channel,
                            pdu[0],
                            pdu[1],
                            params.access_addr,
                            packet.end,
                        );
                        run_connection(
                            radio,
                            clock,
                            soft,
                            app.as_mut(),
                            rx,
                            data_buf,
                            params,
                            packet.end,
                            finish,
                            led,
                        );
                        stop(radio, clock, led);
                        radio.set_aa_crc(0x8e89_bed6, 0x55_5555);
                        break;
                    }
                    Err(error) => {
                        inc(9);
                        stop(radio, clock, led);
                        trace(
                            clock,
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
        }
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        let interval_us = soft.adv_interval_us() + rng % 10_001;
        let next = event_start.wrapping_add(interval_us);
        while !reached(clock.now_us(), next) && !reached(clock.now_us(), finish) {
            poll_idle(soft, app.as_mut(), clock, next);
        }
    }
}

#[entry]
fn main() -> ! {
    let p = hal::init(rcc::Config::hse_nearest(Hertz(60_000_000)).into());
    let mut led = StatusLed::new(Output::new(p.PB4, Level::High, Speed::Low));
    // HSE/PLL nominal is more accurate than the RC-referenced delay estimate.
    let hz = hal::rcc::clocks().sysclk.0;
    let clock = Clock {
        ticks: Cell::new(ExtendingTicks::new(hal::pac::SYSTICK.cntl().read().cntl())),
        rate: TickRate::new(hz).unwrap(),
    };
    diagnostics::init();
    put(0, 0x4335_3832);
    put(1, 1);
    put(2, 1);
    put(35, hz);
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
    let mut soft = init_soft();
    soft.set_le_features([0; 8]);
    let mut app = core::pin::pin!(gatt::run(controller));
    // The runner reads this same retained ELF constant before touching a probe.
    let budget = *core::hint::black_box(&RUN_SECONDS) * 1_000_000;
    let started = clock.now_us();
    let finish = started.wrapping_add(budget);
    put(2, 2);
    // The Host configures advertising; the radio owner keeps the 0-10 ms
    // advDelay and event schedule outside its critical RX/TX response path.
    advertise(
        &mut radio,
        &clock,
        &mut soft,
        app.as_mut(),
        adv_buf,
        rsp_buf,
        rx,
        data_buf,
        finish,
        &mut led,
    );
    stop(&mut radio, &clock, &mut led);
    put(32, clock.now_us().wrapping_sub(started));
    put(33, reg(LLE_BASE, lle::CMD));
    put(34, reg(LLE_BASE, lle::MODE));
    put(2, 9);
    diagnostics::complete();
    loop {
        led.update(clock.now_us(), LedState::Complete);
        clock.delay_us(10_000);
    }
}
