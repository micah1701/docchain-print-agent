import { useState } from "react";
import { type AgentPrinter, api, CommandError, type Status } from "./api.ts";
import { ago, clock, jobTone, stateLook } from "./format.ts";
import { LogPage } from "./LogPage.tsx";
import { describeConnection } from "./settings.ts";
import { SettingsSummary } from "./SettingsSummary.tsx";
import { SetUpButton } from "./SetUpButton.tsx";
import { Callout, Pill, Section, usePoll } from "./ui.tsx";

type Tab = "status" | "log" | "settings";

export function MainWindow() {
  const [tab, setTab] = useState<Tab>("status");
  const status = usePoll(api.status, 3000);
  const error = status.error instanceof CommandError ? status.error : status.error ? new CommandError("failed", String(status.error)) : null;
  const look = stateLook(status.value?.state ?? null, error?.code ?? null);

  return (
    <div className="app">
      <header className="topbar">
        <div className="brand">
          <img src="/icon.png" alt="" width={28} height={28} />
          <div>
            <h1>Doc Chain print agent</h1>
            {status.value && <span className="muted small">Version {status.value.agentVersion}</span>}
          </div>
        </div>
        <Pill tone={look.tone}>{look.label}</Pill>
      </header>
      <nav className="tabs" role="tablist">
        {(["status", "log", "settings"] as const).map((each) => (
          <button
            key={each}
            type="button"
            role="tab"
            aria-selected={tab === each}
            className={tab === each ? "tab active" : "tab"}
            onClick={() => setTab(each)}
          >
            {each === "status" ? "Status" : each === "log" ? "Log" : "Settings"}
          </button>
        ))}
      </nav>
      <main className="content">
        {tab === "status" && <StatusPage status={status.value} error={error} />}
        {tab === "log" && <LogPage />}
        {tab === "settings" && <SettingsSummary />}
      </main>
    </div>
  );
}

function StatusPage({ status, error }: { status: Status | null; error: CommandError | null }) {
  if (error?.code === "notRunning") {
    return (
      <Callout tone="bad" title="The print agent service isn't running">
        Nothing prints until it runs again. Start <em>Doc Chain print agent</em> in Windows Services, or run{" "}
        <code>docchain-print-agent service start</code> as administrator. This window reconnects by itself.
      </Callout>
    );
  }
  if (error) return <Callout tone="bad" title="The service did not answer">{error.message}</Callout>;
  if (!status) return <p className="muted">Asking the service…</p>;

  return (
    <>
      {status.state === "notSetUp" && (
        <Callout tone="warn" title="This computer isn't set up yet">
          <p>Give it Doc Chain's address and a print agent key (in Doc Chain: Printing, then Print agents).</p>
          <SetUpButton label="Set up" />
        </Callout>
      )}
      {status.state === "trouble" && status.problem && (
        <Callout tone="warn" title="The agent is retrying">
          {status.problem}
        </Callout>
      )}

      <Section title="Doc Chain">
        <dl className="facts">
          <dt>Address</dt>
          <dd>{status.apiUrl ?? "Not set"}</dd>
          <dt>Last answered</dt>
          <dd>{ago(status.lastContact)}</dd>
        </dl>
      </Section>

      <Section title="Printers">
        {status.printers.length === 0 ? (
          <p className="muted">
            No printers yet. Add them under Settings; Doc Chain sees the ones listed here.
          </p>
        ) : (
          <table className="table">
            <thead>
              <tr>
                <th>Name</th>
                <th>Where</th>
                <th>State</th>
              </tr>
            </thead>
            <tbody>
              {status.printers.map((printer) => (
                <tr key={printer.name}>
                  <td>
                    {printer.name}
                    {printer.makeModel && <div className="muted small">{printer.makeModel}</div>}
                  </td>
                  <td className="mono small">{describeConnection(printer.connection)}</td>
                  <td>
                    <PrinterState state={printer.state} />
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </Section>

      <Section title="Recent jobs">
        {status.jobs.length === 0 ? (
          <p className="muted">No jobs since the service started.</p>
        ) : (
          <table className="table">
            <thead>
              <tr>
                <th>Time</th>
                <th>Job</th>
                <th>Result</th>
              </tr>
            </thead>
            <tbody>
              {status.jobs.map((job) => (
                <tr key={`${job.jobId}-${job.status}-${job.at}`}>
                  <td className="nowrap">{clock(job.at)}</td>
                  <td className="mono small" title={job.jobId}>
                    {job.jobId.slice(0, 8)}
                  </td>
                  <td>
                    <Pill tone={jobTone(job.status)}>{job.status}</Pill>
                    {job.detail && <div className="small detail">{job.detail}</div>}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </Section>
    </>
  );
}

function PrinterState({ state }: { state: AgentPrinter["state"] }) {
  const tone = state === "idle" ? "good" : state === "stopped" ? "bad" : "quiet";
  const label = { idle: "Ready", processing: "Printing", stopped: "Stopped", unknown: "Unknown" }[state];
  return <Pill tone={tone}>{label}</Pill>;
}
