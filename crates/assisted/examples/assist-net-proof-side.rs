//! Test-only programs for `scripts/tuna-assist-net-proof` (ADR 0023, step
//! 3c-i) and `scripts/lib/tuna-assist-consent-proof.py` (ADR 0028, step 3).
//! Nothing installs or ships them.
//!
//! - `identity`: a stand-in `org.tunaos.Identity1` with a fresh p2panda key.
//!   It signs any pairing its caller asks for, without the caller check of
//!   `tuna-identityd`, so it belongs on the proof's private bus only.
//! - `client`: calls `org.tunaos.Assist1` for the commands it reads on stdin,
//!   one a line, over one connection, because an invitation and a search end
//!   when their caller leaves the bus. `ended` waits for `SessionEnded`.
//!
//! Each answers on stdout with one line of tab-separated fields.

use std::collections::HashMap;
use std::error::Error;
use std::io::{BufRead, Write};
use std::time::Duration;

use n0_future::StreamExt;
use p2panda_core::{SigningKey, VerifyingKey};
use tuna_assist::{Role, SigningRequest};
use tuna_assisted::{BUS_NAME, INTERFACE, OBJECT_PATH};
use zbus::{MatchRule, MessageStream, Variant};

/// A Matrix ID that must appear in nothing a side sends.
const USER_ID: &str = "@tuna-canary-account:canary.invalid";

/// How long `ended` waits for the signal.
const ENDED: Duration = Duration::from_secs(30);

struct Identity(SigningKey);

fn array<const N: usize>(bytes: Vec<u8>) -> zbus::fdo::Result<[u8; N]> {
    bytes
        .try_into()
        .map_err(|_| zbus::fdo::Error::InvalidArgs(format!("expected {N} bytes")))
}

#[zbus::interface(name = "org.tunaos.Identity1")]
impl Identity {
    fn who_am_i(&self) -> HashMap<&'static str, Variant<'static>> {
        HashMap::from([
            ("user-id", Variant::from(USER_ID)),
            (
                "p2panda-key",
                Variant::from(self.0.verifying_key().to_hex()),
            ),
        ])
    }

    fn resolve_key(&self, _p2panda_key: String) -> (String, bool) {
        (String::new(), false)
    }

    fn sign_assist_pairing(
        &self,
        role: String,
        invitation_id: Vec<u8>,
        host_endpoint: Vec<u8>,
        helper_endpoint: Vec<u8>,
        handshake_hash: Vec<u8>,
        peer_identity_key: String,
    ) -> zbus::fdo::Result<Vec<u8>> {
        let invalid = |what: &str| zbus::fdo::Error::InvalidArgs(what.into());
        let request = SigningRequest {
            role: match role.as_str() {
                "host" => Role::Host,
                "helper" => Role::Helper,
                _ => return Err(invalid("role")),
            },
            invitation: array(invitation_id)?,
            host_endpoint: array(host_endpoint)?,
            helper_endpoint: array(helper_endpoint)?,
            handshake_hash: array(handshake_hash)?,
            peer_identity: peer_identity_key
                .parse::<VerifyingKey>()
                .map_err(|_| invalid("peer identity key"))?,
        };
        let bytes = request.signed_bytes(&self.0.verifying_key());
        Ok(self.0.sign(&bytes).to_bytes().to_vec())
    }
}

fn say(fields: &[&str]) -> std::io::Result<()> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{}", fields.join("\t"))?;
    out.flush()
}

async fn identity() -> Result<(), Box<dyn Error>> {
    let key = SigningKey::generate();
    let public = key.verifying_key().to_hex();
    let _connection = zbus::connection::Builder::session()
        .serve_at("/org/tunaos/Identity1", Identity(key))
        .name("org.tunaos.Identity1")
        .build()
        .await?;
    say(&["ready", &public])?;
    std::future::pending().await
}

async fn call<B>(
    connection: &zbus::Connection,
    method: &str,
    body: &B,
) -> zbus::Result<zbus::Message>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    connection
        .call_method(Some(BUS_NAME), OBJECT_PATH, Some(INTERFACE), method, body)
        .await
}

async fn command(
    connection: &zbus::Connection,
    ended: &mut MessageStream,
    words: &[&str],
) -> Result<Vec<String>, Box<dyn Error>> {
    Ok(match words {
        ["start"] => {
            let reply = call(connection, "StartInvitation", &()).await?;
            let (code, label): (String, String) = reply.body().deserialize()?;
            vec![code, label]
        }
        ["state"] => {
            let reply = call(connection, "GetState", &()).await?;
            let (state, peer, user): (String, String, String) = reply.body().deserialize()?;
            vec![state, peer, user]
        }
        ["browse"] => {
            call(connection, "StartBrowsing", &()).await?;
            Vec::new()
        }
        ["hosts"] => {
            let reply = call(connection, "ListHosts", &()).await?;
            let hosts: Vec<(String, String, bool)> = reply.body().deserialize()?;
            hosts
                .into_iter()
                .flat_map(|(id, label, contested)| [id, label, contested.to_string()])
                .collect()
        }
        ["pair", id, code] => {
            let reply = call(connection, "Pair", &(*id, *code)).await?;
            let (peer, user): (String, String) = reply.body().deserialize()?;
            vec![peer, user]
        }
        ["allow"] => {
            call(connection, "Allow", &()).await?;
            Vec::new()
        }
        ["end"] => {
            call(connection, "End", &()).await?;
            Vec::new()
        }
        ["ended"] => {
            let message = tokio::time::timeout(ENDED, ended.next())
                .await?
                .ok_or("the bus closed")??;
            let (side, reason): (String, String) = message.body().deserialize()?;
            vec![side, reason]
        }
        _ => return Err("unknown command".into()),
    })
}

async fn client() -> Result<(), Box<dyn Error>> {
    let connection = zbus::Connection::session().await?;
    // Before any call, so that no signal is missed.
    let rule = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface(INTERFACE)
        .member("SessionEnded")
        .build()?;
    let mut ended = MessageStream::for_match_rule(rule, &connection, None).await?;
    say(&["ready"])?;
    // Blocking reads are fine: nothing else runs on this connection's behalf.
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        let words: Vec<&str> = line.split_whitespace().collect();
        match command(&connection, &mut ended, &words).await {
            Ok(fields) => {
                let mut answer = vec!["ok"];
                answer.extend(fields.iter().map(String::as_str));
                say(&answer)?;
            }
            Err(error) => say(&["error", &error.to_string().replace(['\t', '\n'], " ")])?,
        }
    }
    Ok(())
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    match std::env::args().nth(1).as_deref() {
        Some("identity") => identity().await,
        Some("client") => client().await,
        _ => Err("usage: assist-net-proof-side identity|client".into()),
    }
}
