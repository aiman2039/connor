use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};

use crate::CredentialsError;

/// PKCE verifier and the hash stored for a bearer token.
pub struct Pkce;

impl Pkce {
    /// 64 random bytes, URL-safe base64, no padding.
    ///
    /// # Errors
    ///
    /// Returns [`CredentialsError::Randomness`] when the system RNG fails.
    pub fn verifier() -> Result<String, CredentialsError> {
        let mut bytes = [0_u8; 64];
        getrandom::fill(&mut bytes).map_err(|_| CredentialsError::Randomness)?;
        Ok(URL_SAFE_NO_PAD.encode(bytes))
    }

    /// SHA-256 of `token`, URL-safe base64, no padding. Only this hash is stored.
    #[must_use]
    pub fn hash_token(token: &str) -> String {
        URL_SAFE_NO_PAD.encode(Sha256::digest(token.as_bytes()))
    }

    /// PKCE S256 challenge for a verifier (RFC 7636): URL-safe base64 of the
    /// SHA-256 digest, no padding. This is the value sent to the provider.
    #[must_use]
    pub fn challenge(verifier: &str) -> String {
        URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
    }
}

#[cfg(test)]
mod tests {
    use super::Pkce;

    #[test]
    fn challenge_is_the_sha256_of_the_verifier() {
        // RFC 7636 appendix B example.
        assert_eq!(
            Pkce::challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }
}
