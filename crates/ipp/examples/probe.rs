//! Prints what a printer says about itself: cargo run -p docchain-ipp --example probe -- ipp://host/ipp/print
#[tokio::main]
async fn main() {
    let uri = std::env::args().nth(1).expect("give an ipp:// URI");
    let client = docchain_ipp::IppClient::new("Doc Chain", true).unwrap();
    match client.capabilities(&uri).await {
        Ok(caps) => {
            println!("{caps:#?}");
            println!("chosen: {:?}", caps.choose(false));
        }
        Err(e) => println!("error: {e}"),
    }
}
