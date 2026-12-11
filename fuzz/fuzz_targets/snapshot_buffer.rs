//! Fuzzes the client's snapshot buffer (protocol v7 deltas): sequences of
//! snapshot parts built from the input, small ticks, bases, part counts and
//! entity keys so deltas really meet their bases, passed through the real
//! encode/decode validation and then into `SnapshotBuffer`. Must never
//! panic, stay within capacity, and only ack ticks it holds complete.
#![no_main]

use libfuzzer_sys::fuzz_target;
use sixm_client::interp::SnapshotBuffer;
use sixm_proto::frame::MAX_DATAGRAM_FRAME;
use sixm_proto::{
    BoundedVec, Channel, Direction, EntityRef, QuantEntity, Snapshot, decode_frame, encode_frame,
};

struct Bytes<'a>(&'a [u8]);

impl Bytes<'_> {
    fn byte(&mut self) -> Option<u8> {
        let (&b, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(b)
    }

    fn offset(&mut self) -> Option<i32> {
        let b = self.byte()?;
        // Mostly small, sometimes at the limits.
        Some(match b {
            250 => i32::MAX,
            251 => i32::MIN,
            252 => sixm_proto::MAX_QUANT,
            253 => -sixm_proto::MAX_QUANT,
            254 => Snapshot::MAX_MOVE,
            _ => i32::from(b as i8),
        })
    }

    fn quant(&mut self) -> Option<QuantEntity> {
        Some(QuantEntity {
            entity_index: u32::from(self.byte()? % 8),
            entity_generation: u32::from(self.byte()? % 2),
            offset: [self.offset()?, self.offset()?, 0],
            heading: self.byte()?,
        })
    }

    fn snapshot(&mut self) -> Option<Snapshot> {
        let tick = u64::from(self.byte()? % 48);
        let base = self.byte()?;
        let part_count = self.byte()? % 4 + 1;
        let part = self.byte()? % part_count;
        let lists = self.byte()?;
        let mut entities = Vec::new();
        let mut moved = Vec::new();
        let mut removed = Vec::new();
        for _ in 0..lists % 4 {
            entities.push(self.quant()?);
        }
        for _ in 0..(lists >> 2) % 4 {
            moved.push(self.quant()?);
        }
        for _ in 0..(lists >> 4) % 4 {
            removed.push(EntityRef {
                entity_index: u32::from(self.byte()? % 8),
                entity_generation: u32::from(self.byte()? % 2),
            });
        }
        Some(Snapshot {
            server_tick: tick,
            part,
            part_count,
            base_tick: (base < 200).then(|| tick.saturating_sub(u64::from(base % 36))),
            last_processed_input: None,
            origin: [self.offset()?, 0, 0],
            own: None,
            entities: BoundedVec::try_from(entities).ok()?,
            moved: BoundedVec::try_from(moved).ok()?,
            removed: BoundedVec::try_from(removed).ok()?,
        })
    }
}

fuzz_target!(|data: &[u8]| {
    let mut input = Bytes(data);
    let Some(capacity) = input.byte() else {
        return;
    };
    let capacity = usize::from(capacity % 40);
    let mut buffer = SnapshotBuffer::new(capacity);
    let mut frame = [0u8; MAX_DATAGRAM_FRAME];
    while let Some(snap) = input.snapshot() {
        // Only what survives the wire validation reaches the client.
        let Ok(n) = encode_frame(&snap, &mut frame) else {
            continue;
        };
        let Some(bytes) = frame.get(..n) else {
            return;
        };
        let Ok(decoded) = decode_frame(bytes, Channel::Datagram, Direction::ServerToClient)
            .and_then(|f| f.decode::<Snapshot>())
        else {
            continue;
        };
        buffer.insert(&decoded);
        assert!(buffer.len() <= capacity.max(2));
        if let Some(ack) = buffer.ack() {
            for tick in ack.acked_ticks() {
                assert!(buffer.is_complete(tick), "acked incomplete tick {tick}");
            }
        }
        #[allow(clippy::cast_precision_loss)]
        let t = decoded.server_tick as f64;
        for at in [t - 1.5, t, t + 0.5] {
            let _ = buffer.sample(at);
        }
    }
});
