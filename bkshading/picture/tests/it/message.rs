use bkshading_picture::message::{
    Ask, Codec, Message, PictureHead, RawHead, State, WireError, FORMAT, PICTURE_HEAD, RAW_HEAD,
};

const HEAD: PictureHead = PictureHead {
    key: true,
    codec: Codec::H265,
    width: 2560,
    height: 1440,
    number: 0x0102_0304_0506_0708,
    grid_ns: 1_798_041_600_000_000_000,
    encoded_ns: 1_798_041_600_009_000_000,
};

#[test]
fn every_message_comes_back_as_it_was() {
    let later = PictureHead {
        key: false,
        codec: Codec::H264,
        grid_ns: -5,
        ..HEAD
    };
    for message in [
        Message::Picture(HEAD, &[0, 0, 0, 1, 9]),
        Message::Picture(later, &[]),
        Message::Status(State::Starting, ""),
        Message::Status(State::NoProgram, "refused"),
        Message::Status(State::NoWriter, "no such file"),
        Message::Status(State::Refused, "čierna"),
        Message::Status(State::ServiceOff, ""),
        Message::Status(State::Live, ""),
        Message::Clock {
            asked: f64::to_bits(12.5),
            unix_ns: HEAD.grid_ns,
        },
    ] {
        let bytes = message.encode();
        assert_eq!(Message::decode(&bytes), Ok(message));
    }
}

/// The program, the service and an open page can be of three releases: the bytes are fixed.
#[test]
fn the_bytes_of_a_picture_are_these() {
    let bytes = Message::Picture(HEAD, &[0xaa, 0xbb]).encode();
    assert_eq!(bytes.len(), PICTURE_HEAD + 2);
    assert_eq!(bytes[..8], [1, 1, 1, 2, 0x00, 0x0a, 0xa0, 0x05]);
    assert_eq!(bytes[8..16], [8, 7, 6, 5, 4, 3, 2, 1]);
    assert_eq!(bytes[16..24], HEAD.grid_ns.to_le_bytes());
    assert_eq!(bytes[24..32], HEAD.encoded_ns.to_le_bytes());
    assert_eq!(bytes[32..], [0xaa, 0xbb]);
    assert_eq!(Message::Status(State::Live, "x").encode(), [2, 1, 5, b'x']);
}

#[test]
fn the_head_tells_a_picture_and_a_key_picture() {
    let key = Message::Picture(HEAD, &[1]).encode();
    let other = Message::Picture(PictureHead { key: false, ..HEAD }, &[1]).encode();
    assert!(Message::is_key(&key));
    assert!(!Message::is_key(&other));
    assert!(!Message::is_key(
        &Message::Status(State::NoProgram, "").encode()
    ));
    assert!(!Message::is_key(&[]));
    assert!(Message::is_picture(&key) && Message::is_picture(&other[..PICTURE_HEAD]));
    let clock = Message::Clock {
        asked: 1,
        unix_ns: 1,
    };
    for no in [
        Message::Status(State::Live, "").encode(),
        clock.encode(),
        vec![],
    ] {
        assert!(!Message::is_picture(&no));
    }
}

#[test]
fn what_is_no_message_is_refused_and_another_release_is_named() {
    let whole = Message::Picture(HEAD, &[]).encode();
    let mut newer = whole.clone();
    newer[1] = FORMAT + 1;
    assert_eq!(
        Message::decode(&newer),
        Err(WireError::OtherFormat(FORMAT + 1))
    );
    let mut codec = whole.clone();
    codec[3] = 9;
    for bad in [
        &[][..],
        &[1],
        &whole[..PICTURE_HEAD - 1],
        &codec,
        &[2, FORMAT],
        &[2, FORMAT, 77],
        &[2, FORMAT, 5, 0xff],
        &[3, FORMAT, 1, 2],
        &[9, FORMAT],
    ] {
        let read = Message::decode(bad);
        assert!(matches!(read, Err(WireError::Malformed(_))), "{bad:?}");
    }
}

#[test]
fn questions_come_back_and_others_are_refused() {
    for ask in [
        Ask::Key,
        Ask::Clock(0),
        Ask::Clock(u64::MAX),
        Ask::Seen(1 << 40),
        Ask::Rate(24_000_000),
    ] {
        let bytes = ask.encode();
        assert_eq!(Ask::bytes_after(bytes[0]), Some(bytes.len() - 1));
        assert_eq!(Ask::decode(&ask.encode()), Ok(ask));
    }
    for bad in [&b""[..], b"X", b"KK", b"C", b"C1234567", b"C123456789"] {
        assert!(Ask::decode(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn a_raw_picture_comes_back_and_has_the_size_it_says() {
    let head = RawHead {
        width: 3,
        height: 2,
        number: 9,
        grid_ns: HEAD.grid_ns,
    };
    let pixels: Vec<u8> = (0..24).collect();
    let bytes = Message::Raw(head, &pixels).encode();
    assert_eq!(bytes.len(), RAW_HEAD + 24);
    assert_eq!(bytes[..6], [4, 1, 3, 0, 2, 0]);
    assert_eq!(Message::decode(&bytes), Ok(Message::Raw(head, &pixels)));
    assert!(!Message::is_picture(&bytes));
    for wrong in [&bytes[..RAW_HEAD - 1], &bytes[..bytes.len() - 1]] {
        let decoded = Message::decode(wrong);
        assert!(
            matches!(decoded, Err(WireError::Malformed(_))),
            "{decoded:?}"
        );
    }
}
