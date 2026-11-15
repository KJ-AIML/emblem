# Updates: the owner's runbook

Emblem can update itself, safely, without an Apple developer account. **In the build you have now, updates are off**: the feed address and the signing key in the blueprint are empty, so Emblem asks the network for nothing, schedules nothing, and Settings says "Updates are not set up in this build." Turning them on is a human step, and these are the steps.

Commands marked **not run on this machine: verify** need a tool that is not installed here (the `minisign` command line tool). Everything else below was run.

## How it works, in short

- Once a day (and once a minute after launch) Emblem fetches a small file, `appcast.json`, and its signature, `appcast.json.minisig`, from your host. If the file names a newer build, Settings says "Version X is ready" and shows an **Install** button. With the Settings switch **Install updates automatically** on, Emblem downloads it without asking.
- Install downloads the zip, checks its SHA-256 against the signed feed, checks the zip's own signature, unpacks it once as a dry run, and keeps it. It never restarts Emblem. **The next time you open Emblem**, it checks everything again, puts the new app in place of the old one in one atomic step, keeps the old app beside it, and opens the new one. That swap happens only when no other Emblem is running (it takes the same lock the profile does; if another Emblem has it, nothing is done about updates and the running one is brought to the front). The lock is the real profile's: an Emblem started from the installed app in a test world (`--world NAME`) holds a different lock, so a launch of the real one can swap the app under it. Do not run a test world from the installed copy; run it from a copy.
- On a copy where an update could never be put in place (a standard account with Emblem in `/Applications`; a copy run straight from a download; an app that another administrator or root put in `/Applications` and that this account therefore cannot move or rewrite: a folder you may write is not enough, the app itself has to be yours to move too), Emblem says so in Settings ("Emblem can't update itself here: move it to a folder you can change, such as Applications, or ask an administrator."), still lets you check, and never downloads anything.
- Every check uses your **public key**, which is part of the app. The secret half signs releases and never goes anywhere near the repo or the app.
- Emblem refuses, and keeps working as it was, when: the signature is not yours; the zip does not match the checksum; the feed names an older build; the zip's address is not on the feed's own host over https; the zip contains anything but plain files and folders inside `Emblem.app/`; or the app inside is not the build and version the feed says.

## One-time setup

### 1. Make the key

```sh
minisign -G -p emblem-update.pub -s emblem-update.key
```

(not run on this machine: verify.) It asks for a password: use one. This makes two files:

- `emblem-update.key`: the **secret key**. Keep it in a password manager or on an offline disk. **Never** put it in this repo, in a chat, in CI, in an issue or in a backup you do not control. Anyone who has it can ship code to every copy of Emblem. If it is ever lost or leaked, the only fix is a new key and a new Emblem build that people install by hand.
- `emblem-update.pub`: the public key. Its second line, a single line that starts with `RWQ`, is what Emblem needs.

### 2. Put the address and the public line in the blueprint

Edit `crates/emblem-blueprint/src/updates.rs` and fill the two constants:

```rust
pub const FEED_URL: &str = "https://updates.example.com/emblem/appcast.json";
pub const UPDATE_KEY: &str = "RWQ…the second line of emblem-update.pub…";
```

- `FEED_URL` must be an `https` address on the host you will upload to, with no user name, no `?query` and no `#fragment`. Every file Emblem downloads for an update must be on **this same host and port**; a sibling subdomain or a CDN on another name is refused.
- `UPDATE_KEY` is the one line, nothing else.
- Nothing can change either at run time: no setting, no environment variable, no flag. To change them, change the file and build again.

If either is empty or not usable, updates stay off (an unusable one is only logged at launch, and a release shipped that way can never update itself). **A test guards the two values**: `the_blueprints_constants_are_both_empty_or_both_usable` (`cargo test -p emblem`) passes when both are empty, or when both are filled and usable (an `https` feed, a key that decodes); a mistyped key, an `http://` address, a query string or only one of the two fills fails it. Run it after filling them and before building the release. Then build and install this version by hand once: `cargo xtask bundle` (add `--identity NAME` to sign with your own certificate; `cargo xtask sign-setup` explains how to make one), copy `dist/Emblem.app` to `/Applications`. Updates can only reach copies that have the key in them.

## Making a release

### 3. Pick the version and the build number

Change `version` under `[workspace.package]` in the root `Cargo.toml` (for example `0.1.0` to `0.1.1`). `cargo xtask bundle` writes that version into the app as both its version and its `CFBundleVersion`.

Emblem compares **builds**, which are whole numbers. It reads the app's `CFBundleVersion` this way: a plain number is itself; `a.b.c` (each part under 1,000) is `a × 1,000,000 + b × 1,000 + c`. So:

| version | build in the feed |
|---|---|
| 0.1.0 | 1000 |
| 0.1.1 | 1001 |
| 0.2.0 | 2000 |
| 1.0.0 | 1000000 |

The feed's `build` must be higher than the build of every copy that should take the update, and the app inside the zip must say the same version and build as the feed: a mismatch is refused. **Never reuse a build number and never go down.** In particular, **never switch to a plain integer counter below the last dotted value**: `42` after `0.1.1` (1001) would make every update `Older` for every copy already installed (an integer scheme must start above the last dotted build, for example 2,000,000), and `1001` and `0.1.1` are the same build.

### 4. Build, then make the zip

```sh
cargo xtask bundle --identity NAME   # for anything you ship: see below
ditto -c -k --keepParent --norsrc --noextattr --noqtn --noacl dist/Emblem.app Emblem-0.1.1.zip
```

**Sign what you ship with a stable named identity** (`--identity NAME`; even a self-signed one from `cargo xtask sign-setup`), not ad hoc. An ad-hoc signature changes the app's code hash and designated requirement with every build, so what macOS remembered about the app (camera, microphone and location permissions, a Gatekeeper "Open Anyway" approval) may not carry over to an update. (Not verified here: it is what is known of how macOS ties those to a code identity; check it with your first update.)

**Use exactly these `ditto` flags.** Without them `ditto` writes macOS metadata files named `._something` beside any file that has an extended attribute (every file in `dist/` has one), those files are not covered by the app's code signature, and Emblem refuses the whole zip. A test makes this zip with these flags and unpacks it (`a_ditto_zip_of_a_bundle_unpacks`), and an end-to-end test updates a copy of a real `dist/Emblem.app` through such a zip (`a_real_bundle_copy_updates_end_to_end`, ignored by default, run with `cargo test -p emblem --bin emblem -- --ignored a_real_bundle_copy` after `cargo xtask bundle`). The zip's top folder must be `Emblem.app`.

### 5. The feed

Write `appcast.json`:

```json
{
  "version": "0.1.1",
  "build": 1001,
  "url": "https://updates.example.com/emblem/Emblem-0.1.1.zip",
  "sha256": "<64 hex digits: shasum -a 256 Emblem-0.1.1.zip>",
  "min_os": "14.0",
  "notes": "What changed, in plain text."
}
```

- `version`: digits and dots, at most 32 characters. Shown to people.
- `build`: a whole number from 1 to 4294967295, written as a number (not a string).
- `url`: the zip, https, on the feed's host and port, at most 2,048 characters, no query or fragment. Its signature must be at the same address with `.minisig` added.
- `sha256`: exactly 64 hex digits, from `shasum -a 256 Emblem-0.1.1.zip` (this one works here).
- `min_os`: the oldest macOS that can run it (`14`, `14.0` or `14.2.1`). A Mac older than this is told "A newer version needs macOS 14.0." and nothing is downloaded.
- `notes`: optional plain text, cut to 2,000 characters. It is shown as text, never as formatting.
- Other fields are ignored. The whole file must be at most 64 KiB.

### 6. Sign the zip and the feed, then check both

```sh
minisign -S -s emblem-update.key -m Emblem-0.1.1.zip     # makes Emblem-0.1.1.zip.minisig
minisign -S -s emblem-update.key -m appcast.json         # makes appcast.json.minisig
```

(not run on this machine: verify.) **Name the key with `-s`**: without it `minisign` reads its default key (`~/.minisign/minisign.key`), which is not Emblem's, and the release would be signed with the wrong key (or fail), and every copy would refuse the update. Use the default mode. **Do not** pass `-l` (the old "legacy" mode): Emblem refuses it. Sign the feed after the last edit to it: the signature covers its exact bytes, a changed byte is refused.

**Before uploading, check both files against the public key:**

```sh
minisign -V -p emblem-update.pub -m Emblem-0.1.1.zip
minisign -V -p emblem-update.pub -m appcast.json
```

(not run on this machine: verify.) Both must say the signature is valid. This is the step that catches a wrong key file; it cannot be undone from the client side once copies have the release.

### 7. Upload

Put all four files on the host, at the addresses the feed names:

```
appcast.json          appcast.json.minisig
Emblem-0.1.1.zip      Emblem-0.1.1.zip.minisig
```

Upload the zip and its signature first and `appcast.json` last, so nobody is offered a file that is not there yet. Keep older zips if you like; Emblem only ever asks for the one the feed names.

**The feed and its signature change together.** Emblem fetches `appcast.json` and `appcast.json.minisig` as two requests, so for as long as one is new and the other old, a "Check now" says "The update isn't signed by Emblem and was not installed." (nothing is installed: it is only the check being refused, and the next one is right). Upload the two back to back (or serve both from one atomic swap of a folder), and do not read anything into a refusal in between.

Test an update on a copy, never on the app you use: the end-to-end test above does exactly that.

## Rolling back by hand

Each update keeps the app it replaced, next to the new one, named `Emblem.app.previous` (the one from the update before is removed). If the new version is bad:

1. Quit Emblem.
2. In `/Applications` (or wherever it is) move `Emblem.app` to the Trash.
3. Rename `Emblem.app.previous` to `Emblem.app`.
4. Open it.

Your profile (tabs, history, bookmarks, passwords) is not touched by an update, so nothing there needs to be undone. Then publish a **newer** build with the fix; a lower build is never offered.

**After a manual rollback, turn off "Install updates automatically" in Settings until a newer build is published.** The build you rolled back from is still the newest one in the feed, so it is offered again; with the switch on it is downloaded and installed again at the next launch, because installing it (or pressing Install) clears its failed mark.

If a build fails at the swap, Emblem marks it: the staged files are cleaned at the next launch, but a small empty file `Updates/<build>.tried` (in `~/Library/Application Support/Emblem/Updates/`) stays, and the automatic download (the Settings switch) does not fetch that build again, however many launches pass. Only a **newer** build, or the person pressing Install (which starts over and clears the mark), tries it again. With the switch on, Settings shows no Install button (the build is not shown as an offer, it says 'That update didn't install last time. Turn off "Install updates automatically", choose Check now, then Install.'): turn the switch off, choose Check now, then Install.

**A leftover folder holds the only older copy.** If an update was installed but the old app could not be kept as `Emblem.app.previous` (the exchange had already happened), the old app is left in a hidden folder beside the app named `.emblem-update-<build>-<number>-<number>` (hidden in Finder; `ls -a` in Terminal shows it, or press Command-Shift-Period in Finder). It is the only copy of the version before the one installed. The next launch of the installed app sweeps such folders: it looks at the folder the app is in, and when it finds one it takes the profile's lock (a launch with none takes no lock for this) and removes it, whether or not an update is staged (only folders of exactly that name, that are folders, that you own; if another Emblem is running, which holds the lock, nothing is swept that time and the next launch does it): **copy it out first if you want to keep it.**

## What to NEVER do

- Never commit, paste, email or log the secret key or its password. Never put it on a build machine you do not own.
- Never change a published file under the same build number: publish a new build.
- Never lower the build number in the feed, or reuse one.
- Never publish a feed without its signature, or a zip without its signature, or sign a file and then edit it.
- Never host the zip on another host than the feed.
- Never make the zip without the `ditto` flags above, and never test on the app you use.
- Never sign in `-l` legacy mode, and never sign without naming the key (`-s emblem-update.key`).
- Never switch the build number to a plain integer scheme below the last dotted value (see step 3), and never upload the feed without its `.minisig` straight after.

## What this does not protect against (honest limits)

- **Replay and freeze.** An old feed that was once valid and still names a build higher than the one running can be replayed to a Mac, and a server that keeps serving a stale valid feed for ever cannot be told apart from one with nothing new. Stopping that needs a signed expiry in the feed; it is not built (an `expires` field is the follow-up).
- **Someone who is already you.** A program running as your user can change the staged files or the app itself; the updater defends against the network, not against that.
- No delta updates (each update is the whole app), no Apple notarization or Developer ID check (it is added on top when an Apple account exists), no "restart now" button (an update is installed the next time Emblem is opened, never mid-session).
- **Quarantine.** The app's `Info.plist` asks macOS to quarantine the files the app writes (`LSFileQuarantineEnabled`), and a quarantined, non-notarised app is blocked at its first launch (the README says how to get past that). So that an update can never block itself, Emblem removes the `com.apple.quarantine` mark from every file and folder it unpacks, both at staging and again at the swap (these bytes were just checked against your key; this is what Sparkle does). **Not verified on a real install** whether macOS marks those files in the first place: no test here launches the app the way the Dock does. See the first-release check below.
- **A launch that came from opening a URL or a file** does not carry it across the relaunch after an update: the new Emblem starts as if opened by hand. (If `open` cannot start the new app, Emblem starts the new executable directly with the same arguments.)

## First-release check (the owner, on a real install; not verified here)

On a copy of Emblem installed in `/Applications` and **launched from the Dock or Finder** (not from a terminal), with your key and feed in it, after you press Install once (so an update is staged) and **before** you next open Emblem:

```sh
xattr -l ~/Library/Application\ Support/Emblem/Updates/*/Emblem.zip
```

Then open Emblem (this swaps the update in) and run:

```sh
xattr -lr /Applications/Emblem.app | grep quarantine
```

The second command must print nothing (Emblem removed the mark). The first tells whether macOS marks the downloaded zip at all: write down what it says (`com.apple.quarantine` or only `com.apple.provenance`), and tell whoever maintains Emblem. If the second command prints anything, the first update would be blocked by Gatekeeper: do not release.

**Also check App Management (macOS 13 and later; not verified here).** macOS may stop an app that is only ad-hoc signed from replacing its own bundle in `/Applications`, however the swap is done. If it does, the swap fails safe (the old app is left as it was, Emblem starts as before, and the build is marked as tried, so it is not downloaded again), but **updates would never apply**. After the update above, open Emblem: Settings must say the new version and build, and `/Applications` must now hold `Emblem.app.previous` beside the new app. If it still says the old build, the update was refused (and `Updates/<build>.tried` now exists in `~/Library/Application Support/Emblem/`): do not release until that is solved. Two remedies are possible, **neither verified here**: a signing identity (a Developer ID-signed app may be let through where an ad-hoc one is not; untested), or a person's one-time permission in System Settings > Privacy & Security > App Management.
