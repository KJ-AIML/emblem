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
//!
//! The consistency of the two constants is checked by the app's test
//! `the_blueprints_constants_are_both_empty_or_both_usable` (`cargo test -p emblem`): both empty, or
//! both filled and usable (an `https` feed, a key that decodes). Run it after filling them.

/// The address of the update feed, `appcast.json`: an `https` URL on the host that serves updates,
/// with no user name, query or fragment (for example `https://updates.example.com/emblem/appcast.json`).
/// Its signature is the same address with `.minisig` added. Every archive the feed names must be on
/// this host (R2: `Purpose::Update`, https only, the feed's host only; a request may only be
/// redirected to `UPDATE_ASSET_HOSTS`, ADR-008). For GitHub Releases it is
/// `https://github.com/KJ-AIML/emblem/releases/latest/download/appcast.json`.
///
/// **How the owner fills it:** replace the empty string with the address the feed is uploaded to
/// (runbook step 2), then rebuild (`cargo xtask bundle`). Empty: updates are off.
pub const FEED_URL: &str =
    "https://github.com/KJ-AIML/emblem/releases/latest/download/appcast.json";

/// The Windows update feed, `appcast-win.json`: same host, same JSON shape, and the same minisign
/// key (`UPDATE_KEY`), pointing at the Windows portable zip (`Emblem-X-win-x64.zip`). Keeping the
/// Windows feed separate leaves every installed Mac copy's `appcast.json` untouched.
pub const FEED_URL_WINDOWS: &str =
    "https://github.com/KJ-AIML/emblem/releases/latest/download/appcast-win.json";

/// The update feed address for the current operating system.
pub const fn feed_url() -> &'static str {
    if cfg!(windows) {
        FEED_URL_WINDOWS
    } else {
        FEED_URL
    }
}

/// The only hosts, besides the feed's own, that an update request may be REDIRECTED to (ADR-008,
/// R2 widened for `Purpose::Update` only). GitHub Releases answers a release asset on `github.com`
/// with a redirect to its download CDN; these are the CDN's names (today's first, the older two
/// still seen). The rule `emblem-net` applies to them: `https` on port 443 only, no user name or
/// password, no fragment, an EXACT name (never a suffix: `x.githubusercontent.com` and
/// `release-assets.githubusercontent.com.evil.example` are refused), at most
/// `emblem_net::MAX_REDIRECTS` hops, no loop. The feed URL and every zip URL in the feed stay on the
/// feed's own host; only the hop may leave it. What is downloaded is trusted for its signature and
/// its SHA-256 in the signed feed, never for the host it came from.
///
/// **If the feed moves off GitHub**, change this list with `FEED_URL` (empty: no redirect may
/// leave the feed's host).
pub const UPDATE_ASSET_HOSTS: &[&str] = &[
    "release-assets.githubusercontent.com",
    "objects.githubusercontent.com",
    "github-releases.githubusercontent.com",
];

/// The public key that signs the feed and every archive: the second line of the `.pub` file that
/// `minisign -G` writes (it starts with `RWQ`), one line of base64, nothing else.
///
/// **How the owner fills it:** run `minisign -G` once, keep the secret key off this machine's repo
/// (a password manager or an offline disk), and paste the public line here (runbook step 1), then
/// rebuild. Empty: updates are off. A key that is not a minisign public key leaves updates off too
/// and is logged at launch, never guessed at.
pub const UPDATE_KEY: &str = "RWQOtTmh11ayQd7PROMaOFGC89/vVb86Yn37v0jbTwC34nuVhrvK0cmz";

#[cfg(test)]
mod tests {
    use super::*;

    /// The constants hold no secret: a minisign secret key file starts with this comment and the
    /// public one never does (R3).
    #[test]
    fn the_constants_are_never_a_secret_key() {
        for text in [FEED_URL, FEED_URL_WINDOWS, UPDATE_KEY] {
            assert!(!text.contains("secret key"));
            assert!(!text.contains('\n'));
            assert!(text.len() < 200);
        }
    }

    #[test]
    fn feed_url_picks_the_current_platform() {
        assert!(FEED_URL.ends_with("/appcast.json"));
        assert!(FEED_URL_WINDOWS.ends_with("/appcast-win.json"));
        let expected = if cfg!(windows) {
            FEED_URL_WINDOWS
        } else {
            FEED_URL
        };
        assert_eq!(feed_url(), expected);
    }

    /// The redirect allow-list is a short list of exact, lower-case DNS names: no scheme, port,
    /// path, wildcard, IP literal or leading dot (`emblem-net` compares them whole, never as a
    /// suffix), and every one is GitHub's download CDN.
    #[test]
    fn the_asset_hosts_are_exact_names_on_githubs_cdn() {
        assert!(!UPDATE_ASSET_HOSTS.is_empty() && UPDATE_ASSET_HOSTS.len() <= 4);
        for host in UPDATE_ASSET_HOSTS {
            assert!(
                host.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.'),
                "{host}"
            );
            assert!(!host.starts_with('.') && !host.ends_with('.'), "{host}");
            assert!(host.ends_with(".githubusercontent.com"), "{host}");
            assert!(host.split('.').count() == 3, "{host}");
        }
    }
}
