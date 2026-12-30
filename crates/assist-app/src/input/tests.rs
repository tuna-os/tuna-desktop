use std::io::Read;

use super::*;

/// An input with its pipe, and the other end.
fn open() -> (Input, File) {
    let (read, write) = std::io::pipe().unwrap();
    let write = OwnedFd::from(write);
    nonblocking(&write).unwrap();
    let input = Input::default();
    input.open(write);
    // A read of what was never written fails the test instead of hanging it.
    let read = OwnedFd::from(read);
    nonblocking(&read).unwrap();
    (input, File::from(read))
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
    input.key_down(30, false).unwrap();
    let hold = input.key_down(1, true).unwrap().expect("a hold");
    // Repeats, of Escape or of a key held before it, are not new presses.
    assert_eq!(input.key_down(1, true), Ok(None));
    input.key_down(30, false).unwrap();
    input.key_up(31).unwrap();
    input.button(1, false).unwrap();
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
fn a_key_typed_over_escape_follows_it() {
    let (input, read) = open();
    let hold = input.key_down(1, true).unwrap().expect("a hold");
    input.key_down(36, false).unwrap();
    // Escape is now down on the host: a repeat starts no new hold.
    assert_eq!(input.key_down(1, true), Ok(None));
    assert_eq!(input.escape_held(hold), Ok(false));
    input.key_up(1).unwrap();
    input.key_up(36).unwrap();
    assert_eq!(
        written(&input, read),
        wire(&[key(1, true), key(36, true), key(1, false), key(36, false)])
    );
}

#[test]
fn a_second_escape_key_does_not_replace_the_first() {
    // Caps Lock, say, set to be Escape too.
    let (input, read) = open();
    input.key_down(1, true).unwrap();
    let hold = input.key_down(58, true).unwrap().expect("a hold");
    input.key_up(58).unwrap();
    input.key_up(1).unwrap();
    assert_eq!(input.escape_held(hold), Ok(false));
    assert_eq!(
        written(&input, read),
        wire(&[key(1, true), key(58, true), key(58, false), key(1, false)])
    );
}

#[test]
fn a_key_released_over_escape_follows_it() {
    let (input, read) = open();
    input.key_down(29, false).unwrap();
    input.key_down(1, true).unwrap();
    input.key_up(29).unwrap();
    input.key_up(1).unwrap();
    assert_eq!(
        written(&input, read),
        wire(&[key(29, true), key(1, true), key(29, false), key(1, false)])
    );
}

#[test]
fn a_button_or_a_scroll_over_escape_follows_it() {
    let (input, read) = open();
    input.key_down(1, true).unwrap();
    input.button(1, true).unwrap();
    input.button(1, false).unwrap();
    input.key_up(1).unwrap();
    input.key_down(1, true).unwrap();
    input.scroll(0.0, 1.0);
    input.flush().unwrap();
    input.key_up(1).unwrap();
    assert_eq!(
        written(&input, read),
        wire(&[
            key(1, true),
            button(0x110, true),
            button(0x110, false),
            key(1, false),
            key(1, true),
            Message::Scroll { dx: 0, dy: 1 },
            key(1, false),
        ])
    );
}

#[test]
fn what_is_pending_goes_before_a_key_or_a_button() {
    let (input, read) = open();
    input.key_down(29, false).unwrap();
    input.motion(5, 6);
    input.scroll(0.0, 1.0);
    input.key_up(29).unwrap();
    input.scroll(0.0, -1.0);
    input.button(1, true).unwrap();
    input.scroll(1.0, 0.0);
    input.key_down(1, true).unwrap();
    input.key_up(1).unwrap();
    assert_eq!(
        written(&input, read),
        wire(&[
            key(29, true),
            Message::Motion { x: 5, y: 6 },
            Message::Scroll { dx: 0, dy: 1 },
            key(29, false),
            Message::Motion { x: 5, y: 6 },
            Message::Scroll { dx: 0, dy: -1 },
            button(0x110, true),
            Message::Motion { x: 5, y: 6 },
            Message::Scroll { dx: 1, dy: 0 },
            key(1, true),
            key(1, false),
            Message::Motion { x: 5, y: 6 },
            button(0x110, false),
        ])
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
            Message::Motion { x: 100, y: 8 },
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

/// Reads what the filled pipe holds.
fn drain(read: &mut File, size: usize) {
    read.read_exact(&mut vec![0; size]).unwrap();
}

/// Fills the pipe but for `room` bytes, and returns how many it holds.
fn fill_but(input: &Input, read: &mut File, room: usize) -> usize {
    let mut inner = input.lock();
    let pipe = inner.pipe.as_mut().unwrap();
    let mut pages = 0;
    while pipe.write(&[0; 4096]).is_ok() {
        pages += 1;
    }
    drain(read, pages * 4096);
    for _ in 1..pages {
        pipe.write_all(&[0; 4096]).unwrap();
    }
    pipe.write_all(&vec![0; 4096 - room]).unwrap();
    pages * 4096 - room
}

#[test]
fn a_dropped_motion_is_still_to_be_sent() {
    let motion = Message::Motion { x: 500, y: 600 };
    for click in [false, true] {
        let (input, mut read) = open();
        let held = fill_but(&input, &mut read, 0);
        input.motion(500, 600);
        input.flush().unwrap();
        drain(&mut read, held);
        let mut expected = vec![motion];
        if click {
            // The pointer has not moved.
            input.motion(500, 600);
            input.button(1, true).unwrap();
            expected.extend([button(0x110, true), motion, button(0x110, false)]);
        } else {
            input.flush().unwrap();
        }
        assert_eq!(written(&input, read), wire(&expected));
    }
}

#[test]
fn a_click_or_a_scroll_is_never_sent_without_its_position() {
    // Room for a button or a scroll, and not for a motion.
    let (input, mut read) = open();
    let held = fill_but(&input, &mut read, 6);
    input.motion(1, 1);
    input.scroll(0.0, 1.0);
    assert_eq!(input.flush(), Ok(()));
    drain(&mut read, held);
    input.flush().unwrap();
    assert_eq!(
        written(&input, read),
        wire(&[
            Message::Motion { x: 1, y: 1 },
            Message::Scroll { dx: 0, dy: 1 }
        ])
    );

    let (input, mut read) = open();
    let held = fill_but(&input, &mut read, 6);
    input.motion(1, 1);
    assert_eq!(input.button(1, true), Err(Broken));
    drain(&mut read, held);
    assert_eq!(written(&input, read), []);
}

#[test]
fn a_scroll_that_could_not_go_is_not_sent_after_a_later_key() {
    for escape in [false, true] {
        let (input, mut read) = open();
        let held = fill_but(&input, &mut read, 6);
        input.motion(1, 1);
        input.scroll(0.0, 1.0);
        let hold = input.key_down(1, escape).unwrap();
        drain(&mut read, held);
        input.flush().unwrap();
        let motion = Message::Motion { x: 1, y: 1 };
        let expected = if let Some(hold) = hold {
            // Nor does it end the hold.
            assert_eq!(input.escape_held(hold), Ok(true));
            vec![motion]
        } else {
            vec![key(1, true), motion, key(1, false)]
        };
        assert_eq!(written(&input, read), wire(&expected));
    }
}

// The host's person has the same pointer and can move it at any time, so what
// this app wrote last is not where it is now.

const PLACE: Message = Message::Motion { x: 500, y: 600 };

#[test]
fn a_second_click_at_the_same_place_says_the_place_again() {
    let (input, read) = open();
    for _ in 0..2 {
        input.motion(500, 600);
        input.button(1, true).unwrap();
        // The release, without a new position from the window.
        input.button(1, false).unwrap();
    }
    let click = [PLACE, button(0x110, true), PLACE, button(0x110, false)];
    assert_eq!(written(&input, read), wire(&[click, click].concat()));
}

#[test]
fn a_scroll_at_an_unchanged_position_says_the_position_again() {
    let (input, read) = open();
    input.motion(500, 600);
    input.flush().unwrap();
    input.scroll(0.0, 1.0);
    input.flush().unwrap();
    // Before a key too.
    input.scroll(0.0, 1.0);
    input.key_down(30, false).unwrap();
    let scroll = Message::Scroll { dx: 0, dy: 1 };
    assert_eq!(
        written(&input, read),
        wire(&[
            PLACE,
            PLACE,
            scroll,
            PLACE,
            scroll,
            key(30, true),
            key(30, false)
        ])
    );
}

#[test]
fn a_button_released_by_the_app_is_released_at_its_position() {
    let release: [fn(&Input); 3] = [
        |input| input.release_all().unwrap(),
        |input| {
            let hold = input.key_down(1, true).unwrap().expect("a hold");
            assert_eq!(input.escape_held(hold), Ok(true));
        },
        Input::close,
    ];
    for release in release {
        for moved in [false, true] {
            let (input, read) = open();
            input.motion(500, 600);
            input.button(1, true).unwrap();
            let mut last = PLACE;
            if moved {
                // Not yet written when the button is let go.
                input.motion(7, 8);
                last = Message::Motion { x: 7, y: 8 };
            }
            release(&input);
            let written = written(&input, read);
            assert!(written.starts_with(&wire(&[PLACE, button(0x110, true)])));
            assert!(
                written.ends_with(&wire(&[last, button(0x110, false)])),
                "{written:?}"
            );
        }
    }
}

#[test]
fn a_release_whose_position_does_not_fit_breaks_the_pipe() {
    let (input, mut read) = open();
    input.motion(500, 600);
    input.button(1, true).unwrap();
    fill_but(&input, &mut read, 6);
    assert_eq!(input.release_all(), Err(Broken));
    assert!(!input.is_open());
    let mut bytes = Vec::new();
    read.read_to_end(&mut bytes).unwrap();
    assert!(
        bytes.ends_with(&[0; 6]),
        "something was written after the fill"
    );
}
