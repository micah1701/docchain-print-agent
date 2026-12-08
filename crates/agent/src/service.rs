//! The Windows service: `DocChainPrintAgent`, running this executable as
//! `service run` under LOCAL SERVICE, starting with Windows, restarted by
//! Windows if it stops unexpectedly.

use std::ffi::OsString;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use tokio::sync::watch;
use windows_service::service::{
    ServiceAccess, ServiceAction, ServiceActionType, ServiceControl, ServiceControlAccept,
    ServiceDependency, ServiceErrorControl, ServiceExitCode, ServiceFailureActions,
    ServiceFailureResetPeriod, ServiceInfo, ServiceStartType, ServiceState, ServiceStatus,
    ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
use windows_service::{define_windows_service, service_dispatcher};

use crate::control::Trust;
use crate::host::{self, Host};
use crate::logbuf::LogBuffer;
use crate::store::Store;

pub const SERVICE_NAME: &str = "DocChainPrintAgent";
const DISPLAY_NAME: &str = "Doc Chain print agent";
const DESCRIPTION: &str =
    "Prints Doc Chain controlled copies on this network's printers and reports what happened.";
const ACCOUNT: &str = r"NT AUTHORITY\LocalService";

define_windows_service!(ffi_service_main, service_main);

/// Set by `main` before handing the process to the service dispatcher.
static LOG: std::sync::OnceLock<LogBuffer> = std::sync::OnceLock::new();

/// Hands this process to Windows as the service (from `service run`).
pub fn run(log: LogBuffer) -> Result<()> {
    let _ = LOG.set(log);
    service_dispatcher::start(SERVICE_NAME, ffi_service_main)
        .context("Could not start as a service (only Windows starts `service run`)")
}

fn service_main(_arguments: Vec<OsString>) {
    if let Err(error) = run_service() {
        tracing::error!("The service stopped: {error:#}");
    }
}

fn run_service() -> Result<()> {
    let (stop, stopped) = watch::channel(false);
    let handler = move |control| match control {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            let _ = stop.send(true);
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    };
    let status = service_control_handler::register(SERVICE_NAME, handler)?;
    let report = |state, accept, wait: u64| {
        status.set_service_status(ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: state,
            controls_accepted: accept,
            exit_code: ServiceExitCode::Win32(0),
            checkpoint: 0,
            wait_hint: Duration::from_secs(wait),
            process_id: None,
        })
    };
    report(
        ServiceState::Running,
        ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
        0,
    )?;
    tracing::info!(
        "Doc Chain print agent {} started as a service",
        crate::agent::AGENT_VERSION
    );

    let log = LOG.get().cloned().unwrap_or_else(|| LogBuffer::new(1000));
    let host = Host::new(Store::machine(), log, None, Duration::from_secs(5));
    let runtime = tokio::runtime::Runtime::new()?;
    let result = runtime.block_on(host::serve(
        host,
        docchain_ipc::PIPE_NAME.into(),
        Trust::Admins,
        stopped,
    ));
    runtime.shutdown_timeout(Duration::from_secs(5));
    tracing::info!("Stopped");
    report(ServiceState::Stopped, ServiceControlAccept::empty(), 0)?;
    result.map_err(anyhow::Error::msg)
}

fn manager(access: ServiceManagerAccess) -> Result<ServiceManager> {
    ServiceManager::local_computer(None::<&str>, access)
        .context("Could not open the Windows service list (run as administrator)")
}

/// Registers the service for this executable, prepares the settings folder
/// and starts the service.
pub fn install() -> Result<()> {
    let exe = std::env::current_exe()?;
    Store::machine().prepare().map_err(anyhow::Error::msg)?;
    let info = ServiceInfo {
        name: SERVICE_NAME.into(),
        display_name: DISPLAY_NAME.into(),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: exe,
        launch_arguments: vec!["service".into(), "run".into()],
        dependencies: vec![ServiceDependency::Service("Spooler".into())],
        account_name: Some(ACCOUNT.into()),
        account_password: None,
    };
    let manager = manager(ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE)?;
    let service = match manager.open_service(
        SERVICE_NAME,
        ServiceAccess::CHANGE_CONFIG | ServiceAccess::START | ServiceAccess::QUERY_STATUS,
    ) {
        Ok(service) => {
            service
                .change_config(&info)
                .context("Could not update the service")?;
            service
        }
        Err(_) => manager
            .create_service(
                &info,
                ServiceAccess::CHANGE_CONFIG | ServiceAccess::START | ServiceAccess::QUERY_STATUS,
            )
            .context("Could not create the service")?,
    };
    service.set_description(DESCRIPTION)?;
    let restart = |seconds| ServiceAction {
        action_type: ServiceActionType::Restart,
        delay: Duration::from_secs(seconds),
    };
    service.update_failure_actions(ServiceFailureActions {
        reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(24 * 3600)),
        reboot_msg: None,
        command: None,
        actions: Some(vec![restart(10), restart(30), restart(120)]),
    })?;
    service.set_failure_actions_on_non_crash_failures(true)?;
    if service.query_status()?.current_state == ServiceState::Stopped {
        service
            .start::<&str>(&[])
            .context("Could not start the service")?;
    }
    Ok(())
}

pub fn uninstall() -> Result<()> {
    let manager = manager(ServiceManagerAccess::CONNECT)?;
    let service = manager
        .open_service(
            SERVICE_NAME,
            ServiceAccess::STOP | ServiceAccess::QUERY_STATUS | ServiceAccess::DELETE,
        )
        .context("The service is not installed")?;
    if service.query_status()?.current_state != ServiceState::Stopped {
        let _ = service.stop();
        wait_for(&service, ServiceState::Stopped)?;
    }
    service.delete().context("Could not remove the service")
}

pub fn start() -> Result<()> {
    let service = manager(ServiceManagerAccess::CONNECT)?
        .open_service(
            SERVICE_NAME,
            ServiceAccess::START | ServiceAccess::QUERY_STATUS,
        )
        .context("The service is not installed (run `service install`)")?;
    service.start::<&str>(&[])?;
    wait_for(&service, ServiceState::Running)
}

pub fn stop() -> Result<()> {
    let service = manager(ServiceManagerAccess::CONNECT)?
        .open_service(
            SERVICE_NAME,
            ServiceAccess::STOP | ServiceAccess::QUERY_STATUS,
        )
        .context("The service is not installed")?;
    service.stop()?;
    wait_for(&service, ServiceState::Stopped)
}

fn wait_for(service: &windows_service::service::Service, state: ServiceState) -> Result<()> {
    for _ in 0..60 {
        if service.query_status()?.current_state == state {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    bail!("The service did not reach {state:?} within 30 seconds")
}
