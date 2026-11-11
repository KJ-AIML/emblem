//! Where Emblem looks for updates, and the key that signs them (F15, R2, R3). Two constants, and
//! they are the OWNER's: nothing here can be set at run time (no environment variable, no flag, no
//! setting changes either of them), so the one address Emblem asks and the one key it trusts are
//! the ones compiled in.
//!
//! **Both are empty in this build, and empty means updates are off:** no timer is scheduled, no
//! request is made, no thread is started, and Settings says "Updates are not set up in this
//! build." Nothing about updating runs until the owner fills both (`docs/emblem/updates.md` is the
//! runbook).
//!
//! The private half of the key never enters the repo (R3): only the public line goes below.

/// The address of the update feed, `appcast.json`: an `https` URL on the host that serves updates,
/// with no user name, query or fragment (for example `https://updates.example.com/emblem/appcast.json`).
/// Its signature is the same address with `.minisig` added. Every archive the feed names must be on
/// this host (R2: `Purpose::Update`, https only, the feed's host only).
///
/// **How the owner fills it:** replace the empty string with the address the feed is uploaded to
/// (runbook step 2), then rebuild (`cargo xtask bundle`). Empty: updates are off.
pub const FEED_URL: &str = "";

/// The public key that signs the feed and every archive: the second line of the `.pub` file that
/// `minisign -G` writes (it starts with `RWQ`), one line of base64, nothing else.
///
/// **How the owner fills it:** run `minisign -G` once, keep the secret key off this machine's repo
/// (a password manager or an offline disk), and paste the public line here (runbook step 1), then
/// rebuild. Empty: updates are off. A key that is not a minisign public key leaves updates off too
/// and is logged at launch, never guessed at.
pub const UPDATE_KEY: &str = "";

#[cfg(test)]
mod tests {
    use super::*;

    /// The shipped build has no feed and no key, so updates are off until the owner fills them
    /// (R6). If this fails because the owner filled the constants, update the test with them.
    #[test]
    fn this_build_ships_updates_off() {
        assert_eq!(FEED_URL, "");
        assert_eq!(UPDATE_KEY, "");
    }

    /// The constants hold no secret: a minisign secret key file starts with this comment and the
    /// public one never does (R3).
    #[test]
    fn the_constants_are_never_a_secret_key() {
        for text in [FEED_URL, UPDATE_KEY] {
            assert!(!text.contains("secret key"));
            assert!(!text.contains('\n'));
            assert!(text.len() < 200);
        }
    }
}
