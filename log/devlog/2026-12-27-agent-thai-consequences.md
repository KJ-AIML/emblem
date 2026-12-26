# 2026-12-27: Thai send and delete buttons, and OK to a page's question, wait for the person (#176)

## What was wrong
- The words that hold a click were 16 English ones. A real submit button was held whatever its name, but a `type=button` that sends by script and says only "ส่ง" or "ลบ" was pressed without asking.
- An agent could answer OK to a page's own `confirm("Delete?")` without asking, once the site was granted.

## What landed
- `THAI_SUBMIT_WORDS` beside the 16. Thai has no spaces, so a word counts wherever it stands in a name, unless it is part of a harmless one ("ส่งออก", export; "ค่าใช้จ่าย", expenses; "ผู้ส่ง", sender).
- Names are read as they look: zero-width characters and Thai's double-typed vowels no longer hide a word, in English either. An English word right against Thai ("กดConfirm") counts.
- OK to a `confirm` or a `prompt` is always held, whatever it says and in any language. The bar quotes the page's question on one line, at most 200 characters. What the agent typed is never shown, and neither text is in the activity log. An `alert` and a Cancel are not held.
- The question the person saw is the only one answered: if it went away meanwhile, the call says the page changed. A question from another site's frame needs that site's grant.
- `emblem-mcp`: `handle_dialog` waits for the person as `act` does, and says so.

## Numbers
- NUMBERS

## `[decided-by-agent]`
- The word list. Beyond the Thai for the 16: withdraw, top up and file (an application, a tax return).
- In doubt, ask. So "ประวัติการชำระเงิน" (payment history) is held though its English is not, and "กลบ" is not on the harmless list, because "เลือกลบ" (choose delete) holds it.
- "ตกลง" (OK) and "จอง" (book) are left out, as OK and book are in English.
- OK to a page's question is held without looking at its words. ADR-010 already says dialog answers are "subject to consequential-action confirmation", so no ADR changes.

## The Mac
The same shared code, no OS branch. Not compiled or run on a Mac here.

## Still open
- Other languages: a script's button named only in Chinese or Japanese, say, is still pressed without asking.
- A name is read up to 80 characters; a word after that is not seen.
- An icon with no name says nothing to match, in any language.
