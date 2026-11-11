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

/// The text of a minisign secret key FILE (what `minisign -G` writes for the key, comment line and
/// all) of a fresh throwaway key made in memory, for one purpose: the positive control of the repo
/// scan that must find such a file (R3). It is never written to disk or printed, it belongs to no
/// signer, and the key it holds is used for nothing.
pub fn secret_key_file_text_for_scan_control() -> Result<String, PError> {
    let pair = KeyPair::generate_unencrypted_keypair()?;
    Ok(pair.sk.to_box(None)?.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scan_control_is_a_secret_key_file_with_a_comment_line_and_a_key_line() {
        let text = secret_key_file_text_for_scan_control().unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "a comment line and one key line");
        // (Written so that no line of this file holds both halves of what the repo scan looks for.)
        let comment = "untrusted comment:";
        let ending = "secret key";
        assert!(lines[0].starts_with(comment) && lines[0].ends_with(ending));
        // The key line of an unencrypted key (the repo scan looks for this prefix by data).
        let key_start = ["RWQA", "AEIy"].concat();
        assert!(lines[1].starts_with(&key_start), "{}", &lines[1][..8]);
    }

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
