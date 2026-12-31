//! One confirmed peer. Trouble can replace or remove its working key during
//! pairing, so its live list must never grant permission to enroll a new peer.
use super::*;

/// Authoritative enrollment and write queue for a single-peer peripheral.
pub struct SingleBond {
    confirmed: Cell<Option<PersistedBond>>,
    retries: Cell<u8>,
    awaiting_save: Cell<bool>,
    failed: Cell<bool>,
}

impl SingleBond {
    /// Start from a successful strict boot load. Reject unexpected records.
    pub fn new(records: &[PersistedBond]) -> Option<Self> {
        let confirmed = match records {
            [] => None,
            [one] if one.is_bonded && matches!(one.security_level, 1 | 2) => Some(*one),
            _ => return None,
        };
        Some(Self {
            confirmed: Cell::new(confirmed),
            retries: Cell::new(0),
            awaiting_save: Cell::new(false),
            failed: Cell::new(false),
        })
    }

    /// A queued write can span a disconnect when the radio has tight deadlines.
    pub fn has_pending(&self) -> bool {
        self.awaiting_save.get()
    }

    /// Acknowledge the exact snapshot only after the manager has verified its
    /// flash read-back. A terminal error stays visible after later idle polls.
    pub fn flush<B: FlashRegion, C: FlashRegion, T: InstantUs>(
        &self,
        manager: &mut BondManager<B, C>,
        clock: &T,
        deadline: Option<u32>,
    ) -> FlushResult {
        if !self.has_pending() {
            return FlushResult::Idle;
        }
        self.flush_pending(manager, clock, deadline)
    }

    // The confirmed record is the complete one-peer snapshot. Materialize
    // the general-purpose queue only during a save, outside the SMP stack.
    #[inline(never)]
    fn flush_pending<B: FlashRegion, C: FlashRegion, T: InstantUs>(
        &self,
        manager: &mut BondManager<B, C>,
        clock: &T,
        deadline: Option<u32>,
    ) -> FlushResult {
        let queue = BondQueue::new();
        let record = self.confirmed.get().unwrap();
        *queue.pending_bonds.borrow_mut() = Some(Vec::from_slice(&[record]).unwrap());
        queue.bond_retries.set(self.retries.get());
        let result = manager.flush(&queue, clock, deadline);
        self.retries.set(queue.bond_retries.get());
        self.awaiting_save.set(queue.has_pending());
        if !self.has_pending()
            && (result != FlushResult::SavedBonds || manager.boot_bonds() != [record])
        {
            self.failed.set(true);
        }
        result
    }

    /// True even if SMP has discarded the working copy.
    pub fn enrolled(&self) -> bool {
        self.confirmed.get().is_some()
    }

    /// The sole permitted FAL member, independent of the live SMP table.
    pub fn peer(&self) -> Option<Address> {
        self.confirmed.get().map(|b| to_bond(&b).identity.addr)
    }

    /// Only call on PairingComplete. A DHKey-stage entry can already have
    /// is_bonded set before encryption or identity distribution has finished.
    pub fn confirm(&self, bond: &BondInformation) -> bool {
        if self.failed.get()
            || self.confirmed.get().is_some()
            || !bond.is_bonded
            || !bond.security_level.encrypted()
        {
            return false;
        }
        self.confirmed.set(Some(from_bond(bond)));
        self.awaiting_save.set(true);
        true
    }

    /// Compare keys and identity as well as membership. During initial
    /// pairing the Host may legitimately hold an unconfirmed working key.
    pub fn matches_host(&self, host: &[BondInformation]) -> bool {
        match (self.confirmed.get(), host) {
            (None, []) => true,
            (Some(expected), [actual]) => expected == from_bond(actual),
            _ => false,
        }
    }

    /// Reconcile while disconnected, before advertising. An unconfirmed
    /// Host record could mean a dropped completion event. Never save it.
    /// A failed restoration or a lost completion closes this boot to enrollment.
    pub fn reconcile(&self, matches: bool, restore: impl FnOnce(BondInformation) -> bool) -> bool {
        if self.failed.get() || self.awaiting_save.get() {
            return false;
        }
        if !matches && !self.confirmed.get().is_some_and(|b| restore(to_bond(&b))) {
            self.failed.set(true);
            return false;
        }
        true
    }

    /// After the radio stops, compare the complete verified snapshot with
    /// the confirmed record. A previous successful save cannot mask a failure.
    pub fn verified(&self, host: &[BondInformation], saved: &[PersistedBond]) -> bool {
        !self.failed.get()
            && !self.awaiting_save.get()
            && self.matches_host(host)
            && self.confirmed.get().as_slice() == saved
    }
}

#[cfg(test)]
#[test]
fn enrollment_requires_a_known_encrypted_security_level() {
    let mut b = PersistedBond::empty();
    b.is_bonded = true;
    for level in 0..=u8::MAX {
        b.security_level = level;
        assert_eq!(SingleBond::new(&[b]).is_some(), matches!(level, 1 | 2));
    }
}
