# Plan: routing the VS Code and Cursor extension through Jev (experimental)

Status: implemented on branch `feat/ide-process-wrapper` (commit `d46459d`), not yet built by CI,
not merged. The behaviour contract is [SPEC.md section 10.4](../SPEC.md); this document covers how
it is built, tested and rolled out.

## 1. Problem

`jev-claude` routes a session by starting a local proxy, pointing Claude Code at it
(`ANTHROPIC_BASE_URL`, `ANTHROPIC_MODEL=jev-router` and the custom model option variables) and
then starting `claude`. That only happens when the user types `jev-claude` in a terminal. The
Claude Code extension for VS Code and Cursor starts its own bundled Claude Code, so its chat panel
never goes through Jev.

## 2. How the extension starts Claude Code

The extension has a setting, `claudeCode.claudeProcessWrapper`. When it is set, the extension runs
that program instead of Claude Code, with:

```
<wrapper> <absolute path to the extension's bundled claude(.exe)> <session arguments...>
```

The extension talks to the process over stdin and stdout (stream JSON), so neither is a TTY.

## 3. Approach

Make `jev-claude` usable as that wrapper. No new binary, no new install step: the user points the
setting at the `jev-claude` they already have.

### 3.1 Detecting wrapper mode

`wrapped_claude(args)` in `rust/src/launch.rs` returns the first argument as the Claude Code to
run when all of these hold:

| Check | Why |
|---|---|
| `args` is not empty | nothing to inspect |
| `args[0]` is an absolute path | a prompt, a flag or a relative path is never one |
| its file name, ASCII-lowercased, is `claude` or `claude.exe` | excludes `CLAUDE.md` and other files |
| it is an existing regular file (symlinks followed) | excludes folders and stale paths |

Only the first argument counts. Every ordinary terminal launch (`jev-claude`, `jev-claude -p "..."`,
`jev-claude "fix claude.exe"`, `jev-claude mcp list`) fails at least one check, so terminal
behaviour is unchanged.

Rejected alternatives:

- **An explicit flag such as `--wrap`.** The extension controls the argument list, so a flag can't
  be inserted without a separate wrapper script.
- **An environment variable.** It would have to be set in the editor's environment, which is
  awkward on Windows and leaks into every other process the editor starts.
- **A separate `jev-claude-wrapper` binary.** More to build, ship, sign and document for the same
  result.

### 3.2 Launcher changes (`rust/src/bin/jev-claude.rs`)

1. Collect `argv[1:]` into `cli`.
2. `wrapped = wrapped_claude(&cli)`; when it is `Some`, remove `cli[0]` so the path is never passed
   on to Claude Code.
3. Resolve Claude Code as `wrapped`, falling back to the existing PATH lookup
   (`resolve_command("claude", ...)`).

Everything after that is the existing launch: proxy, model variables, status-line args,
`--add-dir`, signal handling and exit-code passthrough. The first-run offer stays silent because
stdin and stdout aren't TTYs. The program runs through `launch_spec`, so the native build starts
directly and a `.cmd` shim still works.

### 3.3 Settings

The extension starts `jev-claude` without a shell, so the key comes from `~/.jev-router.env`
(already read by `loadEnv`), not from a terminal session's environment.

## 4. Tests (`rust/tests/launcher.rs`)

| Test | Platforms | What it proves |
|---|---|---|
| `only_an_absolute_path_to_a_file_named_claude_is_a_wrapped_claude_code` | all | the detection table in 3.1, including empty args, bare `claude`, flags, prompts, `CLAUDE.md`, a folder named `claude`, a missing file, a later argument and a relative path |
| `as_a_process_wrapper_the_launcher_runs_the_claude_code_it_is_given` | Windows | with a decoy `claude.cmd` on PATH, the given `claude.exe` runs, routing is on, and the decoy and test key never appear |
| `as_a_process_wrapper_the_launcher_runs_the_claude_code_it_is_given` | Unix | with no `claude` on PATH, the given one runs as a routed session, gets the extension's arguments first, and never receives its own path |

These run in CI on Windows (the gating platform), Ubuntu and macOS, with rustfmt and clippy
(`all` + `pedantic`, `-D warnings`).

## 5. Documentation

Per the project rule that docs and the changelog ship with every change:

- `SPEC.md`: section 10 steps 3 and 4, and new section 10.4.
- `README.md`: "In VS Code or Cursor (experimental)" with Windows and macOS/Linux settings,
  limits and how to turn it off.
- `CHANGELOG.md`: new file; 0.14.0 entry under Added and Changed.
- `doc/RUST.md`, `doc/LAYOUT.md`, `doc/README.md`: matching notes and index entries.

## 6. Rollout

1. Push `feat/ide-process-wrapper` and open a pull request against `master`.
2. CI builds and tests on all three platforms. Failures are fixed on the branch with `fix:` or
   `test:` commits. Likely ones, since the change was written without a local Rust toolchain: clippy
   pedantic lints, formatting, platform-specific test details.
3. Review, then a maintainer merges. CI bumps the version (`feat:` gives 0.14.0) and publishes the
   release. If another release takes 0.14.0 first, a follow-up fixes the changelog heading.
4. Install the release locally and set the extension's `claudeCode.claudeProcessWrapper` to the
   installed `jev-claude`.

## 7. Manual verification

1. **Routing:** a prompt in the extension's chat panel gets a reply, and the model shows as
   `jev-router`.
2. **Shutdown:** after closing the panel and reloading the window, no `jev-claude` or `claude`
   process is left running.
3. **Terminal unchanged:** `jev-claude` in a terminal behaves as in 0.13.0.

Findings go into the README's experimental section and the changelog.

## 8. Risks and limits

| Risk | Impact | Mitigation |
|---|---|---|
| On Windows the extension may end `jev-claude` with `TerminateProcess`, which skips its cleanup | the child Claude Code could outlive it briefly; the proxy dies with `jev-claude` | Claude Code should exit when its stdin closes; checked in 7.2. If it doesn't, follow up with a Windows job object so children end with the parent |
| The extension turns off some of its own features while any wrapper is set (seen in 2.1.340) | fewer panel features | documented in the README; the reason the feature is labelled experimental |
| The extension changes how it calls the wrapper | wrapper mode stops being detected and `jev-claude` falls back to the `claude` on PATH | detection is strict, so a change fails safe; revisit if reported |
| Only the chat panel is covered, not the extension's terminal mode | terminal mode isn't routed | documented; the terminal mode can run `jev-claude` directly |

## 9. Rollback

Remove `claudeCode.claudeProcessWrapper` from the editor settings and reload the window. Nothing
else depends on wrapper mode. If the feature itself must go, revert the commit; terminal launches
don't depend on it.
