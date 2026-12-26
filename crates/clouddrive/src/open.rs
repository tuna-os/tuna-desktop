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

const LIMIT_SUMMARY: &str = "Too many cloud files opened at once";
const LIMIT_BODY: &str = "Some were not downloaded. Try again in a minute, or use \
    “Always keep on this device” for the files you need.";

const KEPT_SUMMARY: &str = "Cloud drive folder kept as a normal folder";
const CLOSED_SUMMARY: &str = "Cloud drive folder not opened";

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
        let _ = notify(&session, SUMMARY, BODY).await;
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

/// Tells that the [limit](crate::guard::Limit) on downloads was hit, on a
/// thread of its own: the opens of a mount must not wait for it.
pub(crate) fn notify_limit() {
    let tell = || {
        futures_lite::future::block_on(async {
            let session = Builder::session().method_timeout(TIMEOUT).build();
            // Nothing to do if this fails.
            if let Ok(session) = session.await {
                let _ = notify(&session, LIMIT_SUMMARY, LIMIT_BODY).await;
            }
        });
    };
    let _ = std::thread::Builder::new().spawn(tell);
}

/// Tells that the folder `name` of an account could not be mounted, and is
/// kept as a normal synced folder, on a thread of its own: the service must not
/// wait for it. `name` is the folder's own name, as the service made it, and
/// nothing of the account.
pub(crate) fn notify_kept(name: &str) {
    let body = format!(
        "“{name}” could not be mounted for online-only files, so it is kept as a \
         normal synced folder. Nothing in it was changed."
    );
    notify_thread(KEPT_SUMMARY, body);
}

/// Tells that the folder `name`, which was mounted, could not be mounted again,
/// so the drive is not opened. Its files were not changed.
pub(crate) fn notify_closed(name: &str) {
    let body = format!(
        "“{name}” could not be mounted for online-only files, so the drive is \
         not opened. Nothing in it was changed."
    );
    notify_thread(CLOSED_SUMMARY, body);
}

fn notify_thread(summary: &'static str, body: String) {
    let tell = move || {
        futures_lite::future::block_on(async {
            let session = Builder::session().method_timeout(TIMEOUT).build();
            // Nothing to do if this fails.
            if let Ok(session) = session.await {
                let _ = notify(&session, summary, &body).await;
            }
        });
    };
    let _ = std::thread::Builder::new().spawn(tell);
}

async fn notify(session: &Connection, summary: &str, body: &str) -> zbus::Result<()> {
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
                summary,
                body,
                actions,
                hints,
                -1_i32,
            ),
        )
        .await?;
    Ok(())
}
