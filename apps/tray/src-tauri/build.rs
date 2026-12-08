fn main() {
    // The web UI is built by `pnpm build` (or served by `pnpm tauri dev`).
    // A plain `cargo build` or `cargo test` of the workspace embeds whatever
    // is in ../dist, so give it a placeholder page when nothing was built.
    let dist = std::path::Path::new("../dist");
    if !dist.join("index.html").exists() {
        std::fs::create_dir_all(dist).expect("create ../dist");
        std::fs::write(
            dist.join("index.html"),
            "<!doctype html><title>Doc Chain print agent</title>\
             <p>The tray's web UI was not built: run <code>pnpm build</code> in apps/tray.</p>",
        )
        .expect("write the placeholder page");
    }
    tauri_build::build();
}
