//! Fuzzes everything that parses bytes from the network: datagram and stream
//! frame decoding for both directions, every message type, and stream
//! reassembly with arbitrary chunking. Must never panic or allocate without
//! a bound; errors are fine.
#![no_main]

use libfuzzer_sys::fuzz_target;
use sixm_proto::frame::StreamBuffer;
use sixm_proto::{
    Channel, Direction, Disconnect, Hello, MessageType, PlayerInput, PlayerState, Snapshot,
    SnapshotAck, Welcome,
    decode_frame, peek_hello_version,
};

fn decode_any(bytes: &[u8], channel: Channel, from: Direction) {
    let Ok(frame) = decode_frame(bytes, channel, from) else {
        return;
    };
    let _ = match frame.msg_type {
        MessageType::Hello => {
            let _ = peek_hello_version(frame.payload);
            frame.decode::<Hello>().map(drop)
        }
        MessageType::Welcome => frame.decode::<Welcome>().map(drop),
        MessageType::Disconnect => frame.decode::<Disconnect>().map(drop),
        MessageType::Snapshot => frame
            .decode::<Snapshot>()
            .map(|snap| snap.states().for_each(drop)),
        MessageType::SnapshotAck => frame.decode::<SnapshotAck>().map(drop),
        MessageType::PlayerInput => frame
            .decode::<PlayerInput>()
            .map(|input| input.sequenced().for_each(drop)),
        MessageType::PlayerState => frame.decode::<PlayerState>().map(drop),
    };
}

fuzz_target!(|data: &[u8]| {
    let Some((&selector, rest)) = data.split_first() else {
        return;
    };
    for channel in [Channel::Datagram, Channel::Stream] {
        for from in [Direction::ClientToServer, Direction::ServerToClient] {
            decode_any(rest, channel, from);
        }
    }
    // Stream reassembly: chunk size from the selector, like a TCP-ish read.
    let chunk = usize::from(selector % 64) + 1;
    let mut buf = StreamBuffer::new();
    for piece in rest.chunks(chunk) {
        if buf.push(piece).is_err() {
            return;
        }
        loop {
            match buf.pop_frame() {
                Ok(Some(frame)) => decode_any(&frame, Channel::Stream, Direction::ClientToServer),
                Ok(None) => break,
                Err(_) => return,
            }
        }
    }
});
