//! Report and Boot keyboard, with the same ATT handles as ch573-hid-keyboard.
use core::sync::atomic::{AtomicU32, Ordering};
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_time::Duration;
use static_cell::StaticCell;
use trouble_host::att::{AttClient, AttCmd, AttReq};
use trouble_host::prelude::*;

pub const PERIOD: Duration = Duration::from_millis(500);
#[cfg(feature = "secure")]
const ACCESS: PermissionLevel = PermissionLevel::EncryptionRequired;
#[cfg(not(feature = "secure"))]
const ACCESS: PermissionLevel = PermissionLevel::Allowed;

const NAME: &[u8; 9] = b"ch592-hid";
const APPEARANCE: [u8; 2] = 0x03c1u16.to_le_bytes();
const INFO: [u8; 4] = [0x11, 1, 0, 0];
// Same boot keyboard layout as ch582-hid-keyboard. No report ID byte.
const REPORT_MAP: [u8; 63] = [
    0x05, 0x01, 0x09, 0x06, 0xa1, 0x01, 0x05, 0x07, 0x19, 0xe0, 0x29, 0xe7, 0x15, 0x00, 0x25, 0x01,
    0x75, 0x01, 0x95, 0x08, 0x81, 0x02, 0x95, 0x01, 0x75, 0x08, 0x81, 0x01, 0x95, 0x05, 0x75, 0x01,
    0x05, 0x08, 0x19, 0x01, 0x29, 0x05, 0x91, 0x02, 0x95, 0x01, 0x75, 0x03, 0x91, 0x01, 0x95, 0x06,
    0x75, 0x08, 0x15, 0x00, 0x25, 0x65, 0x05, 0x07, 0x19, 0x00, 0x29, 0x65, 0x81, 0x00, 0xc0,
];

// 5 services, 13 declaration/value pairs, two CCCDs and two Report References.
const ATTRS: usize = 35;
pub type Server = AttributeServer<'static, NoopRawMutex, DefaultPacketPool, ATTRS, 1>;
type Input = Characteristic<[u8; 8]>;
type Byte = Characteristic<u8>;
pub struct Keyboard {
    input: Input,
    output: Byte,
    boot_input: Input,
    boot_output: Byte,
    mode: Byte,
    control: Byte,
    map: u16,
}
static SERVER: StaticCell<Server> = StaticCell::new();
static VALUES: StaticCell<[u8; 20]> = StaticCell::new();
static KEYS: StaticCell<Keyboard> = StaticCell::new();

// Word indices in the debugger-visible HID_STATS array.
#[repr(usize)]
enum Stat {
    ReportTicks,
    BootTicks,
    SuspendedTicks,
    Errors,
    ReportNotify,
    BootNotify,
    ReportWrite,
    BootWrite,
    LastLeds,
    ModeWrite,
    ControlWrite,
    MapRead,
    Denied,
    Rejected,
}

#[cfg_attr(not(test), no_mangle)]
static HID_STATS: [AtomicU32; 16] = [const { AtomicU32::new(0) }; 16];
fn inc(i: Stat) {
    HID_STATS[i as usize].fetch_add(1, Ordering::Relaxed);
}
fn put(i: Stat, v: u32) {
    HID_STATS[i as usize].store(v, Ordering::Relaxed);
}

type Table = AttributeTable<'static, NoopRawMutex, ATTRS>;
#[inline(never)]
pub fn init_gatt() -> (&'static Server, &'static Keyboard) {
    let mut table = Table::new();
    let keys = KEYS.init_with(|| populate(&mut table));
    (SERVER.init_with(|| AttributeServer::new(table)), keys)
}

#[inline(never)]
fn populate(table: &mut Table) -> Keyboard {
    let (input, rest) = VALUES.init([0; 20]).split_at_mut(8);
    let (boot, bytes) = rest.split_at_mut(8);
    let [out, bout, mode, control] = bytes else {
        unreachable!()
    };

    let mut gap = table.add_service(Service::new(0x1800u16));
    gap.add_characteristic_ro(0x2a00u16, NAME);
    gap.add_characteristic_ro(0x2a01u16, &APPEARANCE);
    gap.build();
    table.add_service(Service::new(0x1801u16)).build();
    let mut info = table.add_service(Service::new(0x180au16));
    info.add_characteristic_ro(0x2a24u16, "ch592-hid-keyboard");
    // Sample PnP identity only. A product needs its own assigned IDs.
    info.add_characteristic_ro(0x2a50u16, &[2u8, 9, 0x12, 0x92, 0x05, 0, 1]);
    info.build();
    let mut battery = table.add_service(Service::new(0x180fu16));
    battery.add_characteristic_ro(0x2a19u16, &[100u8]);
    battery.build();

    use CharacteristicProp::{Notify, Read, Write, WriteWithoutResponse};
    let mut hid = table.add_service(Service::new(0x1812u16));
    hid.add_characteristic_ro(0x2a4au16, &INFO)
        .read_permission(ACCESS);
    let map = hid
        .add_characteristic_ro(0x2a4bu16, &REPORT_MAP)
        .read_permission(ACCESS)
        .build()
        .handle;
    let control = hid
        .add_characteristic(
            0x2a4cu16,
            &[WriteWithoutResponse],
            1u8,
            core::slice::from_mut(control),
        )
        .write_permission(ACCESS)
        .build();
    let mode = hid
        .add_characteristic(
            0x2a4eu16,
            &[Read, WriteWithoutResponse],
            1u8,
            core::slice::from_mut(mode),
        )
        .read_permission(ACCESS)
        .write_permission(ACCESS)
        .build();
    let mut c = hid
        .add_characteristic(0x2a4du16, &[Read, Notify], [0u8; 8], input)
        .read_permission(ACCESS)
        .cccd_permission(ACCESS);
    c.add_descriptor_ro(0x2908u16, PermissionLevel::Allowed, &[0u8, 1]);
    let input = c.build();
    let mut c = hid
        .add_characteristic(
            0x2a4du16,
            &[Read, Write, WriteWithoutResponse],
            0u8,
            core::slice::from_mut(out),
        )
        .read_permission(ACCESS)
        .write_permission(ACCESS);
    c.add_descriptor_ro(0x2908u16, PermissionLevel::Allowed, &[0u8, 2]);
    let output = c.build();
    let boot_input = hid
        .add_characteristic(0x2a22u16, &[Read, Notify], [0u8; 8], boot)
        .read_permission(ACCESS)
        .cccd_permission(ACCESS)
        .build();
    let boot_output = hid
        .add_characteristic(
            0x2a32u16,
            &[Read, Write, WriteWithoutResponse],
            0u8,
            core::slice::from_mut(bout),
        )
        .read_permission(ACCESS)
        .write_permission(ACCESS)
        .build();
    hid.build();
    Keyboard {
        input,
        output,
        boot_input,
        boot_output,
        mode,
        control,
        map,
    }
}

impl Keyboard {
    pub fn reset(&self, server: &Server) {
        for (c, v) in [
            (&self.mode, 1),
            (&self.control, 1),
            (&self.output, 0),
            (&self.boot_output, 0),
        ] {
            c.set(server, &v).unwrap();
        }
        self.input.set(server, &[0; 8]).unwrap();
        self.boot_input.set(server, &[0; 8]).unwrap();
        put(Stat::LastLeds, 0);
    }

    pub async fn tick(
        &self,
        server: &Server,
        gatt: &GattConnection<'_, '_, DefaultPacketPool>,
        pending_release: &mut bool,
    ) {
        if self.control.get(server).unwrap() == 0 {
            inc(Stat::SuspendedTicks);
            return;
        }
        let boot = self.mode.get(server).unwrap() == 0;
        inc(if boot {
            Stat::BootTicks
        } else {
            Stat::ReportTicks
        });
        let input = if boot { &self.boot_input } else { &self.input };
        if !input.should_notify(gatt) {
            return;
        }
        let mut report = [0; 8];
        if cfg!(feature = "demo-key") && !*pending_release {
            report[2] = 4;
        }
        if input.notify(gatt, &report, false).await.is_ok() {
            inc(if boot {
                Stat::BootNotify
            } else {
                Stat::ReportNotify
            });
            // One physical keyboard. Commit both readable values together only
            // after the selected input accepted the notification. A pending
            // release survives mode, subscription and suspend changes.
            self.input.set(server, &report).unwrap();
            self.boot_input.set(server, &report).unwrap();
            *pending_release = report[2] != 0;
        } else {
            inc(Stat::Errors);
        }
    }

    pub async fn handle(&self, server: &Server, event: GattEvent<'_, '_, DefaultPacketPool>) {
        let command = matches!(event.payload().incoming(), AttClient::Command(_));
        let mut change = None;
        let mut reject = None;
        match &event {
            GattEvent::NotAllowed(_) => {
                inc(Stat::Denied);
                if command {
                    drop(event.into_payload());
                    return;
                }
            }
            GattEvent::Read(r) if r.handle() == self.map => inc(Stat::MapRead),
            GattEvent::Write(w) => {
                let h = w.handle();
                let data = match w.payload().incoming() {
                    AttClient::Command(AttCmd::Write { data, .. })
                    | AttClient::Request(AttReq::Write { data, .. }) => data,
                    _ => unreachable!(),
                };
                let mode = h == self.mode.handle || h == self.control.handle;
                let led = h == self.output.handle || h == self.boot_output.handle;
                if mode && !command {
                    reject = Some(AttErrorCode::WRITE_NOT_PERMITTED);
                } else if mode || led {
                    match data {
                        [v] if mode && *v > 1 => reject = Some(AttErrorCode::VALUE_NOT_ALLOWED),
                        [v] => change = Some((h, *v)),
                        _ => reject = Some(AttErrorCode::INVALID_ATTRIBUTE_VALUE_LENGTH),
                    }
                } else if self.input.cccd_handle == Some(h)
                    || self.boot_input.cccd_handle == Some(h)
                {
                    match data {
                        [0 | 1, 0] => {}
                        [_, _] => reject = Some(AttErrorCode::VALUE_NOT_ALLOWED),
                        _ => reject = Some(AttErrorCode::INVALID_ATTRIBUTE_VALUE_LENGTH),
                    }
                } else {
                    reject = Some(AttErrorCode::WRITE_NOT_PERMITTED);
                }
            }
            _ => {}
        }
        let reply = if let Some(err) = reject {
            inc(Stat::Rejected);
            // A dropped WriteEvent auto-accepts. Consume the payload instead.
            if command {
                drop(event.into_payload());
                return;
            }
            event.reject(err)
        } else {
            event.accept()
        };
        let Ok(reply) = reply else {
            inc(Stat::Errors);
            return;
        };
        reply.send().await;
        if let Some((h, v)) = change {
            if h == self.mode.handle {
                inc(Stat::ModeWrite);
            } else if h == self.control.handle {
                inc(Stat::ControlWrite);
            } else {
                inc(if h == self.output.handle {
                    Stat::ReportWrite
                } else {
                    Stat::BootWrite
                });
                self.output.set(server, &v).unwrap();
                self.boot_output.set(server, &v).unwrap();
                put(Stat::LastLeds, u32::from(v));
            }
        }
    }
}
