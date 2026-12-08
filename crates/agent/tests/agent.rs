//! The agent against a fake Doc Chain and fake IPP printers.

mod support;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use docchain_ipp::STATUS_DOCUMENT_FORMAT_NOT_SUPPORTED;
use docchain_print_agent::agent::{Agent, E2E_NOT_YET};
use docchain_print_agent::client::ApiClient;
use docchain_print_agent::config::{Config, PrinterConfig};
use docchain_print_agent::printing::Printing;
use docchain_print_agent::state::{Handled, Stage};
use docchain_protocol::{AgentJob, PrinterConnection};
use support::{FakeApi, FakePrinter, KEY, sample_pdf};

fn state_dir(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("docchain-agent-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn agent(api: &FakeApi, printers: &[&FakePrinter], state: PathBuf) -> Arc<Agent> {
    let config = Config {
        api_url: api.url.clone(),
        key: KEY.into(),
        state_dir: state,
        printers: printers
            .iter()
            .enumerate()
            .map(|(i, p)| PrinterConfig {
                name: format!("Printer {i}"),
                connection: PrinterConnection::Ipp { uri: p.uri.clone() },
                accept_invalid_certs: false,
                color: false,
            })
            .collect(),
        watch_minutes: 1,
        user_name: "Doc Chain".into(),
        pdfium_dir: None,
        discover_queues: false,
    };
    let pdfium = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../pdfium");
    let printing = Printing::new("Doc Chain", pdfium).unwrap();
    let client = ApiClient::new(&config.api_url, &config.key)
        .unwrap()
        .with_instance(docchain_print_agent::state::instance_id(&config.state_dir));
    Agent::new(config, client, printing, Duration::from_millis(50))
}

fn job(api: &FakeApi, id: &str) -> AgentJob {
    let state = api.state.lock().unwrap();
    let found = state
        .queued
        .iter()
        .find(|j| j["jobId"] == id)
        .expect("queued job");
    serde_json::from_value(found.clone()).unwrap()
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..200 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test]
async fn runs_a_job_to_printed_on_a_raster_only_printer() {
    let api = FakeApi::start().await;
    let printer = FakePrinter::start(&["image/urf", "image/pwg-raster"]).await;
    api.queue_managed("job-1", &printer.uri, sample_pdf(), None);
    let agent = agent(&api, &[&printer], state_dir("run"));

    let (stop, stopped) = tokio::sync::watch::channel(false);
    let running = tokio::spawn(agent.run(stopped));
    until("the printed report", || {
        api.statuses("job-1")
            .iter()
            .any(|s| s["status"] == "printed")
    })
    .await;
    stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), running)
        .await
        .unwrap()
        .unwrap();

    let statuses = api.statuses("job-1");
    assert_eq!(statuses[0]["status"], "sent");
    assert_eq!(statuses[0]["printerJobId"], "101");
    assert_eq!(statuses[1]["status"], "printed");
    let jobs = printer.jobs();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].0, "image/pwg-raster");
    assert_eq!(&jobs[0].1[..4], b"RaS2");

    let reports = api.state.lock().unwrap().printer_reports.clone();
    let reported = &reports[0]["printers"][0];
    assert_eq!(reported["makeModel"], "Fake LaserJet 9000");
    assert_eq!(reported["state"], "idle");
    assert_eq!(reports[0]["agentVersion"], env!("CARGO_PKG_VERSION"));
}

#[tokio::test]
async fn sends_the_pdf_itself_when_the_printer_takes_pdf() {
    let api = FakeApi::start().await;
    let printer = FakePrinter::start(&["application/pdf", "image/urf"]).await;
    let pdf = sample_pdf();
    api.queue_managed("job-pdf", &printer.uri, pdf.clone(), None);
    let agent = agent(&api, &[&printer], state_dir("pdf"));

    let sent = agent.process(&job(&api, "job-pdf")).await.expect("sent");
    agent.watch("job-pdf", sent).await;
    assert_eq!(printer.jobs(), vec![("application/pdf".to_owned(), pdf)]);
    let statuses: Vec<_> = api
        .statuses("job-pdf")
        .iter()
        .map(|s| s["status"].clone())
        .collect();
    assert_eq!(statuses, ["sent", "printed"]);
}

#[tokio::test]
async fn never_prints_copies_that_fail_the_hash() {
    let api = FakeApi::start().await;
    let printer = FakePrinter::start(&["application/pdf"]).await;
    api.queue_managed(
        "job-hash",
        &printer.uri,
        sample_pdf(),
        Some(&"0".repeat(64)),
    );
    let agent = agent(&api, &[&printer], state_dir("hash"));

    assert!(agent.process(&job(&api, "job-hash")).await.is_none());
    assert!(printer.jobs().is_empty());
    let statuses = api.statuses("job-hash");
    assert_eq!(statuses[0]["status"], "failed");
    assert!(statuses[0]["detail"].as_str().unwrap().contains("hash"));
}

#[tokio::test]
async fn fails_end_to_end_jobs_clearly() {
    let api = FakeApi::start().await;
    let printer = FakePrinter::start(&["application/pdf"]).await;
    api.queue_e2e("job-e2e", &printer.uri);
    let agent = agent(&api, &[&printer], state_dir("e2e"));

    assert!(agent.process(&job(&api, "job-e2e")).await.is_none());
    assert!(printer.jobs().is_empty());
    assert_eq!(api.statuses("job-e2e")[0]["detail"], E2E_NOT_YET);
}

#[tokio::test]
async fn reports_a_printer_refusal() {
    let api = FakeApi::start().await;
    let printer = FakePrinter::start(&["application/pdf"]).await;
    printer.state.lock().unwrap().refuse_with = Some(STATUS_DOCUMENT_FORMAT_NOT_SUPPORTED);
    api.queue_managed("job-refused", &printer.uri, sample_pdf(), None);
    let agent = agent(&api, &[&printer], state_dir("refused"));

    assert!(agent.process(&job(&api, "job-refused")).await.is_none());
    let detail = api.statuses("job-refused")[0]["detail"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        detail.contains("0x040a") && detail.contains("Document format not supported"),
        "{detail}"
    );
}

#[tokio::test]
async fn leaves_a_job_another_copy_of_the_agent_took() {
    let api = FakeApi::start().await;
    let printer = FakePrinter::start(&["application/pdf"]).await;
    api.queue_managed("job-claimed", &printer.uri, sample_pdf(), None);
    api.state.lock().unwrap().claimed.push("job-claimed".into());
    let dir = state_dir("claimed");
    let agent = agent(&api, &[&printer], dir.clone());

    assert!(agent.process(&job(&api, "job-claimed")).await.is_none());
    assert!(api.statuses("job-claimed").is_empty());
    assert!(printer.jobs().is_empty());
    let instance = std::fs::read_to_string(dir.join("instance-id")).unwrap();
    assert_eq!(
        api.state.lock().unwrap().instances,
        vec![Some(instance.trim().to_owned())]
    );
    // Nothing reached the printer, so the job is not remembered: if the other
    // copy lets it go, this one prints it rather than calling it interrupted.
    assert_eq!(Handled::open(&dir).stage("job-claimed"), None);
    api.state.lock().unwrap().claimed.clear();
    assert!(agent.process(&job(&api, "job-claimed")).await.is_some());
    assert_eq!(printer.jobs().len(), 1);
}

#[tokio::test]
async fn says_when_a_printer_takes_no_format_it_can_send() {
    let api = FakeApi::start().await;
    let printer = FakePrinter::start(&["application/vnd.hp-PCL", "image/jpeg"]).await;
    api.queue_managed("job-pcl", &printer.uri, sample_pdf(), None);
    let agent = agent(&api, &[&printer], state_dir("pcl"));

    assert!(agent.process(&job(&api, "job-pcl")).await.is_none());
    let detail = api.statuses("job-pcl")[0]["detail"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        detail.contains("application/vnd.hp-PCL, image/jpeg"),
        "{detail}"
    );
}

#[tokio::test]
async fn after_a_restart_mid_job_it_fails_the_job_instead_of_printing_twice() {
    let api = FakeApi::start().await;
    let printer = FakePrinter::start(&["application/pdf"]).await;
    api.queue_managed("job-restart", &printer.uri, sample_pdf(), None);
    let dir = state_dir("restart");
    Handled::open(&dir)
        .set("job-restart", Stage::Started)
        .unwrap();
    let agent = agent(&api, &[&printer], dir.clone());

    assert!(agent.process(&job(&api, "job-restart")).await.is_none());
    assert!(printer.jobs().is_empty(), "nothing reaches the printer");
    let statuses = api.statuses("job-restart");
    assert_eq!(statuses[0]["status"], "failed");
    assert!(
        statuses[0]["detail"]
            .as_str()
            .unwrap()
            .contains("Check the printer")
    );
    assert_eq!(
        Handled::open(&dir).stage("job-restart"),
        Some(Stage::Reported)
    );
}

#[tokio::test]
async fn a_canceled_job_is_left_alone() {
    let api = FakeApi::start().await;
    let printer = FakePrinter::start(&["application/pdf"]).await;
    api.queue_managed("job-gone", &printer.uri, sample_pdf(), None);
    let listed = job(&api, "job-gone");
    api.state.lock().unwrap().content.clear(); // canceled after it was listed: 404
    let agent = agent(&api, &[&printer], state_dir("gone"));

    assert!(agent.process(&listed).await.is_none());
    assert!(printer.jobs().is_empty());
    assert!(api.statuses("job-gone").is_empty());
}

#[cfg(windows)]
#[tokio::test]
async fn fails_a_job_for_a_windows_printer_that_is_not_installed() {
    if let Err(e) = docchain_spooler::printers() {
        eprintln!("skipped: the printers could not be listed: {e}");
        return;
    }
    let api = FakeApi::start().await;
    api.queue_managed(
        "job-noqueue",
        "No such printer, Doc Chain test",
        sample_pdf(),
        None,
    );
    let agent = agent(&api, &[], state_dir("noqueue"));

    assert!(agent.process(&job(&api, "job-noqueue")).await.is_none());
    let statuses = api.statuses("job-noqueue");
    assert_eq!(statuses[0]["status"], "failed");
    let detail = statuses[0]["detail"].as_str().unwrap();
    assert!(detail.contains("There is no printer named"), "{detail}");
}

/// Reaches the real spooler without printing: the PDF printer saves to a file,
/// which the agent refuses before starting a document.
#[cfg(windows)]
#[tokio::test]
async fn refuses_a_windows_printer_that_saves_to_a_file() {
    let name = "Microsoft Print to PDF";
    let installed = docchain_spooler::printer(name)
        .ok()
        .and_then(|q| q.port)
        .is_some_and(|port| docchain_spooler::prints_to_file(&port));
    if !installed {
        eprintln!("skipped: {name:?} is not installed on a file port");
        return;
    }
    let api = FakeApi::start().await;
    api.queue_managed("job-file", name, sample_pdf(), None);
    let agent = agent(&api, &[], state_dir("file"));

    assert!(agent.process(&job(&api, "job-file")).await.is_none());
    let detail = api.statuses("job-file")[0]["detail"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(detail.contains("does not print on paper"), "{detail}");
}

/// The printer has the job but Print-Job ended in an error (here "busy").
/// The agent finds the job in the printer's list and follows it instead of
/// failing it, which would invite a second copy.
#[tokio::test]
async fn follows_a_job_the_printer_printed_despite_an_error() {
    let api = FakeApi::start().await;
    let printer = FakePrinter::start(&["image/pwg-raster"]).await;
    printer.state.lock().unwrap().print_then_answer = Some(0x0507);
    api.queue_managed("job-busy", &printer.uri, sample_pdf(), None);
    let agent = agent(&api, &[&printer], state_dir("busy"));

    let sent = agent
        .process(&job(&api, "job-busy"))
        .await
        .expect("followed");
    assert_eq!(sent.job_id(), "101");
    agent.watch("job-busy", sent).await;
    let statuses: Vec<_> = api
        .statuses("job-busy")
        .iter()
        .map(|s| s["status"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(statuses, ["sent", "printed"]);
    assert_eq!(printer.jobs().len(), 1);
}

/// When the printer has no such job, the error stands.
#[tokio::test]
async fn fails_a_refused_job_the_printer_does_not_have() {
    let api = FakeApi::start().await;
    let printer = FakePrinter::start(&["image/pwg-raster"]).await;
    printer.state.lock().unwrap().refuse_with = Some(0x0507);
    api.queue_managed("job-refused-busy", &printer.uri, sample_pdf(), None);
    let agent = agent(&api, &[&printer], state_dir("refused-busy"));

    assert!(
        agent
            .process(&job(&api, "job-refused-busy"))
            .await
            .is_none()
    );
    let statuses = api.statuses("job-refused-busy");
    assert_eq!(statuses[0]["status"], "failed");
    assert!(statuses[0]["detail"].as_str().unwrap().contains("0x0507"));
}
