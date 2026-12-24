use std::future::Future;

use p2panda_core::{Signature, VerifyingKey};
use tuna_assist::SigningRequest;

/// Whoever holds this person's p2panda identity key. In the service that is
/// `tuna-identityd` (step 3b); this crate never sees the key.
pub trait IdentitySigner: Send + Sync {
    /// The public identity key.
    fn identity(&self) -> VerifyingKey;

    /// Signs [`request.signed_bytes(&self.identity())`](SigningRequest::signed_bytes).
    fn sign(
        &self,
        request: &SigningRequest,
    ) -> impl Future<Output = Result<Signature, SignError>> + Send;
}

/// No signature was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignError;
