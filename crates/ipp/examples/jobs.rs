//! Lists a printer's jobs (read-only): `cargo run -p docchain-ipp --example jobs -- ipp://host/ipp/print`
use docchain_ipp::IppClient;

#[tokio::main]
async fn main() {
    let uri = std::env::args().nth(1).expect("an ipp:// address");
    let client = IppClient::new("Doc Chain", false).unwrap();
    for completed in [false, true] {
        println!(
            "{}:",
            if completed {
                "Completed"
            } else {
                "Not completed"
            }
        );
        match client.jobs(&uri, completed).await {
            Ok(jobs) => {
                for j in jobs.iter().take(10) {
                    println!(
                        "  {:>5}  state {:?}  {}",
                        j.job_id,
                        j.state,
                        j.name.as_deref().unwrap_or("-")
                    );
                }
            }
            Err(e) => println!("  {e}"),
        }
    }
}
