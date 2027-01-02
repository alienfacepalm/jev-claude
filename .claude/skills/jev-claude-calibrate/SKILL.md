---
name: jev-claude-calibrate
description: Check whether jev-claude and the account's Claude models are up to date, and update with the release installer. `check` only reports.
disable-model-invocation: true
allowed-tools: Bash(jev-check *) PowerShell(jev-check *)
---

!`jev-check ; echo ""`

One command to see what is new and bring the install up to date. The report above is `jev-check`:
it lists the model each tier was tuned for, the models the account offers, and any model newer than
the tuning. Arguments: `$ARGUMENTS` (empty updates when something is newer; `check` only reports).

If the text above says `jev-check` was not found or is not recognized, jev-claude is not installed
(or this terminal predates it). Say so and point to `/jev-installer:install` or the README's
install line for the user's system, then stop.

## 1. Compare installed and latest

- Installed version: `version` in `package.json` inside the install folder (`JEV_INSTALL_DIR`, else
  `~/jev-claude-rust`). Read that file; do not run `jev-claude --version` (it passes through to Claude Code).
- Latest release: `gh release view --repo alienfacepalm/jev-claude --json tagName -q .tagName`, or
  without `gh`: `curl -fsSL https://api.github.com/repos/alienfacepalm/jev-claude/releases/latest`
  and read `tag_name`. The installer only ever installs the latest **release**, not `master`, so a
  merged change counts only once its `chore(release)` tag exists.
- Models: from the report, the tiers the account offers a newer model than the tuned one, and the
  tiers it does not offer at all.

Print one short table: installed vs latest release, and per tier tuned vs newest on the account.
Then say in a sentence what is out of date. Routing already uses the account's newest model per tier
at runtime; an out-of-date tuning only changes the fallback ids and the "new model" notice.

## 2. Update (skip when the arguments are `check`, or nothing is newer)

- **A newer release exists:** run the installer line, exactly as `/jev-installer:install` step 1
  gives it for the user's shell. Run it without any yes option, on its own, so the user approves
  it. It replaces the programs, keeps the settings and `~/.jev-claude.env`, and ends with `jev-check`.
  Never set `JEV_ASSUME_YES` yourself, never read `~/.jev-claude.env`, never ask for a key here.
- If the installer cannot replace the install folder, because a running `jev-claude` (on Windows
  that includes this session when it was started by `jev-claude`) holds the programs open, do not
  retry: tell the user to exit and run `jev-claude --update` (releases before 0.16.0: the same
  installer line) in their own terminal.
- **The release is current but the account has a model newer than the tuning:** an install cannot
  fix that. In a clone of the repository (`Mode repository` in the report) offer
  `/jev-calibrate retune`, which edits `rust/src/config.rs`, measures, and works on a branch. In an
  installed copy, say the tuning ships in the next release.

## 3. Finish

Say what changed in one or two lines (old version to new, or "already current"). If the install was
updated, remind the user to exit this session and start `jev-claude` again: a running session keeps
the old programs until it restarts.
