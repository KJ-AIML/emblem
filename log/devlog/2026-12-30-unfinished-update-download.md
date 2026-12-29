# 2026-12-30: A download cut short is not an update that failed (#216)

The owner quit Emblem while it downloaded 0.1.12. The next launch would have marked build 1012 as tried, and automatic updates never fetch a tried build again.

- **`staged::is_finished`:** `Staging::finish` writes the archive's signature last, so a folder without it was never staged. `relaunch::apply` removes such a folder and goes on as if there were nothing.
- A finished folder that does not verify is still refused and marked. The older test that stood an empty folder in for one now has that last file.

## Still open
- The version that is running decides this, so it helps from the update after the next release.
- Emblem does not ask before it quits in the middle of a download of its own update.
