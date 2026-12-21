//! `tuna-portal-accounts`: owns `org.tunaos.portal.Accounts` on the session bus.

use tuna_portal_accounts::host::HostBackend;
use tuna_portal_accounts::service::Accounts;
use tuna_portal_accounts::{BUS_NAME, OBJECT_PATH};

async fn serve() -> zbus::Result<()> {
    let _conn = zbus::connection::Builder::session()
        .name(BUS_NAME)
        .serve_at(OBJECT_PATH, Accounts::new(HostBackend::default()))
        .build()
        .await?;
    std::future::pending::<()>().await;
    Ok(())
}

fn main() -> zbus::Result<()> {
    futures_lite::future::block_on(serve())
}
