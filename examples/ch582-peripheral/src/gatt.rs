//! Minimal Trouble GATT Peripheral for the CH582 P2 acceptance image.

use core::convert::Infallible;
use core::future::pending;

use embassy_futures::join::join;
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use trouble_host::prelude::*;

use crate::diagnostics::{gatt_inc as stat_inc, gatt_set as stat_set};

const LOCAL_NAME: &[u8] = b"wch582-p2";
const RANDOM_ADDRESS: [u8; 6] = [0x82, 0, 0, 0xee, 0xff, 0xc1];
const SERVICE_UUID: Uuid = Uuid::new_long(0x00001000_b0cd_11ec_871f_d45ddf138840u128.to_le_bytes());
const VALUE_UUID: Uuid = Uuid::new_long(0x00001001_b0cd_11ec_871f_d45ddf138840u128.to_le_bytes());

const STATS_MAGIC: usize = 0;
const STATS_VERSION: usize = 1;
const STATS_PHASE: usize = 2;
const STATS_CONNECTIONS: usize = 3;
const STATS_DISCONNECTS: usize = 4;
const STATS_READS: usize = 5;
const STATS_WRITES: usize = 6;
const STATS_NOTIFICATIONS: usize = 7;
const STATS_ERRORS: usize = 8;
const STATS_LAST_ERROR: usize = 9;
const STATS_VALUE: usize = 10;
const STATS_GATT_EVENTS: usize = 11;
const STATS_GATT_REPLIES: usize = 12;

fn error(stage: u32) {
    stat_inc(STATS_ERRORS);
    stat_set(STATS_LAST_ERROR, stage);
}

async fn fatal(stage: u32) -> ! {
    error(stage);
    stat_set(STATS_PHASE, 0xff);
    match pending::<Infallible>().await {}
}

/// Run a single-link, unencrypted GATT server until the finite radio budget ends.
pub async fn run(controller: wchble::hci::SoftController) -> ! {
    stat_set(STATS_MAGIC, 0x5032_0001);
    stat_set(STATS_VERSION, 1);
    stat_set(STATS_PHASE, 1);

    let mut resources: HostResources<DefaultPacketPool, 1, 2, 1, 1> = HostResources::new();
    let stack = trouble_host::new(controller, &mut resources)
        .set_random_address(Address::random(RANDOM_ADDRESS))
        .build();
    let mut runner = stack.runner();
    let mut peripheral = stack.peripheral();

    let appearance = [0u8; 2];
    let mut value_storage = [0u8; 4];
    let mut table: AttributeTable<'_, NoopRawMutex, 12> = AttributeTable::new();
    // At ATT MTU 23, the pinned Trouble version can truncate a 128-bit
    // declaration to the size of the preceding 16-bit entries. Put the
    // long declaration first so it fills its own Read By Type Response.
    let mut service = table.add_service(Service::new(SERVICE_UUID));
    let value: Characteristic<u32> = service
        .add_characteristic(
            VALUE_UUID,
            &[
                CharacteristicProp::Read,
                CharacteristicProp::Write,
                CharacteristicProp::Notify,
            ],
            0u32,
            &mut value_storage,
        )
        .build();
    service.build();
    let mut gap = table.add_service(Service::new(0x1800u16));
    gap.add_characteristic_ro(0x2a00u16, LOCAL_NAME);
    gap.add_characteristic_ro(0x2a01u16, &appearance);
    gap.build();
    let server = AttributeServer::<NoopRawMutex, DefaultPacketPool, 12, 1>::new(table);

    let runner_task = async {
        if runner.run().await.is_err() {
            fatal(1).await;
        }
        fatal(2).await;
    };
    let app_task = async {
        let adv_data = [
            0x02, 0x01, 0x06, 0x0a, 0x09, b'w', b'c', b'h', b'5', b'8', b'2', b'-', b'p', b'2',
        ];
        let scan_data = [
            0x0a, 0x09, b'w', b'c', b'h', b'5', b'8', b'2', b'-', b'p', b'2',
        ];
        loop {
            stat_set(STATS_PHASE, 2);
            let acceptor = match peripheral
                .advertise(
                    &AdvertisementParameters::default(),
                    Advertisement::ConnectableScannableUndirected {
                        adv_data: &adv_data,
                        scan_data: &scan_data,
                    },
                )
                .await
            {
                Ok(acceptor) => acceptor,
                Err(_) => fatal(3).await,
            };
            let connection = match acceptor.accept().await {
                Ok(connection) => connection,
                Err(_) => fatal(4).await,
            };
            let connection = match connection.with_attribute_server(&server) {
                Ok(connection) => connection,
                Err(_) => fatal(5).await,
            };
            stat_inc(STATS_CONNECTIONS);
            stat_set(STATS_PHASE, 3);

            loop {
                match connection.next().await {
                    GattConnectionEvent::Disconnected { .. } => {
                        stat_inc(STATS_DISCONNECTS);
                        break;
                    }
                    GattConnectionEvent::Gatt { event } => {
                        stat_inc(STATS_GATT_EVENTS);
                        let mut updated = None;
                        let reply = match &event {
                            GattEvent::Read(read) if read.handle() == value.handle => {
                                stat_inc(STATS_READS);
                                event.accept()
                            }
                            GattEvent::Write(write) if write.handle() == value.handle => {
                                match write.value(&value) {
                                    Ok(new_value) => {
                                        updated = Some(new_value);
                                        event.accept()
                                    }
                                    Err(_) => {
                                        event.reject(AttErrorCode::INVALID_ATTRIBUTE_VALUE_LENGTH)
                                    }
                                }
                            }
                            _ => event.accept(),
                        };
                        match reply {
                            Ok(reply) => {
                                reply.send().await;
                                stat_inc(STATS_GATT_REPLIES);
                            }
                            Err(_) => {
                                error(6);
                                continue;
                            }
                        }

                        if let Some(new_value) = updated {
                            stat_inc(STATS_WRITES);
                            stat_set(STATS_VALUE, new_value);
                            if value.should_notify(&connection) {
                                if value.notify(&connection, &new_value, false).await.is_ok() {
                                    stat_inc(STATS_NOTIFICATIONS);
                                } else {
                                    error(7);
                                }
                            }
                        }
                    }
                    GattConnectionEvent::RequestConnectionParams(request) => {
                        if request.reject(&stack).await.is_err() {
                            error(9);
                        }
                    }
                    _ => {}
                }
            }
        }
    };

    let _ = join(runner_task, app_task).await;
    fatal(8).await
}
