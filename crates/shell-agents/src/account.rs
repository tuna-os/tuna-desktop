//! The account behind a uid, as the dialogs and the lock screen name it.

/// (login name, GECOS) of `uid`, read with the reentrant `getpwuid_r`:
/// `getpwuid` shares one static record per process, which a lookup on
/// another thread rewrites while it is read.
pub fn account(uid: libc::uid_t) -> Option<(String, String)> {
    let mut stack = [0u8; 4096];
    match account_into(uid, &mut stack) {
        Err(libc::ERANGE) => account_into(uid, &mut vec![0u8; 1 << 16]).ok().flatten(),
        result => result.ok().flatten(),
    }
}

/// `getpwuid_r` for `uid` into `buffer`; `Err(ERANGE)` when it is too small.
fn account_into(
    uid: libc::uid_t,
    buffer: &mut [u8],
) -> Result<Option<(String, String)>, libc::c_int> {
    // SAFETY: getpwuid_r writes only `record`, `buffer` (its length passed)
    // and `found`; the record's strings point into `buffer`, read before it
    // is reused.
    unsafe {
        let mut record: libc::passwd = std::mem::zeroed();
        let mut found: *mut libc::passwd = std::ptr::null_mut();
        let code = libc::getpwuid_r(
            uid,
            &mut record,
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut found,
        );
        if code != 0 {
            return Err(code);
        }
        if found.is_null() {
            return Ok(None);
        }
        let text = |field: *const libc::c_char| {
            if field.is_null() {
                String::new()
            } else {
                std::ffi::CStr::from_ptr(field)
                    .to_string_lossy()
                    .into_owned()
            }
        };
        Ok(Some((text(record.pw_name), text(record.pw_gecos))))
    }
}

/// GECOS's first field when it has one, else the login name.
pub fn display_name(gecos: &str, login: &str) -> String {
    match gecos.split(',').next().map(str::trim) {
        Some(name) if !name.is_empty() => name.to_owned(),
        _ => login.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The unlock prompt's and polkit dialog's account names are read
    /// reentrantly: another thread's `getpwuid` never changes them.
    #[test]
    fn accounts_survive_concurrent_passwd_lookups() {
        // SAFETY: getuid has no preconditions.
        let uid = unsafe { libc::getuid() };
        let own = account(uid).expect("kernel session account");
        let other = if uid == 0 { 65534 } else { 0 };
        let stop = std::sync::atomic::AtomicBool::new(false);
        let wrong: usize = std::thread::scope(|scope| {
            scope.spawn(|| {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    // SAFETY: the returned record is never read.
                    unsafe { libc::getpwuid(other) };
                }
            });
            let readers: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        (0..25_000)
                            .filter(|_| account(uid).as_ref() != Some(&own))
                            .count()
                    })
                })
                .collect();
            let wrong = readers.into_iter().map(|r| r.join().unwrap()).sum();
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            wrong
        });
        assert_eq!(wrong, 0);
    }

    #[test]
    fn display_name_is_gecos_first_field_else_login() {
        assert_eq!(display_name("Ada Lovelace,,,", "ada"), "Ada Lovelace");
        assert_eq!(display_name("", "ada"), "ada");
        assert_eq!(display_name(",,,", "ada"), "ada");
    }
}
