# Security policy

## Reporting a vulnerability

Please report security problems **privately**, through GitHub's private vulnerability reporting on this repository: the **Security** tab > **Report a vulnerability** (a private security advisory). Do not open a public issue, discussion or pull request for a vulnerability.

Include what you can: the Emblem version (Emblem > About Emblem), the macOS version, the steps to reproduce, what an attacker gains, and a proof of concept if you have one. Never send real passwords, cookies or someone's profile data; use test accounts and a test world (`--world NAME`).

We aim to acknowledge a report within 7 days and to agree a disclosure date with you once a fix is ready. Emblem is a small project: there is no bug bounty.

## Supported versions

Only the latest release receives security fixes. The automatic updater installs it.

## In scope

- **The password vault** (P4): items in the keychain, the save prompt and the offer list, filling only on a real user gesture (R7), Show and Copy behind Touch ID or the account password (R3), the pasteboard clearing, CSV and keychain import, anything that lets a web page or a script read, fill or learn about a saved password.
- **The updater**: the feed and archive signatures (minisign), the SHA-256 check, unpacking, the staged swap at launch, anything that installs code not signed with the release key.
- **The script socket and the MCP server**: the peer check, the test-world-only rules, any way for another user or a web page to drive Emblem or read its data.
- **Private tabs** (R4): anything a private tab writes to disk.
- **Test-world isolation** (R9): anything that lets a test world read or change a real profile or keychain.
- **The network allow-list** (R2): any connection Emblem itself opens outside `emblem-net`'s purposes and host rules.
- **Shield and our page scripts**: a page reaching our isolated-world scripts or their message handlers.
- **Crash safety** (R5): a page or a file that makes the whole browser crash.
- **Extensions**, once they ship (P6x): permission prompts and installation checks.

## Out of scope

- Bugs in WebKit, WKWebView, WebView2 or the operating system itself: report them to Apple or Microsoft. (A way Emblem's use of them makes things worse is in scope.)
- Attacks that need an attacker who already controls your user account or has root.
- Missing notarisation or the Gatekeeper prompt on a downloaded build (known; see the README).
- Feature flags that are off by default, used on a test world, when the report only shows the documented behaviour.
- Social engineering, physical access, denial of service by sheer volume.
- Reports from automated scanners without a demonstrated impact.
