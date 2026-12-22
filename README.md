# Doc Chain print agent

A native print agent for [Doc Chain](https://docchain.app).
It runs on a machine on the customer's network, waits for print jobs, checks
each job's stamped copies against the hash Doc Chain gives, prints them, and
reports what happened. People who print through an agent never handle a PDF.

This is the Rust replacement for Doc Chain's TypeScript/Docker agent
(`apps/print-agent` there; backlog PRN-4). It reads the same `agent.json`.

![Screenshot of Doc Chain Printer Agent Windows UI](docchain-printer-agent-screenshot.png)

**Status: Beta.** The service, the tray app and the installer
(MSI) work. To install, see [INSTALL.md](INSTALL.md).

- Managed organizations only. End-to-end organizations keep the Docker agent
  for now: the agent fails their jobs with a message saying so.
- Prints to IPP printers (`ipp://`, `ipps://`). It asks each printer what it
  takes and sends PDF when it can. Otherwise it renders the pages with pdfium
  and sends PWG raster or URF, which covers printers that refuse PDF over IPP
  with status `0x040a`.
- Prints to printers installed in Windows (`queue` connections, by the name
  Windows shows). pdfium renders each page and draws it with the printer's own
  driver, so any printer Windows can print to works: USB, WSD, vendor drivers.
  Pages are shrunk to fit the printable area (never enlarged), centred, and
  turned to match the paper. Grayscale unless the printer has `"color": true`.
- Runs as a Windows service (`DocChainPrintAgent`), with a tray app for
  status and settings, installed by one MSI.

## Building from source

You need Windows 10 or 11 (64-bit), Rust (stable, MSVC toolchain), Node.js 24
and pnpm 10. Then:

```powershell
powershell -ExecutionPolicy Bypass -File scripts/build-msi.ps1
```

It fetches WiX 3.14.1 and pdfium (each checked against a pinned SHA-256),
builds the agent and the tray app in release mode, and writes
`dist\DocChainPrintAgent-<version>-x64.msi` with its `.msi.sha256` beside it.
`-SkipBuild` packages executables already in `target
elease`.

The installer (`installer/Product.wxs`) installs the service, the tray app
(started at every user's sign-in with `--sign-in`; each user can turn that
off), pdfium and `THIRD-PARTY-NOTICES.txt` into `C:\Program Files\DocChain\PrintAgent`,
and puts that folder on `PATH`. It runs `docchain-print-agent service prepare`
as SYSTEM to make the settings folder, and leaves that folder in place when it
is removed. A newer MSI replaces an older one (fixed `UpgradeCode`).

## Build and run

You need Rust (stable, MSVC toolchain on Windows) and pdfium:

```powershell
scripts/fetch-pdfium.ps1          # pdfium.dll into pdfium/ (pinned, hash-checked)
cargo build --release
cargo test --workspace
```

Add the agent in Doc Chain first: **Printing → Printers → Print agents → Add
print agent**, and copy its key (`dck_...`, shown once).

### As a Windows service

In a terminal opened as administrator:

```powershell
docchain-print-agent service install           # registers and starts DocChainPrintAgent
$env:DOCCHAIN_AGENT_KEY = "dck_..."
docchain-print-agent setup --api-url https://docchain.example.com/api --from agent.json
docchain-print-agent status                    # any user
```

`setup` tests the address and key with Doc Chain before saving. `--from`
takes the printers (and everything else) from an `agent.json`; without it the
current printers are kept. The service restarts the agent whenever settings
change. `service uninstall`, `service start` and `service stop` do what they
say.

- **Account:** the service runs as LOCAL SERVICE, starts with Windows, and is
  restarted by Windows if it stops unexpectedly.
- **Settings:** `%ProgramData%\DocChain\PrintAgent`. Only SYSTEM,
  Administrators and the service can open the folder. It holds `agent.json`
  (no key), `key.dpapi` (the key, encrypted with DPAPI for this computer),
  `state\` and `logs\` (daily files, 14 kept).
- **Control pipe:** `\\.\pipe\docchain-print-agent`, local only. Anyone signed
  in may read status, log and settings; the key is never sent back, only its
  public prefix. Saving settings, testing a connection, probing printers and
  printing a test page need a caller running as administrator (past UAC).

`docchain-print-agent serve --dir <folder>` runs the same work in a console,
for development.

### The tray app

`docchain-print-tray.exe` puts the agent in the notification area. Its icon
shows the service's state (green online, amber trouble or not set up, red
stopped or not running), and its tooltip says why. Clicking it opens a
window with:

- **Status:** Doc Chain's address and last answer, the printers as reported,
  and the latest jobs.
- **Log:** the service's recent log, following live.
- **Settings:** the current settings, read-only, and whether the tray icon
  shows when you sign in to Windows. It is your own setting, so it needs no
  administrator. Installed by the MSI, the machine's `Run` entry starts the
  tray for everyone (`--sign-in`) and the box keeps your choice in
  `HKCU\Software\DocChain\PrintAgent` (`StartAtSignIn`, 0 for off); without
  it, the box adds or removes an entry under your own `Run` key.

The tray runs as the signed-in user and changes nothing. **Change
settings…** (or **Set up**) starts a second copy with `--settings` as
administrator, through UAC. That window edits the address, replaces the key
(never shown, only its prefix), adds and removes printers (network IPP
addresses, or installed Windows printers from a list), tests the connection,
checks a printer and prints a test page. **Find network printers** lists the
IPP printers that answer on the local network, to add with one click. Saving
restarts the agent with the new settings.
Closing the main window hides it to the tray. **Close the tray icon** ends
the tray app only: the service keeps printing. `--hidden` starts it without
the window.

To build it, run `pnpm install` then `pnpm tauri build` in `apps/tray`
(Node.js 24, pnpm 10). That gives `target/release/docchain-print-tray.exe`.
`pnpm tauri dev` runs it with live reload.

### In the foreground, from a file

```powershell
copy agent.example.json agent.json   # edit apiUrl and printers
$env:DOCCHAIN_AGENT_KEY = "dck_..."
target/release/docchain-print-agent run --config agent.json
```

Name each printer the same on Doc Chain's Printers screen, with the same
connection. The agent reports its printers every two minutes, with their
make, model and state read from the printers themselves (for Windows printers,
the driver and the queue's state). With `"discoverQueues": true` it also
reports every Windows printer that is not configured, so they can be added in
Doc Chain without editing `agent.json`.

### Checking a printer

```powershell
docchain-print-agent printers                                         # Windows printers, by name
docchain-print-agent discover                                         # IPP printers on the network
docchain-print-agent probe ipp://10.0.0.169/ipp/print
docchain-print-agent probe "Front office HP"                          # a Windows printer
docchain-print-agent print-file ipp://10.0.0.169/ipp/print some.pdf   # prints a page
docchain-print-agent print-file "Microsoft Print to PDF" some.pdf --output out.pdf
docchain-print-agent test-page ipp://10.0.0.169/ipp/print             # prints the test page
docchain-print-agent convert some.pdf out.pwg --kind pwg --dpi 300    # inspect the raster
```

`probe` is read-only: for an IPP printer it asks what the printer takes and
says which format the agent would send.

`discover` asks the network for `_ipp._tcp` and `_ipps._tcp` printers
(DNS-SD) through Windows' own DNS client, so it needs no firewall rule of its
own. It suggests each printer by IP address, over `ipps://` when the printer
offers it: Windows does not resolve `.local` host names for every program.
Printers sign their own certificates, so an `ipps://` printer needs
`acceptInvalidCerts`; the connection is still encrypted.

`test-page` prints a page the agent writes itself (the printer, connection,
computer, time, gray steps and, with `--color`, color patches), the same way
it prints jobs.

Printers that never reach paper ("Microsoft Print to PDF" on `PORTPROMPT:`,
`FILE:` or `nul:` ports such as OneNote) are refused for jobs and left out of
discovery. `print-file --output` can still use them, which is how the tests
check the Windows path without paper.

### How Windows jobs are followed

The agent reports the spooler's job number to Doc Chain as the printer job,
then checks the job in the queue. The job counts as printed when the spooler
marks it printed or complete, or when it leaves the queue (Windows removes a
job once the printer has it). Deleted from the queue before printing counts
as failed. Out of paper, offline or an error keeps it waiting, with the
reason in the log.

### Updates

The agent installs its own updates, but only ones signed with Doc Chain's
update key. Each release carries `<installer>.update.json`, a statement of the
product, version, platform, installer file, size and SHA-256, and
`<installer>.update.json.sig`, an Ed25519 signature over the statement's exact
bytes. The release workflow signs it with the `UPDATE_SIGNING_KEY` secret; the
public half is `update-key.pub`, compiled into the agent (`none` turns updates
off). `crates/update` holds the statement and the checks; `crates/release` is
the tooling (`keygen`, `statement`, `sign`, `verify`), never shipped.

The service runs as LOCAL SERVICE and cannot install software, so the
installer registers a scheduled task, `\DocChain\Print agent update`, that
runs `docchain-print-agent update run` as SYSTEM daily at 03:00 (with up to
two hours' random delay) and 15 minutes after Windows starts. It asks Doc
Chain for `<apiUrl>/downloads/print-agent/update.json` and `.sig` (Doc Chain
relays them from the latest release), checks the signature, the product and
the platform, and does nothing unless the version is newer. It downloads the
installer, checks its size and SHA-256, and starts `msiexec /qn` on it, which
replaces the agent and restarts the service. What it found is in
`state\update.json`; its log is `logs\update.*.log`, and msiexec's
`logs\update-<version>.log`.

Neither Doc Chain nor GitHub can make the agent install something the key did
not sign, and an older version is never installed. The **Install updates
automatically** setting (`autoUpdate`, on by default) turns the automatic part
off, for organizations that approve each version first. Then:

```powershell
docchain-print-agent update check     # is a newer signed version out? installs nothing
docchain-print-agent update install   # as administrator: install it now
docchain-print-agent update status    # what the last check found
```

## Configuration

| Field                           | Meaning                                                                                                               |
| ------------------------------- | --------------------------------------------------------------------------------------------------------------------- |
| `apiUrl`                        | The Doc Chain API, including any prefix (the hosted build serves it under `/api`)                                     |
| `key`                           | The agent's key; better in `DOCCHAIN_AGENT_KEY`                                                                       |
| `printers[]`                    | `{ name, connection }`, where `connection` is `{ kind: "ipp", uri }` or `{ kind: "queue", name }` (a Windows printer) |
| `printers[].acceptInvalidCerts` | For `ipps://` printers with a self-signed certificate                                                                 |
| `printers[].color`              | Print in color when the printer has it (default grayscale)                                                            |
| `discoverQueues`                | Also report the Windows printers not listed here (false)                                                              |
| `stateDir`                      | Where the agent keeps its state (`./state`; `PRINT_AGENT_STATE_DIR` overrides)                                        |
| `watchMinutes`                  | How long to follow a sent job before leaving it as sent (30)                                                          |
| `userName`                      | The job owner printers show ("Doc Chain")                                                                             |
| `pdfiumDir`                     | Where `pdfium.dll` is (default beside the executable, else `./pdfium`)                                                |

The state directory holds `handled-jobs.json`: every job the agent has
started. A job is written there before anything reaches the printer, so a
restart never prints a controlled copy twice. A job that was mid-print when
the agent stopped is reported as failed ("check the printer, then print again").

It also holds `instance-id`, this copy's name, sent with every request as
`x-docchain-agent-instance`. Doc Chain gives each job to the copy that
fetches it first. If two copies run with the same key (an old one left
running, say), the other one logs that and leaves the job alone instead of
printing it a second time. Doc Chain's Print agents page warns when two
copies report at once. Run one copy per key.

## Layout

| Crate             | What                                                                                 |
| ----------------- | ------------------------------------------------------------------------------------ |
| `crates/protocol` | The wire contract: serde types and checks, tested against `contract/`                |
| `crates/ipp`      | IPP client: Print-Job, Get-Job-Attributes, Get-Printer-Attributes, format choice     |
| `crates/raster`   | PWG raster and URF encoders                                                          |
| `crates/render`   | PDF pages to bitmaps and raster with pdfium                                          |
| `crates/spooler`  | Windows printers: list, print through GDI, follow jobs                               |
| `crates/winsys`   | DPAPI, folder permissions, pipe security, admin checks, elevation, DNS-SD, sign-in   |
| `crates/ipc`      | The control pipe's messages and client, shared with the tray app                     |
| `crates/update`   | Signed update statements: Ed25519 signing and the checks before installing           |
| `crates/release`  | Release tooling, not shipped: the update-signing key, writing and signing statements |
| `crates/agent`    | Config, Doc Chain client, the poll loop, printing, the service, updates and the CLI  |
| `apps/tray`       | The tray app: React + Vite UI, and `src-tauri` (Tauri 2) speaking to the service     |

`unsafe` code is only in `crates/spooler/src/win.rs` and `crates/winsys`.

`contract/` is copied from Doc Chain's `packages/print-protocol` (JSON Schema
and sample messages); `scripts/sync-contract.ps1` refreshes it.

pdfium (BSD-3-Clause / Apache-2.0) comes from
[bblanchon/pdfium-binaries](https://github.com/bblanchon/pdfium-binaries);
its licence is fetched to `pdfium/LICENSE` and ships with the agent.
