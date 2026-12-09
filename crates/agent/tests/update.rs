//! Signed updates against a stand-in for Doc Chain's download routes.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use docchain_print_agent::update::{download, latest};
use docchain_update::{PLATFORM, PRODUCT, Statement};
use sha2::{Digest, Sha256};

const SEED: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
const OTHER_SEED: &str = "Hx4dHBsaGRgXFhUUExIREA8ODQwLCgkIBwYFBAMCAQA=";
const MSI: &[u8] = b"pretend this is an installer";

/// Serves `files` under /api/downloads/print-agent/.
async fn doc_chain(files: HashMap<String, Vec<u8>>) -> String {
    async fn file(
        State(files): State<Arc<HashMap<String, Vec<u8>>>>,
        Path(name): Path<String>,
    ) -> impl IntoResponse {
        match files.get(&name) {
            Some(bytes) => (StatusCode::OK, bytes.clone()).into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
        }
    }
    let router = Router::new()
        .route("/api/downloads/print-agent/{name}", get(file))
        .with_state(Arc::new(files));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://127.0.0.1:{port}/api")
}

fn release(version: &str, installer: &[u8], signed_with: &str) -> HashMap<String, Vec<u8>> {
    let file = format!("DocChainPrintAgent-{version}-x64.msi");
    let statement = docchain_update::to_json(&Statement {
        product: PRODUCT.into(),
        version: version.into(),
        platform: PLATFORM.into(),
        file: file.clone(),
        size: MSI.len() as u64,
        sha256: hex::encode(Sha256::digest(MSI)),
    });
    let key = docchain_update::signing_key(signed_with).unwrap();
    let signature = docchain_update::sign(statement.as_bytes(), &key);
    HashMap::from([
        ("update.json".to_owned(), statement.into_bytes()),
        ("update.json.sig".to_owned(), signature.into_bytes()),
        (file, installer.to_vec()),
    ])
}

fn trusted() -> ed25519_dalek::VerifyingKey {
    docchain_update::signing_key(SEED).unwrap().verifying_key()
}

#[tokio::test]
async fn a_signed_release_downloads_and_checks_out() {
    let api = doc_chain(release("9.0.0", MSI, SEED)).await;
    let statement = latest(&api, &trusted()).await.unwrap().unwrap();
    assert_eq!(statement.version, "9.0.0");
    let dir = std::env::temp_dir().join(format!("docchain-update-test-{}", std::process::id()));
    let path = download(&api, &statement, &dir).await.unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), MSI);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_release_signed_with_another_key_is_refused() {
    let api = doc_chain(release("9.0.0", MSI, OTHER_SEED)).await;
    let error = latest(&api, &trusted()).await.unwrap_err();
    assert!(error.contains("not signed"), "{error}");
}

#[tokio::test]
async fn a_swapped_installer_is_refused_and_not_kept() {
    let api = doc_chain(release("9.0.0", b"pretend this is malware!!!!!", SEED)).await;
    let statement = latest(&api, &trusted()).await.unwrap().unwrap();
    let dir = std::env::temp_dir().join(format!("docchain-update-swap-{}", std::process::id()));
    let error = download(&api, &statement, &dir).await.unwrap_err();
    assert!(error.contains("SHA-256"), "{error}");
    assert!(!dir.join(&statement.file).exists());
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn no_release_is_not_an_error() {
    let api = doc_chain(HashMap::new()).await;
    assert_eq!(latest(&api, &trusted()).await.unwrap(), None);
}
