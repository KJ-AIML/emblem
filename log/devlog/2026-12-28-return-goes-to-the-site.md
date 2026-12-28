# 2026-12-28: Return goes to the site whose name you began to type

The owner typed `gemini`, saw the site in the list, pressed Return and got a search: Return always searched unless a line was chosen with the arrows. Shared code: the toolbar's address field and the New Tab page, on both platforms, with no OS code.

## What landed
- When what is typed is the start of the name of a site the person has visited or bookmarked, the rest of the name is filled in, selected, and the site's line is first and chosen. **Return opens the site's home page.**
- **To search instead:** Backspace or Delete takes the filled-in part away, then Return; or pick the "Search for" line, which is always there and last (Up goes to it).
- Typing on replaces the filled-in part: `gemini` and then more words is a search, as before.

## The rules (`address/rank.rs`, `with_site_first`)
- The name only (the host, its `www.` not needed). A match in the middle, in a title or in a path fills in nothing, nor does text with a blank or a `/`.
- Always the home page. The deeper pages are still offered under it.
- Of several sites: one typed in full, then the most and latest visited. A bookmark counts as about 3.5 visits, once for a site.
- Nothing is filled in after a deletion, a paste, while an input method composes, or while a private tab is selected. A script on a real world is offered no history or bookmarks, as before.

The old `inline` flag of a history line completed the whole path and was wired to nothing; it now marks only this line.

## `[decided-by-agent]`
- One visit is enough. If that proves too eager, the place for a threshold is `best_site`.
- An open tab of the site is the second line, and Return still loads the site in this tab.
- Digits alone never complete an IP address, `www.` alone completes nothing, and a Punycode name is filled in only for one who types `xn--`.
- A New Tab draft keeps what was typed, not what was filled in.

## Checked by breaking it
The site's own page in place of its home page, filling in over a private tab, and filling in again after a deletion: each made one or more tests fail, and was put back.

## In the real Mac app (a test world)
With real keys, two local sites visited at a deep page:
- New Tab: `gemini` fills in the rest and Return opens the home page. After Backspace Return searches. After Backspace and one more letter it is filled in again; a blank and another word make it a search. Up goes to "Search for".
- The toolbar's field: `gem` and Return open the home page; Delete and Return search.
- A private tab: nothing is filled in, on its New Tab page or in the toolbar, and Return searches.

## Not run
- The app on Windows: what to look at is in `windows-status.md`.
- An input method that composes (Japanese, Chinese), VoiceOver.

## Still open
- No setting turns this off.
- With the arrows on another line the field keeps the filled-in name; it does not show that line's address.
