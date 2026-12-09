//! The service's work (host and control pipe) against a fake Doc Chain,
//! driven over a real named pipe as the tray app drives it.
#![cfg(windows)]

mod support;

use std::path::PathBuf;
use std::time::Duration;

use docchain_ipc::{AgentState, Client, ErrorCode, Request, Response, Settings};
use docchain_print_agent::control::Trust;
use docchain_print_agent::host::{self, Host};
use docchain_print_agent::logbuf::LogBuffer;
use docchain_print_agent::store::Store;
use support::{FakeApi, KEY};
use tokio::sync::watch;

fn store(name: &str) -> Store {
    let dir = std::env::temp_dir().join(format!("docchain-service-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    Store::at(dir)
}

fn settings(api_url: &str) -> Settings {
    Settings {
        api_url: api_url.into(),
        printers: Vec::new(),
        discover_queues: false,
        watch_minutes: 1,
        user_name: "Doc Chain".into(),
        auto_update: true,
    }
}

fn pipe(name: &str) -> String {
    format!(r"\\.\pipe\docchain-test-{name}-{}", std::process::id())
}

struct Running {
    pipe: String,
    stop: watch::Sender<bool>,
    task: tokio::task::JoinHandle<Result<(), String>>,
    host: std::sync::Arc<Host>,
}

fn start(store: Store, name: &str, trust: Trust) -> Running {
    let pdfium = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../pdfium");
    let host = Host::new(
        store,
        LogBuffer::new(100),
        Some(pdfium),
        Duration::from_millis(50),
    );
    let (stop, stopped) = watch::channel(false);
    let pipe = pipe(name);
    let task = tokio::spawn(host::serve(host.clone(), pipe.clone(), trust, stopped));
    Running {
        pipe,
        stop,
        task,
        host,
    }
}

impl Running {
    async fn client(&self) -> Client {
        for _ in 0..100 {
            if let Ok(client) = Client::connect(&self.pipe).await {
                return client;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the pipe never opened");
    }

    async fn ask(&self, request: Request) -> Response {
        self.client().await.request(&request).await.unwrap()
    }

    async fn wait_for(&self, state: AgentState) -> docchain_ipc::Status {
        for _ in 0..200 {
            if let Response::Status(status) = self.ask(Request::Status).await
                && status.state == state
            {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("never reached {state:?}");
    }

    async fn stop(self) {
        let _ = self.stop.send(true);
        // A pending connect is woken by the stop; give it a moment.
        tokio::time::timeout(Duration::from_secs(10), self.task)
            .await
            .expect("stopped in time")
            .unwrap()
            .unwrap();
    }
}

#[tokio::test]
async fn waits_for_setup_then_runs_and_restarts_on_new_settings() {
    let api = FakeApi::start().await;
    let running = start(store("setup"), "setup", Trust::Everyone);
    running.wait_for(AgentState::NotSetUp).await;

    // Bad settings are refused, and nothing is saved.
    let bad = running
        .ask(Request::SaveSettings {
            settings: settings("ftp://nope"),
            key: Some(KEY.into()),
        })
        .await;
    assert!(
        matches!(
            bad,
            Response::Error {
                code: ErrorCode::Invalid,
                ..
            }
        ),
        "{bad:?}"
    );

    // A connection test with the key given.
    match running
        .ask(Request::TestConnection {
            api_url: api.url.clone(),
            key: Some(KEY.into()),
        })
        .await
    {
        Response::Connection(test) => {
            assert!(test.ok, "{test:?}");
            assert_eq!(test.mode.as_deref(), Some("managed"));
        }
        other => panic!("{other:?}"),
    }

    let saved = running
        .ask(Request::SaveSettings {
            settings: settings(&api.url),
            key: Some(KEY.into()),
        })
        .await;
    assert_eq!(saved, Response::Saved);
    let status = running.wait_for(AgentState::Online).await;
    assert_eq!(status.api_url.as_deref(), Some(api.url.as_str()));
    assert!(status.last_contact.is_some());

    // Settings come back without the key.
    let answer = running.ask(Request::GetSettings).await;
    assert!(!serde_json::to_string(&answer).unwrap().contains(KEY));
    match answer {
        Response::Settings(view) => {
            assert!(view.key_set);
            assert_eq!(view.key_hint.as_deref(), Some("dck_testagent0001"));
            assert_eq!(view.settings.unwrap().api_url, api.url);
        }
        other => panic!("{other:?}"),
    }

    // A change without a key keeps the saved key and restarts the agent.
    let mut changed = settings(&api.url);
    changed.user_name = "Front office".into();
    assert_eq!(
        running
            .ask(Request::SaveSettings {
                settings: changed,
                key: None,
            })
            .await,
        Response::Saved
    );
    running.wait_for(AgentState::Online).await;
    assert_eq!(
        running.host.store.config(None).unwrap().unwrap().user_name,
        "Front office"
    );
    // The saved key is used for a test when none is given.
    match running
        .ask(Request::TestConnection {
            api_url: api.url.clone(),
            key: None,
        })
        .await
    {
        Response::Connection(test) => assert!(test.ok, "{test:?}"),
        other => panic!("{other:?}"),
    }

    running.host.log.push("info", "hello from the agent".into());
    match running.ask(Request::Log { after: 0 }).await {
        Response::Log { lines } => {
            assert!(lines.iter().any(|l| l.message == "hello from the agent"))
        }
        other => panic!("{other:?}"),
    }
    running.stop().await;
}

#[tokio::test]
async fn reports_trouble_when_doc_chain_refuses_the_key() {
    let api = FakeApi::start().await;
    let store = store("refused");
    store
        .save(
            &settings(&api.url),
            Some("dck_wrongkey00001_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
        )
        .unwrap();
    let running = start(store, "refused", Trust::Everyone);
    let status = running.wait_for(AgentState::Trouble).await;
    let problem = status.problem.unwrap();
    assert!(problem.contains("Check the agent's key"), "{problem}");
    running.stop().await;
}

#[tokio::test]
async fn only_administrators_change_settings() {
    if docchain_winsys::is_elevated() {
        eprintln!("skipped: this test runs elevated, so it is an administrator");
        return;
    }
    let api = FakeApi::start().await;
    let running = start(store("admins"), "admins", Trust::Admins);
    // Anyone may look.
    assert!(matches!(
        running.ask(Request::Status).await,
        Response::Status(_)
    ));
    assert!(matches!(
        running.ask(Request::GetSettings).await,
        Response::Settings(_)
    ));
    // Changes, tests (which use the saved key) and probes need an administrator.
    for request in [
        Request::SaveSettings {
            settings: settings(&api.url),
            key: Some(KEY.into()),
        },
        Request::TestConnection {
            api_url: api.url.clone(),
            key: None,
        },
        Request::Probe {
            printer: "ipp://127.0.0.1/ipp/print".into(),
            insecure: false,
        },
    ] {
        let answer = running.ask(request).await;
        assert!(
            matches!(
                answer,
                Response::Error {
                    code: ErrorCode::NotAdmin,
                    ..
                }
            ),
            "{answer:?}"
        );
    }
    assert!(running.host.store.settings().unwrap().is_none());
    running.stop().await;
}
