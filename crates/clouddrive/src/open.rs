//! `tuna-clouddrive open`: opens the stand-in of a web-only item, a
//! `.tuna-web` file, in the browser. It asks the running service for the
//! address, and does not start one.

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use zbus::connection::Builder;
use zbus::proxy::MethodFlags;
use zbus::Variant;
use zbus::{Connection, Proxy};

use crate::drive::safe_web_url;
use crate::service;

const TIMEOUT: Duration = Duration::from_secs(30);

/// Fixed: a path, an address or the text of an error may be private.
const SUMMARY: &str = "Cannot open this item";
const BODY: &str = "Its page on the storage service could not be opened.";

/// The item was not opened. It says no more: see [`open`].
#[derive(Debug)]
pub struct NotOpened;

/// Gives the web address of the file at `path` to the default browser. On
/// failure the person gets a notification, and the caller only that it failed.
pub async fn open(path: &Path) -> Result<(), NotOpened> {
    let session = Builder::session().method_timeout(TIMEOUT).build().await;
    let session = session.map_err(|_| NotOpened)?;
    let opened = launch(&session, path).await;
    if opened.is_none() {
        // Nothing to do if this fails too.
        let _ = notify(&session).await;
    }
    opened.ok_or(NotOpened)
}

async fn launch(session: &Connection, path: &Path) -> Option<()> {
    // The service knows a drive by its resolved, absolute root.
    let path = path.canonicalize().ok()?;
    let service = Proxy::new(session, service::NAME, service::PATH, service::INTERFACE);
    let url: String = service
        .await
        .ok()?
        .call_with_flags("GetWebUrl", MethodFlags::NO_AUTO_START, &(path.to_str()?,))
        .await
        .ok()??;
    // Whoever has the name answers, so this is checked here too.
    let url = safe_web_url(&url)?;
    // One argument, and no shell.
    let status = Command::new("gio").arg("open").arg(url).status().ok()?;
    status.success().then_some(())
}

async fn notify(session: &Connection) -> zbus::Result<()> {
    let actions: &[&str] = &[];
    let hints = HashMap::<&str, Variant>::new();
    session
        .call_method(
            Some("org.freedesktop.Notifications"),
            "/org/freedesktop/Notifications",
            Some("org.freedesktop.Notifications"),
            "Notify",
            &(
                "Cloud Drives",
                0_u32,
                "folder-remote",
                SUMMARY,
                BODY,
                actions,
                hints,
                -1_i32,
            ),
        )
        .await?;
    Ok(())
}
