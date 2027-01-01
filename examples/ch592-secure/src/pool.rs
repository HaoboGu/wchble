//! Observe Trouble packet lifetimes without a second data buffer.
use super::{inc, DefaultPacketPool, Ordering, Packet, PacketPool, STATS};

pub struct Pool;
pub struct Buffer(<DefaultPacketPool as PacketPool>::Packet);

impl PacketPool for Pool {
    type Packet = Buffer;
    const MTU: usize = DefaultPacketPool::MTU;

    fn capacity() -> usize {
        DefaultPacketPool::capacity()
    }

    fn allocate() -> Option<Buffer> {
        let Some(packet) = DefaultPacketPool::allocate() else {
            inc(50);
            return None;
        };
        let live = STATS[48].fetch_add(1, Ordering::Relaxed) + 1;
        STATS[49].fetch_max(live, Ordering::Relaxed);
        Some(Buffer(packet))
    }
}

impl Packet for Buffer {}
impl AsRef<[u8]> for Buffer {
    fn as_ref(&self) -> &[u8] {
        self.0.as_ref()
    }
}
impl AsMut<[u8]> for Buffer {
    fn as_mut(&mut self) -> &mut [u8] {
        self.0.as_mut()
    }
}
impl Drop for Buffer {
    fn drop(&mut self) {
        STATS[48].fetch_sub(1, Ordering::Relaxed);
    }
}
