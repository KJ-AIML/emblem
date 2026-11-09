//! `cargo xtask sign-setup`: prints the owner's steps to make a local code-signing identity.
//!
//! It only prints. It starts no program, reads and writes no file and never touches a keychain:
//! creating a key is the owner's act (AGENTS.md: signing keys are for humans only), and a test
//! (`sign_setup_prints_and_runs_nothing`) holds this file to that.
//!
//! Why an identity at all (ADR-001 section 5): an ad-hoc signature changes with every build, so
//! macOS would ask again for access to the keychain after each rebuild. A fixed identity, made
//! once, keeps the items readable.

/// The name the steps suggest for the certificate; `--identity` takes it.
const IDENTITY: &str = "Emblem Local Signing";

/// The steps, as text.
pub fn text() -> String {
    format!(
        "\
Emblem: make a local code-signing identity (once, on your Mac)

This command only prints the steps. It runs nothing and touches no keychain.
These steps are written from memory; verify the menu names on your macOS.

Why: `cargo xtask bundle` signs ad-hoc by default, and an ad-hoc signature changes with every
build, so macOS asks again for keychain access after each rebuild. An identity you make once
stays the same, and the items Emblem keeps in your keychain stay readable across builds.

Steps, in Keychain Access. On macOS 15 and later it is at
/System/Library/CoreServices/Applications/Keychain Access.app (Spotlight finds it by name); on
macOS 14 it is in Applications > Utilities.

  1. Menu: Keychain Access > Certificate Assistant > Create a Certificate...
  2. Name: {IDENTITY}
     Identity Type: Self Signed Root
     Certificate Type: Code Signing
     Tick \"Let me override defaults\" if you want a validity longer than a year, and choose
     the \"login\" keychain when it asks where to keep the certificate.
  3. Create it. Then find \"{IDENTITY}\" under My Certificates in the \"login\" keychain,
     double-click it, open Trust, and set Code Signing to Always Trust. (It asks for your
     password.) Without this the identity is not valid for signing.
  4. Check that it is there:
       security find-identity -v -p codesigning
     The list should show \"{IDENTITY}\".
  5. Build with it:
       cargo xtask bundle --identity \"{IDENTITY}\"
     The first time, codesign asks to use the private key: choose Always Allow.

Not notarised: a copy that came from somewhere else (downloaded, AirDropped) is blocked on its
first launch, and on macOS 15 and later right-click > Open no longer gets past that. Open
System Settings > Privacy & Security, scroll to the message about Emblem, click Open Anyway and
confirm. A copy you built yourself has no quarantine flag and opens directly.

Passkeys and the data-protection keychain need a paid Apple developer account (ADR-001 section
5); this identity does not give them.

Keep the key to yourself: never put it, or an export of it, in the repository.
"
    )
}

/// Prints the steps.
pub fn run() {
    print!("{}", text());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The command only returns text: its code holds no process, file or keychain call, and
    /// the text names the steps and the way to use the result.
    #[test]
    fn sign_setup_prints_and_runs_nothing() {
        let t = text();
        assert_eq!(t, text(), "the same text every time: no state is read");
        for must in [
            "Keychain Access",
            // where the app lives on macOS 15 and later, and the honest label
            "/System/Library/CoreServices/Applications/Keychain Access.app",
            "written from memory; verify the menu names on your macOS",
            "Certificate Assistant",
            "Create a Certificate",
            "Code Signing",
            "Self Signed Root",
            "Always Trust",
            "security find-identity -v -p codesigning",
            "cargo xtask bundle --identity",
            "runs nothing",
            // Gatekeeper, macOS 15 and later: Open Anyway, not right-click > Open
            "System Settings > Privacy & Security",
            "Open Anyway",
            "no longer gets past",
            "no quarantine flag",
        ] {
            assert!(t.contains(must), "the text must mention `{must}`:\n{t}");
        }
        // Not a command that does anything: the part of this file above its tests names no way to
        // start a process, touch a file or call the keychain.
        let source = include_str!("sign_setup.rs");
        let code = source.split("#[cfg(test)]").next().unwrap_or_default();
        for forbidden in [
            "Command",
            "std::process",
            "std::fs",
            "std::env",
            "spawn(",
            "security-framework",
        ] {
            assert!(
                !code.contains(forbidden),
                "sign_setup.rs must not use `{forbidden}`"
            );
        }
    }
}
