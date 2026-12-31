//! Soft HCI controller facade for Trouble Host.
//!
//! [`SoftController`] is `bt_hci`'s [`ExternalController`] over [`HciTransport`].
//! That single type already implements `Controller` plus every
//! `ControllerCmdSync` / `ControllerCmdAsync` bound Trouble demands — commands
//! are serialized onto the in-process channels; [`crate::hci::runner::SoftRunner`]
//! must reply with Command Complete / Status.

use core::cell::Cell;
use core::fmt;

use bt_hci::cmd::le::LeRand;
use bt_hci::cmd::{self, AsyncCmd, Cmd, SyncCmd};
use bt_hci::controller::{Controller, ControllerCmdAsync, ControllerCmdSync, ExternalController};
use bt_hci::param::Error as HciError;
use bt_hci::{data, ControllerToHostPacket, FromHciBytes};
use embedded_io::ErrorType;

use super::runner::SoftRunner;
use super::transport::HciTransport;

/// Number of concurrent command slots in the ExternalController state machine.
#[cfg(all(feature = "small-ram", not(feature = "dual-link")))]
const CMD_SLOTS: usize = 2;
#[cfg(all(feature = "small-ram", feature = "dual-link"))]
const CMD_SLOTS: usize = 4;
/// Four links can each have a command in flight; keep headroom above that.
#[cfg(all(not(feature = "small-ram"), feature = "multi-link"))]
const CMD_SLOTS: usize = 8;
#[cfg(all(not(feature = "small-ram"), not(feature = "multi-link")))]
const CMD_SLOTS: usize = 4;

/// Default number of pre-buffered `LE Rand` responses (32 bytes).
pub const BOOT_RAND_SAMPLES: usize = 4;

/// Soft HCI controller type consumed by `trouble_host::new`.
pub type SoftController = ExternalController<HciTransport, CMD_SLOTS>;

/// Build the Host-facing controller. Spawn / poll a [`super::runner::SoftRunner`]
/// alongside it or command `exec` will wait forever for Command Complete.
pub fn new() -> SoftController {
    ExternalController::new(HciTransport::new())
}

/// Wrapper around [`SoftController`] (or any [`Controller`]) that answers up to
/// `N` startup `LE Rand` commands (`0x2018`) without waiting for
/// [`Controller::read`] or [`SoftRunner::pump_once`].
///
/// `bt_hci`'s [`ExternalController::exec`] resolves only when
/// [`Controller::read`] is polled by a running Host RX task. Applications that
/// seed an RNG via `ControllerCmdSync<LeRand>` *before* constructing
/// `trouble_host::Stack` therefore deadlock on bare [`SoftController`] even
/// if [`SoftRunner::pump_once`] is called concurrently.
///
/// Each buffered 8-byte sample is cleared to zero as it is consumed; once all
/// `N` samples are used, every command (including further `LE Rand` calls)
/// delegates directly to the inner controller.
pub struct BootRandController<C = SoftController, const N: usize = BOOT_RAND_SAMPLES> {
    inner: C,
    samples: [Cell<[u8; 8]>; N],
    next: Cell<usize>,
}

impl<C, const N: usize> fmt::Debug for BootRandController<C, N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BootRandController")
            .field("remaining", &self.remaining())
            .finish_non_exhaustive()
    }
}

impl<C, const N: usize> BootRandController<C, N> {
    /// Wrap `inner` with pre-generated 8-byte `LE Rand` responses.
    ///
    /// Callers are responsible for ensuring `samples` come from a seeded
    /// entropy source.
    pub fn new(inner: C, samples: [[u8; 8]; N]) -> Self {
        Self {
            inner,
            samples: samples.map(Cell::new),
            next: Cell::new(0),
        }
    }

    /// Wrap `inner` using `N` 8-byte outputs drawn from `soft`'s DRBG.
    ///
    /// Returns `None` if [`SoftRunner::entropy_seeded`] is `false` so startup
    /// callers cannot silently seed a cryptographic RNG from the unseeded
    /// deterministic stream.
    ///
    /// Each chunk advances `soft`'s DRBG the same way `HCI_LE_Rand` does, so
    /// subsequent `LE Rand` calls delegated to `soft` continue the same stream
    /// without repeating output.
    ///
    /// ```ignore
    /// let controller: BootRandController =
    ///     BootRandController::from_seeded_runner(controller, runner.soft_mut())
    ///         .expect("entropy must be seeded");
    /// ```
    pub fn from_seeded_runner(inner: C, soft: &mut SoftRunner) -> Option<Self> {
        if !soft.entropy_seeded() {
            return None;
        }
        let mut samples = [[0u8; 8]; N];
        for sample in &mut samples {
            soft.fill_random(sample);
        }
        Some(Self::new(inner, samples))
    }

    /// Number of buffered `LE Rand` responses not yet consumed.
    pub fn remaining(&self) -> usize {
        N.saturating_sub(self.next.get())
    }

    /// Borrow the wrapped controller.
    pub fn inner(&self) -> &C {
        &self.inner
    }

    /// Unwrap and return the inner controller.
    pub fn into_inner(self) -> C {
        self.inner
    }

    fn take_boot_rand(&self) -> Option<[u8; 8]> {
        let idx = self.next.get();
        let slot = self.samples.get(idx)?;
        let bytes = slot.replace([0; 8]);
        self.next.set(idx + 1);
        Some(bytes)
    }
}

impl<C: ErrorType, const N: usize> ErrorType for BootRandController<C, N> {
    type Error = C::Error;
}

impl<C: Controller, const N: usize> Controller for BootRandController<C, N> {
    type Buffer<'a> = C::Buffer<'a>;

    #[inline]
    fn alloc_buf(&self) -> Result<Self::Buffer<'_>, Self::Error> {
        self.inner.alloc_buf()
    }

    async fn write_acl_data(&self, packet: &data::AclPacket<'_>) -> Result<(), Self::Error> {
        self.inner.write_acl_data(packet).await
    }

    async fn write_sync_data(&self, packet: &data::SyncPacket<'_>) -> Result<(), Self::Error> {
        self.inner.write_sync_data(packet).await
    }

    async fn write_iso_data(&self, packet: &data::IsoPacket<'_>) -> Result<(), Self::Error> {
        self.inner.write_iso_data(packet).await
    }

    async fn read<'a>(
        &self,
        buf: &'a mut Self::Buffer<'_>,
    ) -> Result<ControllerToHostPacket<'a>, Self::Error> {
        self.inner.read(buf).await
    }
}

impl<C, Cmd, const N: usize> ControllerCmdSync<Cmd> for BootRandController<C, N>
where
    C: ControllerCmdSync<Cmd>,
    Cmd: SyncCmd,
{
    async fn exec(&self, cmd: &Cmd) -> Result<Cmd::Return, cmd::Error<Self::Error>> {
        if Cmd::OPCODE == LeRand::OPCODE {
            if let Some(bytes) = self.take_boot_rand() {
                return Cmd::Return::from_hci_bytes_complete(&bytes)
                    .map_err(|_| cmd::Error::Hci(HciError::INVALID_HCI_PARAMETERS));
            }
        }
        self.inner.exec(cmd).await
    }
}

impl<C, Cmd, const N: usize> ControllerCmdAsync<Cmd> for BootRandController<C, N>
where
    C: ControllerCmdAsync<Cmd>,
    Cmd: AsyncCmd,
{
    async fn exec(&self, cmd: &Cmd) -> Result<(), cmd::Error<Self::Error>> {
        self.inner.exec(cmd).await
    }
}

/// Compile-time bounds and behavioral tests for [`SoftController`] and [`BootRandController`].
#[cfg(test)]
mod tests {
    extern crate std;

    use core::future::Future;
    use core::task::{Context, Poll, Waker};
    use std::format;

    use bt_hci::cmd::controller_baseband::Reset;
    use bt_hci::cmd::le::LeRand;
    use bt_hci::cmd::link_control::Disconnect;
    use bt_hci::cmd::{self, AsyncCmd, SyncCmd};
    use bt_hci::controller::{Controller, ControllerCmdAsync, ControllerCmdSync};
    use bt_hci::param::{ConnHandle, DisconnectReason};
    use bt_hci::{data, ControllerToHostPacket, FromHciBytes};
    use embedded_io::ErrorType;

    use super::{BootRandController, SoftController};
    use crate::hci::runner::SoftRunner;
    use crate::hci::transport;

    fn assert_controller<T: Controller>() {}
    fn assert_sync<T: ControllerCmdSync<C>, C: SyncCmd>() {}
    fn assert_async<T: ControllerCmdAsync<C>, C: AsyncCmd>() {}

    #[test]
    fn soft_controller_implements_bt_hci_controller() {
        assert_controller::<SoftController>();
        assert_controller::<BootRandController>();
        assert_sync::<BootRandController, LeRand>();
        assert_sync::<BootRandController, Reset>();
        assert_async::<BootRandController, Disconnect>();
    }

    #[derive(Debug, Default)]
    struct MockController {
        alloc_calls: core::cell::Cell<usize>,
        acl_calls: core::cell::Cell<usize>,
        sync_data_calls: core::cell::Cell<usize>,
        iso_calls: core::cell::Cell<usize>,
        read_calls: core::cell::Cell<usize>,
        le_rand_calls: core::cell::Cell<usize>,
        reset_calls: core::cell::Cell<usize>,
        disconnect_calls: core::cell::Cell<usize>,
        le_rand_reply: [u8; 8],
    }

    impl ErrorType for MockController {
        type Error = transport::Error;
    }

    impl Controller for MockController {
        type Buffer<'a> = [u8; 16];

        fn alloc_buf(&self) -> Result<Self::Buffer<'_>, Self::Error> {
            self.alloc_calls.set(self.alloc_calls.get() + 1);
            Ok([0; 16])
        }

        async fn write_acl_data(&self, _packet: &data::AclPacket<'_>) -> Result<(), Self::Error> {
            self.acl_calls.set(self.acl_calls.get() + 1);
            Ok(())
        }

        async fn write_sync_data(&self, _packet: &data::SyncPacket<'_>) -> Result<(), Self::Error> {
            self.sync_data_calls.set(self.sync_data_calls.get() + 1);
            Ok(())
        }

        async fn write_iso_data(&self, _packet: &data::IsoPacket<'_>) -> Result<(), Self::Error> {
            self.iso_calls.set(self.iso_calls.get() + 1);
            Ok(())
        }

        async fn read<'a>(
            &self,
            _buf: &'a mut Self::Buffer<'_>,
        ) -> Result<ControllerToHostPacket<'a>, Self::Error> {
            self.read_calls.set(self.read_calls.get() + 1);
            Err(transport::Error::MalformedPacket)
        }
    }

    impl ControllerCmdSync<LeRand> for MockController {
        async fn exec(&self, _cmd: &LeRand) -> Result<[u8; 8], cmd::Error<Self::Error>> {
            self.le_rand_calls.set(self.le_rand_calls.get() + 1);
            Ok(self.le_rand_reply)
        }
    }

    impl ControllerCmdSync<Reset> for MockController {
        async fn exec(&self, _cmd: &Reset) -> Result<(), cmd::Error<Self::Error>> {
            self.reset_calls.set(self.reset_calls.get() + 1);
            Ok(())
        }
    }

    impl ControllerCmdAsync<Disconnect> for MockController {
        async fn exec(&self, _cmd: &Disconnect) -> Result<(), cmd::Error<Self::Error>> {
            self.disconnect_calls.set(self.disconnect_calls.get() + 1);
            Ok(())
        }
    }

    #[test]
    fn boot_rand_answers_le_rand_before_runner_or_read_exists() {
        let _guard = crate::hci::test_lock::lock();
        transport::drain_channels_for_test();

        let seed = [0x42u8; 32];
        let mut runner = SoftRunner::new();
        assert!(
            BootRandController::<_, 4>::from_seeded_runner(super::new(), &mut runner).is_none()
        );
        assert!(runner.set_entropy_seed(&seed));

        let mut reference = SoftRunner::new();
        assert!(reference.set_entropy_seed(&seed));
        let mut expected = [[0u8; 8]; 5];
        for slot in &mut expected {
            reference.fill_random(slot);
        }

        let controller: BootRandController =
            BootRandController::from_seeded_runner(super::new(), &mut runner).unwrap();
        assert_eq!(controller.remaining(), 4);

        // No Runner::rx and no SoftRunner::pump_once() are running yet.
        for (idx, want) in expected[..4].iter().enumerate() {
            let got = pollster::block_on(ControllerCmdSync::<LeRand>::exec(
                &controller,
                &LeRand::new(),
            ))
            .unwrap();
            assert_eq!(&got, want);
            assert_eq!(controller.remaining(), 3 - idx);
            assert_eq!(controller.samples[idx].get(), [0u8; 8]);
            assert!(transport::try_receive_host_packet().is_none());
        }

        // The 5th LE Rand delegates through SoftController to SoftRunner and
        // continues the exact same DRBG stream.
        let cmd = LeRand::new();
        let mut exec_fut = core::pin::pin!(ControllerCmdSync::<LeRand>::exec(&controller, &cmd));
        let mut buf = controller.alloc_buf().unwrap();
        let mut read_fut = core::pin::pin!(controller.read(&mut buf));
        let mut cx = Context::from_waker(Waker::noop());
        let mut fifth = None;
        for _ in 0..8 {
            if let Poll::Ready(res) = exec_fut.as_mut().poll(&mut cx) {
                fifth = Some(res.unwrap());
                break;
            }
            runner.pump_once();
            let _ = read_fut.as_mut().poll(&mut cx);
        }
        assert_eq!(fifth, Some(expected[4]));
    }

    #[test]
    fn boot_rand_delegates_other_commands_and_controller_ops_while_buffered() {
        let samples = [[0x11; 8], [0x22; 8]];
        let fallback = [0x99; 8];
        let mock = MockController {
            le_rand_reply: fallback,
            ..MockController::default()
        };
        let controller = BootRandController::new(mock, samples);

        let mut buf = controller.alloc_buf().unwrap();
        assert!(pollster::block_on(controller.read(&mut buf)).is_err());
        let acl_buf = [0x01, 0x00, 0x00, 0x00];
        let acl = data::AclPacket::new(
            ConnHandle::new(1),
            data::AclPacketBoundary::FirstNonFlushable,
            data::AclBroadcastFlag::PointToPoint,
            &acl_buf,
        );
        pollster::block_on(controller.write_acl_data(&acl)).unwrap();
        let sync_pkt = data::SyncPacket::from_hci_bytes_complete(&[0x01, 0x00, 0x00]).unwrap();
        pollster::block_on(controller.write_sync_data(&sync_pkt)).unwrap();
        let iso = data::IsoPacket::from_hci_bytes_complete(&[
            0x01, 0x20, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00,
        ])
        .unwrap();
        pollster::block_on(controller.write_iso_data(&iso)).unwrap();

        pollster::block_on(ControllerCmdSync::<Reset>::exec(&controller, &Reset::new())).unwrap();
        pollster::block_on(ControllerCmdAsync::<Disconnect>::exec(
            &controller,
            &Disconnect::new(
                ConnHandle::new(1),
                DisconnectReason::RemoteUserTerminatedConn,
            ),
        ))
        .unwrap();

        assert_eq!(controller.remaining(), 2);
        assert_eq!(controller.inner().alloc_calls.get(), 1);
        assert_eq!(controller.inner().acl_calls.get(), 1);
        assert_eq!(controller.inner().sync_data_calls.get(), 1);
        assert_eq!(controller.inner().iso_calls.get(), 1);
        assert_eq!(controller.inner().read_calls.get(), 1);
        assert_eq!(controller.inner().reset_calls.get(), 1);
        assert_eq!(controller.inner().disconnect_calls.get(), 1);
        assert_eq!(controller.inner().le_rand_calls.get(), 0);

        assert_eq!(
            pollster::block_on(ControllerCmdSync::<LeRand>::exec(
                &controller,
                &LeRand::new()
            ))
            .unwrap(),
            samples[0]
        );
        assert_eq!(
            pollster::block_on(ControllerCmdSync::<LeRand>::exec(
                &controller,
                &LeRand::new()
            ))
            .unwrap(),
            samples[1]
        );
        assert_eq!(controller.inner().le_rand_calls.get(), 0);
        assert_eq!(controller.remaining(), 0);

        assert_eq!(
            pollster::block_on(ControllerCmdSync::<LeRand>::exec(
                &controller,
                &LeRand::new()
            ))
            .unwrap(),
            fallback
        );
        assert_eq!(controller.inner().le_rand_calls.get(), 1);
        assert_eq!(controller.into_inner().le_rand_calls.get(), 1);
    }

    #[test]
    fn boot_rand_zero_samples_delegates_immediately() {
        let fallback = [0xab; 8];
        let mock = MockController {
            le_rand_reply: fallback,
            ..MockController::default()
        };
        let controller = BootRandController::new(mock, []);
        assert_eq!(controller.remaining(), 0);
        assert_eq!(
            pollster::block_on(ControllerCmdSync::<LeRand>::exec(
                &controller,
                &LeRand::new()
            ))
            .unwrap(),
            fallback
        );
        assert_eq!(controller.inner().le_rand_calls.get(), 1);
    }

    #[test]
    fn boot_rand_debug_redacts_samples() {
        let secret = [0xde, 0xad, 0xbe, 0xef, 0xca, 0xfe, 0xba, 0xbe];
        let controller = BootRandController::new(MockController::default(), [secret]);
        let rendered = format!("{controller:?}");
        assert!(rendered.contains("BootRandController"));
        assert!(rendered.contains("remaining: 1"));
        assert!(!rendered.contains("222"));
        assert!(!rendered.contains("173"));
        assert!(!rendered.contains("de"));
    }
}
