# sharexcli

`sharexcli` uploads files with ShareX from scripts and agents. It uses the same settings, destinations, routes and
secret store as the ShareX Canary app beside it. It never asks a question, opens a window or needs a display.

## Set up KovaForge Docs

```sh
sharexcli instance add kovaforge
sharexcli instance set kovaforge --secret-stdin apiToken < token-file
sharexcli route set md kovaforge
sharexcli doctor
```

Secrets are read from stdin only. Do not put a token on the command line.

Without the `route set` line a `.md` file goes to the default text destination. Add a route for each file type that
should go to KovaForge. KovaForge takes files up to 25 MB and 200 uploads an hour.

## Commands

| Command | What it does |
|---|---|
| `upload <file>` | Uploads a file under its own name |
| `upload --text <text>` | Uploads text (`text.txt` unless `--name` is given) |
| `upload --pipe` | Uploads stdin (`stdin.txt` or `stdin.bin` unless `--name` is given) |
| `instance list\|add\|set\|duplicate\|rename\|remove` | Manages destination instances |
| `route list\|set\|remove\|explain\|migrate` | Manages which destination a file goes to |
| `providers list` | Lists the uploader types and their settings |
| `doctor` | Shows the settings folder, the secret store and what each instance still needs |

Upload options:

- `--name <name>`: upload under this file name.
- `--instance <name-or-id>` or `--uploader <target>`: choose the destination.
- `--as-file`: use the file destination, whatever the extension.
- `--explain`: print where the upload would go, and do not upload.
- `--randomize`: upload under a random name. `--no-randomize` is accepted and is the default.
- `--timeout <seconds>`: give up after this long (default 300).

Every command takes `--json`, `--quiet`, `--portable`, `--sandbox`, `--help` and `--version`.
Unknown options are errors. A value that starts with `-` is written with `=`, as in `--text=-n`; without it the
command reports wrong usage and does nothing.

`sharex instance`, `sharex route` and `sharex upload` keep their earlier output. Use `sharexcli` in scripts.

## Output

stdout holds only the result: the bare link, or with `--json` one JSON object. Everything else goes to stderr.

```sh
$ sharexcli upload notes.md --json
{"destination":"KovaForge","filename":"notes.md","size":8,"type":"text/markdown","url":"https://kovaforge.org/docs/<id>/notes.md"}
```

`url`, `filename`, `size` and `type` are always there after an upload. `deletionUrl` is there when the destination
gives one.

A link that holds one of your stored credentials is not printed: the command fails with the code `secret_in_link`,
and the file may already be on the server.

An error with `--json` is an object with a message and a stable code:

```json
{"code":"auth_failed","error":"..."}
```

| Code | Meaning |
|---|---|
| `usage` | Wrong command or option |
| `not_configured` | No such destination, or it lacks a setting |
| `file_not_found`, `read_failed` | The input could not be read |
| `upload_disabled` | Uploading is turned off in ShareX or by the system |
| `auth_failed` | The server refused the credential (401, 403) |
| `too_large` | The server refused the size (413) |
| `rate_limited` | Too many uploads (429) |
| `timeout` | No answer within the time limit |
| `no_link` | The destination returned no link |
| `upload_failed` | Any other upload error |
| `extensions_failed` | The destination extensions did not start |
| `secret_store` | The secret store could not be read |
| `sandbox` | `--sandbox` saves nothing, so a change was refused |
| `migration_failed` | `route migrate` failed |
| `failed` | Any other error |

## Exit codes

| Code | Meaning |
|---|---|
| 0 | OK |
| 1 | Failed |
| 2 | Wrong usage |
| 3 | Not configured |

`doctor` exits 3 when an instance or the `.md` destination is not ready, and 1 for any other problem.

## Settings folder

`sharexcli` reads and writes the same folder ShareX Canary uses:

- **Installed:** `sharex-canary` in the local data folder (`~/.local/share/sharex-canary` on Linux, `%LOCALAPPDATA%\sharex-canary` on Windows).
- **Portable** (`Portable` file beside the executable/launcher, `--portable`, or `-p`): `ShareX` beside the executable or launcher root.
- **Sandbox** (`--sandbox`): a temporary per-process folder (`sharex-canary-sandbox-<pid>`); reads and writes no settings or secrets. `--sandbox` always overrides portable mode.

That folder holds `ApplicationConfig.json`, `HotkeysConfig.json`, `UploadersConfig.json`, `FileTypeRoutes.json`,
`known_hosts` and the secrets. Custom folder settings do not move it. `doctor` prints the resolved folder. Sign-ins
that need a browser are done in the app.

## Where it is

- Windows: `sharexcli.exe` beside `sharex.exe`.
- macOS: `ShareX.app/Contents/MacOS/sharexcli`.
- Linux tarball, `.deb` and `.rpm`: `sharexcli` on `PATH`.
- Linux AppImage: `ShareX-Canary-....AppImage --cli <command>`.

### Upgrading a Linux install

If ShareX was installed before `sharexcli` existed, updating from inside ShareX does not put `sharexcli` on `PATH`:
install the new package (or run the new `install.sh`) once. After that, the copy on `PATH` stays at the version you
installed, even when ShareX updates itself. Install the newer package again to update it.

## Not included yet

Screen capture, recording, indexing a folder, OpenClaw plugin export and importing XerahS settings. Uploads made
with `sharexcli` are not added to ShareX History.
