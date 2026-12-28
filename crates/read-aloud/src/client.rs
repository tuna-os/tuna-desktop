use gio::prelude::*;

use crate::command::Command;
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
