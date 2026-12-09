//! Framing tests, including malformed, truncated and oversized input.
// Test helpers outside #[test] fns are not covered by clippy.toml test allowances.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use sixm_proto::frame::{
    MAX_DATAGRAM_FRAME, MAX_STREAM_FRAME, STREAM_LEN_PREFIX, StreamBuffer, TYPE_BYTE,
    encode_stream_frame,
};
use sixm_proto::{
    BoundedString, Channel, Direction, Hello, MessageType, PROTOCOL_VERSION, ProtoError,
    decode_frame, encode_frame,
};

const C2S: Direction = Direction::ClientToServer;

fn hello() -> Hello {
    Hello {
        protocol_version: PROTOCOL_VERSION,
        client_build: BoundedString::try_from("sixm-test 0.1").unwrap(),
        auth_token: BoundedString::try_from("test-token").unwrap(),
    }
}

fn encoded_hello() -> Vec<u8> {
    let mut buf = [0u8; 160];
    let n = encode_frame(&hello(), &mut buf).unwrap();
    buf[..n].to_vec()
}

#[test]
fn hello_round_trip() {
    let bytes = encoded_hello();
    assert_eq!(bytes[0], MessageType::Hello as u8);
    let frame = decode_frame(&bytes, Channel::Stream, C2S).unwrap();
    assert_eq!(frame.decode::<Hello>().unwrap(), hello());
}

#[test]
fn max_size_hello_fits_its_limit() {
    let msg = Hello {
        protocol_version: u16::MAX,
        client_build: BoundedString::try_from("x".repeat(Hello::MAX_BUILD_LEN).as_str()).unwrap(),
        auth_token: BoundedString::try_from("t".repeat(Hello::MAX_TOKEN_LEN).as_str()).unwrap(),
    };
    let mut buf = [0u8; 128];
    let n = encode_frame(&msg, &mut buf).unwrap();
    assert!(n - TYPE_BYTE <= Hello::MAX_PAYLOAD);
    let frame = decode_frame(&buf[..n], Channel::Stream, C2S).unwrap();
    assert_eq!(frame.decode::<Hello>().unwrap(), msg);
}

#[test]
fn registry_limits_fit_channels() {
    for &t in MessageType::ALL {
        assert_eq!(MessageType::from_u8(t as u8), Some(t));
        assert!(
            t.max_payload() + TYPE_BYTE <= t.channel().max_frame(),
            "{t:?}"
        );
    }
    assert_eq!(MessageType::from_u8(0), None);
}

#[test]
fn rejects_empty_frame() {
    assert_eq!(
        decode_frame(&[], Channel::Stream, C2S),
        Err(ProtoError::Empty)
    );
}

#[test]
fn rejects_unknown_type() {
    for tag in [0u8, 4, 200, 255] {
        assert_eq!(
            decode_frame(&[tag, 0, 0], Channel::Stream, C2S),
            Err(ProtoError::UnknownMessageType(tag))
        );
    }
}

#[test]
fn rejects_oversized_frames() {
    let big = vec![MessageType::Hello as u8; MAX_DATAGRAM_FRAME + 1];
    assert!(matches!(
        decode_frame(&big, Channel::Datagram, C2S),
        Err(ProtoError::FrameTooLarge { .. })
    ));
    let big = vec![MessageType::Hello as u8; MAX_STREAM_FRAME + 1];
    assert!(matches!(
        decode_frame(&big, Channel::Stream, C2S),
        Err(ProtoError::FrameTooLarge { .. })
    ));
}

#[test]
fn rejects_payload_over_message_limit() {
    let mut bytes = vec![MessageType::Hello as u8];
    bytes.extend(std::iter::repeat_n(b'a', Hello::MAX_PAYLOAD + 1));
    assert!(matches!(
        decode_frame(&bytes, Channel::Stream, C2S),
        Err(ProtoError::PayloadTooLarge { .. })
    ));
}

#[test]
fn rejects_wrong_channel_and_direction() {
    let bytes = encoded_hello();
    assert!(matches!(
        decode_frame(&bytes, Channel::Datagram, C2S),
        Err(ProtoError::WrongChannel { .. })
    ));
    assert!(matches!(
        decode_frame(&bytes, Channel::Stream, Direction::ServerToClient),
        Err(ProtoError::WrongDirection { .. })
    ));
}

#[test]
fn rejects_every_truncation() {
    let bytes = encoded_hello();
    for len in 1..bytes.len() {
        let frame = decode_frame(&bytes[..len], Channel::Stream, C2S).unwrap();
        assert_eq!(
            frame.decode::<Hello>(),
            Err(ProtoError::Malformed),
            "len {len}"
        );
    }
}

#[test]
fn rejects_trailing_bytes() {
    let mut bytes = encoded_hello();
    bytes.push(0);
    let frame = decode_frame(&bytes, Channel::Stream, C2S).unwrap();
    assert_eq!(
        frame.decode::<Hello>(),
        Err(ProtoError::TrailingBytes { remaining: 1 })
    );
}

#[test]
fn rejects_invalid_fields_on_decode_and_encode() {
    for build in ["", "bad\u{7}", "tab\there"] {
        let msg = Hello {
            protocol_version: PROTOCOL_VERSION,
            client_build: BoundedString::try_from(build).unwrap(),
            auth_token: BoundedString::try_from("tok").unwrap(),
        };
        let mut buf = [0u8; 160];
        assert_eq!(
            encode_frame(&msg, &mut buf),
            Err(ProtoError::InvalidField("client_build"))
        );
        // Hand-craft the same bytes a malicious client would send.
        let mut bytes = vec![MessageType::Hello as u8];
        bytes.extend(postcard::to_allocvec(&(PROTOCOL_VERSION, build, "tok")).unwrap());
        let frame = decode_frame(&bytes, Channel::Stream, C2S).unwrap();
        assert_eq!(
            frame.decode::<Hello>(),
            Err(ProtoError::InvalidField("client_build"))
        );
    }
}

#[test]
fn rejects_overlong_string_field() {
    let long = "x".repeat(Hello::MAX_BUILD_LEN + 1);
    let mut bytes = vec![MessageType::Hello as u8];
    bytes.extend(postcard::to_allocvec(&(PROTOCOL_VERSION, long.as_str(), "tok")).unwrap());
    let frame = decode_frame(&bytes, Channel::Stream, C2S).unwrap();
    assert_eq!(frame.decode::<Hello>(), Err(ProtoError::Malformed));
}

#[test]
fn encode_reports_small_buffer() {
    let mut buf = [0u8; 4];
    assert_eq!(
        encode_frame(&hello(), &mut buf),
        Err(ProtoError::BufferTooSmall)
    );
    assert_eq!(
        encode_frame(&hello(), &mut []),
        Err(ProtoError::BufferTooSmall)
    );
}

#[test]
fn stream_buffer_reassembles_split_frames() {
    let mut wire = [0u8; 128];
    let n = encode_stream_frame(&hello(), &mut wire).unwrap();
    let mut two = wire[..n].to_vec();
    two.extend_from_slice(&wire[..n]);

    let mut sb = StreamBuffer::new();
    for byte in &two {
        sb.push(std::slice::from_ref(byte)).unwrap();
        while let Some(frame) = sb.pop_frame().unwrap() {
            let f = decode_frame(&frame, Channel::Stream, C2S).unwrap();
            assert_eq!(f.decode::<Hello>().unwrap(), hello());
        }
    }
    assert_eq!(sb.free(), StreamBuffer::CAPACITY);
}

#[test]
fn stream_buffer_rejects_bad_length_prefix() {
    let mut sb = StreamBuffer::new();
    sb.push(&0u16.to_be_bytes()).unwrap();
    assert_eq!(sb.pop_frame(), Err(ProtoError::Empty));

    let mut sb = StreamBuffer::new();
    let too_big = u16::try_from(MAX_STREAM_FRAME + 1).unwrap();
    sb.push(&too_big.to_be_bytes()).unwrap();
    assert!(matches!(
        sb.pop_frame(),
        Err(ProtoError::FrameTooLarge { .. })
    ));

    let mut sb = StreamBuffer::new();
    sb.push(&u16::MAX.to_be_bytes()).unwrap();
    assert!(matches!(
        sb.pop_frame(),
        Err(ProtoError::FrameTooLarge { .. })
    ));
}

#[test]
fn stream_buffer_has_fixed_capacity() {
    let mut sb = StreamBuffer::new();
    assert_eq!(StreamBuffer::CAPACITY, STREAM_LEN_PREFIX + MAX_STREAM_FRAME);
    sb.push(&vec![0u8; StreamBuffer::CAPACITY]).unwrap();
    assert_eq!(sb.push(&[0]), Err(ProtoError::StreamBufferFull));
}

/// Cheap deterministic pre-fuzz until the cargo-fuzz target exists (krok 7):
/// random bytes must never panic the decoder.
#[test]
fn random_input_never_panics() {
    let mut state: u64 = 0x6D36_5EED;
    let mut next = || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) as u8
    };
    for _ in 0..50_000 {
        let len = usize::from(next()) % 140;
        let mut bytes: Vec<u8> = (0..len).map(|_| next()).collect();
        if let Some(first) = bytes.first_mut() {
            *first = if next() % 2 == 0 { 1 } else { *first };
        }
        for channel in [Channel::Stream, Channel::Datagram] {
            if let Ok(frame) = decode_frame(&bytes, channel, C2S) {
                let _ = frame.decode::<Hello>();
            }
        }
        let mut sb = StreamBuffer::new();
        if sb.push(&bytes).is_ok() {
            while let Ok(Some(_)) = sb.pop_frame() {}
        }
    }
}
