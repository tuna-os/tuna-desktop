//! Whether the session's user added a passkey on this computer, which GDM's
//! `gdm-passkey` checks: the lock screen then offers it in Login Options.
//!
//! The compositor sends it when a lock-screen conversation begins and its
//! value changed, and to each shell that connects. Only after
//! `available: true` may the shell send `BeginVerification` with
//! [`AuthService::Passkey`](crate::AuthService::Passkey), which older
//! compositors refuse; SSSD's passkey needs no begin and is offered by web
//! login's conversation as before. Without this feature no such passkey is
//! offered, and the password still unlocks.

use serde::{Deserialize, Serialize};

/// Shipped, so another field is another feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LocalPasskey {
    /// A passkey was added and the service that checks it is installed.
    pub available: bool,
}

impl crate::Feature for LocalPasskey {
    const NAME: &'static str = "local_passkey";

    fn is_valid(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::LocalPasskey;
    use crate::features::{decode, encode, FeatureBody};

    #[test]
    fn a_local_passkey_is_off_unless_said_and_round_trips() {
        assert!(!LocalPasskey::default().available);
        for available in [false, true] {
            let value = LocalPasskey { available };
            let body = encode(&value).unwrap();
            assert_eq!(body, FeatureBody::new(vec![u8::from(available)]));
            assert_eq!(decode::<LocalPasskey>(&body).unwrap(), value);
        }
        assert!(decode::<LocalPasskey>(&FeatureBody::new(vec![2])).is_err());
    }
}
