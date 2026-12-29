use gio::prelude::*;

use crate::command::Command;
use crate::reading::State;
use crate::{BUS_NAME, INTERFACE, OBJECT_PATH};

fn call(method: &'static str, argument: String) {
    glib::spawn_future_local(async move {
        let result = async {
            let bus = gio::bus_get_future(gio::BusType::Session).await?;
            bus.call_future(
                Some(BUS_NAME),
                OBJECT_PATH,
                INTERFACE,
                method,
                Some(&(argument,).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                -1,
            )
            .await
        }
        .await;
        if let Err(error) = result {
            eprintln!("read-aloud: {method}: {error}");
        }
    });
}

pub fn send(command: Command) {
    call("Do", command.name().to_owned());
}

pub fn speak(text: &str) {
    call("Speak", text.to_owned());
}

/// Calls `changed` with each reading's state, sentence and whether to show it; the shells draw
/// the controller, as only they may place a surface above the windows.
pub fn watch(changed: impl Fn(State, &str, bool) + 'static) -> Option<gio::SignalSubscription> {
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok()?;
    Some(bus.subscribe_to_signal(
        Some(BUS_NAME),
        Some(INTERFACE),
        Some("Changed"),
        Some(OBJECT_PATH),
        None,
        gio::DBusSignalFlags::NONE,
        move |signal| {
            if let Some((state, sentence, show)) = signal.parameters.get::<(String, String, bool)>()
            {
                changed(State::parse(&state), &sentence, show);
            }
        },
    ))
}
