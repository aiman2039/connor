/// Failure of a provider-token operation. Bodies from the provider are not included.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum CredentialsError {
    #[error("randomness failed")]
    Randomness,
    #[error("device provider rate limited")]
    RateLimited,
    /// The provider could not be reached or returned a non-success status.
    #[error("device provider unavailable")]
    Unavailable,
    /// A required field was missing from a device response.
    #[error("device response incomplete")]
    Incomplete,
    /// A device or token JSON body could not be read.
    #[error("device response invalid")]
    Invalid,
    #[error("missing poll token")]
    MissingPollToken,
    #[error("device token missing")]
    MissingToken,
    /// The provider rejected the grant. The caller must drop the credential.
    #[error("reconnection required")]
    Reconnect,
}
