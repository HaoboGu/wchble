//! CH572 BLE IP bases, known DevInit tables, and polled LE 1M/2M transceiver.
//!
//! Map (from `BLE_IPCoreInit` / SFR — same CH5xx window as CH583/585/595):
//! - BB    `0x4000_C100`
//! - LLE   `0x4000_C200`
//! - AES   `0x4000_C300`
//! - RFEND `0x4000_D000`
//! - IRQs BB=`BLEB`=20, LLE=`BLEL`=21
//!
//! The polled exchange handles advertising and unencrypted peripheral data
//! on LE 1M and LE 2M. Standalone RX, scheduled TX and RSSI are unavailable.
//! Use a fresh DMA slot per event and keep it in place during turnarounds.

use crate::rf::analog::AnalogInit;
use crate::rf::family::tables::{BbDevInit, Certainty, LleDevInit, RegInit, RfendInit};
use crate::rf::isr::IsrState;
use crate::rf::{Channel, PhyMode, Radio, RfCallback};
use crate::time::InstantUs;
use crate::{Error, Result};

/// Baseband register block base.
pub const BB_BASE: usize = 0x4000_C100;
/// Link-layer engine base (BB + 0x100).
pub const LLE_BASE: usize = 0x4000_C200;
/// AES engine base (BB + 0x200).
pub const AES_BASE: usize = 0x4000_C300;
/// RF frontend / analog base (BB + 0xF00).
pub const RFEND_BASE: usize = 0x4000_D000;

/// BB interrupt number (`BLEB_IRQn`).
pub const IRQ_BB: u8 = 20;
/// LLE interrupt number (`BLEL_IRQn`).
pub const IRQ_LLE: u8 = 21;

use Certainty::FromClosedDisasm as Disasm;

// Standalone RF_Tx uses bit 1 (gBleIPPara+3). Auto turnaround
// reports the end of its transmit phase on bit 3 instead.
const TX_DONE: u32 = lle_irq::TX_DONE;

/// `LLE_DevInit` absolute stores (`objs_CH572/lle.o`).
///
/// UNCERTAIN on silicon:
/// - Entire timeout set differs from CH583/CH585/CH595 — confirm readback.
/// - Mask `0x16000F` is unique among probed parts (others use `0xF00F` / `0x1F000F`).
/// - RX pointer / `+0x04` RMW path not fully transcribed.
pub const LLE_DEV_INIT: LleDevInit = LleDevInit {
    stores: &[
        RegInit::new(0x14, 0x64, Disasm),
        RegInit::new(0x1c, 0x6e, Disasm),
        RegInit::new(0x24, 0x64, Disasm),
        RegInit::new(0x2c, 0x64, Disasm),
        RegInit::new(0x34, 0x64, Disasm),
        RegInit::new(0x3c, 0x64, Disasm),
        RegInit::new(0x44, 0x64, Disasm),
        RegInit::new(0x4c, 0x6e, Disasm),
        RegInit::new(0x08, 0xffff_ffff, Disasm),
        RegInit::new(0x0c, 0x0016_000f, Disasm), // unique vs CH585 0x1F000F
    ],
    // Closed bodies typically RMW `LLE+0x04`; exact CH572 mask UNCERTAIN.
    crc_aa_cfg_clear_mask: Some(0xffff_ffe0),
};

/// `BB_DevInit` highlights (`objs_CH572/bb.o`, ~80 B — smallest among probed).
///
/// UNCERTAIN on silicon:
/// - `BB+0` bit23 / bit28 packing differs from V208/CH583 immediates — not
///   recorded as the same `|= 0x800000` / `|= 0x10000000` style.
/// - No `BB+0x20 = 0x90083` recovered in this DevInit.
/// - PFIC unmask belongs in HAL.
pub const BB_DEV_INIT: BbDevInit = BbDevInit {
    cfg34: RegInit::new(0x34, 0xa4000000, Disasm), // upper seven bits, 0 dBm
    cfg20: Some(RegInit::new(0x20, 63, Disasm)),
    irqstat: Some(RegInit::new(0x38, 0x2071f, Disasm)),
    cfg3c: Some(RegInit::new(0x3c, 80, Disasm)),
    set_bit23: false, // UNCERTAIN — packing not same as V208/CH583
    set_bit28: false, // UNCERTAIN
    certainty: Disasm,
};

/// RFEND WaitTune / VCO markers (no `RFEND_Reset` symbol on CH572).
///
/// UNCERTAIN on silicon:
/// - Full `RFEND_DevInit` RMW list after `+0x28=0x480` (~168 B object).
/// - `TXCtune` body (~3216 B) — 3-band only.
pub const RFEND_INIT: RfendInit = RfendInit {
    reset_pulse: None,
    dev_init_0x28: RegInit::new(0x28, 0x480, Disasm),
    wait_tune_half_us: RegInit::new(0x64, 8000, Disasm),
    vco_mhz: &[2401, 2440, 2480],
    certainty: Disasm,
};

#[derive(Debug)]
pub struct Ch572Radio {
    channel: Channel,
    phy_tx: PhyMode,
    phy_rx: PhyMode,
    filter: u8,
    whiten_disabled: bool,
    encrypt: bool,
    access_address: u32,
    crc_init: u32,
    isr: IsrState,
}

impl Default for Ch572Radio {
    fn default() -> Self {
        Self {
            channel: 0xff,
            filter: 0,
            phy_tx: PhyMode::Rate1m,
            phy_rx: PhyMode::Rate1m,
            whiten_disabled: false,
            encrypt: false,
            access_address: 0x8e89_bed6,
            crc_init: 0x55_5555,
            isr: IsrState::default(),
        }
    }
}

use self::{BB_BASE as B, LLE_BASE as L, RFEND_BASE as R};
use super::tables::apply_stores;
use crate::rf::regs::{lle_irq, read, write, write_u16};
use crate::rf::{Response, RfEvent};

unsafe fn update(base: usize, off: usize, clear: u32, set: u32) {
    write(base, off, (read(base, off) & !clear) | set);
}

// CH572 V1.4.1009 LLE_DevSetMode. The analog latch needs separate writes.
unsafe fn mode(word: u32) {
    if word == 0 {
        update(B, 0, 0x30000, 0x10000);
        update(R, 8, 0x320000, 0);
        write(L, 0x50, 0x30000);
        return;
    }
    update(B, 0, 0x30000, 0);
    update(B, 0, 0x30000, 0x20000);
    update(R, 8, 0, 0x130000);
    update(R, 0x28, 0, 0x800);
    write(L, 0x50, 0x30000 | word);
    for _ in 0..40 {
        core::hint::spin_loop()
    }
    update(R, 12, 0, 0x1000);
    update(R, 12, 0x1000, 0);
    for _ in 0..4 {
        core::hint::spin_loop()
    }
    update(R, 12, 0, 0x1000);
    update(R, 0x28, 0x800, 0);
}

unsafe fn sample(clock: &impl InstantUs, code: u32) -> Result<(i32, i32)> {
    update(R, 4, 1, 0);
    update(R, 0x38, 0x1ff00, code << 8);
    update(R, 4, 0, 1);
    write(L, 0x64, 8000);
    let start = clock.now_us();
    loop {
        let state = read(R, 0x90);
        if state & (3 << 25) == 3 << 25 {
            return Ok(((state & 63) as i32, ((read(R, 0x94) >> 10) & 127) as i32));
        }
        if read(L, 0x64) == 0 || clock.now_us().wrapping_sub(start) > 4500 {
            return Err(Error::Timeout);
        }
    }
}

// One four-bit correction per MHz, followed by the gain offsets around 2440 MHz.
unsafe fn corrections(low: (i32, i32), mid: (i32, i32), high: (i32, i32)) -> Result<()> {
    let left = low.0 - mid.0;
    let right = mid.0 - high.0;
    if left == 0 || right == 0 {
        return Err(Error::InvalidState);
    }
    for i in 0..103 {
        let value = match i {
            0..=39 => left * (39 - i) / 39,
            40..=81 => right * (i - 39) / 40,
            82..=91 => 8 | ((mid.1 - high.1) * (92 - i) / right),
            92 => 0,
            _ => (low.1 - mid.1) * (i - 92) / left,
        };
        let shift = (i % 8) * 4;
        update(
            R,
            0xa0 + (i / 8) as usize * 4,
            15 << shift,
            ((value as u32) & 15) << shift,
        );
    }
    update(R, 0x38, 0x7f00003f, (mid.0 as u32) | ((mid.1 as u32) << 24));
    Ok(())
}
// Run the filter and ADC sequence while the calibration clocks are active.
unsafe fn calibrate_receiver() {
    update(R, 0x50, 1 << 16, 0);
    update(R, 8, 0, 1 << 21);
    update(R, 12, 0, 16);
    update(R, 12, 16, 0);
    for _ in 0..4 {
        core::hint::spin_loop()
    }
    update(R, 12, 0, 16);
    update(R, 4, 0, 1 << 12);
    write(L, 100, 100);
    while read(L, 100) != 0 && read(R, 0x9c) & 256 == 0 {}
    let filter = read(R, 0x9c) & 31;
    update(R, 0x50, 31, (1 << 16) | filter);
    update(R, 8, 1 << 21, 0);
    update(R, 0x58, 1 << 16, 0);
    update(R, 8, 0, 1 << 16);
    update(R, 12, 256, 0);
    update(R, 4, 1 << 16, 0);
    update(R, 12, 0, 256);
    update(R, 4, 0, 1 << 16);
}

impl AnalogInit for Ch572Radio {
    fn rfend_dev_init<T: InstantUs>(&mut self, _: &T) -> Result<()> {
        if !cfg!(target_arch = "riscv32") {
            return Err(Error::Unsupported);
        }
        unsafe {
            write(R, 0x28, 0x480);
            for (offset, mask, bits) in [
                (0x3c, 0xf000, 0x8000),
                (0x2c, 0x3000, 0x1000),
                (0x2c, 0x30000, 0x10000),
                (0x3c, 0x7000000, 0x2000000),
                (0x3c, 0xe0000000, 0x40000000),
                (0x30, 0x60000, 0),
                (0x30, 0x70000000, 0x40000000),
                (0x48, 0x70000, 0),
                (0x50, 0x700, 0x300),
                (0x5c, 0, 0x70000),
                (0x5c, 0, 0x7000000),
                (0x28, 0, 0x800),
            ] {
                update(R, offset, mask, bits)
            }
        }
        Ok(())
    }
    fn calibrate<T: InstantUs>(&mut self, clock: &T) -> Result<()> {
        if !cfg!(target_arch = "riscv32") {
            return Err(Error::Unsupported);
        }
        unsafe {
            mode(1368);
            update(R, 4, 256, 0);
            update(R, 40, 4096, 0);
            update(R, 44, 16, 0);
            update(R, 8, 0, 1 << 17);
            update(R, 4, 0, 16);
            let result = (|| {
                let low = sample(clock, 0xbf)?;
                let high = sample(clock, 0xe7)?;
                let mid = sample(clock, 0xd3)?;
                corrections(low, mid, high)
            })();
            update(R, 4, 17, 256);
            update(R, 40, 0, 4096);
            update(R, 44, 0, 16);
            if result.is_ok() {
                calibrate_receiver();
                self.filter = (read(R, 0x50) & 31) as u8;
            }
            mode(0);
            result
        }
    }
}
impl Ch572Radio {
    /// Last DMA receive completion in microseconds on the supplied clock.
    pub fn rx_time(&self) -> u32 {
        self.isr.last_anchor_us
    }
    /// Raw LLE status captured by the driver.
    pub fn status(&self) -> u32 {
        self.isr.last_status
    }
}
impl Radio for Ch572Radio {
    fn init<T: InstantUs>(&mut self, clock: &T) -> Result<()> {
        if !cfg!(target_arch = "riscv32") {
            return Err(Error::Unsupported);
        }
        unsafe {
            apply_stores(L, LLE_DEV_INIT.stores);
            write_u16(L, 6, 120);
            write(L, 0x54, 0);
            self.rfend_dev_init(clock)?;
            for reg in [BB_DEV_INIT.irqstat, BB_DEV_INIT.cfg3c, BB_DEV_INIT.cfg20]
                .into_iter()
                .flatten()
            {
                write(B, reg.offset as usize, reg.value);
            }
            update(B, 0x34, 0xfe000000, BB_DEV_INIT.cfg34.value);
            update(B, 0, 0x300, 0);
        }
        self.calibrate(clock)
    }
    fn recalibrate<T: InstantUs>(&mut self, clock: &T) -> Result<()> {
        self.calibrate(clock)
    }
    fn shut(&mut self) {
        if !cfg!(target_arch = "riscv32") {
            return;
        }
        unsafe {
            mode(0);
            write(L, 0, 8)
        }
    }

    fn set_channel(&mut self, channel: Channel) -> Result<()> {
        if channel > 39 {
            return Err(Error::InvalidState);
        }
        self.channel = channel;
        Ok(())
    }

    fn channel(&self) -> Channel {
        self.channel
    }

    fn set_aa_crc(&mut self, access_address: u32, crc_init: u32) {
        self.access_address = access_address;
        self.crc_init = crc_init;
    }

    fn set_phy(&mut self, tx: PhyMode, rx: PhyMode) {
        self.phy_tx = tx;
        self.phy_rx = rx;
    }

    fn set_whiten_disabled(&mut self, disabled: bool) {
        self.whiten_disabled = disabled;
    }

    fn set_encrypt(&mut self, enabled: bool) {
        self.encrypt = enabled;
    }

    fn set_callback(&mut self, cb: Option<RfCallback>) {
        self.isr.callback = cb;
    }

    unsafe fn tx_basic<T: InstantUs>(
        &mut self,
        clock: &T,
        frame: &[u8],
        timeout: u32,
        start: Option<u32>,
    ) -> Result<()> {
        if !cfg!(target_arch = "riscv32")
            || start.is_some()
            || !matches!(self.phy_tx, PhyMode::Rate1m | PhyMode::Rate2m)
            || self.encrypt
        {
            return Err(Error::Unsupported);
        }
        if self.channel > 39
            || frame.len() < 2
            || frame.len() != frame[1] as usize + 2
            || frame.as_ptr().align_offset(4) != 0
            || timeout == 0
        {
            return Err(Error::InvalidState);
        }
        update(B, 52, 3, 1);
        mode(600);
        self.configure(false);
        self.tx_ready(frame, false);
        write(L, 0, 2);
        let then = clock.now_us();
        let flags = loop {
            let s = read(L, 8);
            if s & TX_DONE != 0 || clock.now_us().wrapping_sub(then) > timeout / 2 {
                break s;
            }
        };
        self.shut();
        let done = flags & TX_DONE != 0;
        self.isr.dispatch(
            if done {
                RfEvent::TxDone
            } else {
                RfEvent::HwErr
            },
            flags,
        );
        if done {
            Ok(())
        } else {
            Err(Error::Timeout)
        }
    }
    unsafe fn rx_basic<T: InstantUs>(
        &mut self,
        _clock: &T,
        rxbuf: &mut [u8],
        _window_half_us: u32,
    ) -> Result<()> {
        if rxbuf.is_empty() {
            return Err(Error::InvalidState);
        }
        Err(Error::Unsupported)
    }

    fn rssi(&self) -> i8 {
        0
    }

    fn crc_ok(&self) -> bool {
        self.isr.rx_crc_ok
    }
}

// Only the DMA slot needs room for an unrestricted length byte and trailer.
#[cfg(all(feature = "controller", feature = "ll-packet-128"))]
const FRAME_BYTES: usize = crate::ll::dle::LL_MAX_PAYLOAD as usize + 2;
#[cfg(not(all(feature = "controller", feature = "ll-packet-128")))]
const FRAME_BYTES: usize = 257;

/// Aligned PDU including its two-byte header, without the DMA trailer.
#[repr(align(4))]
pub struct AirFrame(pub [u8; FRAME_BYTES]);
/// Input to the time-critical reply callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Received<'a> {
    /// A CRC-valid PDU, including its two-byte header.
    Valid(&'a [u8]),
    /// First bad CRC on a data channel. Only the length is useful for timing.
    /// Retransmit the outstanding PDU or send an empty one. Do not accept
    /// payload, advance SN/NESN or dequeue new data from the Host.
    CrcError { air_len: u8 },
}

/// A completed receive and the independent outcome of its optional reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExchangeResult {
    /// Bytes copied to the caller, including the header. Zero for a bad CRC.
    pub rx_len: usize,
    /// None if no reply was armed. Completion does not imply a peer ACK.
    pub response: Option<Response>,
}

/// One RX and one aligned reply slot per event. Keep both fixed until idle.
#[repr(C, align(4))]
pub struct Exchange {
    dma: [u8; 268],
    reply: AirFrame,
    listening: bool,
    crc: CrcHistory,
}
impl Default for Exchange {
    fn default() -> Self {
        Self {
            dma: [0; 268],
            reply: AirFrame::default(),
            listening: false,
            crc: CrcHistory::default(),
        }
    }
}
#[derive(Default)]
struct CrcHistory {
    previous_bad_crc: bool,
}
impl CrcHistory {
    // Core Vol 6, Part B §§4.5.1 and 4.5.6. The slot lives for one event.
    fn received<'a>(
        &mut self,
        advertising: bool,
        crc_ok: bool,
        pdu: &'a [u8],
    ) -> Option<Received<'a>> {
        if crc_ok {
            self.previous_bad_crc = false;
            Some(Received::Valid(pdu))
        } else if advertising || self.previous_bad_crc {
            None
        } else {
            self.previous_bad_crc = true;
            Some(Received::CrcError { air_len: pdu[1] })
        }
    }
}
impl Exchange {
    pub fn listening(&self) -> bool {
        self.listening
    }
}
impl Default for AirFrame {
    fn default() -> Self {
        Self([0; FRAME_BYTES])
    }
}
impl Ch572Radio {
    unsafe fn configure(&self, turnaround: bool) {
        update(R, 44, 2, 0);
        update(
            B,
            0,
            127,
            u32::from(self.channel) | if self.whiten_disabled { 64 } else { 0 },
        );
        update(L, 4, 1, turnaround as u32);
        for base in [0, 84] {
            write(B, base + 12, self.access_address);
            write(B, base + 4, self.crc_init);
            update(B, base + 8, 0xffffff, 0x80032d);
        }
        // CH572 BLE_SetPHYRxMode and RFEND_RXFilter. The two rates
        // use different filter trim, demodulation and gain settings.
        let fast = self.phy_rx == PhyMode::Rate2m;
        Self::rate(self.phy_rx);
        // CH572 LLE_IRQLibHandler programs the RX-to-TX delay at +0x1c
        // for each received length. The data path runs unencrypted.
        write(L, 0x1c, if fast { 100 } else { 110 });
        let trim = if fast {
            self.filter.wrapping_sub(3)
        } else {
            self.filter
        };
        update(R, 0x50, 31, u32::from(trim & 31));
        update(B, 0x14, 63, if fast { 13 } else { 11 });
        crate::rf::regs::write_u8(B, 0x1e, if fast { 127 } else { 120 });
        update(B, 0x1c, 1023, if fast { 160 } else { 156 });
        write(L, 8, u32::MAX);
        write(B, 64, 0x70);
    }
    unsafe fn rate(phy: PhyMode) {
        let slow = u32::from(phy == PhyMode::Rate1m);
        update(B, 0, 0x300, slow << 8);
        update(B, 0x24, 0x0600_0000, slow << 25);
    }
    #[inline(always)]
    unsafe fn tx_ready(&self, frame: &[u8], prearmed: bool) {
        if self.phy_tx != self.phy_rx {
            Self::rate(self.phy_tx);
        }
        // Publish stores to the frame even when the reply address was preloaded.
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::Release);
        if !prearmed {
            write(L, 120, frame.as_ptr() as u32);
        }
        write(L, 100, 2 * tx_timeout(self.phy_tx, frame[1]));
        if !prearmed {
            update(B, 0, 0, 1 << 24);
            update(B, 52, 3, 0);
        }
    }

    /// Exchange a PDU within a receive window measured in microseconds.
    /// Pass an advertising PDU in `tx` to transmit first, or `None` to listen
    /// on a data channel. The callback receives the CRC outcome and RX completion
    /// time. Write the reply directly into the supplied aligned slot and return
    /// its size including the header, or return `None` to cancel transmission.
    /// Bad advertising requests and the second consecutive bad data PDU
    /// end the exchange silently. A first bad data PDU requires an LL reply.
    /// A missing reply completion flag leaves the received PDU available and
    /// ends the event with `Some(Response::Unconfirmed)`.
    ///
    /// # Safety
    /// Caller must exclusively own the initialized RF engine. DMA buffers must
    /// reside in accessible SRAM. The reply runs within the 150 us interframe
    /// gap and must finish before hardware starts fetching the response.
    /// Data-channel TX is armed before invoking the callback. Do not block,
    /// retain the reply slice or write fewer bytes than the returned length.
    /// Start each event with a zeroed `Exchange::default()` and set the channel
    /// before calling. While `listening()` is true, keep the slot pinned and
    /// continue with `tx = None` on the same channel or shut the radio before
    /// releasing the slot. Discard the slot when the event ends.
    #[inline(never)]
    pub unsafe fn exchange(
        &mut self,
        clock: &impl InstantUs,
        event: &mut Exchange,
        tx: Option<&[u8]>,
        rx: &mut AirFrame,
        window: u32,
        reply: impl FnOnce(Received<'_>, u32, &mut [u8]) -> Option<usize>,
    ) -> Result<ExchangeResult> {
        if !cfg!(target_arch = "riscv32")
            || !matches!(self.phy_tx, PhyMode::Rate1m | PhyMode::Rate2m)
            || !matches!(self.phy_rx, PhyMode::Rate1m | PhyMode::Rate2m)
            || self.encrypt
        {
            return Err(Error::Unsupported);
        }
        if window == 0
            || window > u32::MAX / 2
            || tx.is_some_and(|f| {
                f.len() < 2 || f.len() != usize::from(f[1]) + 2 || f.as_ptr().align_offset(4) != 0
            })
        {
            return Err(Error::InvalidState);
        }

        let buf = &mut event.dma;

        self.isr.clear_rx_flags();
        self.isr.rx_crc_ok = false;
        if !core::mem::take(&mut event.listening) {
            update(B, 52, 3, 1);
            if tx.is_some() {
                mode(600)
            }
            self.configure(true);
            write(L, 124, buf.as_mut_ptr() as u32);
            if let Some(frame) = tx {
                self.tx_ready(frame, false);
                write(L, 0, 2);
                let flags = wait_irq(clock, 8, 800, || read(L, 8));
                if flags & 8 == 0 {
                    self.shut();
                    self.isr.last_status = flags;
                    return Err(Error::Timeout);
                }
                write(L, 8, 8);
                if self.phy_tx != self.phy_rx {
                    Self::rate(self.phy_rx);
                }
                update(B, 52, 3, 1);
            } else {
                mode(344);
            }
            write(L, 100, 2 * window);
            if tx.is_none() {
                write(L, 0, 1)
            }
        }
        let start = clock.now_us();
        // The trailer is also visible when the RX interrupt flag was
        // consumed by the automatic turnaround. Wait for DMA completion.
        let ptr = buf.as_ptr();
        let (len, status) = 'rx: loop {
            for _ in 0..4 {
                let len = usize::from(core::ptr::read_volatile(ptr.add(1))) + 2;
                let status = core::ptr::read_volatile(ptr.add(len + 3));
                if status != 0 && usize::from(core::ptr::read_volatile(ptr.add(1))) + 2 == len {
                    break 'rx (len, status);
                }
            }
            if clock.now_us().wrapping_sub(start) > window {
                self.isr.last_status = read(L, 8);
                self.shut();
                return Err(Error::Timeout);
            }
        };
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::Acquire);
        let time = clock.now_us();
        self.isr.last_anchor_us = time;
        self.isr.rx_crc_ok = status & 127 == 1;
        self.isr.last_rx_len = (len - 2) as u8;

        let crc_ok = self.isr.rx_crc_ok;
        if crc_ok && len > rx.0.len() {
            self.shut();
            return Err(Error::InvalidState);
        }
        let advertising = tx.is_some();
        let armed = if let Some(packet) = event.crc.received(advertising, crc_ok, &event.dma[..len])
        {
            critical_section::with(|_| {
                let response = &mut event.reply.0;
                write(L, 8, 0xf);
                if !advertising {
                    // Invalidate the old length and install the current slot
                    // before either turnaround write. The callback fills this
                    // same buffer, so no pointer change races the TX trigger.
                    response[..2].fill(0);
                    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::Release);
                    write(L, 120, response.as_ptr() as u32);
                    // The CH572 requires early data-channel turnaround. Cancel
                    // inside this critical section if the LL declines to reply.
                    update(B, 0, 0, 1 << 24);
                    update(B, 52, 3, 0);
                }
                let Some(n) = reply(packet, time, response) else {
                    self.isr.last_status = read(L, 8);
                    self.shut();
                    return Ok(None);
                };
                if n > response.len() || n != usize::from(response[1]) + 2 {
                    self.shut();
                    return Err(Error::InvalidState);
                }
                self.tx_ready(response, !advertising);
                // A corrupt MD bit cannot decide whether to listen again.
                let more = !advertising
                    && match packet {
                        Received::CrcError { .. } => true,
                        Received::Valid(pdu) => (pdu[0] | response[0]) & 16 != 0,
                    };
                Ok(Some((n, more)))
            })?
        } else {
            self.isr.last_status = read(L, 8);
            self.shut();
            None
        };

        let mut result = ExchangeResult {
            rx_len: if crc_ok { len } else { 0 },
            response: None,
        };
        if crc_ok {
            rx.0[..len].copy_from_slice(&event.dma[..len]);
        }
        let Some((n, more)) = armed else {
            return Ok(result);
        };
        if more {
            event.dma[..len + 4].fill(0);
            core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::Release);
        }
        self.isr.last_status = result.wait_for_reply(clock, advertising, n, || read(L, 8));
        if more && result.response == Some(Response::Completed) {
            write(L, 8, 0xf);
            update(B, 52, 3, 1);
            if self.phy_tx != self.phy_rx {
                Self::rate(self.phy_rx);
            }
            write(L, 124, event.dma.as_mut_ptr() as u32);
            mode(344);
            write(L, 100, 2 * window);
            write(L, 0, 1);
            event.listening = true;
        } else {
            self.shut();
        }
        Ok(result)
    }
}

impl ExchangeResult {
    fn wait_for_reply(
        &mut self,
        clock: &impl InstantUs,
        advertising: bool,
        n: usize,
        read_flags: impl FnMut() -> u32,
    ) -> u32 {
        let mask = if advertising { 8 | TX_DONE } else { 1 };
        let flags = wait_irq(clock, mask, 500 + 8 * n as u32, read_flags);
        self.response = Some(if flags & mask != 0 {
            Response::Completed
        } else {
            Response::Unconfirmed
        });
        flags
    }
}

fn wait_irq(
    clock: &impl InstantUs,
    mask: u32,
    us: u32,
    mut read_flags: impl FnMut() -> u32,
) -> u32 {
    let start = clock.now_us();
    loop {
        // Poll in batches to keep clock conversion off the hot path.
        let mut flags = read_flags();
        for _ in 1..8 {
            if flags & mask != 0 {
                return flags;
            }
            flags = read_flags();
        }
        if flags & mask != 0 || clock.now_us().wrapping_sub(start) >= us {
            return flags;
        }
    }
}

// CH572 LLE timer includes the turnaround and radio settling time.
fn tx_timeout(phy: PhyMode, len: u8) -> u32 {
    if phy == PhyMode::Rate2m {
        202 + 4 * (u32::from(len) + 4)
    } else {
        238 + 8 * (u32::from(len) + 4)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    #[test]
    fn first_data_crc_error_allows_a_reply_without_exposing_the_header() {
        let mut event = CrcHistory::default();

        assert_eq!(
            event.received(false, false, &[0xff, 1, 0xab]),
            Some(Received::CrcError { air_len: 1 })
        );
    }

    #[test]
    fn second_consecutive_failure_is_silent_and_the_next_event_starts_fresh() {
        let mut event = CrcHistory::default();
        assert!(event.received(false, false, &[1, 0]).is_some());
        assert_eq!(event.received(false, false, &[1, 0]), None);
        assert!(CrcHistory::default()
            .received(false, false, &[1, 0])
            .is_some());
    }

    #[test]
    fn valid_data_breaks_the_crc_error_streak() {
        let mut event = CrcHistory::default();
        assert!(event.received(false, false, &[1, 0]).is_some());

        assert_eq!(
            event.received(false, true, &[0x11, 0]),
            Some(Received::Valid(&[0x11, 0]))
        );
        assert_eq!(
            event.received(false, false, &[1, 0]),
            Some(Received::CrcError { air_len: 0 })
        );
    }

    #[test]
    fn corrupt_advertising_request_never_reaches_the_callback() {
        assert_eq!(CrcHistory::default().received(true, false, &[1, 0]), None);
    }

    struct Clock(Cell<u32>);
    impl InstantUs for Clock {
        fn now_us(&self) -> u32 {
            let now = self.0.get();
            self.0.set(now.wrapping_add(1));
            now
        }
        fn delay_us(&self, _: u32) {
            unreachable!()
        }
    }

    #[test]
    fn missing_reply_flag_preserves_rx_and_times_out_across_clock_wrap() {
        for pending in [0, TX_DONE] {
            let start = u32::MAX - 100;
            let clock = Clock(Cell::new(start));
            let mut result = ExchangeResult {
                rx_len: 2,
                response: None,
            };
            // The standalone TX bit cannot confirm data-channel turnaround.
            let status = result.wait_for_reply(&clock, false, 2, || pending);
            assert!(clock.0.get().wrapping_sub(start) >= 516);
            assert_eq!(status, pending);
            assert_eq!(result.rx_len, 2);
            assert_eq!(result.response, Some(Response::Unconfirmed));
        }
    }

    #[test]
    fn completion_requires_the_irq_for_the_selected_turnaround() {
        for (advertising, flag) in [(false, 1), (true, 8), (true, TX_DONE)] {
            let mut result = ExchangeResult {
                rx_len: 2,
                response: None,
            };
            let clock = Clock(Cell::new(0));
            result.wait_for_reply(&clock, advertising, 2, || {
                if clock.0.get() > 1 {
                    flag
                } else {
                    0
                }
            });
            assert_eq!(result.response, Some(Response::Completed));
            assert_eq!(result.rx_len, 2);
        }
    }
}
