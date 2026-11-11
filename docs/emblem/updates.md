# Updates: the owner's runbook

Emblem can update itself, safely, without an Apple developer account. **In the build you have now, updates are off**: the feed address and the signing key in the blueprint are empty, so Emblem asks the network for nothing, schedules nothing, and Settings says "Updates are not set up in this build." Turning them on is a human step, and these are the steps.

Commands marked **not run on this machine: verify** need a tool that is not installed here (the `minisign` command line tool). Everything else below was run.

## How it works, in short

- Once a day (and once a minute after launch) Emblem fetches a small file, `appcast.json`, and its signature, `appcast.json.minisig`, from your host. If the file names a newer build, Settings says "Version X is ready" and shows an **Install** button. With the Settings switch **Install updates automatically** on, Emblem downloads it without asking.
- Install downloads the zip, checks its SHA-256 against the signed feed, checks the zip's own signature, unpacks it once as a dry run, and keeps it. It never restarts Emblem. **The next time you open Emblem**, it checks everything again, puts the new app in place of the old one in one atomic step, keeps the old app beside it, and opens the new one.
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

If either is empty or not usable, updates stay off (an unusable one is logged at launch). Then build and install this version by hand once: `cargo xtask bundle` (add `--identity NAME` to sign with your own certificate; `cargo xtask sign-setup` explains how to make one), copy `dist/Emblem.app` to `/Applications`. Updates can only reach copies that have the key in them.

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

The feed's `build` must be higher than the build of every copy that should take the update, and the app inside the zip must say the same version and build as the feed: a mismatch is refused. **Never reuse a build number and never go down.**

### 4. Build, then make the zip

```sh
cargo xtask bundle --identity NAME   # or without --identity for an ad-hoc signature
ditto -c -k --keepParent --norsrc --noextattr --noqtn --noacl dist/Emblem.app Emblem-0.1.1.zip
```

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

### 6. Sign the zip and the feed

```sh
minisign -Sm Emblem-0.1.1.zip     # makes Emblem-0.1.1.zip.minisig
minisign -Sm appcast.json         # makes appcast.json.minisig
```

(not run on this machine: verify.) Use the default mode. **Do not** pass `-l` (the old "legacy" mode): Emblem refuses it. Sign the feed after the last edit to it: the signature covers its exact bytes, a changed byte is refused.

### 7. Upload

Put all four files on the host, at the addresses the feed names:

```
appcast.json          appcast.json.minisig
Emblem-0.1.1.zip      Emblem-0.1.1.zip.minisig
```

Upload the zip and its signature first and `appcast.json` last, so nobody is offered a file that is not there yet. Keep older zips if you like; Emblem only ever asks for the one the feed names.

Test an update on a copy, never on the app you use: the end-to-end test above does exactly that.

## Rolling back by hand

Each update keeps the app it replaced, next to the new one, named `Emblem.app.previous` (the one from the update before is removed). If the new version is bad:

1. Quit Emblem.
2. In `/Applications` (or wherever it is) move `Emblem.app` to the Trash.
3. Rename `Emblem.app.previous` to `Emblem.app`.
4. Open it.

Your profile (tabs, history, bookmarks, passwords) is not touched by an update, so nothing there needs to be undone. Then publish a **newer** build with the fix; a lower build is never offered. If you rolled back and the staged update came again, choose Check now and ignore Install, or turn off the switch; a build that failed to install is marked and is not tried twice.

## What to NEVER do

- Never commit, paste, email or log the secret key or its password. Never put it on a build machine you do not own.
- Never change a published file under the same build number: publish a new build.
- Never lower the build number in the feed, or reuse one.
- Never publish a feed without its signature, or a zip without its signature, or sign a file and then edit it.
- Never host the zip on another host than the feed.
- Never make the zip without the `ditto` flags above, and never test on the app you use.
- Never sign in `-l` legacy mode.

## What this does not protect against (honest limits)

- **Replay and freeze.** An old feed that was once valid and still names a build higher than the one running can be replayed to a Mac, and a server that keeps serving a stale valid feed for ever cannot be told apart from one with nothing new. Stopping that needs a signed expiry in the feed; it is not built (an `expires` field is the follow-up).
- **Someone who is already you.** A program running as your user can change the staged files or the app itself; the updater defends against the network, not against that.
- No delta updates (each update is the whole app), no Apple notarization or Developer ID check (it is added on top when an Apple account exists), no "restart now" button (an update is installed the next time Emblem is opened, never mid-session).
- The files Emblem unpacks carry no download quarantine mark, so macOS has no first-launch question to ask about them (not checked on a Mac that downloaded Emblem from the internet: verify).
