# 2026-12-23: the live popup-download test no longer downloads an `.exe`

Branch `fix/win-popup-download-finish`, from `main` 90cee2f. Windows agent. Test only.

`popup_download_outlives_pending_ttl_and_tab_close` failed on this PC with 0.1.5 (9 checks passed, 3
failed): its fixture is an unknown `big-setup.exe`, and SmartScreen keeps an unknown program
`IN_PROGRESS` for good in WebView2 while the download UI is hidden, in the same tab too. That is not
what the check is about (#84, #115: a window that only downloads). The fixture is now
`big-setup.bin`: 12 checks passed, 0 failed.

## Still open (owner)
- The product side: a real download of an unknown, unsigned program never finishes on Windows. What
  Emblem should do there is an owner decision; details on #84.
