//! Reusable Central BLE runner over [`LinkTable`].
//!
//! Provides a `StaticCell`-friendly [`CentralResources`] container and a
//! [`central()`] constructor returning `(SoftController, CentralRunner)` so
//! Central applications (such as HOGP hosts and BLE dongles) can run passive
//! scanning, initiating, and `1..=N` concurrent [`CentralLink`] connections
//! without duplicating the radio scheduling loop.

use core::cell::Cell;
use core::mem::MaybeUninit;

use crate::hci::link::{AesFromKey, LinkExtras, RunnerHost};
use crate::hci::peripheral::{earlier, reached, IdleHook, RunnerExtras};
use crate::hci::runner::{CreateConnRequest, SoftRunner};
use crate::hci::transport::{LinkKey, MAX_LINKS};
use crate::hci::SoftController;
use crate::ll::conn::{valid_access_address, ConnectParams};
use crate::ll::ctrl::FEATURE_LE_CSA2;
use crate::ll::link::central::{self, CentralLink};
use crate::ll::link::{self, Control, RxResult};
use crate::ll::privacy::is_resolvable;
use crate::ll::scan as ll_scan;
use crate::ll::sched::{
    BackgroundKind, BackgroundWindow, Decision, EventOutcome, LinkTable, WorkId,
};
use crate::rf::txrx::{DmaBuf, MAX_PDU, RX_DMA_MIN};
use crate::rf::{LinkRadio, PhyMode};
use crate::time::InstantUs;

const ADV_CHANNELS: [u8; 3] = [37, 38, 39];
const SWITCH_GUARD_US: u32 = 500;
const SCAN_CAPTURE_TIMEOUT_US: u32 = 700;
const SCAN_EXIT_US: u32 = 500;
const SCAN_IDLE_US: u32 = 1_500;
const MIN_SCAN_US: u32 = 2_000;
const IDLE_SLICE_US: u32 = 5_000;
const CONNECT_IND_LEN: usize = 36;
const CONNECT_CHANNEL_MAP: [u8; 5] = [0xff, 0xff, 0xff, 0xff, 0x1f];

/// Static resources for [`CentralRunner`]: soft controller, multi-link table,
/// and DMA buffers.
///
/// Defaults `N` to [`MAX_LINKS`]. Placed at 32-byte alignment with `tx` at
/// offset 0 so `CONNECT_IND` satisfies CH585 LLE 32-byte DMA fetch alignment
/// without reserving a separate buffer. Initialize via
/// [`CentralResources::init_in_place`] inside a `StaticCell`.
#[repr(C, align(32))]
pub struct CentralResources<A: AesFromKey = crate::crypto::Aes128, const N: usize = MAX_LINKS> {
    tx: DmaBuf<MAX_PDU>,
    rx: DmaBuf<RX_DMA_MIN>,
    soft: MaybeUninit<SoftRunner>,
    links: MaybeUninit<LinkTable<CentralLink<A>, N>>,
}

impl<A: AesFromKey, const N: usize> CentralResources<A, N> {
    /// Initialize `slot` in place with zero stack temporaries.
    ///
    /// Leaves the link table uninitialized until [`CentralRunner::run`].
    pub fn init_in_place(slot: &mut MaybeUninit<Self>) -> &mut Self {
        const { assert!(N <= MAX_LINKS, "CentralResources N exceeds MAX_LINKS") };
        let ptr = slot.as_mut_ptr();
        // SAFETY: `ptr` points to valid, uninitialized `CentralResources`.
        // `DmaBuf<M>` is `#[repr(transparent)]` over `[u8; M]`, and
        // `SoftRunner::new_in_place` initializes `soft` without stack copies.
        unsafe {
            core::ptr::write_bytes(core::ptr::addr_of_mut!((*ptr).tx), 0, 1);
            core::ptr::write_bytes(core::ptr::addr_of_mut!((*ptr).rx), 0, 1);
            SoftRunner::new_in_place(core::ptr::addr_of_mut!((*ptr).soft).cast());
            &mut *ptr
        }
    }

    /// Borrow the underlying [`SoftRunner`] mutably.
    #[inline(always)]
    pub fn soft_mut(&mut self) -> &mut SoftRunner {
        // SAFETY: `init_in_place` always initializes `soft`.
        unsafe { self.soft.assume_init_mut() }
    }

    /// Borrow the underlying [`SoftRunner`].
    #[inline(always)]
    pub fn soft(&self) -> &SoftRunner {
        // SAFETY: `init_in_place` always initializes `soft`.
        unsafe { self.soft.assume_init_ref() }
    }
}

/// Construct the Host-facing [`SoftController`] and radio-side [`CentralRunner`].
pub fn central<A: AesFromKey, const N: usize>(
    resources: &mut CentralResources<A, N>,
) -> (SoftController, CentralRunner<'_, A, N>) {
    (crate::hci::new(), CentralRunner { resources })
}

/// Return reason for [`CentralRunner::run`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CentralOutcome {
    /// Configured `duration_us` elapsed cleanly and the radio was stopped.
    BudgetElapsed,
    /// Radio failed to stop cleanly or rejected channel setup.
    RadioFault,
}

/// Configuration for [`CentralRunner::run`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CentralConfig {
    /// LE features passed to [`CentralLink::new`]. Pass the same mask to
    /// [`SoftRunner::set_le_features`].
    pub local_features: [u8; 8],
    /// Optional finite run budget in microseconds (`None` runs forever).
    pub duration_us: Option<u32>,
    /// Maximum single-channel passive-scan / initiating RX slice in µs.
    pub scan_window_us: u32,
    /// Timeout for a pending `LE Create Connection` request in µs.
    pub initiator_timeout_us: u32,
}

impl CentralConfig {
    /// Build a default infinite-run configuration for `local_features`.
    pub const fn new(local_features: [u8; 8]) -> Self {
        Self {
            local_features,
            duration_us: None,
            scan_window_us: 15_000,
            initiator_timeout_us: 6_000_000,
        }
    }

    pub const fn with_duration_us(mut self, duration_us: u32) -> Self {
        self.duration_us = Some(duration_us);
        self
    }
}

struct Initiator {
    request: CreateConnRequest,
    params: ConnectParams,
    deadline_us: u32,
    resolved: Option<([u8; 6], u8, [u8; 6])>,
    directed_resolved: Option<([u8; 6], [u8; 6])>,
}

impl Initiator {
    fn adv_matches(&self, soft: &SoftRunner, adv_random: bool, adv_addr: [u8; 6]) -> bool {
        if self.request.use_accept_list {
            if soft.filter_accept_contains(u8::from(adv_random), adv_addr) {
                return true;
            }
            adv_random
                && self.resolved.is_some_and(|(rpa, id_kind, identity)| {
                    rpa == adv_addr && soft.filter_accept_contains(id_kind & 1, identity)
                })
        } else if adv_random == self.request.peer_random && adv_addr == self.request.peer_addr {
            true
        } else {
            adv_random
                && self.resolved.is_some_and(|(rpa, id_kind, identity)| {
                    rpa == adv_addr
                        && (id_kind & 1 != 0) == self.request.peer_random
                        && identity == self.request.peer_addr
                })
        }
    }

    fn target_matches(
        &self,
        own_random: bool,
        own_addr: [u8; 6],
        target_random: bool,
        adv_addr: [u8; 6],
        target_addr: [u8; 6],
    ) -> bool {
        (target_random == own_random && target_addr == own_addr)
            || (target_random && self.directed_resolved == Some((adv_addr, target_addr)))
    }
}

enum HotScan {
    Missed,
    Rx {
        len: u8,
    },
    Connected {
        adv_addr: [u8; 6],
        adv_random: bool,
        chsel: bool,
        connect_done: u32,
    },
    Fault,
}

enum ScanResult {
    Continue,
    Connect(ConnectParams, u32),
    Fault,
}

/// Central radio runner owning [`CentralResources`].
pub struct CentralRunner<'a, A: AesFromKey = crate::crypto::Aes128, const N: usize = MAX_LINKS> {
    resources: &'a mut CentralResources<A, N>,
}

impl<'a, A: AesFromKey, const N: usize> CentralRunner<'a, A, N> {
    /// Borrow the underlying [`SoftRunner`] mutably.
    #[inline(always)]
    pub fn soft_mut(&mut self) -> &mut SoftRunner {
        self.resources.soft_mut()
    }

    /// Borrow the underlying [`SoftRunner`].
    #[inline(always)]
    pub fn soft(&self) -> &SoftRunner {
        self.resources.soft()
    }

    /// Run passive scanning, initiating, and `CentralLink` scheduling until
    /// `config.duration_us` elapses or the radio faults.
    #[inline(never)]
    pub fn run<R, C, I, E>(
        &mut self,
        radio: &mut R,
        clock: &C,
        idle: &mut I,
        extras: &mut E,
        config: CentralConfig,
    ) -> CentralOutcome
    where
        R: LinkRadio,
        C: InstantUs,
        I: IdleHook,
        E: LinkExtras<Aes = A>,
    {
        let res = &mut *self.resources;
        let links_ptr = res.links.as_mut_ptr();
        // SAFETY: `links` lives in `CentralResources` for the entire call, and
        // `soft` was initialized by `CentralResources::init_in_place`.
        let links = unsafe {
            LinkTable::new_in_place(links_ptr, SWITCH_GUARD_US);
            &mut *links_ptr
        };
        let soft = unsafe { res.soft.assume_init_mut() };

        let started = clock.now_us();
        let finish = config.duration_us.map(|d| started.wrapping_add(d));
        let mut slots: [Option<(u32, LinkKey)>; N] = [None; N];
        let mut bg_work: Option<(WorkId, u32)> = None;
        let mut initiator: Option<Initiator> = None;
        let mut scan_ch = 0u8;
        let mut next_scan = started;
        let mut scan_window_elapsed_us = 0u32;

        loop {
            let now = clock.now_us();
            if finish.is_some_and(|f| reached(now, f)) {
                return if radio.stop(clock) {
                    CentralOutcome::BudgetElapsed
                } else {
                    CentralOutcome::RadioFault
                };
            }

            if (0..MAX_LINKS as u8).any(|s| soft.bridge_slot(s).is_resetting()) {
                if !reset_all(
                    links,
                    soft,
                    &mut slots,
                    &mut bg_work,
                    &mut initiator,
                    radio,
                    clock,
                ) {
                    return CentralOutcome::RadioFault;
                }
                scan_window_elapsed_us = 0;
                next_scan = clock.now_us();
                continue;
            }

            match soft.pending_connect() {
                None => initiator = None,
                Some(request) => {
                    if initiator.as_ref().is_some_and(|i| i.request != request) {
                        initiator = None;
                    }
                    if initiator.is_none() {
                        initiator = prepare_initiator(soft, &config, &slots, request, now);
                        scan_window_elapsed_us = 0;
                        next_scan = now;
                    }
                }
            }
            if let Some(init) = initiator.as_ref() {
                if reached(now, init.deadline_us) {
                    initiator = None;
                    scan_window_elapsed_us = 0;
                    soft.clear_pending_connect();
                    let _ = soft.connection_failed(0x3e);
                }
            }

            let can_connect = initiator.is_some() && links.len() < N;
            let want_scan = soft.scan_state().enabled || can_connect;
            let (hci_interval_us, hci_window_us) = match initiator.as_ref() {
                Some(init) if can_connect => (
                    u32::from(init.request.scan_interval_slots).saturating_mul(625),
                    u32::from(init.request.scan_window_slots).saturating_mul(625),
                ),
                _ => {
                    let scan = soft.scan_state();
                    (
                        u32::from(scan.interval_slots).saturating_mul(625),
                        u32::from(scan.window_slots).saturating_mul(625),
                    )
                }
            };

            if !want_scan {
                scan_window_elapsed_us = 0;
                if let Some((id, _)) = bg_work.take() {
                    let _ = links.remove_background(id);
                }
            } else if bg_work.is_none() && reached(now, next_scan) {
                let overhead = SCAN_CAPTURE_TIMEOUT_US + 200;
                let mut rx_us = if hci_window_us == 0 {
                    config.scan_window_us
                } else {
                    hci_window_us
                        .saturating_sub(scan_window_elapsed_us)
                        .max(1)
                        .min(config.scan_window_us)
                };
                let mut fits = true;
                if let Some(prepare) = links.earliest_active_prepare() {
                    let cap = prepare.wrapping_sub(SWITCH_GUARD_US + SCAN_EXIT_US);
                    if reached(now, cap) || cap.wrapping_sub(now) < MIN_SCAN_US + overhead {
                        fits = false;
                    } else {
                        rx_us = rx_us.min(cap.wrapping_sub(now) - overhead);
                    }
                }
                if fits {
                    if let Some(f) = finish {
                        let cap = f.wrapping_sub(SCAN_EXIT_US);
                        if reached(now, cap) || cap.wrapping_sub(now) <= overhead + 200 {
                            fits = false;
                        } else {
                            rx_us = rx_us.min(cap.wrapping_sub(now) - overhead);
                        }
                    }
                }
                if fits {
                    let window = BackgroundWindow {
                        kind: BackgroundKind::Scanning,
                        start_us: now,
                        end_us: now.wrapping_add(rx_us + overhead),
                        exit_us: SCAN_EXIT_US,
                        priority: 0,
                    };
                    if let Ok(id) = links.insert_background(window, now) {
                        bg_work = Some((id, rx_us));
                    }
                }
            }

            let now = clock.now_us();
            let step_finish = finish.unwrap_or_else(|| now.wrapping_add(u32::MAX / 4));
            match links.select(now, step_finish) {
                Decision::Run { ticket, .. } => {
                    if links.begin(ticket, now).is_err() {
                        let _ = links.cancel(ticket);
                        continue;
                    }
                    let slot = ticket.id().slot();
                    let (control, served, idle_at, idle_gap) = step_central_link(
                        links.link_mut(ticket.id()).expect("dispatched link"),
                        slot,
                        soft,
                        extras,
                        radio,
                        clock,
                        &mut res.rx,
                        &mut res.tx,
                        ticket.hard_end_us(),
                    );
                    let outcome = EventOutcome::Done {
                        consumed_event: served,
                        idle_at_us: idle_at,
                    };
                    match control {
                        Control::Continue => {
                            let _ = links.complete(ticket, outcome);
                            if let Some((deadline, until)) = idle_gap {
                                idle.on_idle(soft, until, Some(deadline));
                            }
                        }
                        Control::Closed(reason) => {
                            let _ = links.complete(ticket, outcome);
                            let _ = links.discard(ticket.id());
                            close_slot(soft, &mut slots, slot, reason);
                            idle.after_close(soft);
                            scan_window_elapsed_us = 0;
                            next_scan = clock.now_us();
                        }
                        Control::Reset => {
                            let _ = links.complete(ticket, outcome);
                            if !reset_all(
                                links,
                                soft,
                                &mut slots,
                                &mut bg_work,
                                &mut initiator,
                                radio,
                                clock,
                            ) {
                                return CentralOutcome::RadioFault;
                            }
                            scan_window_elapsed_us = 0;
                            next_scan = clock.now_us();
                        }
                        Control::Finish => {
                            let _ = links.complete(ticket, outcome);
                        }
                        Control::StopTimeout => {
                            let _ = links.complete(ticket, EventOutcome::StopUnconfirmed);
                            return CentralOutcome::RadioFault;
                        }
                    }
                }
                Decision::RunBackground { ticket, .. } => {
                    let Some((_, rx_us)) = bg_work.take() else {
                        let _ = links.cancel_background(ticket);
                        continue;
                    };
                    if links.begin_background(ticket, now).is_err() {
                        let _ = links.cancel_background(ticket);
                        continue;
                    }
                    let frag_start = clock.now_us();
                    let channel = ADV_CHANNELS[usize::from(scan_ch)];
                    scan_ch = (scan_ch + 1) % 3;
                    let init_slot = if can_connect {
                        initiator.as_mut()
                    } else {
                        None
                    };
                    let result = run_scan_fragment(
                        radio,
                        clock,
                        soft,
                        extras,
                        &mut res.rx,
                        &mut res.tx,
                        channel,
                        rx_us,
                        ticket.end_us(),
                        config.local_features,
                        init_slot,
                    );
                    let idle_at = clock.now_us();
                    let bg_outcome = match result {
                        ScanResult::Fault => EventOutcome::StopUnconfirmed,
                        _ => EventOutcome::Done {
                            consumed_event: false,
                            idle_at_us: idle_at,
                        },
                    };
                    let _ = links.complete_background(ticket, bg_outcome);
                    match result {
                        ScanResult::Continue => {
                            let frag_us = idle_at.wrapping_sub(frag_start);
                            let sleep = if hci_window_us > 0 {
                                scan_window_elapsed_us =
                                    scan_window_elapsed_us.saturating_add(frag_us);
                                if scan_window_elapsed_us >= hci_window_us {
                                    scan_window_elapsed_us = 0;
                                    hci_interval_us
                                        .saturating_sub(hci_window_us)
                                        .max(SCAN_IDLE_US)
                                } else {
                                    SCAN_IDLE_US
                                }
                            } else {
                                SCAN_IDLE_US
                            };
                            next_scan = idle_at.wrapping_add(sleep);
                        }
                        ScanResult::Fault => return CentralOutcome::RadioFault,
                        ScanResult::Connect(params, connect_done) => {
                            initiator = None;
                            scan_window_elapsed_us = 0;
                            soft.clear_pending_connect();
                            open_central_link(
                                links,
                                soft,
                                &mut slots,
                                params,
                                connect_done,
                                idle_at,
                                config.local_features,
                            );
                            next_scan = clock.now_us().wrapping_add(SCAN_IDLE_US);
                        }
                    }
                }
                Decision::Skipped { .. } => {}
                Decision::BackgroundMissed { .. } => {
                    bg_work = None;
                }
                decision @ (Decision::Close { .. } | Decision::Invalid { .. }) => {
                    let (id, reason) = match decision {
                        Decision::Close { id, reason, .. } => (id, reason),
                        Decision::Invalid { id, .. } => (id, 0x3e),
                        _ => unreachable!(),
                    };
                    if !radio.stop(clock) {
                        return CentralOutcome::RadioFault;
                    }
                    let _ = links.discard(id);
                    close_slot(soft, &mut slots, id.slot(), reason);
                    idle.after_close(soft);
                    scan_window_elapsed_us = 0;
                    next_scan = clock.now_us();
                }
                Decision::Busy { .. } => {
                    let until = clock.now_us().wrapping_add(100);
                    let until = finish.map_or(until, |f| earlier(f, until));
                    idle.on_idle(soft, until, None);
                }
                Decision::Idle { until_us } => {
                    let now = clock.now_us();
                    let mut idle_until = earlier(until_us, now.wrapping_add(IDLE_SLICE_US));
                    if want_scan && !reached(now, next_scan) {
                        idle_until = earlier(idle_until, next_scan);
                    }
                    if let Some(f) = finish {
                        idle_until = earlier(idle_until, f);
                    }
                    let until = if reached(now, idle_until) {
                        now
                    } else {
                        idle_until
                    };
                    idle.on_idle(soft, until, None);
                }
                Decision::Budget => {
                    return if radio.stop(clock) {
                        CentralOutcome::BudgetElapsed
                    } else {
                        CentralOutcome::RadioFault
                    };
                }
                Decision::Faulted | Decision::Exhausted => {
                    let _ = radio.stop(clock);
                    return CentralOutcome::RadioFault;
                }
            }
        }
    }
}

/// Step one `CentralLink` out-of-line so its per-event frame never sits on
/// `CentralRunner::run`'s stack while `IdleHook::on_idle` (Trouble Host / SMP)
/// executes.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn step_central_link<A, R, C, E>(
    link: &mut CentralLink<A>,
    slot: u8,
    soft: &mut SoftRunner,
    extras: &mut E,
    radio: &mut R,
    clock: &C,
    rx: &mut DmaBuf<RX_DMA_MIN>,
    tx: &mut DmaBuf<MAX_PDU>,
    hard_end_us: u32,
) -> (Control, bool, u32, Option<(u32, u32)>)
where
    A: AesFromKey,
    R: LinkRadio,
    C: InstantUs,
    E: LinkExtras<Aes = A>,
{
    let idle_until = Cell::new(None);
    let mut host = RunnerHost::for_slot(
        slot,
        soft,
        RunnerExtras {
            inner: extras,
            idle_until: &idle_until,
        },
    );
    // SAFETY: `rx` and `tx` live in `CentralResources`; any `StopTimeout` halts
    // without reusing them.
    let control = unsafe { central::step(link, &mut host, radio, clock, rx, tx, hard_end_us) };
    (
        control,
        link.take_event_served(),
        clock.now_us(),
        idle_until.get(),
    )
}

/// Construct and insert `CentralLink` out-of-line so its stack temporary never
/// stays live in `CentralRunner::run` while `IdleHook::on_idle` executes.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn open_central_link<A: AesFromKey, const N: usize>(
    links: &mut LinkTable<CentralLink<A>, N>,
    soft: &mut SoftRunner,
    slots: &mut [Option<(u32, LinkKey)>; N],
    params: ConnectParams,
    connect_done: u32,
    now: u32,
    local_features: [u8; 8],
) {
    let mut central = CentralLink::new(params, connect_done, now, local_features);
    if let Some((octets, time)) = soft.suggested_data_length_explicit() {
        central.set_suggested_data_length(octets, time);
    }
    match links.insert(central) {
        Ok(id) => {
            let slot = id.slot();
            slots[usize::from(slot)] =
                Some((params.access_addr, soft.bridge_slot(slot).link_key()));
        }
        Err(_) => {
            let _ = soft.connection_failed(0x09);
        }
    }
}

#[inline(never)]
fn close_slot<const N: usize>(
    soft: &mut SoftRunner,
    slots: &mut [Option<(u32, LinkKey)>; N],
    slot: u8,
    reason: u8,
) {
    if let Some((_, initial_key)) = slots[usize::from(slot)].take() {
        if soft.bridge_slot(slot).link_key() == initial_key {
            let _ = soft.connection_failed(reason);
        } else {
            soft.close_link_slot(slot, reason);
        }
    }
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn reset_all<A: AesFromKey, R: LinkRadio, C: InstantUs, const N: usize>(
    links: &mut LinkTable<CentralLink<A>, N>,
    soft: &mut SoftRunner,
    slots: &mut [Option<(u32, LinkKey)>; N],
    bg_work: &mut Option<(WorkId, u32)>,
    initiator: &mut Option<Initiator>,
    radio: &mut R,
    clock: &C,
) -> bool {
    if !radio.stop(clock) {
        return false;
    }
    if let Some((id, _)) = bg_work.take() {
        let _ = links.remove_background(id);
    }
    let _ = links.reset();
    *slots = [None; N];
    *initiator = None;
    soft.clear_pending_connect();
    for slot in 0..MAX_LINKS as u8 {
        let bridge = soft.bridge_slot_mut(slot);
        if bridge.is_resetting() {
            bridge.reset_finished();
        }
    }
    soft.reset_radio_stopped();
    true
}

#[inline(never)]
fn prepare_initiator<const N: usize>(
    soft: &mut SoftRunner,
    config: &CentralConfig,
    slots: &[Option<(u32, LinkKey)>; N],
    request: CreateConnRequest,
    now: u32,
) -> Option<Initiator> {
    let access_addr = loop {
        let aa = soft.rand_u32();
        if valid_access_address(aa) && !slots.iter().flatten().any(|&(used, _)| used == aa) {
            break aa;
        }
    };
    let win_size = (request.interval_min.saturating_sub(1).min(8) as u8).max(1);
    let params = ConnectParams {
        peer_addr: request.peer_addr,
        peer_random: request.peer_random,
        chsel: false,
        access_addr,
        crc_init: soft.rand_u32() & 0x00ff_ffff,
        win_size,
        win_offset: 0,
        interval: request.interval_min,
        latency: request.latency,
        timeout: request.timeout,
        channel_map: CONNECT_CHANNEL_MAP,
        hop: 5 + (soft.rand_u32() % 12) as u8,
        sca: 0,
    };
    let (own_addr, own_random) = soft.initiator_addr(&request);
    let mut check = [0u8; CONNECT_IND_LEN];
    if params.build_connect_ind(&mut check, own_addr, own_random) != Some(CONNECT_IND_LEN) {
        soft.clear_pending_connect();
        let _ = soft.connection_failed(0x12);
        return None;
    }

    Some(Initiator {
        request,
        params,
        deadline_us: now.wrapping_add(config.initiator_timeout_us),
        resolved: None,
        directed_resolved: None,
    })
}

/// Cold scan wrapper: builds `CONNECT_IND` before RX, delegates the 150 µs
/// T_IFS turnaround to `.highcode` (`scan_rx_hot`), then runs post-stop RPA
/// resolution and scan-report forwarding in normal flash.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn run_scan_fragment<R, C, E>(
    radio: &mut R,
    clock: &C,
    soft: &mut SoftRunner,
    extras: &mut E,
    rx: &mut DmaBuf<RX_DMA_MIN>,
    tx: &mut DmaBuf<MAX_PDU>,
    channel: u8,
    rx_us: u32,
    expires: u32,
    local_features: [u8; 8],
    initiator: Option<&mut Initiator>,
) -> ScanResult
where
    R: LinkRadio,
    C: InstantUs,
    E: LinkExtras,
{
    let own = initiator.as_deref().map(|init| {
        let (own_addr, own_random) = soft.initiator_addr(&init.request);
        let _ = init
            .params
            .build_connect_ind(&mut tx.0, own_addr, own_random);
        (own_addr, own_random)
    });
    let local_csa2 =
        local_features[usize::from(FEATURE_LE_CSA2 / 8)] & (1 << (FEATURE_LE_CSA2 % 8)) != 0;

    let hot = scan_rx_hot(
        radio,
        clock,
        soft,
        extras,
        rx,
        tx,
        channel,
        rx_us,
        expires,
        local_csa2,
        initiator.as_deref(),
        own,
    );

    match hot {
        HotScan::Missed => ScanResult::Continue,
        HotScan::Fault => ScanResult::Fault,
        HotScan::Connected {
            adv_addr,
            adv_random,
            chsel,
            connect_done,
        } => {
            let mut params = initiator.expect("connected requires initiator").params;
            params.chsel = chsel;
            params.peer_addr = adv_addr;
            params.peer_random = adv_random;
            ScanResult::Connect(params, connect_done)
        }
        HotScan::Rx { len } => {
            let len = usize::from(len);
            if let (Some(init), Some((own_addr, own_random))) = (initiator, own) {
                let pdu = &rx.0[..len];
                let header = pdu[0];
                let pdu_type = header & 0x0f;
                let adv_random = header & 0x40 != 0;
                let target_random = header & 0x80 != 0;
                let adv_addr = [pdu[2], pdu[3], pdu[4], pdu[5], pdu[6], pdu[7]];
                let target_addr = (pdu_type == 0x01 && len == 14)
                    .then(|| [pdu[8], pdu[9], pdu[10], pdu[11], pdu[12], pdu[13]]);
                if pdu_type == 0x00 || target_addr.is_some() {
                    if adv_random
                        && is_resolvable(adv_addr)
                        && !init.adv_matches(soft, adv_random, adv_addr)
                    {
                        if let Some((id_kind, identity)) = soft.resolve_peer(adv_addr, true) {
                            init.resolved = Some((adv_addr, id_kind, identity));
                        }
                    }
                    if let Some(target) = target_addr {
                        if target_random
                            && is_resolvable(target)
                            && !init.target_matches(
                                own_random,
                                own_addr,
                                target_random,
                                adv_addr,
                                target,
                            )
                            && soft.directed_target_matches(
                                u8::from(own_random),
                                true,
                                adv_random,
                                Some(adv_addr),
                                target,
                            )
                        {
                            init.directed_resolved = Some((adv_addr, target));
                        }
                    }
                }
            }

            if soft.scan_state().enabled {
                if let Some(pdu) = ll_scan::Pdu::parse(&rx.0[..len], true) {
                    let _ = soft.push_adv_report(&pdu, radio.rssi());
                }
            }
            ScanResult::Continue
        }
    }
}

/// Time-critical scan RX and `CONNECT_IND` T_IFS turnaround.
#[cfg_attr(highcode_adv, link_section = ".highcode")]
#[allow(clippy::too_many_arguments)]
#[inline(never)]
fn scan_rx_hot<R, C, E>(
    radio: &mut R,
    clock: &C,
    soft: &mut SoftRunner,
    extras: &mut E,
    rx: &mut DmaBuf<RX_DMA_MIN>,
    tx: &mut DmaBuf<MAX_PDU>,
    channel: u8,
    rx_us: u32,
    expires: u32,
    local_csa2: bool,
    initiator: Option<&Initiator>,
    own: Option<([u8; 6], bool)>,
) -> HotScan
where
    R: LinkRadio,
    C: InstantUs,
    E: LinkExtras,
{
    radio.set_phy(PhyMode::Rate1m, PhyMode::Rate1m);
    radio.set_encrypt(false);
    radio.set_aa_crc(0x8e89_bed6, 0x55_5555);
    if radio.set_channel(channel).is_err() {
        return HotScan::Fault;
    }

    let rx_until = earlier(clock.now_us().wrapping_add(rx_us), expires);
    let rx_expires = earlier(rx_until.wrapping_add(SCAN_CAPTURE_TIMEOUT_US), expires);
    let received = {
        let idle_until = Cell::new(None);
        let mut host = RunnerHost::new(
            soft,
            RunnerExtras {
                inner: extras,
                idle_until: &idle_until,
            },
        );
        let mut arm_times = [0; 2];
        // SAFETY: `rx` lives in `CentralResources`; on `Packet` the engine may
        // stay primed until stopped below.
        unsafe {
            link::receive_scan(
                radio,
                clock,
                &mut host,
                rx,
                rx_until,
                rx_expires,
                SCAN_CAPTURE_TIMEOUT_US,
                &mut arm_times,
            )
        }
    };

    let packet = match received {
        RxResult::Packet(packet) => packet,
        RxResult::Missed => return HotScan::Missed,
        RxResult::Stopped => return HotScan::Fault,
    };

    if !packet.crc_ok || packet.len > 40 || packet.len < 8 {
        return if radio.stop(clock) {
            HotScan::Missed
        } else {
            HotScan::Fault
        };
    }

    if let (Some(init), Some((own_addr, own_random))) = (initiator, own) {
        let pdu = &rx.0[..packet.len];
        let header = pdu[0];
        let pdu_type = header & 0x0f;
        let adv_random = header & 0x40 != 0;
        let target_random = header & 0x80 != 0;
        let adv_addr = [pdu[2], pdu[3], pdu[4], pdu[5], pdu[6], pdu[7]];
        let target_addr = (pdu_type == 0x01 && packet.len == 14)
            .then(|| [pdu[8], pdu[9], pdu[10], pdu[11], pdu[12], pdu[13]]);
        let target_ok = match target_addr {
            None => true,
            Some(target) => {
                init.target_matches(own_random, own_addr, target_random, adv_addr, target)
            }
        };
        if (pdu_type == 0x00 || target_addr.is_some())
            && init.adv_matches(soft, adv_random, adv_addr)
            && target_ok
        {
            let use_chsel = (header & 0x20 != 0) && local_csa2;
            let mut ind_header = (tx.0[0] & !0xa0) | if adv_random { 0x80 } else { 0 };
            if use_chsel {
                ind_header |= 0x20;
            }
            tx.0[0] = ind_header;
            tx.0[8..14].copy_from_slice(&adv_addr);
            // SAFETY: `tx` lives in `CentralResources` (32-byte aligned) and
            // `stop` runs immediately afterward regardless of outcome.
            let resp =
                unsafe { radio.respond_connect_ind(clock, &tx.0[..CONNECT_IND_LEN], packet.end) };
            let connect_done = clock.now_us();
            if !radio.stop(clock) {
                return HotScan::Fault;
            }
            return if resp.is_ok() {
                HotScan::Connected {
                    adv_addr,
                    adv_random,
                    chsel: use_chsel,
                    connect_done,
                }
            } else {
                HotScan::Missed
            };
        }
    }

    if !radio.stop(clock) {
        return HotScan::Fault;
    }
    HotScan::Rx {
        len: packet.len as u8,
    }
}

#[cfg(all(test, not(target_arch = "riscv32")))]
mod tests {
    extern crate std;

    use std::rc::Rc;
    use std::vec;
    use std::vec::Vec;

    use super::*;
    use crate::hci::link::NoopExtras;
    use crate::hci::transport::{self, PacketKind};
    use crate::ll::ctrl::feature_bits;
    use crate::ll::link::tests::{FakeClock, FakeRadio};
    use crate::ll::privacy::rpa_from;

    const OWN_ADDR: [u8; 6] = [0x11, 0x22, 0x33, 0x44, 0x55, 0xc0];
    const PEER_A: [u8; 6] = [0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xc1];
    const PEER_B: [u8; 6] = [0x10, 0x20, 0x30, 0x40, 0x50, 0xc2];
    const FEATURES: [u8; 8] = feature_bits(&[FEATURE_LE_CSA2]);

    struct StepIdle<F> {
        clock: FakeClock,
        step: F,
    }

    impl<F: FnMut(&mut SoftRunner)> IdleHook for StepIdle<F> {
        fn on_idle(&mut self, soft: &mut SoftRunner, until_us: u32, _deadline: Option<u32>) {
            soft.pump_once();
            (self.step)(soft);
            soft.pump_once();
            let now = self.clock.now();
            if !reached(now, until_us) {
                self.clock.advance(until_us.wrapping_sub(now));
            } else {
                self.clock.advance(100);
            }
        }
    }

    fn adv_ind(addr: [u8; 6], chsel: bool) -> Vec<u8> {
        let mut p = vec![0x40 | if chsel { 0x20 } else { 0 }, 9];
        p.extend_from_slice(&addr);
        p.extend_from_slice(&[2, 1, 6]);
        p
    }

    fn adv_direct(adv: [u8; 6], target: [u8; 6]) -> Vec<u8> {
        let mut p = vec![0xe1, 12];
        p.extend_from_slice(&adv);
        p.extend_from_slice(&target);
        p
    }

    fn cmd(soft: &mut SoftRunner, opcode: u16, params: &[u8]) {
        let pkt = transport::command_packet(opcode, params).unwrap();
        transport::try_send_host_packet(pkt).unwrap();
        soft.pump_once();
    }

    fn setup_cmd(soft: &mut SoftRunner, opcode: u16, params: &[u8]) {
        cmd(soft, opcode, params);
        while transport::try_receive_controller_packet().is_some() {}
    }

    fn create_conn(soft: &mut SoftRunner, policy: u8, peer: [u8; 6]) {
        let mut p = Vec::with_capacity(25);
        p.extend_from_slice(&0x0010u16.to_le_bytes()); // scan_interval
        p.extend_from_slice(&0x0010u16.to_le_bytes()); // scan_window
        p.push(policy);
        p.push(1); // peer random
        p.extend_from_slice(&peer);
        p.push(1); // own random
        p.extend_from_slice(&80u16.to_le_bytes()); // 100 ms interval
        p.extend_from_slice(&80u16.to_le_bytes());
        p.extend_from_slice(&0u16.to_le_bytes());
        p.extend_from_slice(&40u16.to_le_bytes()); // 400 ms supervision timeout
        p.extend_from_slice(&0u16.to_le_bytes());
        p.extend_from_slice(&0u16.to_le_bytes());
        cmd(soft, 0x200d, &p);
    }

    #[test]
    fn scan_fragment_responds_before_stop_and_stops_on_every_exit() {
        let _guard = crate::hci::test_lock::lock();
        assert!(core::mem::align_of::<CentralResources>() >= 32);

        for (window, connects) in [
            (FakeRadio::frame(adv_ind(PEER_A, true)), true),
            (FakeRadio::frame(adv_direct(PEER_A, OWN_ADDR)), true),
            (FakeRadio::frame(adv_ind(PEER_B, true)), false),
            (FakeRadio::bad_frame(adv_ind(PEER_A, true)), false),
            (FakeRadio::missed(), false),
        ] {
            for stop_ok in [true, false] {
                transport::drain_channels_for_test();
                let mut slot = MaybeUninit::<CentralResources<crate::crypto::Aes128, 1>>::uninit();
                let res = CentralResources::init_in_place(&mut slot);
                assert_eq!(res.tx.0.as_ptr() as usize % 32, 0);
                let (_ctrl, mut runner) = central(res);
                setup_cmd(runner.soft_mut(), 0x2005, &OWN_ADDR);
                create_conn(runner.soft_mut(), 0, PEER_A);
                let req = runner.soft().pending_connect().unwrap();
                let cfg = CentralConfig::new(FEATURES);
                let mut init = prepare_initiator(runner.soft_mut(), &cfg, &[None; 1], req, 0);

                let clock = FakeClock::new(100);
                let stops = Rc::new(Cell::new(0));
                let mut radio = FakeRadio::new(&clock, stops.clone());
                radio.set_primed(true);
                radio.set_stop_ok(stop_ok);
                radio.push(window.clone());

                let res = &mut *runner.resources;
                let soft = unsafe { res.soft.assume_init_mut() };
                let out = run_scan_fragment(
                    &mut radio,
                    &clock,
                    soft,
                    &mut NoopExtras::<crate::crypto::Aes128>::default(),
                    &mut res.rx,
                    &mut res.tx,
                    38,
                    1_000,
                    5_000,
                    FEATURES,
                    init.as_mut(),
                );
                assert_eq!(stops.get(), 1);
                if !stop_ok {
                    assert!(matches!(out, ScanResult::Fault));
                } else if connects {
                    let (ch, start, end, stopped_at_tx) = radio.response.unwrap();
                    assert_eq!((ch, start, stopped_at_tx), (38, end + 120, 0));
                    assert!(radio.sent[0][0] & 0x20 != 0);
                    assert!(matches!(out, ScanResult::Connect(p, _) if p.peer_addr == PEER_A));
                } else {
                    assert!(radio.response.is_none());
                    assert!(matches!(out, ScanResult::Continue));
                }
            }
        }
    }

    #[test]
    fn central_runner_connects_and_resets() {
        let _guard = crate::hci::test_lock::lock();
        transport::drain_channels_for_test();

        let mut slot = MaybeUninit::<CentralResources>::uninit();
        let res = CentralResources::init_in_place(&mut slot);
        let (_ctrl, mut runner) = central(res);
        setup_cmd(runner.soft_mut(), 0x2001, &0x001fu64.to_le_bytes());
        setup_cmd(runner.soft_mut(), 0x2005, &OWN_ADDR);
        setup_cmd(
            runner.soft_mut(),
            0x200b,
            &[0, 0x10, 0x00, 0x10, 0x00, 1, 0],
        );
        setup_cmd(runner.soft_mut(), 0x200c, &[1, 0]);

        let clock = FakeClock::new(0);
        let stops = Rc::new(Cell::new(0));
        let mut radio = FakeRadio::new(&clock, stops.clone());
        radio.set_primed(true);
        // 1) passive scan report, 2) connect PEER_A + empty reply, 3) optional 2nd link PEER_B.
        radio.push(FakeRadio::frame(adv_ind(PEER_A, true)));
        radio.push(FakeRadio::frame(adv_ind(PEER_A, true)));
        radio.push(FakeRadio::frame(vec![0x01, 0x00]));
        let want_links = MAX_LINKS.min(2);
        if want_links == 2 {
            radio.push(FakeRadio::frame(adv_ind(PEER_B, false)));
            radio.push(FakeRadio::frame(vec![0x01, 0x00]));
        }

        let mut handles = Vec::new();
        let mut saw_report = false;
        let mut reset_done = false;
        let outcome = runner.run(
            &mut radio,
            &clock,
            &mut StepIdle {
                clock: clock.clone(),
                step: |soft: &mut SoftRunner| {
                    while let Some(pkt) = transport::try_receive_controller_packet() {
                        let b = pkt.payload();
                        if pkt.kind != PacketKind::Event {
                            continue;
                        }
                        if b[0] == 0x3e && b[2] == 0x02 && !saw_report {
                            saw_report = true;
                            create_conn(soft, 0, PEER_A);
                        } else if b[0] == 0x3e && b[2] == 0x01 && b[3] == 0 {
                            handles.push(u16::from_le_bytes([b[4], b[5]]));
                            if handles.len() < want_links {
                                create_conn(soft, 0, PEER_B);
                            } else {
                                cmd(soft, 0x0c03, &[]);
                            }
                        } else if b[0] == 0x0e && b[3] == 0x03 && b[4] == 0x0c {
                            reset_done = true;
                        }
                    }
                },
            },
            &mut NoopExtras::default(),
            CentralConfig::new(FEATURES).with_duration_us(80_000),
        );
        assert_eq!(outcome, CentralOutcome::BudgetElapsed);
        assert!(saw_report && reset_done);
        assert_eq!(handles.len(), want_links);
        if want_links == 2 {
            assert_ne!(handles[0], handles[1]);
        }

        radio.set_stop_ok(false);
        assert_eq!(
            runner.run(
                &mut radio,
                &clock,
                &mut StepIdle {
                    clock: clock.clone(),
                    step: |_: &mut SoftRunner| {},
                },
                &mut NoopExtras::default(),
                CentralConfig::new(FEATURES).with_duration_us(5_000),
            ),
            CentralOutcome::RadioFault
        );
    }

    #[test]
    fn initiator_cancel_timeout_rpa_and_scan_duty_cycle() {
        let _guard = crate::hci::test_lock::lock();
        transport::drain_channels_for_test();

        let mut slot = MaybeUninit::<CentralResources<crate::crypto::Aes128, 1>>::uninit();
        let res = CentralResources::init_in_place(&mut slot);
        let (_ctrl, mut runner) = central(res);
        setup_cmd(runner.soft_mut(), 0x2001, &0x001fu64.to_le_bytes());
        setup_cmd(runner.soft_mut(), 0x2005, &OWN_ADDR);

        // Duty cycle: 100 ms interval / 10 ms window over 250 ms -> <= 4 slices.
        setup_cmd(
            runner.soft_mut(),
            0x200b,
            &[0, 0xa0, 0x00, 0x10, 0x00, 1, 0],
        );
        setup_cmd(runner.soft_mut(), 0x200c, &[1, 0]);
        let clock = FakeClock::new(0);
        let stops = Rc::new(Cell::new(0));
        let mut radio = FakeRadio::new(&clock, stops.clone());
        let outcome = runner.run(
            &mut radio,
            &clock,
            &mut StepIdle {
                clock: clock.clone(),
                step: |_: &mut SoftRunner| {},
            },
            &mut NoopExtras::default(),
            CentralConfig::new(FEATURES).with_duration_us(250_000),
        );
        assert_eq!(outcome, CentralOutcome::BudgetElapsed);
        assert!(
            stops.get() <= 5,
            "duty cycle armed too often: {}",
            stops.get()
        );

        // Cancel (0x02), timeout (0x3e), then FAL + peer/local directed RPA connect (0x00).
        setup_cmd(runner.soft_mut(), 0x200c, &[0, 0]);
        let (peer_irk, local_irk) = ([0x42u8; 16], [0x77u8; 16]);
        let mut rl = vec![1];
        rl.extend_from_slice(&PEER_A);
        rl.extend_from_slice(&peer_irk);
        rl.extend_from_slice(&local_irk);
        setup_cmd(runner.soft_mut(), 0x2027, &rl);
        setup_cmd(runner.soft_mut(), 0x202d, &[1]);
        let mut fal = vec![1];
        fal.extend_from_slice(&PEER_A);
        setup_cmd(runner.soft_mut(), 0x2011, &fal);

        create_conn(runner.soft_mut(), 0, PEER_B);
        cmd(runner.soft_mut(), 0x200e, &[]);
        let mut statuses = Vec::new();
        let mut cfg = CentralConfig::new(FEATURES).with_duration_us(80_000);
        cfg.initiator_timeout_us = 20_000;
        let _ = runner.run(
            &mut radio,
            &clock,
            &mut StepIdle {
                clock: clock.clone(),
                step: |soft: &mut SoftRunner| {
                    while let Some(pkt) = transport::try_receive_controller_packet() {
                        let b = pkt.payload();
                        if pkt.kind == PacketKind::Event && b[0] == 0x3e && b[2] == 0x01 {
                            statuses.push(b[3]);
                            if statuses == [0x02] {
                                create_conn(soft, 0, PEER_B);
                            }
                        }
                    }
                },
            },
            &mut NoopExtras::default(),
            cfg,
        );

        let peer_rpa = rpa_from(&peer_irk, [0x11, 0x22, 0x73]);
        let local_rpa = rpa_from(&local_irk, [0x33, 0x44, 0x55]);
        radio.push(FakeRadio::frame(adv_direct(peer_rpa, local_rpa)));
        radio.push(FakeRadio::frame(adv_direct(peer_rpa, local_rpa)));
        radio.push(FakeRadio::frame(vec![0x01, 0x00]));
        create_conn(runner.soft_mut(), 1, [0; 6]);
        let _ = runner.run(
            &mut radio,
            &clock,
            &mut StepIdle {
                clock: clock.clone(),
                step: |_: &mut SoftRunner| {
                    while let Some(pkt) = transport::try_receive_controller_packet() {
                        let b = pkt.payload();
                        if pkt.kind == PacketKind::Event && b[0] == 0x3e && b[2] == 0x01 {
                            statuses.push(b[3]);
                        }
                    }
                },
            },
            &mut NoopExtras::default(),
            CentralConfig::new(FEATURES).with_duration_us(80_000),
        );
        assert_eq!(statuses, vec![0x02, 0x3e, 0x00]);
    }
}
