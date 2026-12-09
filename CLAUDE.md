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
cargo run -p docchain-print-agent -- discover                          # IPP printers on the network
cd apps/tray && pnpm install && pnpm test && pnpm typecheck           # tray UI
cd apps/tray && pnpm tauri dev                                         # tray app, live reload
cd apps/tray && pnpm tauri build    # target/release/docchain-print-tray.exe (UI embedded)
powershell -ExecutionPolicy Bypass -File scripts/build-msi.ps1   # dist/*.msi + .sha256 + .update.json
cargo run -p docchain-print-agent -- update check                  # read-only
cargo run -p docchain-release -- verify <statement> --public-key update-key.pub
```

A plain `cargo build` of the tray loads its UI from the Vite dev server
(`pnpm dev`); only `pnpm tauri build` embeds `apps/tray/dist`.

## Rules

1. `contract/` is generated in Doc Chain (`packages/print-protocol`, zod is the
   source of truth). Never edit it here: change Doc Chain, regenerate there,
   then `scripts/sync-contract.ps1`. `crates/protocol` must parse every fixture.
2. Never print a controlled copy twice: a job is recorded in the state
   directory (`state.rs`) before anything reaches the printer.
3. Server messages may gain fields: ignore unknown fields, never deny them.
4. The Doc Chain API is always verified TLS. `acceptInvalidCerts` applies only
   to a configured `ipps://` printer.
5. Do not send jobs to a real printer (`print-file`, `test-page`, a real `run`)
   without Micah's go-ahead: it uses paper. `probe` and `discover` are
   read-only and fine.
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
10. The tray app only talks to the service over the control pipe. It never
    reads `%ProgramData%\DocChain\PrintAgent` or the key itself. Changes go
    through its settings window, which runs elevated (`--settings`, started
    with UAC by `winsys::run_elevated`). The tray itself never runs elevated.
11. Keep `@tauri-apps/api` and `@tauri-apps/cli` on the same minor version as
    the `tauri` crate (the CLI refuses to build otherwise).
12. The update-signing secret exists only as the `UPDATE_SIGNING_KEY` Actions
    secret. Never read, print, copy or commit it; `update-key.pub` holds the
    public half. Test updates with a throwaway key (`docchain-release keygen`
    into the scratchpad, and `DOCCHAIN_UPDATE_PUBLIC_KEY` at build time),
    never the real one. An update is installed only if signed, for this
    product and platform, newer, and the installer's size and SHA-256 match
    (`crates/update`, `update.rs`): keep every one of those checks.

## Plan

Phases (from Doc Chain backlog PRN-4): 1 headless core (done), 2 Windows
spooler for `queue` connections (done), 3 Windows service + Tauri tray app
(done: service, tray, discovery, test page, start at sign-in), 4 release (in
progress): MSI (done: `installer/Product.wxs`, WiX 3.14.1, INSTALL.md),
downloads served by Doc Chain with the SHA-256 (done), signed updates (built:
the SYSTEM task `update run`, `crates/update`, `crates/release`; needs the
real key), and Authenticode signing once there is a certificate. Public
repositories: Doc Chain `docs/plans/print-agent-public-repos.md`. Later: macOS/Linux (PRN-5), end-to-end orgs (PRN-6).
