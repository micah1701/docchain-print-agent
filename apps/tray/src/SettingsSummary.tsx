import { api, CommandError } from "./api.ts";
import { SetUpButton } from "./SetUpButton.tsx";
import { describeConnection } from "./settings.ts";
import { Callout, Section, usePoll } from "./ui.tsx";

/** The settings, read-only: changing them opens the administrator's window. */
export function SettingsSummary() {
  const view = usePoll(api.settings, 5000);
  if (view.error) {
    return <Callout tone="bad">{view.error instanceof CommandError ? view.error.message : String(view.error)}</Callout>;
  }
  if (!view.value) return <p className="muted">Asking the service…</p>;
  const { settings, keySet, keyHint } = view.value;

  return (
    <>
      <div className="row between">
        <p className="muted">Only an administrator can change these. Windows asks for one.</p>
        <SetUpButton label={settings ? "Change settings…" : "Set up"} />
      </div>
      {!settings ? (
        <Callout tone="warn" title="Not set up yet" />
      ) : (
        <>
          <Section title="Doc Chain">
            <dl className="facts">
              <dt>Address</dt>
              <dd>{settings.apiUrl}</dd>
              <dt>Key</dt>
              <dd>{keySet ? <span className="mono">{keyHint ?? "Saved"}…</span> : "None saved"}</dd>
            </dl>
          </Section>
          <Section title="Printers">
            {settings.printers.length === 0 ? (
              <p className="muted">None listed.</p>
            ) : (
              <ul className="plain">
                {settings.printers.map((printer) => (
                  <li key={printer.name}>
                    <strong>{printer.name}</strong>{" "}
                    <span className="muted mono small">{describeConnection(printer.connection)}</span>
                    {printer.color && <span className="muted small"> · color</span>}
                  </li>
                ))}
              </ul>
            )}
            <p className="muted small">
              {settings.discoverQueues
                ? "Windows printers on this computer are also offered to Doc Chain."
                : "Only the printers listed are offered to Doc Chain."}
            </p>
          </Section>
          <Section title="Jobs">
            <dl className="facts">
              <dt>Follow each job for</dt>
              <dd>{settings.watchMinutes} minutes</dd>
              <dt>Owner name on the printer</dt>
              <dd>{settings.userName}</dd>
            </dl>
          </Section>
        </>
      )}
    </>
  );
}
