//! Soft HCI controller facade for Trouble Host.
//!
//! [`SoftController`] is `bt_hci`'s [`ExternalController`] over [`HciTransport`].
//! That single type already implements `Controller` plus every
//! `ControllerCmdSync` / `ControllerCmdAsync` bound Trouble demands — commands
//! are serialized onto the in-process channels; [`crate::hci::runner::SoftRunner`]
//! must reply with Command Complete / Status.

use bt_hci::controller::ExternalController;

use super::transport::HciTransport;

/// Keep two concurrent command slots per link, independent of queue depth.
const CMD_SLOTS: usize = 2 * super::transport::MAX_LINKS;

/// Soft HCI controller type consumed by `trouble_host::new`.
pub type SoftController = ExternalController<HciTransport, CMD_SLOTS>;

/// Build the Host-facing controller. Spawn / poll a [`super::runner::SoftRunner`]
/// alongside it or command `exec` will wait forever for Command Complete.
pub fn new() -> SoftController {
    ExternalController::new(HciTransport::new())
}

/// Compile-time proof that Phase A typechecks against `bt-hci`'s Controller trait.
#[cfg(test)]
mod bounds {
    use super::SoftController;
    use bt_hci::controller::Controller;

    #[test]
    fn resources_follow_the_selected_axes() {
        use super::super::{connection, transport};
        let links = if cfg!(feature = "multi-link") {
            4
        } else if cfg!(feature = "single-link")
            || (cfg!(feature = "small-ram") && !cfg!(feature = "dual-link"))
        {
            1
        } else {
            2
        };
        assert_eq!(transport::MAX_LINKS, links);
        assert_eq!(super::CMD_SLOTS, links * 2);
        let depth = if cfg!(feature = "hci-compact-2tx") {
            (4, 1, 2)
        } else if cfg!(feature = "hci-compact") {
            (4, 1, 1)
        } else {
            (16, 5, 5)
        };
        assert_eq!(
            (
                connection::EVENT_CAPACITY,
                connection::RX_CAPACITY,
                connection::ACL_CREDITS
            ),
            depth
        );
        let narrow =
            cfg!(feature = "hci-packet-128") || cfg!(all(feature = "small-ram", feature = "ch573"));
        assert_eq!(
            transport::HCI_PACKET_CAPACITY,
            if narrow { 128 } else { 255 }
        );
    }

    fn assert_controller<T: Controller>() {}

    #[test]
    fn soft_controller_implements_bt_hci_controller() {
        assert_controller::<SoftController>();
    }
}
