import type { AgentState, ErrorCode } from "./api.ts";

/** "just now", "3 minutes ago", "yesterday at 14:05", or a date. */
export function ago(iso: string | null, now = new Date()): string {
  if (!iso) return "never";
  const then = new Date(iso);
  const seconds = Math.round((now.getTime() - then.getTime()) / 1000);
  if (Number.isNaN(seconds)) return iso;
  if (seconds < 45) return "just now";
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return `${minutes} minute${minutes === 1 ? "" : "s"} ago`;
  const hours = Math.round(minutes / 60);
  if (hours < 24) return `${hours} hour${hours === 1 ? "" : "s"} ago`;
  return then.toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
}

/** A log or job time, as local clock time. */
export function clock(iso: string): string {
  const time = new Date(iso);
  if (Number.isNaN(time.getTime())) return iso;
  return time.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit", second: "2-digit" });
}

export type Tone = "good" | "warn" | "bad" | "quiet";

/** The header's label and colour for what the service said, or why it did not answer. */
export function stateLook(state: AgentState | null, error: ErrorCode | null): { label: string; tone: Tone } {
  if (error === "notRunning") return { label: "Service not running", tone: "bad" };
  if (error) return { label: "No answer from the service", tone: "bad" };
  switch (state) {
    case "online":
      return { label: "Online", tone: "good" };
    case "starting":
      return { label: "Starting", tone: "quiet" };
    case "notSetUp":
      return { label: "Not set up", tone: "warn" };
    case "trouble":
      return { label: "Trouble", tone: "warn" };
    case "stopped":
      return { label: "Stopped", tone: "bad" };
    default:
      return { label: "Checking…", tone: "quiet" };
  }
}

export function jobTone(status: string): Tone {
  if (status === "printed") return "good";
  if (status === "failed") return "bad";
  return "quiet";
}
