# ADR-005: The vault: login keychain items under a fixed self-signed identity, test worlds kept off it

- **Status:** Proposed 2026-11-23
- **Date:** 2026-11-23
- **Decided by:** the P4 planner (an agent), under the owner's delegation ("up to your call", ADR-001 section 5). The owner accepts or rejects it. P4 is built to it either way, because it changes nothing in ADR-001: it writes down how ADR-001's F10 and "Signing" are carried out, what could not be verified without running code, and the contingency if that fact turns out wrong.
- **Changes:** nothing in ADR-001, ADR-002, ADR-003 or ADR-004. It adds rules for where secrets live in each kind of world, and a named fallback that would need this ADR to be amended before it is built.
- **Plan:** `sogd-ws/docs/emblem/2026-11-23-emblem-p4-passwords-plan.md` (threat model, decisions 1 to 6).

Labels as in ADR-001: **[call]** is the designer's choice and open to change.

## Context

ADR-001 F10 says passwords live in "the system keychain", only Touch ID or the password reveals or copies one (R3), and nothing fills by itself (R7). ADR-001 section 5 ("Signing") says builds are signed with a local self-signed identity, so that the keychain stops asking for access after every rebuild, and that the data-protection keychain needs a paid Apple account. The owner has no such account. On 2026-11-23, `security find-identity -v -p codesigning` showed **0 valid identities** on the owner's Mac, so the self-signed identity of `cargo xtask sign-setup` does not exist yet.

The P4 done criterion is "no keychain prompt after a rebuild". Whether this holds for a team-less self-signed signature depends on how macOS sets the access list and partition list of an item that a non-Apple, non-team signature creates. This planner could not verify that without running code.

## Decision

1. **Real world: the login keychain, one item per sign-in [call].** Each item is `kSecClassInternetPassword` with:
   - server = the site's host;
   - port, only when it is not the default;
   - protocol HTTP or HTTPS;
   - authentication type HTML form;
   - account = the username, which may be empty;
   - label `Emblem`;
   - comment = the last-used time.

   Every query carries the label, so Emblem never reads or overwrites another app's item for the same server, such as git's token. Lists ask for attributes only. A secret is read one item at a time, and only for a fill, a reveal, a copy or a compare. This is Search's shape, and Search learned it the hard way (`Vault.swift`).
2. **Emblem's own store (redb) holds no secret and no list of accounts [call].** It keeps only the sites the person said "Never" for, in the world file. The list of saved accounts is read from the keychain into memory when it is first needed.
3. **Test worlds never touch the login keychain [call] (R9).** This covers `--world NAME`, the debug world `dev` and the bench bundle. Such a world uses a file keychain inside its own folder (`<world>/vault/emblem-test.keychain-db`, made with a fixed throwaway password) and never shows a keychain prompt (`kSecUseAuthenticationUIFail`). If making or opening that file changes the user's keychain search list, the world uses an in-memory vault instead. Unit tests use the testkit's fake vault. A test world never shows the system Touch ID sheet: its authenticator is answered by `EMBLEM_TEST_AUTH=allow|deny`, which defaults to deny. It never writes to the person's clipboard either: it uses a private, named pasteboard.
4. **Rebuilds stay prompt-free through the designated requirement [call].** An item's default access list trusts the code that made it, through that code's designated requirement. A build signed with the fixed self-signed identity has the requirement `identifier "app.emblem.Emblem" and certificate leaf = H"..."`, and that survives rebuilds. An ad-hoc signature uses the cdhash, which does not. **Not verified:** whether the partition list that macOS 10.12 and later sets for a team-less signature also stays the same across rebuilds. P4's integration measures this on a throwaway keychain, and the owner confirms it on the real one.
5. **What was refused [call]:**
   - **The data-protection keychain.** It needs a `keychain-access-groups` entitlement backed by a provisioning profile with a team id, so it is impossible with a self-signed identity.
   - **`SecAccessControl` with user presence on the item.** It needs the data-protection keychain.
   - **Emblem's own encrypted file with a key in the keychain.** That is the contingency below, not the default, because ADR-001 says "the system keychain" and Search's users see their passwords in Keychain Access.
   - **Reading Chromium's `Login Data` or Firefox's `key4.db` directly in P4.** Each needs another app's keychain secret or primary password, a SQLite reader that is not in the tree, and 3DES or ASN.1 code. CSV export covers every one of those browsers today.

## Contingency (not built in P4; needs this ADR amended first)

**B: one wrapping key.** If the measurement in decision 4 shows a prompt after a rebuild:
- one keychain item holds a random 256-bit key;
- each password is sealed with it (CommonCrypto AES-256 plus HMAC-SHA-256 through `emblem-sys-mac`, so no new crate) and kept in the profile store as an opaque blob next to its site and username;
- a rebuild then asks at most once, and "Always Allow" ends it until the next rebuild.

The cost is that Keychain Access no longer shows the passwords, and a stolen disk shows the list of sites and usernames in Emblem's file instead of in the keychain's.

**C: a free Apple ID.** The owner can sign in to Xcode with a free Apple ID and get an "Apple Development" certificate. That certificate has a personal team id, which gives a `teamid:` partition and a stable designated requirement. This is the owner's choice. It needs no paid account and changes nothing in this ADR.

## Consequences

- A build that is not signed with the fixed identity asks for each item when it reads it, or fails quietly in a test world. That is why P4's done criterion needs the owner's identity first (`cargo xtask sign-setup`).
- Passwords are shared by every profile of a world, as in Search. A per-profile vault is a later change, made by adding a profile attribute to the items.
- Passkeys stay out until P4b: the capability is false and nothing is shown.
