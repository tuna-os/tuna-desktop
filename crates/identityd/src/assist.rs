//! The one thing the person's p2panda key signs for another process: a
//! pairing transcript of attended remote help (ADR 0023). This module holds
//! the exact bytes that are signed and the check of who may ask for them.
//! `org.tunaos.Identity1.SignAssistPairing` ([`crate::service`]) uses both.

use std::fs::Metadata;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use p2panda_core::{SigningKey, VerifyingKey};
use zbus::message::Header;
use zbus::names::BusName;

/// The bus name the caller of `SignAssistPairing` must own.
pub const ASSIST_BUS_NAME: &str = "org.tunaos.Assist1";

/// Where the packages install `tuna-assisted` (ADR 0023, step 3c-ii).
const ASSIST_EXECUTABLE: &str = "/usr/bin/tuna-assisted";

/// The bus name the caller of `AddAppKey` must own.
pub const PORTAL_BUS_NAME: &str = "org.tunaos.portal.Accounts";

/// Where the packages install the Accounts portal.
const PORTAL_EXECUTABLE: &str = "/usr/bin/tuna-portal-accounts";

/// The protocol name the signed bytes start with.
const PROTOCOL: &str = "org.tunaos.assist.pairing.v1";

/// Which executables may make a restricted call: `SignAssistPairing` or
/// `AddAppKey`. The daemon always passes [`Callers::installed`];
/// [`CallerPolicy::new`] exists so that tests can admit a caller of their
/// own. Nothing at run time changes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallerPolicy {
    executables: Vec<PathBuf>,
    owner: u32,
}

impl CallerPolicy {
    /// The installed, root-owned `tuna-assisted`.
    pub fn installed() -> Self {
        Self::new(vec![PathBuf::from(ASSIST_EXECUTABLE)], 0)
    }

    /// Admits a caller running one of `executables`, a file owned by the
    /// user `owner` that no group or other user may write.
    pub fn new(executables: Vec<PathBuf>, owner: u32) -> Self {
        Self { executables, owner }
    }

    /// The installed, root-owned Accounts portal.
    pub fn installed_portal() -> Self {
        Self::new(vec![PathBuf::from(PORTAL_EXECUTABLE)], 0)
    }

    /// Whether the sender of the message with `header` owns
    /// `bus_name`, is a process of our user and runs an admitted
    /// executable. Whatever cannot be established is a refusal.
    pub(crate) async fn admits(
        &self,
        connection: &zbus::Connection,
        header: &Header<'_>,
        bus_name: &str,
    ) -> bool {
        let Some(sender) = header.sender() else {
            return false;
        };
        let Ok(name) = BusName::try_from(bus_name) else {
            return false;
        };
        let Ok(bus) = zbus::fdo::DBusProxy::new(connection).await else {
            return false;
        };
        if !bus
            .get_name_owner(name)
            .await
            .is_ok_and(|owner| owner.as_str() == sender.as_str())
        {
            return false;
        }
        let Ok(credentials) = bus.get_connection_credentials(sender.clone().into()).await else {
            return false;
        };
        credentials.unix_user_id() == Some(rustix::process::geteuid().as_raw())
            && self.runs_admitted(&credentials)
    }

    /// The compositor's `installed_executable` check
    /// (`capture_security.rs`), copied because identityd links no workspace
    /// crate, and made to compare the running file too. A caller can still
    /// change what the genuine executable loads (`LD_PRELOAD`, or libraries
    /// mounted in a namespace of its own), which ADR 0010 leaves out of scope.
    /// With a bus `ProcessFD` the PID is read through the pin: the
    /// descriptor must name that PID, and its process must still be alive
    /// after `/proc/<pid>/exe` was read, so the read cannot have reached a
    /// process that took over a recycled PID. A bus without `ProcessFD`
    /// (dbus-daemon before 1.15.8) leaves the numeric PID.
    fn runs_admitted(&self, credentials: &zbus::fdo::ConnectionCredentials) -> bool {
        let Some(pid) = credentials.process_id().filter(|pid| *pid != 0) else {
            return false;
        };
        let Some(pin) = credentials.process_fd() else {
            return self.runs_executable(pid);
        };
        let pin = pin.as_fd();
        pidfd_pid(pin) == Some(pid)
            && pidfd_live(pin)
            && self.runs_executable(pid)
            && pidfd_live(pin)
    }

    fn runs_executable(&self, pid: u32) -> bool {
        let link = format!("/proc/{pid}/exe");
        // `metadata` follows the kernel's link to the file that is running.
        let (Ok(exe), Ok(running)) = (std::fs::read_link(&link), std::fs::metadata(&link)) else {
            return false;
        };
        self.admits_file(&exe, &running)
    }

    /// Whether the executable the kernel names `exe`, whose file is
    /// `running`, is admitted.
    fn admits_file(&self, exe: &Path, running: &Metadata) -> bool {
        self.executables.iter().any(|path| {
            let Ok(real) = std::fs::canonicalize(path) else {
                return false;
            };
            let Ok(meta) = real.metadata() else {
                return false;
            };
            // The name alone is what the caller's mount namespace says.
            real == exe
                && (meta.dev(), meta.ino()) == (running.dev(), running.ino())
                && meta.uid() == self.owner
                && meta.mode() & 0o022 == 0
        })
    }
}

/// Who may make each restricted call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Callers {
    /// `SignAssistPairing`.
    pub assist: CallerPolicy,
    /// `AddAppKey`, after the portal has the person's consent.
    pub portal: CallerPolicy,
}

impl Callers {
    pub fn installed() -> Self {
        Self {
            assist: CallerPolicy::installed(),
            portal: CallerPolicy::installed_portal(),
        }
    }
}

/// Whether the process a pidfd pins has not exited.
fn pidfd_live(descriptor: BorrowedFd<'_>) -> bool {
    let mut poll = [rustix::event::PollFd::new(
        &descriptor,
        rustix::event::PollFlags::IN,
    )];
    let timeout = rustix::event::Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    rustix::event::poll(&mut poll, Some(&timeout)).is_ok_and(|ready| ready == 0)
}

/// The PID the kernel says a pidfd pins. `None` for a descriptor that is not
/// a pidfd, or whose process exited (`Pid: -1`).
fn pidfd_pid(descriptor: BorrowedFd<'_>) -> Option<u32> {
    let info =
        std::fs::read_to_string(format!("/proc/self/fdinfo/{}", descriptor.as_raw_fd())).ok()?;
    info.lines()
        .find_map(|line| line.strip_prefix("Pid:"))
        .and_then(|pid| pid.trim().parse::<u32>().ok())
        .filter(|pid| *pid != 0)
}

/// The signer's side of a pairing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Host,
    Helper,
}

impl Role {
    fn as_str(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::Helper => "helper",
        }
    }
}

/// The checked fields of one `SignAssistPairing` call. A caller gives fields,
/// never bytes to sign.
pub(crate) struct Pairing {
    role: Role,
    invitation: [u8; 16],
    host_endpoint: [u8; 32],
    helper_endpoint: [u8; 32],
    handshake_hash: [u8; 64],
    peer: VerifyingKey,
}

impl Pairing {
    /// The fields, or why they are refused. The reason names no value.
    pub(crate) fn parse(
        role: &str,
        invitation: &[u8],
        host_endpoint: &[u8],
        helper_endpoint: &[u8],
        handshake_hash: &[u8],
        peer_identity_key: &str,
    ) -> Result<Self, &'static str> {
        let role = match role {
            "host" => Role::Host,
            "helper" => Role::Helper,
            _ => return Err("the role is neither host nor helper"),
        };
        let pairing = Self {
            role,
            invitation: invitation
                .try_into()
                .map_err(|_| "the invitation identifier is not 16 bytes")?,
            host_endpoint: host_endpoint
                .try_into()
                .map_err(|_| "the host's endpoint key is not 32 bytes")?,
            helper_endpoint: helper_endpoint
                .try_into()
                .map_err(|_| "the helper's endpoint key is not 32 bytes")?,
            handshake_hash: handshake_hash
                .try_into()
                .map_err(|_| "the handshake hash is not 64 bytes")?,
            peer: peer_identity_key
                .parse()
                .map_err(|_| "the peer's identity key is not a p2panda key")?,
        };
        if pairing.host_endpoint == pairing.helper_endpoint {
            return Err("the two endpoint keys are the same");
        }
        Ok(pairing)
    }

    /// Signs the pairing with `own`, whose public key takes the caller's
    /// role. Refuses our own key as the peer.
    pub(crate) fn sign(&self, own: &SigningKey) -> Result<Vec<u8>, &'static str> {
        let public = own.verifying_key();
        if public == self.peer {
            return Err("the peer's identity key is our own");
        }
        Ok(own.sign(&self.signed_bytes(&public)).to_bytes().to_vec())
    }

    /// The protocol name and a newline, then, each with its length before
    /// it, the role, the invitation identifier, the host's and the helper's
    /// endpoint key, the handshake hash, and the host's and the helper's
    /// identity key (ADR 0023, "Field order").
    ///
    /// Must match `SigningRequest::signed_bytes` in
    /// `crates/assist/src/pairing.rs`: the peer verifies these bytes there.
    fn signed_bytes(&self, signer: &VerifyingKey) -> Vec<u8> {
        let (host, helper) = match self.role {
            Role::Host => (signer, &self.peer),
            Role::Helper => (&self.peer, signer),
        };
        let mut bytes = format!("{PROTOCOL}\n").into_bytes();
        for field in [
            self.role.as_str().as_bytes(),
            &self.invitation,
            &self.host_endpoint,
            &self.helper_endpoint,
            &self.handshake_hash,
            host.as_bytes(),
            helper.as_bytes(),
        ] {
            // Unsigned LEB128, one byte: no field is longer than 64 bytes.
            bytes.push(field.len() as u8);
            bytes.extend_from_slice(field);
        }
        bytes
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;
    use std::os::unix::fs::PermissionsExt as _;
    use std::process::{Child, Command, Stdio};

    use p2panda_core::{Header, Signature};

    use super::*;
    use crate::binding::BACK_SIGNATURE_CONTEXT;

    fn signer(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn unhex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
            .collect()
    }

    /// SHA-512 value of the run in `crates/assist`'s fixed-value test.
    const HASH: &str = "9c866f91fda1ab6effae40bf88773f72240560cf0924ca393f620a78a8fa70f2\
                        84ea21614ef7bf968c1284c8533bf85e8bf713680334662727352b2d54b21cdc";

    fn pairing(role: &str, peer: u8) -> Pairing {
        Pairing::parse(
            role,
            &[0x11; 16],
            &[0xa1; 32],
            &[0xb2; 32],
            &unhex(HASH),
            &signer(peer).verifying_key().to_hex(),
        )
        .unwrap()
    }

    /// The same fixed inputs and expected bytes as
    /// `the_signed_bytes_match_fixed_values` in
    /// `crates/assist/src/pairing/tests.rs`. The two must match.
    #[test]
    fn the_assist_signed_bytes_match_the_pairing_library() {
        let fields = "101111111111111111111111111111111120a1a1a1a1a1a1a1a1a1a1a1a1a1a1\
                      a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a120b2b2b2b2b2b2b2b2b2b2b2b2b2\
                      b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2409c866f91fda1ab6effae40bf\
                      88773f72240560cf0924ca393f620a78a8fa70f284ea21614ef7bf968c1284c8\
                      533bf85e8bf713680334662727352b2d54b21cdc208a88e3dd7409f195fd52db\
                      2d3cba5d72ca6709bf1d94121bf3748801b40f6f5c208139770ea87d175f56a3\
                      5466c34c7ecccb8d8a91b4ee37a25df60f5b8fc9b394";
        let prefix = "6f72672e74756e616f732e6173736973742e70616972696e672e76310a";
        for (role, own, peer, role_field) in [
            ("host", 1, 2, "04686f7374"),
            ("helper", 2, 1, "0668656c706572"),
        ] {
            let request = pairing(role, peer);
            let bytes = request.signed_bytes(&signer(own).verifying_key());
            assert_eq!(hex(&bytes), [prefix, role_field, fields].concat(), "{role}");

            let signature = request.sign(&signer(own)).unwrap();
            let signature = Signature::try_from(signature.as_slice()).unwrap();
            assert!(signer(own).verifying_key().verify(&bytes, &signature));
        }
    }

    /// ADR 0023, requirement 4.
    #[test]
    fn a_pairing_signature_is_no_binding_or_operation_signature() {
        let own = signer(1);
        let bytes = pairing("host", 2).signed_bytes(&own.verifying_key());
        assert!(!bytes.starts_with(BACK_SIGNATURE_CONTEXT));
        assert!(!BACK_SIGNATURE_CONTEXT.starts_with(b"org.tunaos.assist."));

        // A p2panda header is signed as a CBOR array (major type 4).
        let header: Header<()> = Header::builder().body(b"body").build(&own, ());
        assert_eq!(header.encode()[0] >> 5, 4);
        assert_ne!(bytes[0] >> 5, 4);
    }

    #[test]
    fn bad_pairing_fields_are_refused() {
        let peer = signer(2).verifying_key().to_hex();
        let parse = |role: &str, lengths: [usize; 4], helper: u8, peer: &str| {
            Pairing::parse(
                role,
                &vec![1; lengths[0]],
                &vec![2; lengths[1]],
                &vec![helper; lengths[2]],
                &vec![4; lengths[3]],
                peer,
            )
        };
        let good = [16, 32, 32, 64];
        assert!(parse("host", good, 3, &peer).is_ok());
        for role in ["", "Host", "helper ", "guest"] {
            assert!(parse(role, good, 3, &peer).is_err(), "{role:?}");
        }
        for field in 0..good.len() {
            for length in [0, good[field] - 1, good[field] + 1] {
                let mut lengths = good;
                lengths[field] = length;
                assert!(
                    parse("host", lengths, 3, &peer).is_err(),
                    "{field} {length}"
                );
            }
        }
        for key in ["", "not hex", &peer[2..]] {
            assert!(parse("host", good, 3, key).is_err(), "{key:?}");
        }
        assert!(parse("host", good, 2, &peer).is_err(), "equal endpoints");
        let own = parse("helper", good, 3, &peer).unwrap();
        assert!(own.sign(&signer(2)).is_err(), "our own key as the peer");
    }

    /// A child running the shell `program`, killed on drop. Returns once it has
    /// `exec`ed: a close-on-exec socket end it inherits is closed then.
    struct Waiter(Child);

    impl Waiter {
        fn start(program: &Path) -> Self {
            let (mut exec_done, inherited) = std::os::unix::net::UnixStream::pair().unwrap();
            let child = Command::new(program)
                // Waits in a builtin on the pipe the `Child` holds open.
                .args(["-c", "read _"])
                .stdin(Stdio::piped())
                .spawn()
                .unwrap();
            drop(inherited);
            assert_eq!(exec_done.read(&mut [0u8; 1]).unwrap(), 0);
            Self(child)
        }
    }

    impl Drop for Waiter {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn credentials(pid: u32, pinned: Option<u32>) -> zbus::fdo::ConnectionCredentials {
        let credentials = zbus::fdo::ConnectionCredentials::default().set_process_id(pid);
        let Some(pinned) = pinned else {
            return credentials;
        };
        let pinned = rustix::process::Pid::from_raw(pinned as i32).unwrap();
        let descriptor =
            rustix::process::pidfd_open(pinned, rustix::process::PidfdFlags::empty()).unwrap();
        credentials.set_process_fd(descriptor.into())
    }

    #[test]
    fn only_the_unwritable_executable_of_the_required_owner_is_admitted() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("tuna-assisted");
        // Copied by another process, so no thread of this one holds the
        // file open for writing when it is executed (ETXTBSY).
        assert!(Command::new("cp")
            // A shell, not `sleep`: a multicall coreutils (uutils) picks
            // its program by file name, which a renamed copy gets wrong.
            .args(["--", "/bin/sh"])
            .arg(&path)
            .status()
            .unwrap()
            .success());
        let mode = |mode| {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        mode(0o755);
        let owner = std::fs::metadata(&path).unwrap().uid();
        let child = Waiter::start(&path);
        let pid = child.0.id();
        let policy = CallerPolicy::new(vec![path.clone()], owner);
        for pinned in [None, Some(pid)] {
            assert!(policy.runs_admitted(&credentials(pid, pinned)));
        }

        // A pin of another process, or another executable.
        let other = Waiter::start(Path::new("/bin/sh"));
        assert!(!policy.runs_admitted(&credentials(pid, Some(other.0.id()))));
        assert!(!policy.runs_admitted(&credentials(other.0.id(), None)));
        assert!(!policy.runs_admitted(&zbus::fdo::ConnectionCredentials::default()));
        // Another owner, as a user's copy is to the installed policy.
        let foreign = CallerPolicy::new(vec![path.clone()], owner.wrapping_add(1));
        assert!(!foreign.runs_admitted(&credentials(pid, Some(pid))));
        // Writable by the group or by others.
        for writable in [0o775, 0o757] {
            mode(writable);
            assert!(
                !policy.runs_admitted(&credentials(pid, Some(pid))),
                "{writable:o}"
            );
        }
        mode(0o755);
        assert!(policy.runs_admitted(&credentials(pid, Some(pid))));
    }

    /// A caller in its own mount namespace can put any file at the admitted
    /// path: `/proc/<pid>/exe` then names that path, but leads to a file
    /// that is not the one we find there.
    #[test]
    fn another_file_named_by_the_admitted_path_is_refused() {
        let directory = tempfile::tempdir().unwrap();
        let [admitted, other] = ["tuna-assisted", "other"].map(|name| {
            let path = directory.path().join(name);
            std::fs::write(&path, name).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path.canonicalize().unwrap()
        });
        let metadata = |path: &Path| std::fs::metadata(path).unwrap();
        let policy = CallerPolicy::new(vec![admitted.clone()], metadata(&admitted).uid());
        assert!(policy.admits_file(&admitted, &metadata(&admitted)));
        assert!(!policy.admits_file(&admitted, &metadata(&other)));
    }

    #[test]
    fn the_shipped_policy_is_the_root_owned_installed_assist_service() {
        assert_eq!(
            CallerPolicy::installed(),
            CallerPolicy::new(vec![PathBuf::from("/usr/bin/tuna-assisted")], 0)
        );
    }
}
