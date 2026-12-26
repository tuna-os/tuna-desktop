//! NetworkManager secret fields, VPN external-UI protocol and libsecret storage.
//! Behaviors follow GNOME Shell 51's networkAgent.js and ShellNetworkAgent.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::Path;

use crate::network_agent::WifiSecret;
use crate::Secret;
use gio::prelude::*;
use zeroize::Zeroizing;

#[derive(Debug)]
pub struct Field {
    pub key: Option<String>,
    pub label: String,
    pub value: Secret,
    pub password: bool,
    pub validator: Option<WifiSecret>,
}
impl Field {
    pub fn valid(&self, value: &str) -> bool {
        takes(
            self.key.is_some(),
            self.key.as_deref() == Some("pin"),
            self.validator.as_ref(),
            value,
        )
    }
}
/// Whether `value` can answer a field: a mobile PIN is 4 to 8 digits, a field the user cannot
/// edit takes anything, and the rest follow their validator, or else must not be empty.
pub fn takes(editable: bool, pin: bool, validator: Option<&WifiSecret>, value: &str) -> bool {
    if pin {
        return (4..=8).contains(&value.len()) && value.bytes().all(|c| c.is_ascii_digit());
    }
    !editable || validator.map_or(!value.is_empty(), |v| v.valid(value))
}
pub fn section(connection: &glib::Variant, name: &str) -> Option<glib::VariantDict> {
    connection.iter().find_map(|e| {
        (e.child_value(0).str() == Some(name))
            .then(|| glib::VariantDict::new(Some(&e.child_value(1))))
    })
}
pub fn text(dict: Option<&glib::VariantDict>, key: &str) -> String {
    dict.and_then(|s| s.lookup_value(key, None))
        .and_then(|v| v.get::<String>())
        .unwrap_or_default()
}
pub fn number(dict: Option<&glib::VariantDict>, key: &str) -> u32 {
    dict.and_then(|s| s.lookup_value(key, None))
        .and_then(|v| v.get::<u32>())
        .unwrap_or_default()
}
/// The string dictionary `key` of a VPN setting, its values wrapped at once.
pub fn secret_map(dict: &glib::VariantDict, key: &str) -> BTreeMap<String, Secret> {
    dict.lookup_value(key, None)
        .and_then(|v| v.get::<BTreeMap<String, String>>())
        .unwrap_or_default()
        .into_iter()
        .map(|(key, value)| (key, Secret::new(value)))
        .collect()
}
fn field(
    dict: Option<&glib::VariantDict>,
    key: &str,
    label: &str,
    password: bool,
    editable: bool,
) -> Field {
    Field {
        key: editable.then(|| key.to_owned()),
        label: label.to_owned(),
        value: Secret::new(text(dict, key)),
        password,
        validator: None,
    }
}
pub fn fields(connection: &glib::Variant, setting: &str, hints: &[String]) -> Option<Vec<Field>> {
    let dict = section(connection, setting);
    let dict = dict.as_ref();
    match setting {
        "802-11-wireless-security" => {
            let secret = WifiSecret::for_key_mgmt(
                &text(dict, "key-mgmt"),
                number(dict, "wep-tx-keyidx"),
                number(dict, "wep-key-type"),
            )?;
            Some(vec![Field {
                key: Some(secret.key()),
                label: secret.label().to_owned(),
                value: Secret::new(text(dict, &secret.key())),
                password: true,
                validator: Some(secret),
            }])
        }
        "802-1x" => {
            let choices = [
                ("identity", "Username", false),
                ("password", "Password", true),
                ("private-key-password", "Private key password", true),
                (
                    "phase2-private-key-password",
                    "Phase 2 private key password",
                    true,
                ),
            ];
            if !hints.is_empty() {
                let requested: Vec<_> = choices
                    .iter()
                    .filter(|(key, _, _)| hints.iter().any(|h| h == key))
                    .map(|(key, label, password)| field(dict, key, label, *password, true))
                    .collect();
                return (!requested.is_empty()).then_some(requested);
            }
            let eap = dict
                .and_then(|s| s.lookup_value("eap", None))
                .and_then(|v| v.get::<Vec<String>>())
                .unwrap_or_default();
            let key = match eap.first().map(String::as_str) {
                Some("tls") => "private-key-password",
                Some("md5" | "leap" | "ttls" | "peap" | "fast") => "password",
                _ => return None,
            };
            Some(vec![
                field(
                    dict,
                    "identity",
                    if key == "password" {
                        "Username"
                    } else {
                        "Identity"
                    },
                    false,
                    false,
                ),
                field(
                    dict,
                    key,
                    if key == "password" {
                        "Password"
                    } else {
                        "Private key password"
                    },
                    true,
                    true,
                ),
            ])
        }
        "gsm" => Some(vec![field(
            dict,
            if hints.iter().any(|h| h == "pin") {
                "pin"
            } else {
                "password"
            },
            if hints.iter().any(|h| h == "pin") {
                "PIN"
            } else {
                "Password"
            },
            true,
            true,
        )]),
        _ => None,
    }
}

const HELPER_OUTPUT_LIMIT: usize = 1024 * 1024;
/// Append without letting `Vec` reallocate, which would free an unwiped copy.
fn append_wiped(buffer: &mut Zeroizing<Vec<u8>>, bytes: &[u8]) {
    let needed = buffer.len() + bytes.len();
    if needed > buffer.capacity() {
        let mut grown = Zeroizing::new(Vec::with_capacity(needed.max(buffer.capacity() * 2)));
        grown.extend_from_slice(buffer);
        *buffer = grown;
    }
    buffer.extend_from_slice(bytes);
}
async fn read_bounded(
    process: gio::Subprocess,
    stream: gio::InputStream,
) -> Result<Secret, String> {
    let mut output = Zeroizing::new(Vec::new());
    loop {
        let bytes = match stream
            .read_bytes_future(4096, glib::Priority::DEFAULT)
            .await
        {
            Ok(bytes) => bytes,
            Err(_) => {
                process.force_exit();
                return Err("secret helper failed".into());
            }
        };
        if bytes.is_empty() {
            break;
        }
        if output.len() + bytes.len() > HELPER_OUTPUT_LIMIT {
            process.force_exit();
            return Err("secret helper output is too large".into());
        }
        append_wiped(&mut output, bytes.as_ref());
    }
    String::from_utf8(std::mem::take(&mut *output))
        .map(Secret::new)
        .map_err(|error| {
            // The error owns the bytes; wipe them too.
            drop(Zeroizing::new(error.into_bytes()));
            "secret helper output is not UTF-8".into()
        })
}

/// Secret values travel through stdin/stdout, never process arguments or logs.
async fn tool(args: &[String], input: Option<Secret>, missing_ok: bool) -> Result<Secret, String> {
    let argv: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
    let launcher = gio::SubprocessLauncher::new(
        gio::SubprocessFlags::STDIN_PIPE
            | gio::SubprocessFlags::STDOUT_PIPE
            | gio::SubprocessFlags::STDERR_PIPE,
    );
    let parent = std::process::id() as libc::pid_t;
    // Only async-signal-safe syscalls between fork and exec.
    launcher.set_child_setup(move || unsafe {
        if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) != 0
            || libc::getppid() != parent
        {
            libc::_exit(127);
        }
    });
    let process = launcher
        .spawn(&argv)
        .map_err(|_| "secret helper is unavailable".to_owned())?;
    let timed = process.clone();
    let timer = glib::timeout_add_local_once(std::time::Duration::from_secs(30), move || {
        timed.force_exit()
    });
    // Drain both pipes concurrently, with fixed bounds even for a broken plugin.
    // The caller's thread-default context: the shell's default context in
    // production, a fresh context in tests, so the thread-local sources
    // this creates are never left on the shared default context.
    let context = glib::MainContext::ref_thread_default();
    let stdout = context.spawn_local(read_bounded(
        process.clone(),
        process.stdout_pipe().unwrap(),
    ));
    let stderr = context.spawn_local(read_bounded(
        process.clone(),
        process.stderr_pipe().unwrap(),
    ));
    let stdin = process.stdin_pipe().unwrap();
    let write = async {
        let bytes = input.unwrap_or_default().into_inner();
        if bytes.len() > HELPER_OUTPUT_LIMIT {
            return Err("secret helper input is too large".to_owned());
        }
        stdin
            .write_all_future(bytes, glib::Priority::DEFAULT)
            .await
            .map_err(|_| "secret helper failed".to_owned())?;
        stdin
            .close_future(glib::Priority::DEFAULT)
            .await
            .map_err(|_| "secret helper failed".to_owned())
    }
    .await;
    if write.is_err() {
        process.force_exit();
    }
    let out = stdout.await.map_err(|_| "secret helper failed".to_owned());
    let err = stderr.await.map_err(|_| "secret helper failed".to_owned());
    let waited = process.wait_future().await;
    let result = write.and_then(|_| out?).and_then(|out| Ok((out, err??)));
    // A fired one-shot source is already gone; only remove a still-live source.
    // Remove it on every path: a leaked timeout closure is finalized on
    // whichever thread next iterates the context, and a thread-local
    // closure aborts when dropped anywhere but its creating thread.
    if glib::MainContext::ref_thread_default()
        .find_source_by_id(&timer)
        .is_some()
    {
        timer.remove();
    }
    let (out, err) = result?;
    waited.map_err(|_| "secret helper failed".to_owned())?;
    // secret-tool clear exits1 with no stderr when no item matches.
    let absent = missing_ok
        && process.has_exited()
        && process.exit_status() == 1
        && err.expose().trim().is_empty();
    if !process.is_successful() && !absent {
        return Err("secret helper failed".to_owned());
    }
    Ok(out)
}
fn attributes(uuid: &str, setting: &str, key: Option<&str>) -> Vec<String> {
    let mut args = vec![
        "connection-uuid".into(),
        uuid.into(),
        "setting-name".into(),
        setting.into(),
    ];
    if let Some(key) = key {
        args.extend(["setting-key".into(), key.into()]);
    }
    args
}
pub async fn lookup(uuid: &str, setting: &str, key: &str) -> Option<Secret> {
    if uuid.is_empty() {
        return None;
    }
    let mut args = vec!["secret-tool".into(), "lookup".into()];
    args.extend(attributes(uuid, setting, Some(key)));
    tool(&args, None, false)
        .await
        .ok()
        .map(|s| {
            let value = s.expose();
            Secret::new(value.strip_suffix('\n').unwrap_or(value).to_owned())
        })
        .filter(|s| !s.expose().is_empty())
}
pub async fn store(
    uuid: &str,
    id: &str,
    setting: &str,
    key: &str,
    value: &Secret,
) -> Result<(), String> {
    if uuid.is_empty() {
        return Err("connection has no UUID".into());
    }
    let mut args = vec![
        "secret-tool".into(),
        "store".into(),
        format!("--label=Network secret for {id}/{setting}/{key}"),
    ];
    args.extend(attributes(uuid, setting, Some(key)));
    let input = Secret::new(value.expose().to_owned());
    tool(&args, Some(input), false).await.map(|_| ())
}
pub async fn delete(uuid: &str, setting: &str) -> Result<(), String> {
    if uuid.is_empty() {
        return Err("connection has no UUID".into());
    }
    let mut args = vec!["secret-tool".into(), "clear".into()];
    args.extend(attributes(uuid, setting, None));
    tool(&args, None, true).await.map(|_| ())
}
/// Only AGENT_OWNED (1), never system-owned, NOT_SAVED or NOT_REQUIRED.
pub fn agent_owned(connection: &glib::Variant, setting: &str, key: &str) -> bool {
    let Some(dict) = section(connection, setting) else {
        return false;
    };
    if setting == "vpn" {
        let data = dict
            .lookup_value("data", None)
            .and_then(|v| v.get::<BTreeMap<String, String>>())
            .unwrap_or_default();
        data.get(&format!("{key}-flags")).is_some_and(|v| v == "1")
    } else {
        number(Some(&dict), &format!("{key}-flags")) == 1
    }
}

pub struct VpnPrompt {
    pub title: String,
    pub message: String,
    pub fields: Vec<Field>,
    pub values: BTreeMap<String, Secret>,
}
fn plugin(service: &str) -> Option<(String, bool)> {
    let mut dirs = vec![
        "/usr/lib/NetworkManager/VPN".to_owned(),
        "/usr/lib64/NetworkManager/VPN".to_owned(),
        "/usr/lib/x86_64-linux-gnu/NetworkManager/VPN".to_owned(),
        "/etc/NetworkManager/VPN".to_owned(),
    ];
    if std::env::var_os("TUNA_NM_VPN_PROOF").is_some() {
        if let Ok(dir) = std::env::var("TUNA_NM_VPN_PLUGIN_DIR") {
            dirs.insert(0, dir);
        }
    }
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry.path().extension().and_then(|s| s.to_str()) != Some("name") {
                continue;
            }
            let key = glib::KeyFile::new();
            if key
                .load_from_file(entry.path(), glib::KeyFileFlags::NONE)
                .is_err()
            {
                continue;
            }
            if key.string("VPN Connection", "service").ok().as_deref() != Some(service) {
                continue;
            }
            if !key
                .boolean("GNOME", "supports-external-ui-mode")
                .unwrap_or(false)
            {
                continue;
            }
            let Ok(helper) = key.string("GNOME", "auth-dialog") else {
                continue;
            };
            if Path::new(helper.as_str()).is_absolute() {
                return Some((
                    helper.to_string(),
                    key.boolean("GNOME", "supports-hints").unwrap_or(false),
                ));
            }
        }
    }
    None
}
pub fn parse_vpn(output: &str) -> Result<VpnPrompt, String> {
    let key = glib::KeyFile::new();
    key.load_from_data(output, glib::KeyFileFlags::NONE)
        .map_err(|_| "invalid VPN prompt".to_owned())?;
    if key.integer("VPN Plugin UI", "Version").ok() != Some(2) {
        return Err("unsupported VPN prompt version".into());
    }
    let mut prompt = VpnPrompt {
        title: key
            .string("VPN Plugin UI", "Title")
            .map_err(|_| "missing VPN title")?
            .to_string(),
        message: key
            .string("VPN Plugin UI", "Description")
            .map_err(|_| "missing VPN description")?
            .to_string(),
        fields: vec![],
        values: BTreeMap::new(),
    };
    for group in key.groups().iter() {
        if group.as_str() == "VPN Plugin UI" {
            continue;
        }
        let value = Secret::new(
            key.string(group, "Value")
                .map_err(|_| "missing VPN field value")?
                .to_string(),
        );
        if key
            .boolean(group, "ShouldAsk")
            .map_err(|_| "missing VPN field policy")?
        {
            prompt.fields.push(Field {
                key: Some(group.to_string()),
                label: key
                    .string(group, "Label")
                    .map_err(|_| "missing VPN field label")?
                    .to_string(),
                value,
                password: key
                    .boolean(group, "IsSecret")
                    .map_err(|_| "missing VPN secret policy")?,
                validator: None,
            });
        } else if !value.expose().is_empty() {
            prompt.values.insert(group.to_string(), value);
        }
    }
    Ok(prompt)
}
/// What the VPN helper reads on stdin.
fn vpn_input(dict: &glib::VariantDict) -> Result<Secret, String> {
    let sections =
        [("data", "DATA"), ("secrets", "SECRET")].map(|(name, p)| (p, secret_map(dict, name)));
    let mut parts = vec![];
    for (prefix, items) in &sections {
        for (key, value) in items {
            let value = value.expose();
            if key.contains(['\n', '\r']) || value.contains(['\n', '\r']) {
                return Err("VPN helper cannot encode multiline values".into());
            }
            parts.extend([prefix, "_KEY=", key, "\n", prefix, "_VAL=", value, "\n\n"]);
        }
    }
    parts.push("DONE\n\n");
    // One exact allocation, so that growing leaves no unwiped copy behind.
    Ok(Secret::new(parts.concat()))
}
pub async fn vpn(
    connection: &glib::Variant,
    hints: &[String],
    flags: u32,
) -> Result<VpnPrompt, String> {
    let dict = section(connection, "vpn").ok_or("missing VPN setting")?;
    let service = text(Some(&dict), "service-type");
    let (helper, supports_hints) =
        plugin(&service).ok_or("VPN plugin has no external-UI authentication helper")?;
    let conn = section(connection, "connection");
    let mut args = vec![
        helper,
        "-u".into(),
        text(conn.as_ref(), "uuid"),
        "-n".into(),
        text(conn.as_ref(), "id"),
        "-s".into(),
        service,
        "--external-ui-mode".into(),
    ];
    if flags & 1 != 0 {
        args.push("-i".into());
    }
    if flags & 2 != 0 {
        args.push("-r".into());
    }
    if supports_hints {
        for hint in hints {
            args.extend(["-t".into(), hint.clone()]);
        }
    }
    let input = vpn_input(&dict)?;
    let output = tool(&args, Some(input), false).await?;
    if output.expose().is_empty() {
        return Ok(VpnPrompt {
            title: String::new(),
            message: String::new(),
            fields: vec![],
            values: BTreeMap::new(),
        });
    }
    parse_vpn(output.expose())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn helper_output_is_bounded_and_the_process_is_reaped() {
        // Each dispatch test runs on its own context, so the thread-local
        // closures it creates are finalized on this thread, never on
        // another test's block_on. The guard still excludes the other
        // dispatch-guard holders first.
        let _dispatch = crate::test_dispatch_guard();
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                context.block_on(async {
                    let result = tool(
                        &["sh".into(), "-c".into(), "head -c 1048577 /dev/zero".into()],
                        None,
                        false,
                    )
                    .await;
                    assert_eq!(result.unwrap_err(), "secret helper output is too large");
                    assert_eq!(
                        tool(
                            &["sh".into(), "-c".into(), "printf valid".into()],
                            None,
                            false
                        )
                        .await
                        .unwrap()
                        .expose(),
                        "valid"
                    );
                });
            })
            .unwrap();
    }

    #[test]
    fn enterprise_fields_respect_hints_and_secret_ownership() {
        use std::collections::HashMap;
        let connection = HashMap::from([(
            "802-1x".to_owned(),
            HashMap::from([
                ("identity".to_owned(), "alice".to_variant()),
                ("eap".to_owned(), vec!["peap".to_owned()].to_variant()),
                ("password-flags".to_owned(), 1u32.to_variant()),
            ]),
        )])
        .to_variant();
        let standard = fields(&connection, "802-1x", &[]).unwrap();
        assert_eq!(standard[0].key, None);
        assert_eq!(standard[0].value.expose(), "alice");
        assert_eq!(standard[1].key.as_deref(), Some("password"));
        let hinted = fields(
            &connection,
            "802-1x",
            &["identity".into(), "private-key-password".into()],
        )
        .unwrap();
        assert_eq!(hinted[0].key.as_deref(), Some("identity"));
        assert_eq!(hinted[1].key.as_deref(), Some("private-key-password"));
        assert!(agent_owned(&connection, "802-1x", "password"));
        assert!(!agent_owned(&connection, "802-1x", "identity"));
        let pin = Field {
            key: Some("pin".into()),
            label: "PIN".into(),
            value: Secret::default(),
            password: true,
            validator: None,
        };
        assert!(pin.valid("1234"));
        assert!(!pin.valid("123"));
        assert!(!pin.valid("abcd"));
    }

    #[test]
    fn vpn_prompt_keeps_supplied_values_and_requests_typed_fields() {
        let prompt = parse_vpn("[VPN Plugin UI]\nVersion=2\nTitle=VPN authentication\nDescription=Connect to office\n[password]\nValue=\nShouldAsk=true\nLabel=Password\nIsSecret=true\n[username]\nValue=alice\nShouldAsk=false\n").unwrap();
        assert_eq!(prompt.fields.len(), 1);
        assert_eq!(prompt.fields[0].key.as_deref(), Some("password"));
        assert!(prompt.fields[0].password);
        assert_eq!(
            prompt.values.get("username").map(Secret::expose),
            Some("alice")
        );
        assert!(parse_vpn("[VPN Plugin UI]\nVersion=1\n").is_err());
    }

    #[test]
    fn debug_output_never_contains_a_secret() {
        let prompt = parse_vpn("[VPN Plugin UI]\nVersion=2\nTitle=VPN\nDescription=Connect\n[password]\nValue=hunter2-stored\nShouldAsk=true\nLabel=Password\nIsSecret=true\n").unwrap();
        let printed = format!("{:?}", prompt.fields[0]);
        assert!(printed.contains("Password"));
        assert!(!printed.contains("hunter2-stored"));
        let secret = Secret::new("hunter2-stored".into());
        assert_eq!(format!("{secret:?}"), "Secret(<redacted>)");
    }

    #[test]
    fn a_field_value_is_taken_once() {
        let mut prompt = parse_vpn("[VPN Plugin UI]\nVersion=2\nTitle=VPN\nDescription=Connect\n[password]\nValue=stored\nShouldAsk=true\nLabel=Password\nIsSecret=true\n[gateway]\nValue=office\nShouldAsk=false\n").unwrap();
        assert_eq!(prompt.values["gateway"].expose(), "office");
        let field = &mut prompt.fields[0];
        assert_eq!(std::mem::take(&mut field.value).expose(), "stored");
        assert_eq!(field.value.expose(), "");
        assert_eq!(std::mem::take(&mut field.value).expose(), "");
    }

    #[test]
    fn vpn_helper_input_lists_data_then_secrets() {
        let map = |key: &str, value: &str| {
            BTreeMap::from([(key.to_owned(), value.to_owned())]).to_variant()
        };
        let dict = glib::VariantDict::new(None);
        dict.insert_value("data", &map("gateway", "office"));
        dict.insert_value("secrets", &map("password", "stored"));
        assert_eq!(
            vpn_input(&dict).unwrap().expose(),
            "DATA_KEY=gateway\nDATA_VAL=office\n\nSECRET_KEY=password\nSECRET_VAL=stored\n\nDONE\n\n"
        );
        dict.insert_value("secrets", &map("password", "two\nlines"));
        assert!(vpn_input(&dict).is_err());
    }

    #[test]
    fn helper_input_travels_through_stdin_unchanged() {
        let _dispatch = crate::test_dispatch_guard();
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                context.block_on(async {
                    // Longer than one read, so the output buffer grows too.
                    let value = "p\u{e4}ss ".repeat(2000);
                    let echoed = tool(&["cat".into()], Some(Secret::new(value.clone())), false)
                        .await
                        .unwrap();
                    assert_eq!(echoed.expose(), value);
                    let binary = ["sh".into(), "-c".into(), "printf '\\377'".into()];
                    assert_eq!(
                        tool(&binary, None, false).await.unwrap_err(),
                        "secret helper output is not UTF-8"
                    );
                });
            })
            .unwrap();
    }

    #[test]
    fn a_failed_helper_leaves_no_source_for_another_thread() {
        // The timeout source used to stay attached on the error path, and
        // its thread-local closure aborted the suite when another thread
        // finalized it. Drop the context on another thread: any leaked
        // thread-local source fails here instead of in an unrelated test.
        let _dispatch = crate::test_dispatch_guard();
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                context.block_on(async {
                    let binary = ["sh".into(), "-c".into(), "printf '\\377'".into()];
                    assert_eq!(
                        tool(&binary, None, false).await.unwrap_err(),
                        "secret helper output is not UTF-8"
                    );
                });
            })
            .unwrap();
        std::thread::scope(|scope| {
            scope.spawn(move || drop(context)).join().unwrap();
        });
    }

    #[test]
    fn helper_output_survives_buffer_growth() {
        let mut buffer = Zeroizing::new(Vec::new());
        for chunk in ["ab", "cdefg", "h"] {
            append_wiped(&mut buffer, chunk.as_bytes());
        }
        assert_eq!(buffer.as_slice(), b"abcdefgh");
    }
}
