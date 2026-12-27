//! Single SRAM snapshot written by the polling radio owner and GATT future.

use core::ptr::{addr_of, addr_of_mut};

const STATS_WORDS: usize = 65;
const GATT_WORDS: usize = 16;
const TRACE_ROWS: usize = 128;
const TRACE_WORDS: usize = 5;
const CLOSE_ROWS: usize = 8;

#[repr(C)]
struct DebugLog {
    magic: u32,
    version: u32,
    size: u32,
    complete: u32,
    close_count: u32,
    stats: [u32; STATS_WORDS],
    gatt: [u32; GATT_WORDS],
    closes: [[u32; TRACE_WORDS]; CLOSE_ROWS],
    trace: [[u32; TRACE_WORDS]; TRACE_ROWS],
    close_exchange: [[u32; TRACE_WORDS]; CLOSE_ROWS],
}

#[no_mangle]
static mut DEBUG_LOG: DebugLog = DebugLog {
    magic: 0,
    version: 0,
    size: 0,
    complete: 0,
    close_count: 0,
    stats: [0; STATS_WORDS],
    gatt: [0; GATT_WORDS],
    closes: [[0; TRACE_WORDS]; CLOSE_ROWS],
    trace: [[0; TRACE_WORDS]; TRACE_ROWS],
    close_exchange: [[0; TRACE_WORDS]; CLOSE_ROWS],
};

// Only the single polling executor accesses these fields. Its radio and GATT
// code never run concurrently, and no writer keeps a reference into the log.
pub fn init() {
    unsafe {
        addr_of_mut!(DEBUG_LOG.magic).write_volatile(0x3538_3244);
        addr_of_mut!(DEBUG_LOG.version).write_volatile(2);
        addr_of_mut!(DEBUG_LOG.size).write_volatile(core::mem::size_of::<DebugLog>() as u32);
    }
}

pub fn complete() {
    unsafe { addr_of_mut!(DEBUG_LOG.complete).write_volatile(1) }
}

pub fn put(index: usize, value: u32) {
    if index < STATS_WORDS {
        unsafe {
            addr_of_mut!(DEBUG_LOG.stats)
                .cast::<u32>()
                .add(index)
                .write_volatile(value)
        }
    }
}

pub fn get(index: usize) -> u32 {
    if index >= STATS_WORDS {
        return 0;
    }
    unsafe {
        addr_of!(DEBUG_LOG.stats)
            .cast::<u32>()
            .add(index)
            .read_volatile()
    }
}

pub fn inc(index: usize) {
    put(index, get(index).wrapping_add(1));
}

pub fn gatt_set(index: usize, value: u32) {
    if index < GATT_WORDS {
        unsafe {
            addr_of_mut!(DEBUG_LOG.gatt)
                .cast::<u32>()
                .add(index)
                .write_volatile(value)
        }
    }
}

pub fn gatt_inc(index: usize) {
    if index < GATT_WORDS {
        let value = unsafe {
            addr_of!(DEBUG_LOG.gatt)
                .cast::<u32>()
                .add(index)
                .read_volatile()
        };
        gatt_set(index, value.wrapping_add(1));
    }
}

pub fn trace_at(
    now_us: u32,
    kind: u32,
    event: u16,
    channel: u8,
    header: u8,
    len: u8,
    a: u32,
    b: u32,
) {
    let count = get(39) as usize;
    let row = trace_row(count);
    let kind_event = (kind << 16) | u32::from(event);
    let frame = (u32::from(channel) << 16) | (u32::from(header) << 8) | u32::from(len);
    let words = [now_us, kind_event, frame, a, b];
    unsafe {
        addr_of_mut!(DEBUG_LOG.trace)
            .cast::<[u32; TRACE_WORDS]>()
            .add(row)
            .write_volatile(words);
    }
    put(39, (count + 1) as u32);
    if count >= TRACE_ROWS / 2 {
        inc(40);
    }
    // close_session emits kind 6 after the radio confirms idle. Retain the
    // first eight closes even when later connections overwrite the trace.
    if kind == 6 {
        record_close(count, words);
    }
}

fn trace_row(index: usize) -> usize {
    let half = TRACE_ROWS / 2;
    if index < half {
        index
    } else {
        half + (index - half) % half
    }
}

#[inline(never)]
fn record_close(trace_index: usize, close: [u32; TRACE_WORDS]) {
    unsafe {
        let count = addr_of!(DEBUG_LOG.close_count).read_volatile() as usize;
        if count < CLOSE_ROWS {
            addr_of_mut!(DEBUG_LOG.closes[count]).write_volatile(close);
            // The close follows the exchange row and may also follow an
            // RX-arm timing row. Copy only an exchange from the close event.
            for index in (trace_index.saturating_sub(2)..trace_index).rev() {
                let exchange = addr_of!(DEBUG_LOG.trace[trace_row(index)]).read_volatile();
                if exchange[1] == ((3 << 16) | (close[1] & 0xffff))
                    && exchange[2] >> 16 == close[2] >> 16
                {
                    addr_of_mut!(DEBUG_LOG.close_exchange[count]).write_volatile(exchange);
                    break;
                }
            }
        }
        addr_of_mut!(DEBUG_LOG.close_count).write_volatile((count + 1) as u32);
    }
}
