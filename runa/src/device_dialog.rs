//! What was plugged in: a question of GNOME's settings daemon, which can't tell from the plug
//! (`org.gnome.Shell.AudioDeviceSelection`, the GTK shell's own service).

use std::cell::RefCell;
use std::rc::Rc;

use adw::icon::symbolic;
use adw::shell;
use rune::*;

use crate::audio_selection_service::{Device, Selection, selected, serve};
use crate::dialogs;
use crate::popups::Popup;
use crate::session::Cmd;
use crate::words::tr;

pub const NAMESPACE: &str = "tuna-audio-device-selection";
const WIDTH: f32 = 429.0;

/// The question, for the one who asked it.
pub struct Devices {
    open: RefCell<Option<(Vec<Device>, String)>>,
    bus: RefCell<Option<gio::DBusConnection>>,
    changed: Box<dyn Fn()>,
}

impl Devices {
    pub fn start(changed: impl Fn() + 'static) -> Rc<Self> {
        let devices = Rc::new(Self::new(changed));
        serve(devices.clone());
        devices
    }

    fn new(changed: impl Fn() + 'static) -> Self {
        Self {
            open: RefCell::default(),
            bus: RefCell::default(),
            changed: Box::new(changed),
        }
    }

    /// What there is to choose from.
    pub fn asked(&self) -> Option<Vec<Device>> {
        self.open.borrow().as_ref().map(|(all, _)| all.clone())
    }

    /// Tells the one who asked. `None` cancels, which nobody hears of, as in GNOME.
    pub fn answer(&self, device: Option<Device>) {
        let asked = self.open.borrow_mut().take();
        if let (Some((offered, caller)), Some(device)) = (asked, device)
            && offered.contains(&device)
            && let Some(bus) = &*self.bus.borrow()
        {
            selected(bus, &caller, device);
        }
        (self.changed)();
    }
}

impl Selection for Devices {
    fn connected(&self, conn: &gio::DBusConnection) {
        *self.bus.borrow_mut() = Some(conn.clone());
    }

    fn is_open(&self) -> bool {
        self.open.borrow().is_some()
    }

    fn open(&self, devices: &[Device], caller: String) {
        *self.open.borrow_mut() = Some((devices.to_vec(), caller));
        (self.changed)();
    }

    fn close(&self) {
        if self.open.borrow_mut().take().is_some() {
            (self.changed)();
        }
    }
}

pub fn view(p: &Popup, cx: &mut Cx<Popup>) -> El {
    shell::focus_ring(cx);
    let Some(devices) = p.session.devices.as_ref().filter(|_| p.shown) else {
        return el();
    };
    let title = &tr("Select Audio Device");
    let choices = devices.iter().map(|device| {
        let device = *device;
        let picture = symbolic(device.icon(), 64.0, shell::tint(1.0));
        shell::modal_choice(device.name(), &tr(device.label()), picture)
            .on_press(move |p: &mut Popup| p.cmds.send(Cmd::Device(Some(device), false)))
    });
    let cancel = shell::modal_button("cancel", &tr("Cancel"))
        .on_press(|p: &mut Popup| p.cmds.send(Cmd::Device(None, false)));
    let settings = shell::modal_button("settings", &tr("Sound Settings"))
        .on_press(|p: &mut Popup| p.cmds.send(Cmd::Device(None, true)));
    let card = shell::modal_card(title, WIDTH)
        .child(shell::modal_title(title))
        .child(
            row()
                .w_full()
                .mt(18.0)
                .gap(12.0)
                .justify_center()
                .children(choices),
        )
        .child(shell::modal_buttons([cancel, settings]))
        .modal(false, |p: &mut Popup| p.cmds.send(Cmd::Device(None, false)));
    let (w, h) = p.session.screen;
    dialogs::over((w, h), shell::modal_shade(w, h), card)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_question_at_a_time_and_only_what_was_offered() {
        let d = Devices::new(|| {});
        d.open(&[Device::Headphones, Device::Headset], ":1.7".into());
        assert_eq!(d.asked().unwrap().len(), 2);
        assert!(Selection::is_open(&d));
        d.answer(None);
        assert!(d.asked().is_none());
        d.open(&[Device::Headset, Device::Microphone], ":1.7".into());
        Selection::close(&d);
        assert!(!Selection::is_open(&d));
    }
}
