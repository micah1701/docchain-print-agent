import { getCurrentWindow } from "@tauri-apps/api/window";
import { type ReactNode, useEffect, useState } from "react";
import {
  type AppInfo,
  api,
  CommandError,
  type ConnectionTest,
  type NetworkPrinter,
  type PrinterSettings,
  type ProbeResult,
  type Queue,
  type Settings,
  type SettingsView,
  type TestPrintResult,
} from "./api.ts";
import {
  alreadyListed,
  fromNetwork,
  hasTarget,
  NEW_SETTINGS,
  newPrinter,
  probeTarget,
  problems,
  tidy,
} from "./settings.ts";
import { Callout, Section } from "./ui.tsx";

/** The administrator's window: edit and save the settings. */
export function SettingsWindow() {
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [view, setView] = useState<SettingsView | null>(null);
  const [settings, setSettings] = useState<Settings>(NEW_SETTINGS);
  const [queues, setQueues] = useState<Queue[]>([]);
  const [loadProblem, setLoadProblem] = useState<string | null>(null);

  useEffect(() => {
    void (async () => {
      try {
        const [appInfo, current, installed] = await Promise.all([api.appInfo(), api.settings(), api.queues()]);
        setInfo(appInfo);
        setView(current);
        setSettings(current.settings ?? NEW_SETTINGS);
        setQueues(installed);
      } catch (e) {
        setLoadProblem((e as Error).message);
      }
    })();
  }, []);

  if (loadProblem) {
    return (
      <div className="app narrow">
        <Callout tone="bad" title="Could not read the settings">
          {loadProblem}
        </Callout>
      </div>
    );
  }
  if (!view || !info) return <div className="app narrow muted">Asking the service…</div>;
  if (!info.elevated) {
    return (
      <div className="app narrow">
        <Callout tone="warn" title="This window isn't running as administrator">
          Close it and choose Change settings from the tray icon; Windows asks for an administrator.
        </Callout>
      </div>
    );
  }
  return <Editor view={view} settings={settings} setSettings={setSettings} queues={queues} />;
}

function Editor({
  view,
  settings,
  setSettings,
  queues,
}: {
  view: SettingsView;
  settings: Settings;
  setSettings: (s: Settings) => void;
  queues: Queue[];
}) {
  const [key, setKey] = useState("");
  const [keySet, setKeySet] = useState(view.keySet);
  const [replacingKey, setReplacingKey] = useState(!view.keySet);
  const [showErrors, setShowErrors] = useState(false);
  const [saving, setSaving] = useState(false);
  const [saved, setSaved] = useState(false);
  const [saveProblem, setSaveProblem] = useState<string | null>(null);
  const [test, setTest] = useState<ConnectionTest | "testing" | null>(null);
  const [finding, setFinding] = useState<Finding>(null);

  const found = problems(settings, keySet && !replacingKey, key);
  const shown = showErrors ? found : {};
  const update = (patch: Partial<Settings>) => {
    setSaved(false);
    setSettings({ ...settings, ...patch });
  };
  const setPrinter = (i: number, printer: PrinterSettings) =>
    update({ printers: settings.printers.map((p, j) => (j === i ? printer : p)) });

  async function save() {
    setShowErrors(true);
    setSaveProblem(null);
    if (Object.keys(found).length) return;
    setSaving(true);
    try {
      await api.saveSettings(tidy(settings), replacingKey && key.trim() ? key.trim() : null);
      setSaved(true);
      setKey("");
      setReplacingKey(false);
      setKeySet(true);
    } catch (e) {
      setSaveProblem(e instanceof CommandError ? e.message : String(e));
    } finally {
      setSaving(false);
    }
  }

  async function findPrinters() {
    setFinding("looking");
    try {
      setFinding({ found: await api.discoverPrinters() });
    } catch (e) {
      setFinding({ problem: (e as Error).message });
    }
  }

  async function testConnection() {
    setTest("testing");
    try {
      setTest(await api.testConnection(settings.apiUrl.trim().replace(/\/+$/, ""), replacingKey ? key : null));
    } catch (e) {
      setTest({ ok: false, message: (e as Error).message, mode: null });
    }
  }

  return (
    <div className="app">
      <header className="topbar">
        <div className="brand">
          <img src="/icon.png" alt="" width={28} height={28} />
          <h1>Print agent settings</h1>
        </div>
      </header>
      <main className="content">
        <Section title="Doc Chain">
          <Field label="Address" error={shown.apiUrl} hint="The address you sign in to Doc Chain at.">
            <input
              type="url"
              value={settings.apiUrl}
              onChange={(e) => update({ apiUrl: e.target.value })}
              placeholder="https://docchain.app"
              spellCheck={false}
            />
          </Field>
          <Field
            as="div"
            label="Print agent key"
            error={shown.key}
            hint="In Doc Chain: Printing, Print agents, then make a key. It is kept encrypted on this computer and never shown again."
          >
            {replacingKey ? (
              <div className="row">
                <input
                  type="password"
                  value={key}
                  onChange={(e) => {
                    setSaved(false);
                    setKey(e.target.value);
                  }}
                  placeholder="dck_…"
                  autoComplete="off"
                  spellCheck={false}
                />
                {keySet && (
                  <button
                    type="button"
                    className="button"
                    onClick={() => {
                      setKey("");
                      setReplacingKey(false);
                    }}
                  >
                    Keep the saved key
                  </button>
                )}
              </div>
            ) : (
              <div className="row">
                <span className="mono">{view.keyHint ?? "Saved"}…</span>
                <button type="button" className="button" onClick={() => setReplacingKey(true)}>
                  Replace key
                </button>
              </div>
            )}
          </Field>
          <div className="row">
            <button type="button" className="button" onClick={() => void testConnection()} disabled={test === "testing"}>
              {test === "testing" ? "Testing…" : "Test connection"}
            </button>
            {test && test !== "testing" && (
              <span className={test.ok ? "good small" : "error small"}>
                {test.message}
                {test.mode === "e2e" &&
                  " This organization is end to end: this agent prints only managed organizations for now."}
              </span>
            )}
          </div>
        </Section>

        <Section
          title="Printers"
          actions={
            <>
              <button type="button" className="button" onClick={() => void findPrinters()} disabled={finding === "looking"}>
                {finding === "looking" ? "Looking…" : "Find network printers"}
              </button>
              <button
                type="button"
                className="button"
                onClick={() => update({ printers: [...settings.printers, newPrinter("ipp")] })}
              >
                Add network printer
              </button>
              <button
                type="button"
                className="button"
                onClick={() => update({ printers: [...settings.printers, newPrinter("queue")] })}
              >
                Add Windows printer
              </button>
            </>
          }
        >
          {finding && finding !== "looking" && (
            <Discovered
              finding={finding}
              printers={settings.printers}
              onAdd={(found) => update({ printers: [...settings.printers, fromNetwork(found)] })}
              onClose={() => setFinding(null)}
            />
          )}
          {settings.printers.length === 0 && (
            <p className="muted">
              Add the printers Doc Chain may send copies to. A network printer is reached directly over IPP; a
              Windows printer goes through its installed driver.
            </p>
          )}
          {settings.printers.map((printer, i) => (
            <PrinterRow
              // Rows have no other identity while being edited.
              key={i}
              printer={printer}
              queues={queues}
              errors={{ name: shown[`printers.${i}.name`], connection: shown[`printers.${i}.connection`] }}
              onChange={(p) => setPrinter(i, p)}
              onRemove={() => update({ printers: settings.printers.filter((_, j) => j !== i) })}
            />
          ))}
          <label className="check">
            <input
              type="checkbox"
              checked={settings.discoverQueues}
              onChange={(e) => update({ discoverQueues: e.target.checked })}
            />
            Also offer every Windows printer on this computer to Doc Chain
          </label>
        </Section>

        <Section title="Jobs">
          <div className="grid2">
            <Field label="Follow each job for (minutes)" error={shown.watchMinutes} hint="How long to wait for the printer to finish a job before giving up on knowing.">
              <input
                type="number"
                min={1}
                max={1440}
                value={settings.watchMinutes}
                onChange={(e) => update({ watchMinutes: Number(e.target.value) })}
              />
            </Field>
            <Field label="Owner name on the printer" error={shown.userName} hint="Shown in the printer's job list.">
              <input value={settings.userName} onChange={(e) => update({ userName: e.target.value })} />
            </Field>
          </div>
        </Section>

        <Section title="Updates">
          <label className="check">
            <input
              type="checkbox"
              checked={settings.autoUpdate}
              onChange={(e) => update({ autoUpdate: e.target.checked })}
            />
            Install updates automatically
          </label>
          <p className="muted small">
            Once a day, the agent asks Doc Chain for a newer version and installs it only if it is signed with Doc Chain's
            update key. Turn this off if your organization must approve each new version first; an administrator then
            installs it with <code>docchain-print-agent update install</code>.
          </p>
        </Section>
      </main>
      <footer className="footer">
        {saveProblem && <span className="error small">{saveProblem}</span>}
        {showErrors && Object.keys(found).length > 0 && <span className="error small">Fix the fields marked above.</span>}
        {saved && <span className="good small">Saved. The agent restarted with these settings.</span>}
        <div className="spacer" />
        <button type="button" className="button" onClick={() => void getCurrentWindow().close()}>
          {saved ? "Close" : "Cancel"}
        </button>
        <button type="button" className="button primary" onClick={() => void save()} disabled={saving}>
          {saving ? "Saving…" : "Save"}
        </button>
      </footer>
    </div>
  );
}

type Finding = "looking" | { found: NetworkPrinter[] } | { problem: string } | null;

/** What answered on the network, to add with one click. */
function Discovered({
  finding,
  printers,
  onAdd,
  onClose,
}: {
  finding: { found: NetworkPrinter[] } | { problem: string };
  printers: PrinterSettings[];
  onAdd: (found: NetworkPrinter) => void;
  onClose: () => void;
}) {
  return (
    <div className="discovered">
      <div className="row between">
        <strong>Printers on the network</strong>
        <button type="button" className="button" onClick={onClose}>
          Done
        </button>
      </div>
      {"problem" in finding ? (
        <p className="error small">{finding.problem}</p>
      ) : finding.found.length === 0 ? (
        <p className="muted small">
          No printer answered. Check that it is on and on the same network, or add it by its address.
        </p>
      ) : (
        <>
          <ul className="plain">
            {finding.found.map((found) => {
              const listed = alreadyListed(found, printers);
              return (
                <li key={found.uri} className="row between">
                  <div>
                    <strong>{found.name}</strong>
                    {found.location && <span className="muted small"> · {found.location}</span>}
                    <div className="muted mono small">{found.uri}</div>
                  </div>
                  <button type="button" className="button" disabled={listed} onClick={() => onAdd(found)}>
                    {listed ? "Listed" : "Add"}
                  </button>
                </li>
              );
            })}
          </ul>
          <p className="muted small">
            Printers are added by their IP address. Reserve that address for the printer in your router, so it
            keeps it.
          </p>
        </>
      )}
    </div>
  );
}

function PrinterRow({
  printer,
  queues,
  errors,
  onChange,
  onRemove,
}: {
  printer: PrinterSettings;
  queues: Queue[];
  errors: { name: string | undefined; connection: string | undefined };
  onChange: (p: PrinterSettings) => void;
  onRemove: () => void;
}) {
  const [probe, setProbe] = useState<ProbeResult | "probing" | null>(null);
  const [testPage, setTestPage] = useState<TestPrintResult | "confirm" | "printing" | null>(null);
  const isIpps = printer.connection.kind === "ipp" && printer.connection.uri.trim().startsWith("ipps://");
  const queueName = printer.connection.kind === "queue" ? printer.connection.name : "";

  async function runProbe() {
    setProbe("probing");
    try {
      setProbe(await api.probe(probeTarget(printer.connection).trim(), printer.acceptInvalidCerts));
    } catch (e) {
      setProbe({ ok: false, lines: [(e as Error).message] });
    }
  }

  async function printTestPage() {
    setTestPage("printing");
    try {
      const [tidied] = tidy({ ...NEW_SETTINGS, printers: [printer] }).printers;
      setTestPage(await api.testPrint(tidied ?? printer));
    } catch (e) {
      setTestPage({ ok: false, message: (e as Error).message });
    }
  }

  return (
    <div className="printer">
      <div className="grid2">
        <Field label="Name in Doc Chain" error={errors.name}>
          <input value={printer.name} onChange={(e) => onChange({ ...printer, name: e.target.value })} placeholder="Front office" />
        </Field>
        {printer.connection.kind === "ipp" ? (
          <Field label="Network address (IPP)" error={errors.connection}>
            <input
              value={printer.connection.uri}
              onChange={(e) => onChange({ ...printer, connection: { kind: "ipp", uri: e.target.value } })}
              placeholder="ipp://192.168.1.20/ipp/print"
              spellCheck={false}
            />
          </Field>
        ) : (
          <Field label="Windows printer" error={errors.connection}>
            <select
              value={printer.connection.name}
              onChange={(e) => onChange({ ...printer, connection: { kind: "queue", name: e.target.value } })}
            >
              <option value="">Choose…</option>
              {queueName && !queues.some((q) => q.name === queueName) && (
                <option value={queueName}>{queueName} (not installed)</option>
              )}
              {queues.map((queue) => (
                <option key={queue.name} value={queue.name}>
                  {queue.name}
                  {queue.usable ? "" : " (does not print on paper)"}
                </option>
              ))}
            </select>
          </Field>
        )}
      </div>
      <div className="row between">
        <div className="row">
          <label className="check">
            <input type="checkbox" checked={printer.color} onChange={(e) => onChange({ ...printer, color: e.target.checked })} />
            Print in color
          </label>
          {isIpps && (
            <label className="check">
              <input
                type="checkbox"
                checked={printer.acceptInvalidCerts}
                onChange={(e) => onChange({ ...printer, acceptInvalidCerts: e.target.checked })}
              />
              Accept the printer's own certificate
            </label>
          )}
        </div>
        <div className="row">
          <button
            type="button"
            className="button"
            onClick={() => void runProbe()}
            disabled={probe === "probing" || !hasTarget(printer.connection)}
          >
            {probe === "probing" ? "Asking…" : "Check printer"}
          </button>
          <button
            type="button"
            className="button"
            onClick={() => setTestPage("confirm")}
            disabled={testPage === "printing" || testPage === "confirm" || !hasTarget(printer.connection)}
          >
            {testPage === "printing" ? "Sending…" : "Print test page"}
          </button>
          <button type="button" className="button danger" onClick={onRemove}>
            Remove
          </button>
        </div>
      </div>
      {testPage === "confirm" && (
        <div className="row confirm">
          <span className="small">Print one page on this printer? It uses a sheet of paper.</span>
          <button type="button" className="button primary" onClick={() => void printTestPage()}>
            Print
          </button>
          <button type="button" className="button" onClick={() => setTestPage(null)}>
            Cancel
          </button>
        </div>
      )}
      {testPage && typeof testPage === "object" && (
        <p className={testPage.ok ? "good small" : "error small"}>{testPage.message}</p>
      )}
      {probe && probe !== "probing" && (
        <pre className={probe.ok ? "probe" : "probe probe-bad"}>{probe.lines.join("\n")}</pre>
      )}
    </div>
  );
}

/** A labelled input. `as="div"` when it holds buttons too, so clicking the label presses nothing. */
function Field({
  label,
  hint,
  error,
  as = "label",
  children,
}: {
  label: string;
  hint?: string;
  error?: string | undefined;
  as?: "label" | "div";
  children: ReactNode;
}) {
  const Tag = as;
  return (
    <Tag className={error ? "field has-error" : "field"} {...(as === "div" ? { role: "group", "aria-label": label } : {})}>
      <span className="field-label">{label}</span>
      {children}
      {error ? <span className="error small">{error}</span> : hint && <span className="muted small">{hint}</span>}
    </Tag>
  );
}
