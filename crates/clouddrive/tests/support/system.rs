//! Stand-ins for the services of the system bus that can pause syncing: each
//! has the one property that the cloud drive service reads.

use zbus::Connection;

use super::bus::connect;

/// NetworkManager's `NMMetered`.
pub const UNKNOWN: u32 = 0;
pub const YES: u32 = 1;
pub const NO: u32 = 2;
pub const GUESS_YES: u32 = 3;
pub const GUESS_NO: u32 = 4;

macro_rules! stand_in {
    ($(#[$doc:meta])* $service:ident, $name:literal, $path:literal, $property:literal, $changed:ident, $value:ty) => {
        $(#[$doc])*
        pub struct $service(pub Connection);

        const _: () = {
            struct Interface($value);

            #[zbus::interface(name = $name)]
            impl Interface {
                #[zbus(property, name = $property)]
                fn value(&self) -> $value {
                    self.0.clone()
                }
            }

            impl $service {
                pub const NAME: &'static str = $name;
                pub const PATH: &'static str = $path;

                pub fn start(address: &str, value: impl Into<$value>) -> Self {
                    let builder = connect(address)
                        .serve_at($path, Interface(value.into()))
                        .name($name);
                    Self(zbus::block_on(builder.build()).unwrap())
                }

                /// Sets the property and signals it, also if it is the same.
                pub fn set(&self, value: impl Into<$value>) {
                    zbus::block_on(async {
                        let server = self.0.object_server();
                        let interface = server.interface::<_, Interface>($path).await.unwrap();
                        let mut served = interface.get_mut().await;
                        served.0 = value.into();
                        served.$changed(interface.signal_emitter()).await.unwrap();
                    });
                }

                /// Leaves the bus.
                pub fn stop(self) {
                    zbus::block_on(self.0.close()).unwrap();
                }
            }
        };
    };
}

stand_in!(
    NetworkManager,
    "org.freedesktop.NetworkManager",
    "/org/freedesktop/NetworkManager",
    "Metered",
    metered_changed,
    u32
);
stand_in!(
    /// One whose `Metered` is a string.
    OddNetworkManager,
    "org.freedesktop.NetworkManager",
    "/org/freedesktop/NetworkManager",
    "Metered",
    metered_changed,
    String
);
stand_in!(
    PowerProfiles,
    "org.freedesktop.UPower.PowerProfiles",
    "/org/freedesktop/UPower/PowerProfiles",
    "ActiveProfile",
    active_profile_changed,
    String
);
stand_in!(
    /// The older name of the same service.
    OldPowerProfiles,
    "net.hadess.PowerProfiles",
    "/net/hadess/PowerProfiles",
    "ActiveProfile",
    active_profile_changed,
    String
);
