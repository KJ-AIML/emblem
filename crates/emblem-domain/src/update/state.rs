//! The updater's runtime state (never persisted: a staged update is on disk and the next launch
//! finds it), the reasons an update can fail, in the fixed sentences the person is told, and the
//! configuration that says whether updates are on at all.

use emblem_primitives::{ErrorCode, SiteUrl};
use minisign_verify::PublicKey;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::feed::{Offer, Running, Trust, UpdateError};

/// What is said when this copy of Emblem cannot update itself: its folder is not one the person can
/// change. Plain, with what to do.
pub const NOT_WRITABLE_SENTENCE: &str = "Emblem can't update itself here: move it to a folder you can change, such as Applications, or ask an administrator.";

/// Which half of an update failed: looking for one, or fetching and staging it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum UpdateStep {
    Check,
    Download,
}

/// Why an update did not happen. A fixed set: no text from the network or a page ever reaches the
/// person, only the sentence of one of these (`sentence`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum UpdateFailure {
    /// The connection or the server failed (no network, a bad TLS handshake, a status that is not
    /// a success).
    Offline,
    /// The wait ran out.
    Timeout,
    /// R2 refused the address (it is not the feed's host, or not https).
    Denied,
    /// The feed or the archive was larger than its limit.
    TooLarge,
    /// The signature is not Emblem's.
    BadSignature,
    /// The archive does not match the checksum the signed feed names.
    BadHash,
    /// The feed names a build older than the one running.
    Older,
    /// The feed is not readable.
    Malformed,
    /// The archive's address is not on the feed's host, or not https.
    WrongHost,
    /// The archive is signed but is not the update its feed entry describes.
    Mismatch,
    /// The archive is not a package Emblem will unpack.
    Archive,
    /// Emblem could not keep the update on this Mac (the disk, the folder).
    Disk,
    /// An update is being fetched already.
    Busy,
    /// Emblem's own folder cannot be written by this user, or the app itself is not theirs to move (a
    /// standard account in `/Applications`, an app another administrator put there, a copy run from
    /// a quarantined download): an update could never be swapped in, so none is downloaded.
    NotWritable,
    /// This build was tried at a launch before and did not install; `auto_update` does not fetch
    /// it again (the person's Install click does).
    Tried,
    /// Updates are not set up in this build.
    Off,
}

impl UpdateFailure {
    /// Every reason, in the order they are declared.
    pub const ALL: [UpdateFailure; 16] = [
        UpdateFailure::Offline,
        UpdateFailure::Timeout,
        UpdateFailure::Denied,
        UpdateFailure::TooLarge,
        UpdateFailure::BadSignature,
        UpdateFailure::BadHash,
        UpdateFailure::Older,
        UpdateFailure::Malformed,
        UpdateFailure::WrongHost,
        UpdateFailure::Mismatch,
        UpdateFailure::Archive,
        UpdateFailure::Disk,
        UpdateFailure::Busy,
        UpdateFailure::NotWritable,
        UpdateFailure::Tried,
        UpdateFailure::Off,
    ];

    /// The reason whose sentence is exactly `text`: how a window that has only a message finds the
    /// fixed sentence again (it never shows a message it does not know).
    pub fn from_sentence(text: &str) -> Option<UpdateFailure> {
        UpdateFailure::ALL
            .into_iter()
            .find(|f| f.sentence() == text)
    }

    /// The sentence the person reads. Plain, short, fixed.
    pub fn sentence(self) -> &'static str {
        match self {
            UpdateFailure::Offline => "Couldn't reach the update server.",
            UpdateFailure::Timeout => "The update server took too long.",
            UpdateFailure::Denied => "Emblem refused to contact that address.",
            UpdateFailure::TooLarge => "The update was too large and was not used.",
            UpdateFailure::BadSignature => {
                "The update isn't signed by Emblem and was not installed."
            }
            UpdateFailure::BadHash => {
                "The download didn't match its checksum and was not installed."
            }
            UpdateFailure::Older => "That update is older than this version and was not installed.",
            UpdateFailure::Malformed => "The update information wasn't readable.",
            UpdateFailure::WrongHost => {
                "The update points somewhere it shouldn't and was not used."
            }
            UpdateFailure::Mismatch => {
                "The download isn't the update it was said to be and was not installed."
            }
            UpdateFailure::Archive => {
                "The download wasn't a safe update package and was not installed."
            }
            UpdateFailure::Disk => "Emblem couldn't save the update on this computer.",
            UpdateFailure::Busy => "An update is already being fetched.",
            UpdateFailure::NotWritable => NOT_WRITABLE_SENTENCE,
            UpdateFailure::Tried => {
                "That update didn't install last time. Turn off \"Install updates automatically\", \
                 choose Check now, then Install."
            }
            UpdateFailure::Off => "Updates are not set up in this build.",
        }
    }

    /// The error code a command reports it with.
    pub fn code(self) -> ErrorCode {
        match self {
            UpdateFailure::Timeout => ErrorCode::Timeout,
            UpdateFailure::Denied | UpdateFailure::WrongHost => ErrorCode::EgressDenied,
            _ => ErrorCode::Unavailable,
        }
    }
}

impl From<UpdateError> for UpdateFailure {
    fn from(e: UpdateError) -> UpdateFailure {
        match e {
            UpdateError::BadSignature => UpdateFailure::BadSignature,
            UpdateError::BadHash => UpdateFailure::BadHash,
            UpdateError::Older => UpdateFailure::Older,
            UpdateError::Malformed => UpdateFailure::Malformed,
            UpdateError::WrongHost => UpdateFailure::WrongHost,
            UpdateError::TooLarge => UpdateFailure::TooLarge,
            UpdateError::Unreadable => UpdateFailure::Disk,
        }
    }
}

/// Where the updater is. Runtime only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum UpdateState {
    /// Nothing asked yet.
    Idle,
    /// The feed is being fetched.
    Checking,
    /// The feed names the build that is running.
    UpToDate,
    /// A newer build exists but needs a newer macOS than this one: `min_os`, as the feed wrote it.
    NeedsNewerMacOs { min_os: String },
    /// A newer build is ready to install.
    Offer(Box<Offer>),
    /// The archive is being downloaded, verified and staged.
    Downloading { version: String, build: u32 },
    /// The update is staged: the next launch swaps it in.
    Staged { version: String, build: u32 },
    /// The last check or download failed.
    Failed {
        step: UpdateStep,
        why: UpdateFailure,
    },
}

impl UpdateState {
    /// The state as one word, for a command's answer and for tests.
    pub fn word(&self) -> &'static str {
        match self {
            UpdateState::Idle => "idle",
            UpdateState::Checking => "checking",
            UpdateState::UpToDate => "upToDate",
            UpdateState::NeedsNewerMacOs { .. } => "needsNewerMacOs",
            UpdateState::Offer(_) => "offer",
            UpdateState::Downloading { .. } => "downloading",
            UpdateState::Staged { .. } => "staged",
            UpdateState::Failed { .. } => "failed",
        }
    }
}

/// Why a feed address or key cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    #[error("the feed address is not usable")]
    BadFeed,
    #[error("the update key is not a minisign public key")]
    BadKey,
}

/// Updates are on only with a feed address and a key (`UpdateConfig::new`); with either empty
/// there is no config and nothing runs (R6): no timer, no request, no thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateConfig {
    feed: SiteUrl,
    key: String,
    loopback_http: bool,
}

impl UpdateConfig {
    /// `Ok(None)` when `feed` or `key` is empty (updates are off in this build). Otherwise the
    /// feed must be an `https` address with a host and no credentials, query or fragment, and the
    /// key must decode as a minisign public key. `loopback_http` (a test world only; the app never
    /// passes true in a release build) lets the feed be plain `http` on a loopback host.
    pub fn new(
        feed: &str,
        key: &str,
        loopback_http: bool,
    ) -> Result<Option<UpdateConfig>, ConfigError> {
        let (feed, key) = (feed.trim(), key.trim());
        if feed.is_empty() || key.is_empty() {
            return Ok(None);
        }
        PublicKey::from_base64(key).map_err(|_| ConfigError::BadKey)?;
        let url = SiteUrl::parse(feed).map_err(|_| ConfigError::BadFeed)?;
        let host = url.host_str().ok_or(ConfigError::BadFeed)?;
        let scheme_ok = url.scheme() == "https"
            || (loopback_http && url.scheme() == "http" && is_loopback(host));
        if !scheme_ok || url.has_credentials() || host.is_empty() || feed.contains(['?', '#']) {
            return Err(ConfigError::BadFeed);
        }
        Ok(Some(UpdateConfig {
            feed: url,
            key: key.to_owned(),
            loopback_http,
        }))
    }

    /// The feed's address.
    pub fn feed(&self) -> &SiteUrl {
        &self.feed
    }

    /// The public key (the base64 line).
    pub fn key(&self) -> &str {
        &self.key
    }

    /// Whether plain `http` to loopback is accepted (a test world in a debug build).
    pub fn loopback_http(&self) -> bool {
        self.loopback_http
    }

    /// The address of the feed's signature: the feed's address with `.minisig` after it.
    pub fn signature_url(&self) -> Option<SiteUrl> {
        SiteUrl::parse(&format!("{}.minisig", self.feed.as_str())).ok()
    }

    /// What a feed is checked against.
    pub fn trust(&self) -> Trust<'_> {
        Trust {
            key: &self.key,
            feed: &self.feed,
            loopback_http: self.loopback_http,
        }
    }
}

/// Is `host` a loopback name or address?
pub(crate) fn is_loopback(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "[::1]" | "::1")
}

/// The updater's part of the browser state: what is running, whether updates are on, where the
/// check is, and whether a check or a download is in flight. Set up by the app before the engine
/// starts; changed only through `Event::UpdateChanged`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateRuntime {
    /// The running app: its version and build (from its bundle) and the macOS it runs on.
    pub running: Running,
    /// `None`: updates are off in this build (no feed, no key, or not a bundled app).
    pub config: Option<UpdateConfig>,
    pub state: UpdateState,
    /// A check or a download is in flight: another is refused until it ends.
    pub busy: bool,
    /// The daily check's timer is armed (`update.start`): it is never armed twice.
    pub scheduled: bool,
    /// An update could be swapped in here: the folder the app is in, and the app itself, are ones the
    /// person can write to.
    /// The app decides it at launch (`false` for a standard account in `/Applications`, a translocated
    /// copy). When `false` a check may still show that a newer version exists, but nothing is
    /// downloaded, `update.install` is refused with `UpdateFailure::NotWritable`'s sentence, and
    /// Settings shows no Install button. `true` by default.
    pub apply_here: bool,
}

impl Default for UpdateRuntime {
    fn default() -> UpdateRuntime {
        UpdateRuntime {
            running: Running {
                version: String::new(),
                build: 0,
                os: super::feed::OsVersion {
                    major: 0,
                    minor: 0,
                    patch: 0,
                },
            },
            config: None,
            state: UpdateState::Idle,
            busy: false,
            scheduled: false,
            apply_here: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testsign::TestSigner;
    use super::*;

    #[test]
    fn no_feed_or_no_key_means_no_config() {
        let signer = TestSigner::generate().unwrap();
        let key = signer.public_key();
        assert_eq!(UpdateConfig::new("", "", false), Ok(None));
        assert_eq!(UpdateConfig::new("", key, false), Ok(None));
        assert_eq!(
            UpdateConfig::new("https://updates.emblem.test/appcast.json", "", false),
            Ok(None)
        );
        assert_eq!(UpdateConfig::new("  ", "  ", false), Ok(None));
        let config = UpdateConfig::new("https://updates.emblem.test/appcast.json", key, false)
            .unwrap()
            .unwrap();
        assert_eq!(config.feed().host_str(), Some("updates.emblem.test"));
        assert_eq!(
            config.signature_url().unwrap().as_str(),
            "https://updates.emblem.test/appcast.json.minisig"
        );
        assert_eq!(config.key(), key);
        assert!(!config.loopback_http());
    }

    /// ADR-008: the feed address the owner fills for GitHub Releases is a usable config, and its
    /// signature is the asset beside it (`appcast.json.minisig` on the same `latest/download/`).
    #[test]
    fn the_github_releases_feed_address_is_usable() {
        let signer = TestSigner::generate().unwrap();
        let feed = "https://github.com/KJ-AIML/emblem/releases/latest/download/appcast.json";
        let config = UpdateConfig::new(feed, signer.public_key(), false)
            .unwrap()
            .unwrap();
        assert_eq!(config.feed().host_str(), Some("github.com"));
        assert_eq!(
            config.signature_url().unwrap().as_str(),
            "https://github.com/KJ-AIML/emblem/releases/latest/download/appcast.json.minisig"
        );
        for bad in [
            "https://github.com/KJ-AIML/emblem/releases/latest/download/appcast.json?raw=1",
            "https://github.com/KJ-AIML/emblem/releases/latest/download/appcast.json#x",
            "http://github.com/KJ-AIML/emblem/releases/latest/download/appcast.json",
            "https://me@github.com/KJ-AIML/emblem/releases/latest/download/appcast.json",
        ] {
            assert_eq!(
                UpdateConfig::new(bad, signer.public_key(), false),
                Err(ConfigError::BadFeed),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_feed_or_key_that_cannot_be_used_is_an_error_not_a_silent_off() {
        let signer = TestSigner::generate().unwrap();
        let key = signer.public_key();
        for feed in [
            "http://updates.emblem.test/appcast.json",
            "file:///tmp/appcast.json",
            "https://user:pw@updates.emblem.test/appcast.json",
            "https://updates.emblem.test/appcast.json?x=1",
            "https://updates.emblem.test/appcast.json#x",
            "not a url",
            "about:blank",
            // Loopback http is for a test world only.
            "http://127.0.0.1:8000/appcast.json",
        ] {
            assert_eq!(
                UpdateConfig::new(feed, key, false),
                Err(ConfigError::BadFeed),
                "{feed}"
            );
        }
        assert_eq!(
            UpdateConfig::new(
                "https://updates.emblem.test/appcast.json",
                "nonsense",
                false
            ),
            Err(ConfigError::BadKey)
        );
        // With the seam open, http to a loopback host only.
        assert!(
            UpdateConfig::new("http://127.0.0.1:8000/appcast.json", key, true)
                .unwrap()
                .unwrap()
                .loopback_http()
        );
        assert_eq!(
            UpdateConfig::new("http://updates.emblem.test/appcast.json", key, true),
            Err(ConfigError::BadFeed)
        );
    }

    /// The reviewer's N2: a tried build is only ever met by the automatic download (an Install click
    /// starts over and clears the mark), and with the switch on Settings shows no Install button, so
    /// the retry advice has to be the one a person can follow: turn the switch off, then Install. The
    /// sentence names the switch by the label Settings shows. Task 15 M3: Install appears only once
    /// Check now has brought the offer back, so the sentence says Check now, after the switch.
    #[test]
    fn the_retry_advice_for_a_tried_build_can_be_followed() {
        let sentence = UpdateFailure::Tried.sentence();
        let label = emblem_blueprint::Flags::fields()
            .iter()
            .find(|f| f.key == "flags.auto_update")
            .map(|f| f.label)
            .unwrap();
        assert_eq!(
            sentence,
            "That update didn't install last time. Turn off \"Install updates automatically\", \
             choose Check now, then Install."
        );
        assert!(sentence.contains(label), "the switch is called {label:?}");
        let off = sentence.find("Turn off");
        let check = sentence.find("Check now");
        let install = sentence.rfind("Install.");
        assert!(
            off < check && check < install && off.is_some(),
            "the switch off first, then Check now, then Install"
        );
    }

    #[test]
    fn every_failure_has_a_fixed_sentence_and_the_right_code() {
        let mut seen = std::collections::BTreeSet::new();
        for failure in UpdateFailure::ALL {
            let sentence = failure.sentence();
            assert!(
                sentence.ends_with('.') && sentence.len() < 130,
                "{sentence}"
            );
            assert!(seen.insert(sentence), "{sentence} is said twice");
            assert_eq!(UpdateFailure::from_sentence(sentence), Some(failure));
        }
        assert_eq!(UpdateFailure::from_sentence("some page's words"), None);
        assert_eq!(UpdateFailure::Timeout.code(), ErrorCode::Timeout);
        assert_eq!(UpdateFailure::Denied.code(), ErrorCode::EgressDenied);
        assert_eq!(UpdateFailure::Off.code(), ErrorCode::Unavailable);
        assert_eq!(
            UpdateFailure::from(UpdateError::BadHash),
            UpdateFailure::BadHash
        );
        assert_eq!(UpdateState::Idle.word(), "idle");
    }
}
