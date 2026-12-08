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

## Plan

Phases (from Doc Chain backlog PRN-4): 1 headless core (done), 2 Windows
spooler for `queue` connections, 3 Windows service + Tauri tray app, 4 MSI,
signing, updater. Later: macOS/Linux (PRN-5), end-to-end orgs (PRN-6).
