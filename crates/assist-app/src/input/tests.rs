use std::io::Read;

use super::*;

/// An input with its pipe, and the other end.
fn open() -> (Input, File) {
    let (read, write) = std::io::pipe().unwrap();
    let write = OwnedFd::from(write);
    nonblocking(&write).unwrap();
    let input = Input::default();
    input.open(write);
    (input, File::from(OwnedFd::from(read)))
}

/// Everything written so far, once the input has been closed.
fn written(input: &Input, mut read: File) -> Vec<u8> {
    input.close();
    let mut bytes = Vec::new();
    read.read_to_end(&mut bytes).unwrap();
    bytes
}

fn wire(messages: &[Message]) -> Vec<u8> {
    messages.iter().flat_map(Message::encode).collect()
}

fn key(code: u16, pressed: bool) -> Message {
    Message::Key { code, pressed }
}

fn button(code: u16, pressed: bool) -> Message {
    Message::Button { code, pressed }
}

#[test]
fn the_bytes_are_those_of_the_services_table() {
    assert_eq!(key(30, true).encode(), [0, 4, 1, 0, 30, 1]);
    assert_eq!(button(0x110, false).encode(), [0, 4, 2, 1, 0x10, 0]);
    let motion = Message::Motion {
        x: 0x0102,
        y: 0xfffe,
    };
    assert_eq!(motion.encode(), [0, 5, 3, 1, 2, 0xff, 0xfe]);
    let scroll = Message::Scroll { dx: -1, dy: 16 };
    assert_eq!(scroll.encode(), [0, 3, 4, 0xff, 16]);
}

#[test]
fn a_position_is_over_the_drawn_picture_and_not_the_bars() {
    // A 100 by 100 picture in a 300 by 100 widget: bars of 100 on each side.
    let at = |x, y| position((300.0, 100.0), (100.0, 100.0), (x, y)).unwrap();
    assert_eq!(at(100.0, 0.0), ((0, 0), true));
    assert_eq!(at(200.0, 100.0), ((65535, 65535), true));
    assert_eq!(at(150.0, 50.0), ((32768, 32768), true));
    assert_eq!(at(99.0, 50.0), ((0, 32768), false));
    assert_eq!(at(500.0, -5.0), ((65535, 0), false));
    // Bars above and below.
    let tall = position((100.0, 300.0), (100.0, 100.0), (50.0, 99.0)).unwrap();
    assert_eq!(tall, ((32768, 0), false));
    assert_eq!(position((0.0, 1.0), (1.0, 1.0), (0.0, 0.0)), None);
}

#[test]
fn keycodes_and_buttons_map_to_evdev() {
    assert_eq!(evdev(38), Some(30));
    assert_eq!(evdev(7), None);
    let mapped: Vec<_> = (1..=9).map(evdev_button).collect();
    assert_eq!(
        mapped,
        [
            Some(0x110),
            Some(0x112),
            Some(0x111),
            None,
            None,
            None,
            None,
            Some(0x113),
            Some(0x114)
        ]
    );
}

#[test]
fn nothing_is_taken_with_no_pipe() {
    let input = Input::default();
    assert_eq!(input.key_down(30, false), Ok(None));
    assert_eq!(input.key_down(1, true), Ok(None));
    input.motion(1, 1);
    input.scroll(1.0, 1.0);
    assert_eq!(input.button(1, true), Ok(()));
    assert!(!input.dragging() && !input.is_open());
    let (read, write) = std::io::pipe().unwrap();
    input.open(write.into());
    assert_eq!(input.flush(), Ok(()));
    assert_eq!(written(&input, File::from(OwnedFd::from(read))), []);
}

#[test]
fn a_repeat_is_not_sent_and_a_release_is_sent_once() {
    let (input, read) = open();
    for _ in 0..3 {
        input.key_down(30, false).unwrap();
    }
    input.key_up(30).unwrap();
    input.key_up(30).unwrap();
    // Its press went elsewhere.
    input.key_up(31).unwrap();
    assert_eq!(
        written(&input, read),
        wire(&[key(30, true), key(30, false)])
    );
}

#[test]
fn a_tapped_escape_is_sent_on_release() {
    let (input, mut read) = open();
    let hold = input.key_down(1, true).unwrap().expect("a hold");
    // A repeat is the same press.
    assert_eq!(input.key_down(1, true), Ok(None));
    input.key_down(30, false).unwrap();
    let mut first = [0; 6];
    read.read_exact(&mut first).unwrap();
    assert_eq!(
        first[..],
        key(30, true).encode(),
        "Escape was not held back"
    );
    input.key_up(1).unwrap();
    assert_eq!(input.escape_held(hold), Ok(false));
    assert_eq!(
        written(&input, read),
        wire(&[key(1, true), key(1, false), key(30, false)])
    );
}

#[test]
fn a_held_escape_is_never_sent_and_releases_what_is_held() {
    let (input, read) = open();
    input.key_down(29, false).unwrap();
    input.button(1, true).unwrap();
    let hold = input.key_down(1, true).unwrap().expect("a hold");
    assert_eq!(input.escape_held(hold), Ok(true));
    input.key_up(1).unwrap();
    assert_eq!(
        written(&input, read),
        wire(&[
            key(29, true),
            button(0x110, true),
            button(0x110, false),
            key(29, false)
        ])
    );
}

#[test]
fn losing_focus_releases_every_held_key_and_button_and_drops_a_held_back_escape() {
    let (input, read) = open();
    input.key_down(42, false).unwrap();
    input.button(3, true).unwrap();
    input.key_down(1, true).unwrap();
    input.release_all().unwrap();
    input.key_up(1).unwrap();
    input.key_up(42).unwrap();
    assert_eq!(
        written(&input, read),
        wire(&[
            key(42, true),
            button(0x111, true),
            button(0x111, false),
            key(42, false)
        ])
    );
}

#[test]
fn closing_releases_what_is_held() {
    let (input, read) = open();
    input.key_down(56, false).unwrap();
    assert_eq!(
        written(&input, read),
        wire(&[key(56, true), key(56, false)])
    );
    assert!(!input.is_open());
}

#[test]
fn motion_is_coalesced_and_goes_before_a_button() {
    let (input, read) = open();
    for x in 0..50 {
        input.motion(x, 7);
    }
    input.flush().unwrap();
    // The same place again says nothing.
    input.motion(49, 7);
    input.flush().unwrap();
    input.motion(100, 8);
    input.button(1, true).unwrap();
    input.button(1, false).unwrap();
    assert_eq!(
        written(&input, read),
        wire(&[
            Message::Motion { x: 49, y: 7 },
            Message::Motion { x: 100, y: 8 },
            button(0x110, true),
            button(0x110, false),
        ])
    );
}

#[test]
fn scroll_adds_fractions_to_steps_and_is_clamped() {
    let (input, read) = open();
    for _ in 0..3 {
        input.scroll(0.0, 0.4);
        input.flush().unwrap();
    }
    input.scroll(-100.0, 40.0);
    input.flush().unwrap();
    input.flush().unwrap();
    assert_eq!(
        written(&input, read),
        wire(&[
            Message::Scroll { dx: 0, dy: 1 },
            Message::Scroll { dx: -16, dy: 16 },
        ])
    );
}

/// Fills the pipe.
fn fill(input: &Input) {
    let mut inner = input.lock();
    let pipe = inner.pipe.as_mut().unwrap();
    for size in [4096, 1] {
        while pipe.write(&vec![0; size]).is_ok() {}
    }
}

#[test]
fn a_full_pipe_drops_motion_and_scroll_but_a_key_or_button_breaks_it() {
    for press in [
        (|input: &Input| input.key_down(30, false).map(|_| ())) as fn(&Input) -> _,
        |input: &Input| input.button(1, true),
    ] {
        let (input, _read) = open();
        fill(&input);
        input.motion(1, 1);
        input.scroll(0.0, 1.0);
        assert_eq!(input.flush(), Ok(()));
        assert!(input.is_open());
        // It does not wait for the reader.
        assert_eq!(press(&input), Err(Broken));
        assert!(!input.is_open());
    }
}

#[test]
fn a_broken_pipe_is_closed_and_said() {
    let (input, read) = open();
    input.key_down(30, false).unwrap();
    drop(read);
    assert_eq!(input.key_up(30), Err(Broken));
    assert!(!input.is_open());
}
