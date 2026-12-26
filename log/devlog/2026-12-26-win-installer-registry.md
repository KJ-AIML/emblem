# 2026-12-26: the Windows installer leaves other apps' registry entries alone

## What was wrong
`Install-Emblem.ps1` made its registry keys with `New-Item -Force`, which empties a key that exists. Two of them are shared by every app of the user, so each install or upgrade deleted the others' entries:
- `HKCU\Software\RegisteredApplications`: other apps installed for this user only went from Settings, Default apps.
- `HKCU\Software\Classes\<.htm, .html, .xhtml, .xht>\OpenWithProgids`: they went from "Open with" for web pages.

Entries under `HKLM` (apps installed for the whole PC) were not touched. The Inno Setup installer and `Uninstall-Emblem.ps1` only write or remove Emblem's own values.

## What landed
- `Add-RegistryKey` in `Install-Emblem.ps1` creates a key only when it is missing. Every registry key goes through it.
- `Test-InstallRegistry.ps1` runs the real installer twice (install, upgrade) on a throwaway key and temp folders. It fails on the old installer and passes on this one. `build-release.ps1` runs it before it packages.
- `-SoftwareKey` on the installer, so that the test stays off the user's own registration.

## `[decided-by-agent]`
- The test runs in `build-release.ps1`, not in CI: the workflow files are the owner's.

## The Mac
Not needed: Windows only, no app code changed.

## Still open
- Entries that an earlier install deleted do not come back: nothing recorded them. Repairing or installing the other app again writes its own.
