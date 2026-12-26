use bkshading_picture::raw::{Answer, RawHead, HEAD};
use wstack_view::message::{Message, State, WireError, FORMAT};

/// The program and the service can be of two releases: the bytes are fixed.
#[test]
fn a_raw_picture_comes_back_and_has_the_size_it_says() {
    let head = RawHead {
        width: 3,
        height: 2,
        number: 0x0102_0304_0506_0708,
        grid_ns: -5,
    };
    let pixels: Vec<u8> = (0..24).collect();
    let bytes = Answer::Picture(head, &pixels).encode();
    assert_eq!(bytes.len(), HEAD + 24);
    assert_eq!(bytes[..6], [4, 1, 3, 0, 2, 0]);
    assert_eq!(bytes[6..14], [8, 7, 6, 5, 4, 3, 2, 1]);
    assert_eq!(bytes[14..22], (-5i64).to_le_bytes());
    assert_eq!(Answer::decode(&bytes), Ok(Answer::Picture(head, &pixels)));
    for wrong in [&bytes[..HEAD - 1], &bytes[..bytes.len() - 1]] {
        let read = Answer::decode(wrong);
        assert!(matches!(read, Err(WireError::Malformed(_))), "{read:?}");
    }
}

#[test]
fn a_status_is_the_one_of_the_large_picture() {
    let status = Answer::Status(State::NoWriter, "no such file");
    let bytes = status.encode();
    assert_eq!(bytes[..3], [2, 1, 2]);
    assert_eq!(Answer::decode(&bytes), Ok(status));
}

#[test]
fn what_is_not_of_the_previews_is_refused_and_another_release_is_named() {
    let clock = Message::Clock {
        asked: 1,
        unix_ns: 1,
    };
    for bad in [&clock.encode()[..], &[], &[4], &[9, FORMAT]] {
        let read = Answer::decode(bad);
        assert!(matches!(read, Err(WireError::Malformed(_))), "{bad:?}");
    }
    let newer = [4, FORMAT + 1, 0, 0];
    assert_eq!(
        Answer::decode(&newer),
        Err(WireError::OtherFormat(FORMAT + 1))
    );
}
