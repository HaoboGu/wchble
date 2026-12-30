use super::*;

impl SoftRunner {
    /// Create Sync request waiting for the RF owner.
    pub fn pending_create_sync(&self) -> Option<CreateSyncRequest> {
        self.create_sync
    }

    /// The RF owner failed or abandoned the pending Create Sync.
    pub fn clear_create_sync(&mut self) {
        self.create_sync = None;
    }

    pub fn sync_state(&self) -> Option<SyncHandleState> {
        self.sync
    }

    /// Periodic advertiser list entries `(addr_kind, addr, sid)`.
    pub fn periodic_advertiser_list(&self) -> impl Iterator<Item = (u8, [u8; 6], u8)> + '_ {
        self.periodic_list
            .iter()
            .filter(|e| e.used)
            .map(|e| (e.addr_kind, e.addr, e.adv_sid))
    }

    /// Queue `LE Periodic Advertising Sync Established` (0x0e) and record the
    /// handle. A non-zero status leaves no established train.
    ///
    /// `matched` overrides the advertiser identity reported to the Host. List-
    /// based Create Sync (options bit0) must pass the peer that actually matched;
    /// the command's Address/SID fields are otherwise unused.
    pub fn sync_established(
        &mut self,
        status: u8,
        handle: u16,
        request: &CreateSyncRequest,
        phy: u8,
        interval_slots: u16,
        clock_accuracy: u8,
        matched: Option<(u8, [u8; 6], u8)>,
    ) -> bool {
        self.create_sync = None;
        let (addr_kind, addr, adv_sid) =
            matched.unwrap_or((request.addr_kind, request.addr, request.adv_sid));
        if status == HCI_SUCCESS {
            self.sync = Some(SyncHandleState {
                handle,
                adv_sid,
                addr_kind,
                addr,
                phy,
                interval_slots,
                clock_accuracy,
            });
            // Options bit1 asks for reports to start disabled (0x2059 toggles).
            self.sync_receive_enabled = request.options & 0x02 == 0;
        } else {
            self.sync = None;
        }
        let mut p = [0u8; 16];
        p[0] = 0x0e; // LE Periodic Advertising Sync Established
        p[1] = status;
        p[2..4].copy_from_slice(&handle.to_le_bytes());
        // Core says non-success fields are ignored, but bt-hci still decodes
        // PhyKind (1..=4). Keep a valid LE 1M value so Host parsers accept the
        // cancel/timeout event.
        p[4] = adv_sid;
        p[5] = addr_kind;
        p[6..12].copy_from_slice(&addr);
        p[12] = if status == HCI_SUCCESS { phy } else { 1 };
        p[13..15].copy_from_slice(&interval_slots.to_le_bytes());
        p[15] = clock_accuracy;
        self.queue_sync_meta(&p)
    }

    /// Queue `LE Periodic Advertising Report` (0x0f) for the established train.
    pub fn push_periodic_report(
        &mut self,
        tx_power: i8,
        rssi: i8,
        cte_type: u8,
        data_status: u8,
        data: &[u8],
    ) -> bool {
        let Some(sync) = self.sync else {
            return false;
        };
        if !self.sync_receive_enabled || !self.bridge.le_event_enabled(15) {
            return false;
        }
        let mut data = data;
        let mut status = data_status & 0x03;
        if data.len() > PERIODIC_REPORT_DATA_MAX {
            data = &data[..PERIODIC_REPORT_DATA_MAX];
            status = 0x02; // truncated to fit one event packet
        }
        let mut p = [0u8; 8 + PERIODIC_REPORT_DATA_MAX];
        p[0] = 0x0f;
        p[1..3].copy_from_slice(&sync.handle.to_le_bytes());
        p[3] = tx_power as u8;
        p[4] = rssi as u8;
        p[5] = cte_type;
        p[6] = status;
        p[7] = data.len() as u8;
        p[8..8 + data.len()].copy_from_slice(data);
        self.bridge
            .try_push_event(event_packet(0x3e, &p[..8 + data.len()]))
    }

    /// Queue `LE Periodic Advertising Sync Lost` (0x10) and drop the train.
    pub fn sync_lost(&mut self, handle: u16) -> bool {
        match self.sync {
            Some(sync) if sync.handle == handle => self.sync = None,
            _ => return false,
        }
        let [lo, hi] = handle.to_le_bytes();
        self.queue_sync_meta(&[0x10, lo, hi])
    }

    /// Push an LE meta sync lifecycle event, or hold it until the queue drains.
    ///
    /// Events never bypass an older pending entry: with a full bridge they wait
    /// in FIFO order so Established cannot be overwritten by a later Lost.
    pub(super) fn queue_sync_meta(&mut self, payload: &[u8]) -> bool {
        let subevent = payload[0];
        let mask_bit = match subevent {
            0x0e => 14,
            0x10 => 16,
            _ => return false,
        };
        if !self.bridge.le_event_enabled(mask_bit) {
            return true;
        }
        let mut buf = [0u8; 16];
        let len = payload.len().min(16);
        buf[..len].copy_from_slice(&payload[..len]);
        // Drain older pending first so a free bridge slot keeps event order.
        self.flush_pending_sync_meta();
        if self.pending_sync_meta.iter().all(|slot| slot.is_none())
            && self.bridge.try_push_event(event_packet(0x3e, &buf[..len]))
        {
            return true;
        }
        for slot in self.pending_sync_meta.iter_mut() {
            if slot.is_none() {
                *slot = Some((buf, len as u8));
                return false;
            }
        }
        // Both slots occupied under sustained backpressure: drop this event.
        false
    }

    pub(super) fn flush_pending_sync_meta(&mut self) -> bool {
        let mut flushed = false;
        while let Some((buf, len)) = self.pending_sync_meta[0] {
            if !self
                .bridge
                .try_push_event(event_packet(0x3e, &buf[..usize::from(len)]))
            {
                break;
            }
            self.pending_sync_meta[0] = self.pending_sync_meta[1].take();
            flushed = true;
        }
        flushed
    }

    /// `LE Periodic Advertising Create Sync` (Core 7.8.67).
    pub(super) fn create_sync(&mut self, p: &[u8]) -> u8 {
        let options = p[0];
        if options & !0x07 != 0 {
            return HCI_INVALID_PARAMETERS;
        }
        if options & 0x04 != 0 {
            // Periodic duplicate filtering is not implemented.
            return HCI_UNSUPPORTED_FEATURE;
        }
        if options & 0x01 != 0 {
            // Sync to the periodic advertiser list; it must not be empty.
            if self.periodic_list_count() == 0 {
                return HCI_UNKNOWN_ADV_IDENTIFIER;
            }
        } else if p[1] > 0x0f || p[2] > 1 {
            return HCI_INVALID_PARAMETERS;
        }
        let skip = le16_from(&p[9..]);
        if skip > 0x01f3 {
            return HCI_INVALID_PARAMETERS;
        }
        let timeout = le16_from(&p[11..]);
        if !(0x000a..=0x4000).contains(&timeout) {
            return HCI_INVALID_PARAMETERS;
        }
        if p[13] & !0x1f != 0 {
            return HCI_INVALID_PARAMETERS;
        }
        if p[13] != 0 {
            // No CTE transmitter or receiver on these targets.
            return HCI_UNSUPPORTED_FEATURE;
        }
        if self.sync.is_some() || self.create_sync.is_some() || self.dtm_active() {
            return HCI_COMMAND_DISALLOWED;
        }
        // A still-pending Established/Lost must reach the Host before a new
        // Create Sync can start, otherwise event order collapses under load.
        if self.pending_sync_meta.iter().any(|slot| slot.is_some()) {
            return HCI_COMMAND_DISALLOWED;
        }
        let mut addr = [0u8; 6];
        addr.copy_from_slice(&p[3..9]);
        self.create_sync = Some(CreateSyncRequest {
            options,
            adv_sid: p[1],
            addr_kind: p[2],
            addr,
            skip,
            timeout_10ms: timeout,
        });
        HCI_SUCCESS
    }

    /// `LE Periodic Advertising Create Sync Cancel` (Core 7.8.68).
    pub(super) fn cancel_sync(&mut self) -> Result<&'static [u8], u8> {
        let Some(request) = self.create_sync.take() else {
            return Err(HCI_COMMAND_DISALLOWED);
        };
        let _ = self.sync_established(HCI_OPERATION_CANCELLED_BY_HOST, 0, &request, 0, 0, 0, None);
        Ok(&[])
    }

    /// `LE Periodic Advertising Terminate Sync`.
    pub(super) fn terminate_sync(&mut self, p: &[u8]) -> Result<&'static [u8], u8> {
        let handle = le16_from(p);
        match self.sync {
            Some(sync) if sync.handle == handle => {
                self.sync = None;
                Ok(&[])
            }
            _ => Err(HCI_UNKNOWN_CONNECTION),
        }
    }

    pub(super) fn periodic_list_busy(&self) -> bool {
        self.create_sync
            .is_some_and(|request| request.options & 0x01 != 0)
    }

    pub(super) fn periodic_list_count(&self) -> usize {
        self.periodic_list.iter().filter(|e| e.used).count()
    }

    pub(super) fn periodic_list_index(&self, p: &[u8]) -> Option<usize> {
        self.periodic_list.iter().position(|e| {
            e.used && e.addr_kind == p[0] && e.addr[..] == p[1..7] && e.adv_sid == p[7]
        })
    }

    /// `LE Add Device To Periodic Advertiser List`.
    pub(super) fn add_periodic_list(&mut self, p: &[u8]) -> Result<&'static [u8], u8> {
        if self.periodic_list_busy() {
            return Err(HCI_COMMAND_DISALLOWED);
        }
        if p[0] > 1 || p[7] > 0x0f {
            return Err(HCI_INVALID_PARAMETERS);
        }
        if self.periodic_list_index(p).is_some() {
            return Err(HCI_INVALID_PARAMETERS);
        }
        let Some(entry) = self.periodic_list.iter_mut().find(|e| !e.used) else {
            return Err(HCI_MEMORY_CAPACITY_EXCEEDED);
        };
        entry.used = true;
        entry.addr_kind = p[0];
        entry.addr.copy_from_slice(&p[1..7]);
        entry.adv_sid = p[7];
        Ok(&[])
    }

    /// `LE Remove Device From Periodic Advertiser List`.
    pub(super) fn remove_periodic_list(&mut self, p: &[u8]) -> Result<&'static [u8], u8> {
        if self.periodic_list_busy() {
            return Err(HCI_COMMAND_DISALLOWED);
        }
        if p[0] > 1 || p[7] > 0x0f {
            return Err(HCI_INVALID_PARAMETERS);
        }
        let Some(index) = self.periodic_list_index(p) else {
            return Err(HCI_UNKNOWN_ADV_IDENTIFIER);
        };
        self.periodic_list[index] = PeriodicListEntry::default();
        Ok(&[])
    }

    /// `LE Clear Periodic Advertiser List`.
    pub(super) fn clear_periodic_list(&mut self) -> Result<&'static [u8], u8> {
        if self.periodic_list_busy() {
            return Err(HCI_COMMAND_DISALLOWED);
        }
        self.periodic_list = [PeriodicListEntry::default(); PERIODIC_LIST_MAX];
        Ok(&[])
    }

    /// `LE Set Periodic Advertising Receive Enable`: handle(2) enable(1).
    pub(super) fn set_sync_receive_enable(&mut self, p: &[u8]) -> Result<&'static [u8], u8> {
        let handle = le16_from(p);
        if p[2] & !0x03 != 0 {
            return Err(HCI_INVALID_PARAMETERS);
        }
        if p[2] & 0x02 != 0 {
            // Periodic duplicate filtering is not implemented.
            return Err(HCI_UNSUPPORTED_FEATURE);
        }
        match self.sync {
            Some(sync) if sync.handle == handle => {
                self.sync_receive_enabled = p[2] & 0x01 != 0;
                Ok(&[])
            }
            _ => Err(HCI_UNKNOWN_CONNECTION),
        }
    }
}
