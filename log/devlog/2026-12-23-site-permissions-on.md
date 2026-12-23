# 2026-12-23: sites may ask for the camera and microphone by default (#83, ADR-013)

The owner: "make decision for me and go ahead". #83 was a must-fix for 0.1.5 that waited on an R6 decision. I decided it `[decided-by-agent]` and recorded the rule in ADR-013, so it doesn't count as an edit to ADR-001.

## What landed
- **`flags.site_permissions` defaults to on.** `Flags::default()` is now written by hand: every flag is `false` except the names in `emblem_blueprint::GRADUATED`.
- **`Settings::graduated`** (hidden from the Settings page, `NOT_ON_THE_PAGE`). `Settings::from(Stored)` turns each graduated flag on once in a profile that hasn't recorded it, then records it. The person's later choice stands.
- **The gate** (`xtask` `commands_complete::check_flags`) accepts a `true` default only for names on `GRADUATED`. It also reports a listed name that isn't a flag, or a listed flag that's off. This is a gate edit made on the owner's delegation; it is narrow, and every other flag is still held to R6.
- **Tests:**
  - `a_graduated_flag_is_turned_on_once_and_then_the_persons_choice_stands`: a 0.1.4 profile with `false` gets it on, a later off sticks, a bare `{}` has it on, and a broken `graduated` is read as empty.
  - `every_flag_defaults_off_but_the_graduated_ones`
  - `site_permissions_defaults_on_with_its_settings_switch`
  - `only_a_graduated_flag_may_default_on` (the gate)
  - updated: the stored-flags reader and the Settings R6 test
- **Docs:** the parity doc row for camera and microphone.

## Still open
- The 0.1.5 release notes need the line from ADR-013's Consequences.
- On Windows, a live check that a fresh 0.1.5 profile asks on Meet and mic-test pages (#80/#81 already passed with the switch on).
