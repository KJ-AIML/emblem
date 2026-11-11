//! `TestSigner`: signs with a throwaway minisign keypair that the test generates in memory (R3).
//!
//! The updater's tests need valid and invalid signatures. No key of any kind is kept in the repo:
//! each `TestSigner::generate()` makes a new keypair (an unencrypted one, so no password), the
//! private half lives only in this value, and it is never written to a file, printed or logged
//! (`Debug` shows the public key only). The signatures are the real minisign format (prehashed,
//! `ED`), made by the `minisign` crate; the verifier under test is `minisign-verify`.

use std::io::{Cursor, Read};

use minisign::{KeyPair, PError, SecretKey, sign};

/// A throwaway signing key. See the module docs.
pub struct TestSigner {
    public: String,
    secret: SecretKey,
}

impl std::fmt::Debug for TestSigner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The private half is never shown.
        f.debug_struct("TestSigner")
            .field("public", &self.public)
            .finish_non_exhaustive()
    }
}

impl TestSigner {
    /// A new keypair (fails only if the system has no randomness).
    pub fn generate() -> Result<TestSigner, PError> {
        let pair = KeyPair::generate_unencrypted_keypair()?;
        Ok(TestSigner {
            public: pair.pk.to_base64(),
            secret: pair.sk,
        })
    }

    /// The public key as the blueprint's `UPDATE_KEY` holds it: the base64 line of a `.pub` file
    /// (`RWQ...`).
    pub fn public_key(&self) -> &str {
        &self.public
    }

    /// The signature file (`.minisig`) text for `data`.
    pub fn sign(&self, data: &[u8]) -> Result<String, PError> {
        self.sign_reader(Cursor::new(data))
    }

    /// The signature file text for what `reader` yields (read in chunks, never held whole).
    pub fn sign_reader(&self, reader: impl Read) -> Result<String, PError> {
        let signature = sign(
            None,
            &self.secret,
            reader,
            Some("timestamp:1\tfile:test"),
            Some("untrusted comment: signature from a throwaway test key"),
        )?;
        Ok(signature.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signer_makes_a_new_key_each_time_and_never_shows_its_secret() {
        let a = TestSigner::generate().unwrap();
        let b = TestSigner::generate().unwrap();
        assert_ne!(a.public_key(), b.public_key());
        assert!(a.public_key().starts_with("RW"), "{}", a.public_key());
        let shown = format!("{a:?}");
        assert!(shown.contains(a.public_key()));
        assert!(!shown.to_lowercase().contains("secret"), "{shown}");
        let sig = a.sign(b"hello").unwrap();
        assert!(sig.starts_with("untrusted comment:"), "{sig}");
        assert_eq!(sig.lines().count(), 4);
    }
}
