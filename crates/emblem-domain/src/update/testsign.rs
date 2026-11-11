//! `TestSigner` for the domain's own tests: a throwaway minisign keypair made in memory (R3: no key
//! in the repo; the private half is never written, printed or logged, and `Debug` shows the public
//! key only). The same helper lives in `emblem-testkit` for the crates above the domain; it is
//! repeated here so the domain's test build does not depend on them.

use std::io::Cursor;

use minisign::{KeyPair, PError, SecretKey, sign};

pub(crate) struct TestSigner {
    public: String,
    secret: SecretKey,
}

impl std::fmt::Debug for TestSigner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TestSigner")
            .field("public", &self.public)
            .finish_non_exhaustive()
    }
}

impl TestSigner {
    pub(crate) fn generate() -> Result<TestSigner, PError> {
        let pair = KeyPair::generate_unencrypted_keypair()?;
        Ok(TestSigner {
            public: pair.pk.to_base64(),
            secret: pair.sk,
        })
    }

    pub(crate) fn public_key(&self) -> &str {
        &self.public
    }

    pub(crate) fn sign(&self, data: &[u8]) -> Result<String, PError> {
        self.sign_reader(Cursor::new(data))
    }

    pub(crate) fn sign_reader(&self, reader: impl std::io::Read) -> Result<String, PError> {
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
