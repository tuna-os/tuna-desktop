#[cfg(feature = "daemon")]
pub mod atspi;
pub mod client;
pub mod command;
#[cfg(feature = "daemon")]
pub mod controller;
#[cfg(feature = "daemon")]
pub mod daemon;
pub mod orca;
pub mod reading;
pub mod settings;
pub mod sources;
#[cfg(feature = "daemon")]
pub mod speaker;
#[cfg(feature = "daemon")]
pub mod spiel;
pub mod voice;

pub const BUS_NAME: &str = "org.tuna.ReadAloud";
pub const OBJECT_PATH: &str = "/org/tuna/ReadAloud";
pub const INTERFACE: &str = "org.tuna.ReadAloud";
