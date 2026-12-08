//! Every sample message in `contract/fixtures/v1` parses (or is refused) as
//! Doc Chain says it should, and the schema's version and routes match ours.

use docchain_protocol::{
    INSTANCE_HEADER, JOB_CLAIMED, PROTOCOL_HEADER, PROTOCOL_VERSION, ROUTE_PREFIX, parse_message,
    routes,
};
use serde_json::Value;
use std::path::PathBuf;

fn contract() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../contract")
}

fn read(path: PathBuf) -> String {
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn every_fixture_parses_as_doc_chain_says() {
    let dir = contract().join("fixtures/v1");
    let index: Value = serde_json::from_str(&read(dir.join("index.json"))).unwrap();
    let fixtures = index["fixtures"].as_array().unwrap();
    assert!(fixtures.len() >= 20, "expected the full fixture set");
    let mut failures = Vec::new();
    for fixture in fixtures {
        let file = fixture["file"].as_str().unwrap();
        let message = fixture["message"].as_str().unwrap();
        let valid = fixture["valid"].as_bool().unwrap();
        let result = parse_message(message, &read(dir.join(file)));
        match (valid, result) {
            (true, Err(e)) => failures.push(format!("{file} should parse: {e}")),
            (false, Ok(())) => failures.push(format!("{file} should be refused")),
            _ => {}
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn schema_matches_this_agent() {
    let schema: Value = serde_json::from_str(&read(contract().join("schema/v1.json"))).unwrap();
    let meta = &schema["x-docchain"];
    assert_eq!(meta["protocolVersion"], PROTOCOL_VERSION);
    assert_eq!(meta["protocolHeader"], PROTOCOL_HEADER);
    assert_eq!(meta["instanceHeader"], INSTANCE_HEADER);
    let description = schema["description"].as_str().unwrap();
    assert!(description.contains(JOB_CLAIMED), "{description}");
    assert_eq!(meta["routePrefix"], ROUTE_PREFIX);
    let route = |name: &str| -> String {
        let found = meta["routes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == name);
        found.unwrap_or_else(|| panic!("no route {name}"))["path"]
            .as_str()
            .unwrap()
            .replace("{jobId}", "J")
    };
    assert_eq!(route("printers"), routes::PRINTERS);
    assert_eq!(route("jobs"), routes::JOBS);
    assert_eq!(route("keyring"), routes::KEYRING);
    assert_eq!(route("job"), routes::job("J"));
    assert_eq!(route("jobPdf"), routes::job_pdf("J"));
    assert_eq!(route("jobStatus"), routes::job_status("J"));
}
