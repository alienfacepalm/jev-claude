# Updates

jev-claude is installed from a release archive into `~/jev-claude-rust` (or `JEV_INSTALL_DIR`).
Updating means installing the newer release over it: run the installer again. (An install made with
the Windows MSI is updated by installing the newer MSI instead; see
[doc/RUST.md](RUST.md#the-windows-installer-msi).)

`jev-claude` tells you when a newer release is out, and `jev-claude --update` installs it. Nothing
updates by itself.

## Updating with the installer

Run the same install command again (see the [README](../README.md#install)):

```bash
curl -fsSL https://raw.githubusercontent.com/alienfacepalm/jev-claude/master/install.sh | bash
```

```powershell
irm https://raw.githubusercontent.com/alienfacepalm/jev-claude/master/install.ps1 | iex
```

```bat
powershell -NoProfile -ExecutionPolicy Bypass -Command "irm https://raw.githubusercontent.com/alienfacepalm/jev-claude/master/install.ps1 | iex"
```

It downloads the latest release, compares its SHA-256 with the release's `SHA256SUMS`, swaps the
install folder, and prints `updated X -> Y` or `reinstalled version Y` (see
[doc/RUST.md](RUST.md#install-a-release)). The earlier install is kept aside until the new one's
`jev-check` has run, and put back if that fails. `JEV_VERSION=v0.11.0` installs a particular release
instead. Your settings in `~/.jev-claude.env` stay.

A build from source (a git clone you develop in) updates the way any clone does: `git pull
--ff-only`, then `cargo build --release --locked` in `rust/` (see [doc/RUST.md](RUST.md#build)).

An install made with a release up to v0.11.0 as the Node edition (the default then: a clone in
`~/jev-claude`) is not updated by this: running the installer installs the native programs beside
it, in a different folder. See [Upgrading from the Node edition](../README.md#upgrading-from-the-node-edition)
in the README for what to remove (with the commands for Bash, PowerShell and the Command Prompt). An earlier `--rust` install (native programs in
`~/jev-claude-rust`) is updated in place by the same line.

## The check

On every interactive start (stdin and stdout are terminals, `JEV_NO_UPDATE_CHECK` unset),
`jev-claude`:

1. reads `~/.jev-claude/update.json` and, if the last check found a newer version than the one
   installed, prints ``[jev] Update available: X -> Y. Run `jev-claude --update`.``, and prints
   it again after Claude Code exits, whose full-screen view hides the first one;
2. if the last check is older than 6 hours (or missing), stamps the file and starts
   `jev-update-check` detached, which does the actual look and rewrites the file.

Subcommands such as `jev-claude mcp list`, editor process-wrapper launches and piped runs do
neither. Nothing waits on the network, so a slow or absent connection costs the launch nothing.
The notice shown is the result of the previous check, so a release shows up one launch after the
check that finds it. A failed check keeps the last finding and is retried at the same 6-hour
interval. While a session runs, the status line ends its first line with
`update <version>: jev-claude --update`.

The check runs from your home folder, ends itself after 60 seconds at most, and nothing it runs may
ask for a sign-in. Every install of yours shares the one state file, which names the install it is
about, so a clone's finding is not shown to a release install.

The look depends on how jev-claude is installed:

- **A release install** asks for `<releases>/latest`, which redirects to the latest release's tag,
  and compares that version with the installed `package.json`. A `HEAD` request (and up to three
  redirects, as after a repository rename), with no key and nothing about you in it. `JEV_RELEASE_URL` points it at a mirror, as for the installers; a
  mirror that does not redirect (a `file://` folder) is not checked. An HTTP proxy
  (`HTTPS_PROXY`) is not used: behind one the check finds nothing.
- **A git clone** runs `git fetch origin <branch>` (with `GIT_TERMINAL_PROMPT=0`, so a remote that
  wants credentials fails instead of prompting), then compares history and the root
  `package.json`'s version at the fetched commit.

## Applying

`jev-claude --update` must be the first argument. It exits 0 when the install is up to date
afterwards, 1 otherwise. The new version is used from the next start.

- **A release install:** if the latest release is no newer, it says so and stops. Otherwise it
  downloads this platform's installer script from the `master` branch (the line in the
  [README](../README.md#install)) and runs it with `JEV_INSTALL_DIR` set to this install. If the
  latest release cannot be read, or `JEV_VERSION` names a release, it runs the installer without
  comparing. Installer settings in `~/.jev-claude.env`, such as `JEV_VERSION` and `JEV_RELEASE_URL`,
  apply as they do from the shell. The installer asks its usual questions and checks the download's
  SHA-256. It is told it is updating (`JEV_UPDATE=1`), so it leaves your PATH and shell profile as
  they are. If it finishes and the install is still older than the release, that is a failure.
- **Windows:** a running program cannot be deleted, so `--update` first moves its own file to
  `<install>.running.<pid>` beside the install and leaves a copy in its place. The next
  interactive start removes that folder. Other `jev-claude` sessions still running can keep the
  installer from removing the old install, which is then left as `<install>.old.<number>` for you
  to delete; close them first.
- **A Windows MSI install** is not changed: `--update` prints the address of the newer MSI.
- **A git clone:** it fetches, fast-forwards with `git merge --ff-only`, and runs
  `cargo build --release --locked` in `rust/`, which does nothing when the programs are current. It
  builds even when there was nothing to fetch, so running it again after a failed build tries the
  build again. A build that exits non-zero is reported as `building the update exited with N`.
  Copies made with `cargo install` are not refreshed: run it again.

## When nothing is changed

The update library refuses to apply, and reports no update available, for a folder that:

- is not a git clone of its own (including one copied inside another repository);
- is on a detached HEAD;
- has uncommitted changes to tracked files;
- has commits that `origin` does not have (a development copy). A copy that is only ahead of
  origin is reported as up to date.

The check never discards anything: it only fetches, and applying only fast-forwards.

## Settings and files

| | |
| --- | --- |
| `JEV_NO_UPDATE_CHECK=1` | Turns off the notice and the background check. Shell or `~/.jev-claude.env` only. |
| `~/.jev-claude/update.json` | `{ checkedAt, available, latest, root }` (and `remote`, for a clone) from the last check, written by `jev-update-check`. Safe to delete. |

There is no automatic update. Applying code that was just fetched, on every launch, would
give anyone with push access to the repository code execution on every user's machine without a
prompt, in the process that also holds the Jev key. `--update` keeps that a decision.

## Tests

`rust/tests/upgrade.rs` covers the release check and `--update` against a loopback releases page
and a stand-in installer. `rust/tests/update.rs` uses real git: a bare repository as
origin, clones made the way a developer makes them (full and `--depth 1`), and real commits
upstream. They check the state of the checkout after each step. The git tests need `git`; neither set needs a network.
