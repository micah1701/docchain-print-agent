// The tray's commands (src-tauri/src/commands.rs). The types mirror
// crates/ipc: the control pipe's messages, in camelCase.

import { invoke } from "@tauri-apps/api/core";

export type PrinterConnection = { kind: "ipp"; uri: string } | { kind: "queue"; name: string };

export interface PrinterSettings {
  name: string;
  connection: PrinterConnection;
  acceptInvalidCerts: boolean;
  color: boolean;
}

export interface Settings {
  apiUrl: string;
  printers: PrinterSettings[];
  discoverQueues: boolean;
  watchMinutes: number;
  userName: string;
  /** Install signed updates when they come out. */
  autoUpdate: boolean;
}

export interface SettingsView {
  settings: Settings | null;
  keySet: boolean;
  /** The key's public part, `dck_<id>`. */
  keyHint: string | null;
}

export type AgentState = "notSetUp" | "starting" | "online" | "trouble" | "stopped";

export interface AgentPrinter {
  name: string;
  connection: PrinterConnection;
  makeModel?: string;
  state: "idle" | "processing" | "stopped" | "unknown";
}

export interface JobEvent {
  jobId: string;
  status: string;
  detail: string | null;
  at: string;
}

export interface Status {
  agentVersion: string;
  state: AgentState;
  problem: string | null;
  apiUrl: string | null;
  lastContact: string | null;
  printers: AgentPrinter[];
  jobs: JobEvent[];
}

export interface LogLine {
  seq: number;
  at: string;
  level: string;
  message: string;
}

export interface Queue {
  name: string;
  driver: string | null;
  port: string | null;
  state: string;
  usable: boolean;
}

export interface ConnectionTest {
  ok: boolean;
  message: string;
  mode: string | null;
}

export interface ProbeResult {
  ok: boolean;
  lines: string[];
}

export interface NetworkPrinter {
  /** The name it gives itself, e.g. `HP ENVY Inspire 7900 series [12AB34]`. */
  name: string;
  makeModel: string | null;
  location: string | null;
  host: string;
  address: string | null;
  /** The address to print to (ipps:// when the printer offers it). */
  uri: string;
  acceptInvalidCerts: boolean;
  color: boolean | null;
}

export interface TestPrintResult {
  ok: boolean;
  message: string;
}

export interface AppInfo {
  version: string;
  elevated: boolean;
}

export type ErrorCode = "notRunning" | "notAdmin" | "invalid" | "failed" | "cancelled";

/** What a command throws. */
export class CommandError extends Error {
  constructor(
    readonly code: ErrorCode,
    message: string,
  ) {
    super(message);
    this.name = "CommandError";
  }
}

async function call<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(command, args);
  } catch (error) {
    const e = error as { code?: ErrorCode; message?: string } | string;
    if (typeof e === "object" && e && e.code) throw new CommandError(e.code, e.message ?? "");
    throw new CommandError("failed", typeof e === "string" ? e : String(e));
  }
}

export const api = {
  appInfo: () => call<AppInfo>("app_info"),
  status: () => call<Status>("status"),
  log: (after: number) => call<LogLine[]>("log", { after }),
  settings: () => call<SettingsView>("settings"),
  queues: () => call<Queue[]>("queues"),
  saveSettings: (settings: Settings, key: string | null) => call<null>("save_settings", { settings, key }),
  testConnection: (apiUrl: string, key: string | null) => call<ConnectionTest>("test_connection", { apiUrl, key }),
  probe: (printer: string, insecure: boolean) => call<ProbeResult>("probe", { printer, insecure }),
  openSettings: () => call<null>("open_settings"),
  discoverPrinters: () => call<NetworkPrinter[]>("discover_printers"),
  testPrint: (printer: PrinterSettings) => call<TestPrintResult>("test_print", { printer }),
  autostart: () => call<boolean>("autostart"),
  setAutostart: (on: boolean) => call<null>("set_autostart", { on }),
};
