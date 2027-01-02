# Changelog

Notable changes to jev-claude, newest first. Each release's version comes from its commit
prefixes (see [Versions and commit messages](README.md#versions-and-commit-messages)); every change
that ships adds its entry here, under the version it will be released as, in the same pull request.
Releases up to 0.13.0 are listed only on the
[GitHub releases page](https://github.com/alienfacepalm/jev-claude/releases).

## 0.16.0

### Added

- **`jev-claude` says when a newer release is out.** On an interactive start it prints
  `[jev] Update available: X -> Y. Run `jev-claude --update`.`, from a background look at the
  releases page made at most every six hours. A launch never waits for it. `JEV_NO_UPDATE_CHECK=1`
  turns it off.
- **`jev-claude --update`.** Runs the release installer over the current install, or fast-forwards
  and builds a git clone. A Windows MSI install is pointed at the newer MSI instead.
- From 0.15.1 or earlier, run the install line once; `--update` works from then on.

### Fixed

- **New models are now picked up on a Claude subscription.** The account's model list was only read
  when Claude Code asked for it, which it does with an API key and not with a subscription, so
  subscribers stayed on the versions built into the release. The proxy now asks for the list itself.

### Changed

- `--update` as the first argument is now `jev-claude`'s own and is no longer passed to Claude Code.

## 0.14.0

### Added

- **Experimental: routing in the VS Code and Cursor extension.** Set the Claude Code extension's
  `claudeCode.claudeProcessWrapper` setting to the `jev-claude` program, and the extension's chat
  panel is routed like a terminal session. `jev-claude` runs the extension's own bundled Claude
  Code, so the two stay on matching versions. Only chat sessions are routed: the helper commands
  the extension runs through the same program (the folder-trust check, the hook and permission
  editors, sign-in) run untouched, and chat sessions get no Jev status line. See
  [In VS Code or Cursor](README.md#in-vs-code-or-cursor-experimental) and SPEC 10.4.

### Changed

- The launcher now treats a first argument that is an absolute path to an existing file named
  `claude` or `claude.exe` (executable, on macOS and Linux) as the Claude Code to run, and does not
  pass it on. Before, such an argument was passed to Claude Code as part of the prompt. Prompts,
  flags, relative paths and other files are unaffected.

### Fixed

- On Windows, Claude Code now ends when `jev-claude` is ended abruptly (for example by Task Manager,
  or by an editor stopping its process wrapper). Before, it could keep running on its own. Programs
  Claude Code started are not affected.
