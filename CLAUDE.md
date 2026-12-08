# Doc Chain print agent

Native print agent for Doc Chain (`../docchain`, a closed-source QMS: FDA 21
CFR Part 11, ISO 13485). Rust workspace; Windows first. See README.md for
what it does and how to run it.

## Commands

```sh
powershell scripts/fetch-pdfium.ps1   # once: pdfium.dll into pdfium/ (tests need it)
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
cargo run -p docchain-print-agent -- probe ipp://<printer>/ipp/print   # read-only
cargo run -p docchain-print-agent -- printers                          # Windows printers
```

## Rules

1. `contract/` is generated in Doc Chain (`packages/print-protocol`, zod is the
   source of truth). Never edit it here: change Doc Chain, regenerate there,
   then `scripts/sync-contract.ps1`. `crates/protocol` must parse every fixture.
2. Never print a controlled copy twice: a job is recorded in the state
   directory (`state.rs`) before anything reaches the printer.
3. Server messages may gain fields: ignore unknown fields, never deny them.
4. The Doc Chain API is always verified TLS. `acceptInvalidCerts` applies only
   to a configured `ipps://` printer.
5. Do not send jobs to a real printer (`print-file`, a real `run`) without
   Micah's go-ahead: it uses paper. `probe` is read-only and fine.
6. pdfium binds once per process: share the renderer (`printing.rs`), never
   call `Renderer::load` twice.
7. `unsafe` code lives only in `crates/spooler/src/win.rs` and
   `crates/winsys` (the workspace denies it elsewhere). Keep each block small, with a `SAFETY:` comment, and
   every Win32 handle behind a guard that releases it on drop.
8. The API key never leaves the service: the control pipe returns only its
   prefix (`key_hint`). Anything that sends the saved key somewhere (a
   connection test) or changes settings is administrator-only (`control.rs`).
9. Test the Windows path with "Microsoft Print to PDF" and `--output` (no
   paper), never a real queue without Micah's go-ahead (rule 5).

## Plan

Phases (from Doc Chain backlog PRN-4): 1 headless core (done), 2 Windows
spooler for `queue` connections (done), 3 Windows service + Tauri tray app (in progress: service done), 4 MSI,
signing, updater. Later: macOS/Linux (PRN-5), end-to-end orgs (PRN-6).
