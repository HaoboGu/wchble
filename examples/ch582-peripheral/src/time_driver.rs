//! Minimal Embassy time driver for the cooperative Trouble Host poll.

use core::task::Waker;

use core::cell::Cell;
use critical_section::Mutex;
use embassy_time_driver::Driver;

static NOW_US: Mutex<Cell<u64>> = Mutex::new(Cell::new(0));

pub fn advance(now_us: u32) {
    let now = u64::from(now_us);
    critical_section::with(|cs| {
        let slot = NOW_US.borrow(cs);
        if now > slot.get() {
            slot.set(now);
        }
    });
}

struct SoftDriver;

impl Driver for SoftDriver {
    fn now(&self) -> u64 {
        critical_section::with(|cs| NOW_US.borrow(cs).get())
    }

    fn schedule_wake(&self, _at: u64, _waker: &Waker) {}
}

embassy_time_driver::time_driver_impl!(static DRIVER: SoftDriver = SoftDriver);
