# Updates: the owner's runbook

Emblem can update itself, safely, without an Apple developer account. **In the build you have now, updates are off**: the feed address and the signing key in the blueprint are empty, so Emblem asks the network for nothing, schedules nothing, and Settings says "Updates are not set up in this build." Turning them on is a human step, and these are the steps.

Commands marked **not run on this machine: verify** need a tool that is not installed here (the `minisign` command line tool, and `gh` against the real repo). Everything else below was run.

**Where releases live: GitHub Releases of `KJ-AIML/emblem`** (ADR-008). The whole flow in order is "GitHub Releases, end to end (release 0.1.0)" below; the numbered steps explain each part.

## How it works, in short

- Once a day (and once a minute after launch) Emblem fetches a small file, `appcast.json`, and its signature, `appcast.json.minisig`, from your host. If the file names a newer build, Settings says "Version X is ready" and shows an **Install** button. With the Settings switch **Install updates automatically** on, Emblem downloads it without asking.
- Install downloads the zip, checks its SHA-256 against the signed feed, checks the zip's own signature, unpacks it once as a dry run, and keeps it. It never restarts Emblem. **The next time you open Emblem**, it checks everything again, puts the new app in place of the old one in one atomic step, keeps the old app beside it, and opens the new one. That swap happens only when no other Emblem is running (it takes the same lock the profile does; if another Emblem has it, nothing is done about updates and the running one is brought to the front). The lock is the real profile's: an Emblem started from the installed app in a test world (`--world NAME`) holds a different lock, so a launch of the real one can swap the app under it. Do not run a test world from the installed copy; run it from a copy.
- On a copy where an update could never be put in place (a standard account with Emblem in `/Applications`; a copy run straight from a download; an app that another administrator or root put in `/Applications` and that this account therefore cannot move or rewrite: a folder you may write is not enough, the app itself has to be yours to move too), Emblem says so in Settings ("Emblem can't update itself here: move it to a folder you can change, such as Applications, or ask an administrator."), still lets you check, and never downloads anything.
- Every check uses your **public key**, which is part of the app. The secret half signs releases and never goes anywhere near the repo or the app.
- Emblem refuses, and keeps working as it was, when: the signature is not yours; the zip does not match the checksum; the feed names an older build; the zip's address is not on the feed's own host over https; the zip contains anything but plain files and folders inside `Emblem.app/`; or the app inside is not the build and version the feed says.
- **GitHub's redirect (ADR-008).** GitHub answers every release file on `github.com` with a `302` to its download CDN (`release-assets.githubusercontent.com` today; `objects.githubusercontent.com` and `github-releases.githubusercontent.com` before). Emblem follows such a redirect for updates only: at most 3 hops, only `301/302/307/308`, only over https on port 443, only to those exact names (the list is `UPDATE_ASSET_HOSTS` in `crates/emblem-blueprint/src/updates.rs`, next to the feed's address), never with a cookie, a password or an `Authorization` header. The addresses in the blueprint and in the feed stay on `github.com`. The CDN is trusted for nothing: what it serves is checked against your signature and the signed checksum exactly as before.

## One-time setup

### 1. Make the key

```sh
minisign -G -p emblem-update.pub -s emblem-update.key
```

(not run on this machine: verify.) It asks for a password: use one. This makes two files:

- `emblem-update.key`: the **secret key**. Keep it in a password manager or on an offline disk. **Never** put it in this repo, in a chat, in CI, in an issue or in a backup you do not control. Anyone who has it can ship code to every copy of Emblem. If it is ever lost or leaked, the only fix is a new key and a new Emblem build that people install by hand.
- `emblem-update.pub`: the public key. Its second line, a single line that starts with `RWQ`, is what Emblem needs.

### 2. Put the address and the public line in the blueprint

Edit `crates/emblem-blueprint/src/updates.rs` and fill the two constants, **together, in one commit**:

```rust
pub const FEED_URL: &str = "https://github.com/KJ-AIML/emblem/releases/latest/download/appcast.json";
pub const UPDATE_KEY: &str = "RWQ…the second line of emblem-update.pub…";
```

- `FEED_URL` is exactly the line above for GitHub Releases. In general it is an `https` address with no user name, no `?query` and no `#fragment`. Every file the feed names must be on **this same host and port** (`github.com`); a sibling subdomain or a CDN on another name is refused there. Only GitHub's redirect may leave the host, and only to `UPDATE_ASSET_HOSTS` (same file: change that list too if the feed ever moves off GitHub; empty means no redirect leaves the feed's host).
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

The zip is always named `Emblem-<version>.zip` (`Emblem-0.1.0.zip` for 0.1.0): the feed names it, and GitHub serves it under that name.

**Sign what you ship with a stable named identity** (`--identity NAME`; even a self-signed one from `cargo xtask sign-setup`), not ad hoc. An ad-hoc signature changes the app's code hash and designated requirement with every build, so what macOS remembered about the app (camera, microphone and location permissions, a Gatekeeper "Open Anyway" approval) may not carry over to an update. (Not verified here: it is what is known of how macOS ties those to a code identity; check it with your first update.)

**Use exactly these `ditto` flags.** Without them `ditto` writes macOS metadata files named `._something` beside any file that has an extended attribute (every file in `dist/` has one), those files are not covered by the app's code signature, and Emblem refuses the whole zip. A test makes this zip with these flags and unpacks it (`a_ditto_zip_of_a_bundle_unpacks`), and an end-to-end test updates a copy of a real `dist/Emblem.app` through such a zip (`a_real_bundle_copy_updates_end_to_end`, ignored by default, run with `cargo test -p emblem --bin emblem -- --ignored a_real_bundle_copy` after `cargo xtask bundle`). The zip's top folder must be `Emblem.app`.

### 5. The feed

Write `appcast.json`:

```json
{
  "version": "0.1.1",
  "build": 1001,
  "url": "https://github.com/KJ-AIML/emblem/releases/download/v0.1.1/Emblem-0.1.1.zip",
  "sha256": "<64 hex digits: shasum -a 256 Emblem-0.1.1.zip>",
  "min_os": "14.0",
  "notes": "What changed, in plain text."
}
```

The `url` is the tag's own address (`releases/download/v<version>/`), **never** `releases/latest/download/`: the signed feed then always names exactly the zip it was signed with, even after a newer release becomes "latest".

- `version`: digits and dots, at most 32 characters. Shown to people.
- `build`: a whole number from 1 to 4294967295, written as a number (not a string).
- `url`: the zip, https, on the feed's host and port (`github.com`), at most 2,048 characters, no query or fragment. Its signature must be at the same address with `.minisig` added (so `Emblem-0.1.1.zip.minisig` goes on the same release).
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

### 7. Upload (GitHub Releases)

All four files go on **one** release whose tag is `v<version>`:

```
appcast.json          appcast.json.minisig
Emblem-0.1.1.zip      Emblem-0.1.1.zip.minisig
```

```sh
gh release create v0.1.1 Emblem-0.1.1.zip Emblem-0.1.1.zip.minisig appcast.json appcast.json.minisig \
  --repo KJ-AIML/emblem --title "Emblem 0.1.1" --notes-file NOTES.md
```

(not run on this machine: verify.) `gh release create` uploads the files before it publishes the release, so nobody is offered a file that is not there yet. Older releases stay; Emblem only ever asks for the files the latest feed names.

**The GitHub detail that matters: `releases/latest/download/` follows only the latest release that is NOT a draft and NOT a pre-release.** So:

- A release made with `--draft` or `--prerelease` reaches nobody: use either to look at a release before it goes out, then `gh release edit v0.1.1 --draft=false --prerelease=false --latest`.
- "Latest" is the newest such release (or the one marked `--latest`): never mark an older tag latest by mistake (copies newer than it are told "That update is older than this version and was not installed.", and nothing changes on them).
- While the repo is **private**, these addresses answer `404` to Emblem (it sends no token, by design: "Couldn't reach the update server."). Updates reach people only once the repo is public.

**The feed and its signature change together.** Emblem fetches `appcast.json` and `appcast.json.minisig` as two requests, so for as long as one is new and the other old, a "Check now" says "The update isn't signed by Emblem and was not installed." (nothing is installed: it is only the check being refused, and the next one is right). Never replace one of the two on a published release without the other (`gh release upload v0.1.1 appcast.json appcast.json.minisig --clobber`, both in one command), and do not read anything into a refusal in between.

Test an update on a copy, never on the app you use: the end-to-end test above does exactly that.

## GitHub Releases, end to end (release 0.1.0)

0.1.0 is the first release: every copy is installed by hand from it, and its own feed (build 1000) tells a 0.1.0 copy "up to date". It is still published with its feed, so the path is in place for the first real update (0.1.1, build 1001).

1. **Once:** `brew install minisign`, then make the key (step 1), outside the repo: `minisign -G -p emblem-update.pub -s ~/Secure/emblem-update.key` (it asks for the key's password; `~/Secure` is an example: any folder that is not in the repo and not synced to a place you do not control).
2. **Once:** fill the two constants (step 2), then run `cargo test -p emblem --bin emblem the_blueprints_constants`: it must pass. Commit.
   ```rust
   pub const FEED_URL: &str = "https://github.com/KJ-AIML/emblem/releases/latest/download/appcast.json";
   pub const UPDATE_KEY: &str = "RWQ…";   // the second line of emblem-update.pub
   ```
3. Build and zip, and print the hash (no script):
   ```sh
   cargo xtask bundle --identity NAME
   ditto -c -k --keepParent --norsrc --noextattr --noqtn --noacl dist/Emblem.app Emblem-0.1.0.zip
   shasum -a 256 Emblem-0.1.0.zip | cut -d' ' -f1
   ```
4. Write `appcast.json` and paste that hash in place of the 64 zeros (a placeholder: left as it is, every copy refuses the zip as a bad hash):
   ```json
   {
     "version": "0.1.0",
     "build": 1000,
     "url": "https://github.com/KJ-AIML/emblem/releases/download/v0.1.0/Emblem-0.1.0.zip",
     "sha256": "0000000000000000000000000000000000000000000000000000000000000000",
     "min_os": "14.0",
     "notes": "First release."
   }
   ```
5. **The two commands you run by hand, because each asks for the key's password** (never in a script, CI, or a shell history that is synced anywhere):
   ```sh
   minisign -S -s ~/Secure/emblem-update.key -m Emblem-0.1.0.zip
   minisign -S -s ~/Secure/emblem-update.key -m appcast.json
   ```
   (not run on this machine: verify.) The first writes `Emblem-0.1.0.zip.minisig`, the second `appcast.json.minisig`. Sign `appcast.json` after its last edit. Then check both against the public key: `minisign -V -p emblem-update.pub -m Emblem-0.1.0.zip` and `minisign -V -p emblem-update.pub -m appcast.json`.
6. Publish all four files on the release `v0.1.0`:
   ```sh
   gh release create v0.1.0 Emblem-0.1.0.zip Emblem-0.1.0.zip.minisig appcast.json appcast.json.minisig \
     --repo KJ-AIML/emblem --title "Emblem 0.1.0" --notes-file NOTES.md
   ```
7. Once the repo is public, look at what Emblem will see (read-only, from your terminal):
   ```sh
   curl -sIL https://github.com/KJ-AIML/emblem/releases/latest/download/appcast.json | grep -iE '^(HTTP|location)'
   ```
   Each `location:` must be `github.com` or one of the three names in `UPDATE_ASSET_HOSTS`, at most 3 of them, all `https`, and the last status `200`. If GitHub ever redirects to a new CDN name, updates fail closed ("Emblem refused to contact that address.") until a build with that name in `UPDATE_ASSET_HOSTS` is installed by hand.

For 0.1.1 and later: change the version (step 3), then steps 3 to 7 of this list with the new version and build.

## Rolling back by hand

Each update keeps the app it replaced, next to the new one, named `Emblem.app.previous` (the one from the update before is removed). If the new version is bad:

1. Quit Emblem.
2. In `/Applications` (or wherever it is) move `Emblem.app` to the Trash.
3. Rename `Emblem.app.previous` to `Emblem.app`.
4. Open it.

Your profile (tabs, history, bookmarks, passwords) is not touched by an update, so nothing there needs to be undone. Then publish a **newer** build with the fix; a lower build is never offered.

**Stopping a bad release on GitHub before more copies take it:** mark it a pre-release (`gh release edit v0.1.1 --prerelease`) or a draft (`--draft`). `releases/latest/download/` then points at the release before it again, whose feed names an older build: copies that have not taken the bad one see nothing new, and copies that have are told "That update is older than this version and was not installed." (nothing changes on them). A copy that already staged the bad build installs it at its next launch, and then needs the hand rollback above. Publish the fix as a **newer** build (0.1.2 after a bad 0.1.1); never re-use the bad build's number, and never delete its tag and re-create it with other files.

**After a manual rollback, turn off "Install updates automatically" in Settings until a newer build is published.** The build you rolled back from is still the newest one in the feed, so it is offered again; with the switch on it is downloaded and installed again at the next launch, because installing it (or pressing Install) clears its failed mark.

If a build fails at the swap, Emblem marks it: the staged files are cleaned at the next launch, but a small empty file `Updates/<build>.tried` (in `~/Library/Application Support/Emblem/Updates/`) stays, and the automatic download (the Settings switch) does not fetch that build again, however many launches pass. Only a **newer** build, or the person pressing Install (which starts over and clears the mark), tries it again. With the switch on, Settings shows no Install button (the build is not shown as an offer, it says 'That update didn't install last time. Turn off "Install updates automatically", choose Check now, then Install.'): turn the switch off, choose Check now, then Install.

**A leftover folder holds the only older copy.** If an update was installed but the old app could not be kept as `Emblem.app.previous` (the exchange had already happened), the old app is left in a hidden folder beside the app named `.emblem-update-<build>-<number>-<number>` (hidden in Finder; `ls -a` in Terminal shows it, or press Command-Shift-Period in Finder). It is the only copy of the version before the one installed. The next launch of the installed app sweeps such folders: it looks at the folder the app is in, and when it finds one it takes the profile's lock (a launch with none takes no lock for this) and removes it, whether or not an update is staged (only folders of exactly that name, that are folders, that you own; if another Emblem is running, which holds the lock, nothing is swept that time and the next launch does it): **copy it out first if you want to keep it.**

## What to NEVER do

- Never commit, paste, email or log the secret key or its password. Never put it on a build machine you do not own.
- Never change a published file under the same build number: publish a new build.
- Never lower the build number in the feed, or reuse one.
- Never publish a feed without its signature, or a zip without its signature, or sign a file and then edit it.
- Never host the zip on another host than the feed (on GitHub: the zip, its `.minisig`, the feed and its `.minisig` on the same release), and never put `releases/latest/download/` in the feed's `url`: name the tag.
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

## Windows (`appcast-win.json`)

Windows uses a separate feed on the **same** GitHub release, with the same JSON shape and the same minisign key (`UPDATE_KEY`), so the Mac's `appcast.json` is never touched:

- **Feed URL:** `https://github.com/KJ-AIML/emblem/releases/latest/download/appcast-win.json` (`FEED_URL_WINDOWS` in `crates/emblem-blueprint/src/updates.rs`, chosen by `feed_url()`).
- **Archive:** `Emblem-<version>-win-x64.zip` (top folder `Emblem/`, `/` separators, no Unix symlinks, no NTFS reserved device names, no `:` ADS names, no trailing dots or spaces).
- **`min_os`:** `10.0.19045` (Windows 10 22H2).
- **Running version:** compiled in from `CARGO_PKG_VERSION` (`build_of`), enabled only for an installed copy (`…\Emblem\emblem.exe` outside `target\`).
- **Publishing a Windows release (owner, on macOS):** after the Windows build uploads `Emblem-<version>-win-x64.zip` and `SHA256SUMS-win.txt` to release `v<version>`, run:

```sh
scripts/publish-win.sh <version> ~/Secure/emblem-update.key "Release notes."
```

The script downloads the zip and checksums, verifies SHA-256, writes `appcast-win.json`, signs both with `minisign -S` (never `-l`), checks both against `UPDATE_KEY`, and uploads `Emblem-<version>-win-x64.zip.minisig` first and `appcast-win.json` + `appcast-win.json.minisig` last.

- **First update:** Windows copies of 0.1.4 and earlier have no updater; install the first version with the updater by hand once, and subsequent releases update themselves.
- **Swap & rollback:** on Windows the swap runs at the next launch using a temp copy of the new `emblem.exe` (`%TEMP%\emblem-update-<build>.exe --finish-update …`), which waits for the old process to exit, renames the old install to `.old-<build>`, moves the staged `Emblem\` in place, and rolls back automatically if a file is held open. Copies placed manually in `%ProgramFiles%` or `%ProgramFiles(x86)%` are offered updates but never downloaded or replaced.
