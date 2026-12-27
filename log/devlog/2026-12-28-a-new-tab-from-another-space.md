# 2026-12-28: a page in a Space that is not on screen can open a tab

The second point of #183.

## What was wrong
- `popup::on_opened` looked for the opening tab only in the Space on screen. For a tab of any other Space it threw the new page away.
- The page was told it had a window, and no tab came. The same happened to a `target=_blank` link.
- An approved agent works in the Agent Space, which is usually not on screen, so its click on such a link did nothing. A page the person had just left lost its window too.

## What landed
- `on_opened` finds the opening tab in whichever Space holds it (`strip_holding`), as `dialog::on_dialog` does.
- `Event::TabOpened`: a tab whose `opener` is in a Space off screen goes into that Space, right after its page, or after the pair its page is in (`Strip::insert_after`). It is on that Space's store, and private when its page is.
- It opens in the background. The Space on screen, its selected tab and the tab the other Space remembers do not change.
- A pop-up nobody asked for is still blocked, and is now listed on its page off screen too.
- `adopt_refused` and `zoom_a_new_view` look in every Space, so a view that went away is made again and a zoomed site opens at its level.

## Left as it is, on purpose
- A `mailto:` or `tel:` link from a page off screen still does nothing: a page nobody looks at should not start another app.

## Numbers
- Every test on the Mac, with #190 merged in: 3,544 passed, 0 failed, 165 ignored.
- In the real app on the Mac, test worlds, the same script on both: 0.1.7 lost the link's tab and the script's window. The new build opened both, beside their page, with their content.
- The script first passed the link on 0.1.7 by mistake: it clicked the link itself, before the Space was left. Corrected, and both builds run again.
- Each of the six parts of the fix was broken on purpose, and a test failed each time.

## Not run
- An agent's click in an approved session, with real clicks on Emblem's own bars: the Mac was in use. The tests and the plain test world go through the same code.
- Windows: shared code, no OS branch.
