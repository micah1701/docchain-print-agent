# Doc Chain print agent

A native print agent for [Doc Chain](https://github.com/micah1701/docchain).
It runs on a machine on the customer's network, waits for print jobs, checks
each job's stamped copies against the hash Doc Chain gives, prints them, and
reports what happened. People who print through an agent never handle a PDF.

This is the Rust replacement for Doc Chain's TypeScript/Docker agent
(`apps/print-agent` there; backlog PRN-4). It reads the same `agent.json`.

**Status: phase 2, a headless command-line agent for Windows printers and
IPP printers.**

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
- The Windows service, the tray app and the installer come in later phases.

## Build and run

You need Rust (stable, MSVC toolchain on Windows) and pdfium:

```powershell
scripts/fetch-pdfium.ps1          # pdfium.dll into pdfium/ (pinned, hash-checked)
cargo build --release
cargo test --workspace
```

Add the agent in Doc Chain first: **Printing → Printers → Print agents → Add
print agent**, and copy its key (`dck_...`, shown once). Then:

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
docchain-print-agent probe ipp://10.0.0.169/ipp/print
docchain-print-agent probe "Front office HP"                          # a Windows printer
docchain-print-agent print-file ipp://10.0.0.169/ipp/print some.pdf   # prints a page
docchain-print-agent print-file "Microsoft Print to PDF" some.pdf --output out.pdf
docchain-print-agent convert some.pdf out.pwg --kind pwg --dpi 300    # inspect the raster
```

`probe` is read-only: for an IPP printer it asks what the printer takes and
says which format the agent would send.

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

## Configuration

| Field                          | Meaning                                                                                  |
| ------------------------------ | ---------------------------------------------------------------------------------------- |
| `apiUrl`                       | The Doc Chain API, including any prefix (the hosted build serves it under `/api`)        |
| `key`                          | The agent's key; better in `DOCCHAIN_AGENT_KEY`                                          |
| `printers[]`                   | `{ name, connection }`, where `connection` is `{ kind: "ipp", uri }` or `{ kind: "queue", name }` (a Windows printer) |
| `printers[].acceptInvalidCerts` | For `ipps://` printers with a self-signed certificate                                    |
| `printers[].color`             | Print in color when the printer has it (default grayscale)                               |
| `discoverQueues`               | Also report the Windows printers not listed here (false)                                 |
| `stateDir`                     | Where the agent keeps its state (`./state`; `PRINT_AGENT_STATE_DIR` overrides)            |
| `watchMinutes`                 | How long to follow a sent job before leaving it as sent (30)                             |
| `userName`                     | The job owner printers show ("Doc Chain")                                                |
| `pdfiumDir`                    | Where `pdfium.dll` is (default beside the executable, else `./pdfium`)                    |

The state directory holds `handled-jobs.json`: every job the agent has
started. A job is written there before anything reaches the printer, so a
restart never prints a controlled copy twice. A job that was mid-print when
the agent stopped is reported as failed ("check the printer, then print again").

## Layout

| Crate             | What                                                                                 |
| ----------------- | ------------------------------------------------------------------------------------ |
| `crates/protocol` | The wire contract: serde types and checks, tested against `contract/`                |
| `crates/ipp`      | IPP client: Print-Job, Get-Job-Attributes, Get-Printer-Attributes, format choice     |
| `crates/raster`   | PWG raster and URF encoders                                                          |
| `crates/render`   | PDF pages to bitmaps and raster with pdfium                                          |
| `crates/spooler`  | Windows printers: list, print through GDI, follow jobs (the only `unsafe` code)      |
| `crates/agent`    | Config, Doc Chain client, the poll loop, printing, and the `docchain-print-agent` CLI |

`contract/` is copied from Doc Chain's `packages/print-protocol` (JSON Schema
and sample messages); `scripts/sync-contract.ps1` refreshes it.

pdfium (BSD-3-Clause / Apache-2.0) comes from
[bblanchon/pdfium-binaries](https://github.com/bblanchon/pdfium-binaries);
its licence is fetched to `pdfium/LICENSE` and ships with the agent.
