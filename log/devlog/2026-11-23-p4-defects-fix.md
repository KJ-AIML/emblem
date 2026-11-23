# 2026-11-23: P4 defects fix (close-out defects 1 to 3)

Branch `p4`, main checkout. Inputs: `2026-11-23-p4-close-out.md` "Defects found" 1 to 3, P4 plan
decisions 9 and 10.

## What changed

- **Defect 1 (a wrong password could later prompt "Update password?").**
  `crates/emblem-domain/src/vault/signin.rs`: the first committed navigation after a send decides
  it. `Sent` gains `settling` (the check at the load of the first committed page, the settle
  check, has been asked) and `early` (checks asked before the settle check and not yet answered;
  the page answers in the order asked).
  - (a) The settle check's answer "a box is still there" means the sign-in was refused: the hold
    is dropped at once (`Step::Drop` -> `VaultDropHold`, no prompt, gone from the tracker).
  - (b) A commit after the settle check was asked drops the hold: it never settles it.
  - (c) Kept: the check at the commit (M1: no forms script yet, answers "a box") never drops,
    and neither does any earlier answer that arrives after the settle check was asked
    (`early`); "no box" at any check still prompts for the send-time site (SSO); a form gone in
    place (`SignInFormsGone` + 1.5 s) is unchanged; first-step names (`Named`, which hold no
    password) are not touched by a refusal and keep their 5-minute rule; the 45 s window and
    Never are unchanged. Persisted `Sent` rows read the two new fields as their defaults
    (`#[serde(default)]`).
- **Defect 2 ("Not now" never worked).** `apps/emblem/src/ui/save_prompt.rs`: `needs_gesture`
  says yes for every answer (an exhaustive match), and `SavePromptBar::answer` (reached only from
  the buttons' mouse-up and key-down handlers) runs `vault.answerPrompt` with
  `Call::ui_with_gesture()` for Save/Update, Not now and Never. The engine still requires the
  gesture (`Access::Gesture`, unchanged).
- **Defect 3 (the notice bar pushes the page down): accepted, no change** `[decided-by-agent]`
  (controller ruling). It follows the person's click, so it is not an oracle today.

## Tests (written first)

- Domain (`vault::signin`): `a_refused_sign_in_is_dropped_when_its_page_has_loaded` (the
  reproduction: send on A, same-site form again, box at the load -> dropped; then B within the
  window -> nothing), `a_second_navigation_never_settles_a_sign_in`,
  `an_sso_page_with_no_box_at_its_load_prompts_for_the_send_time_site` (and a late answer from
  the commit's check after the settle check was asked is not a refusal),
  `a_refused_second_step_keeps_the_first_step_name`.
- Engine (`tests/vault.rs`): `a_refused_sign_in_never_prompts_after_the_tab_moves_on` (the
  close-out's 127.0.0.1:18471 -> :18472 reproduction, with `t4-user` saved: no prompt, no
  compare), `a_navigation_after_the_settle_check_drops_the_sign_in`,
  `an_sso_redirect_checked_at_its_load_saves_for_the_send_time_site`,
  `not_now_needs_the_gesture_too`. The M1 test
  `a_sign_in_that_loads_a_new_page_is_checked_again_when_it_has_loaded` passes unchanged.
- App (`ui::save_prompt`): `every_answer_needs_the_gesture_and_the_params_are_the_commands`:
  each of the bar's three buttons (`look().buttons`) needs the gesture, and the source check finds
  `Call::ui_with_gesture()` once, in `answer`, with no `b.ui(` and no `Call::ui()` there.

## Mutations (each run, each caught, each reverted)

Run by one script (`perl` edit, test, restore), tree clean after:

| Mutation | Breaks | Failed |
|---|---|---|
| M-a: `if settles` -> `if false` (a refusal keeps waiting) | (a) | domain 2, engine 1 (`a_refused_sign_in_never_prompts_after_the_tab_moves_on`) |
| M-b: drop `\|\| s.settling` in `on_committed` (a later commit re-checks) | (b) | domain 1, engine 1 (`a_navigation_after_the_settle_check_drops_the_sign_in`) |
| M-c1: `settles = true` (every "a box" drops, the commit's too) | (c) M1 / SSO | domain 5, engine 6 (incl. M1 and both SSO tests) |
| M-c2: `settles = s.settling` (early answers not counted) | (c) late commit answer | domain 2 (SSO late-answer case, first-step retry) |
| M-2: `needs_gesture(NotNow) = false` | defect 2 | app 1 (`every_answer_needs_the_gesture_...`) |

## Numbers

- `cargo test -p emblem-domain -p emblem-engine -p emblem-testkit -p emblem`: 2160 passed, 0
  failed, 6 ignored (domain lib 625, `vault::signin` 13; engine `tests/vault.rs` 37; app 790).
- `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`: clean.
- Gates, one at a time: layers, never-abort, purity, unsafe, commands-complete (128 commands):
  all OK. No new `#[allow(`, no gate file touched, no app started.

## Still open

- Defect 3 (accepted): any future vault notice that depends on the keychain would reopen V-M5's
  layout leak (the notice is a flex child of the card and reflows the page); such a notice must
  live in the overlay or out of the card flow.
- A sign-in sent with no navigation (XHR) and refused in place is still decided by the first
  navigation after it within 45 s, which may be to a page with no box (the rule is "the first
  committed navigation decides"; telling it from a script sign-in that then navigates needs more
  than the tracker sees).
- Not driven in the real app this round (no app start): the close-out's live reproduction should
  be re-driven once.
