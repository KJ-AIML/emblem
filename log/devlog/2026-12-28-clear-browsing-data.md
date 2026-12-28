# 2026-12-28: Clear Browsing Data takes cookies and the cache too (#8)

Clear (⇧⌘⌫, the History menu, the button of the History page) took the history only. It now also takes what sites keep.

## What landed
- **The Clear card has three switches:** History, Cookies and site data, Cache. Then a range: the last hour, the last 24 hours, all time. Then the question, with **Cancel** as the default; when cookies go, it says that this signs the person out.
- **The card says what is covered:** every Space of the profile the person is in. Other profiles and open private tabs keep their data.
- `data.clear {range, cookies, cache}`: from the window only, never a script and never an agent session. The shared engine names the stores of the profile, also those with no tab open: the shared one, each signed-out Space's, the Agent Space's.
- **"Browsing data cleared." comes when WebKit has finished,** not before; until then "Clearing browsing data…". No answer in 60 seconds, or a store that cannot be opened, says that some may still be there.
- Windows is unchanged: the card clears the history there. The WebView2 call is named in `windows-status.md` (G-17).

## Two things WebKit does
| What | So |
|---|---|
| A password typed in a server's own sign-in (Basic Auth) is in none of WebKit's public kinds: after a full clear the site still knew the person | cookies also clear `_WKWebsiteDataTypeCredentials`, a private name; a WebKit that does not know it skips it |
| A file is written to the disk cache about a second after it came: a clear at 0.75 to 0.9 s left it there | the cache is cleared again 2 seconds later, then the answer goes out |

## `[decided-by-agent]`
- The Clear card grew, with the same shortcut; no second sheet. The menu item is now **Clear Browsing Data…**.
- Only History is on at first: what Clear did before is still what it does unless the person asks for more.
- The Agent Space is covered, as a Space of the profile. Other profiles are not.
- Private tabs are left alone: nothing of theirs is on disk, and it goes when they close.
- A service worker's own caches count as site data, not as cached files.
- Pages that are open are not reloaded. They may look signed in until the next load.
- History and site data are two commands: Windows has the first only, and history does not wait for WebKit.

## Tests
- Live WebKit, in throwaway stores: each kind alone, a store this run never opened, a file that just came, the range, Basic Auth.
- Broken on purpose, and a test failed each time: the credentials left out; only the open stores cleared; one cache pass; the range ignored; the signed-out Spaces left out; scripts allowed; cookies that take the cache with them (that one passed until the test waited for the files to be on disk).

## Run in the real app (Mac, a test world, real clicks)
Signed in to a page in the shared Space, in a signed-out Space and in a second profile, then:
- **Cache, all time:** both Spaces fetched the file again and stayed signed in.
- **Cookies, then Return on the question:** that is Cancel; nothing went.
- **Cookies, then Clear:** both Spaces were signed out and their local storage was gone; the cached file and the history stayed.
- The second profile kept everything each time. With all three switches off the ranges are dimmed and do nothing.

## Not run
- The light and tinted looks, and a narrow window.
- Windows: only the lint for its target.

## Still open
- An open page can write new cookies right after the clear.
- For cookies, WebKit decides what "in the last hour" means. In the live test a cookie set before the range stayed.
