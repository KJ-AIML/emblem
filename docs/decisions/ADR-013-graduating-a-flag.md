# ADR-013: a flag may graduate to on by default (first one: site permissions, #83)

- **Status:** **Accepted 2026-12-23 by the owner's delegation** ("make decision for me and go ahead").
- **Date:** 2026-12-23
- **Decided by:** the Mac controller agent `[decided-by-agent]`.
- **Changes:** adds one rule beside ADR-001's R6 ("new things are off until turned on"). R6 itself is unchanged for every flag not named here.

## Context

R6 keeps every feature beyond the core behind a blueprint flag that defaults to `false`. Some flags stop being "new things" once they've been built, shipped, live-tested on both platforms and used. The first is `flags.site_permissions` ("Let sites ask for the camera and microphone", #80/#81, shipped off in 0.1.4).

With it off, every camera and microphone request is refused at once, so Google Meet or a mic test only says "Microphone blocked for this site". The first real user on Windows 0.1.4 hit exactly that (#83), and only found the reason after being pointed to Settings › Privacy. The switch protects nothing that the ask itself doesn't:
- Emblem's own banner names the site.
- Don't Allow keeps nothing.
- Allow is kept per site, listed, and removable in Settings.
- In a private tab, Allow lasts only for that run.

## Decision

1. **A flag graduates by an ADR that names it.** It's added to `emblem_blueprint::GRADUATED`, and its `Flags::default()` value becomes `true`. The `commands-complete` gate (`check_flags`) accepts a default of `true` only for a name on that list. It also flags a listed name that isn't a flag, or a listed flag that's still off, so the list and the defaults can't drift apart.
2. **Old profiles: once, then the person decides.** A profile written before a flag graduated has the flag turned on **once** when it's read, and the flag's name goes into `Settings::graduated` (hidden from the Settings page). From then on the stored value is the person's choice: turning it off sticks. A stored `false` from before graduation can't be told apart from "never touched", and the switch only lets a site *ask*. Turning it on once is therefore the right default, and the release notes say so.
3. **Graduated now: `site_permissions`** (#83). New and old profiles let sites ask for the camera and microphone. Nothing gets the device until the person presses Allow.

## Consequences

- 0.1.5's release notes need the line: "Sites can now ask to use your camera and microphone (you still choose Allow per site). Turn it off in Settings › Privacy."
- A future graduation is one ADR, one name in `GRADUATED`, one `Flags::default()` value and one `Flags::graduate` arm. The gate and the tests enforce the rest.
