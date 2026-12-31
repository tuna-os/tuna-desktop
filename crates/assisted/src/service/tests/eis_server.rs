//! A stand-in EIS server, the other end of the stand-in portal's
//! `ConnectToEIS`: one seat and, once bound, one device with the given
//! regions. It records what the sender asks, one line each.

use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};

use reis::calloop::{EisRequestSource, EisRequestSourceEvent};
use reis::eis;
use reis::request::{DeviceCapability, EisRequest};

/// What a sender has done, and `closed` once it is gone.
pub(super) type Received = Arc<Mutex<Vec<String>>>;

/// Serves `socket` on a thread until the sender closes it.
pub(super) fn serve(socket: UnixStream, regions: Vec<(u32, u32, u32, u32)>, received: Received) {
    std::thread::spawn(move || {
        let context = eis::Context::new(socket).unwrap();
        let mut event_loop = calloop::EventLoop::<bool>::try_new().unwrap();
        let log = Arc::clone(&received);
        event_loop
            .handle()
            .insert_source(
                EisRequestSource::new(context, 1),
                move |event, connection, gone| {
                    let line = match event {
                        Ok(EisRequestSourceEvent::Connected) => {
                            let all = DeviceCapability::Keyboard
                                | DeviceCapability::Pointer
                                | DeviceCapability::PointerAbsolute
                                | DeviceCapability::Button
                                | DeviceCapability::Scroll;
                            let _seat = connection.add_seat(Some("stand-in"), all);
                            None
                        }
                        Ok(EisRequestSourceEvent::Request(EisRequest::Bind(bind))) => {
                            let device = bind.seat.add_device(
                                Some("stand-in"),
                                eis::device::DeviceType::Virtual,
                                bind.capabilities,
                                |device| {
                                    for (x, y, width, height) in &regions {
                                        device.device().region(*x, *y, *width, *height, 1.0);
                                    }
                                },
                            );
                            device.resumed();
                            None
                        }
                        Ok(EisRequestSourceEvent::Request(request)) => match request {
                            EisRequest::KeyboardKey(key) => Some(format!(
                                "key {} {}",
                                key.key,
                                u8::from(key.state == eis::keyboard::KeyState::Press)
                            )),
                            EisRequest::Button(button) => Some(format!(
                                "button {} {}",
                                button.button,
                                u8::from(button.state == eis::button::ButtonState::Press)
                            )),
                            EisRequest::PointerMotionAbsolute(to) => {
                                Some(format!("motion {} {}", to.dx_absolute, to.dy_absolute))
                            }
                            EisRequest::ScrollDiscrete(by) => {
                                Some(format!("scroll {} {}", by.discrete_dx, by.discrete_dy))
                            }
                            _ => None,
                        },
                        Err(_) => {
                            *gone = true;
                            return Ok(calloop::PostAction::Remove);
                        }
                    };
                    if let Some(line) = line {
                        log.lock().unwrap().push(line);
                    }
                    let _ = connection.flush();
                    Ok(calloop::PostAction::Continue)
                },
            )
            .unwrap();
        let mut gone = false;
        while !gone {
            if event_loop.dispatch(None, &mut gone).is_err() {
                break;
            }
        }
        received.lock().unwrap().push("closed".into());
    });
}
