// The settings form's rules, mirroring what the service checks
// (crates/agent/src/config.rs), so mistakes show before saving.

import type { NetworkPrinter, PrinterConnection, PrinterSettings, Settings } from "./api.ts";

export const NEW_SETTINGS: Settings = {
  apiUrl: "https://",
  printers: [],
  discoverQueues: false,
  watchMinutes: 30,
  userName: "Doc Chain",
  autoUpdate: true,
};

export function newPrinter(kind: PrinterConnection["kind"]): PrinterSettings {
  return {
    name: "",
    connection: kind === "ipp" ? { kind, uri: "ipp://" } : { kind, name: "" },
    acceptInvalidCerts: false,
    color: false,
  };
}

/** A printer found on the network, as a row to add: named without the
 * `[12AB34]` many printers add, in grayscale like any new printer. */
export function fromNetwork(found: NetworkPrinter): PrinterSettings {
  return {
    name: found.name.replace(/\s*\[[0-9A-Fa-f]+\]$/, "").trim() || found.name,
    connection: { kind: "ipp", uri: found.uri },
    acceptInvalidCerts: found.acceptInvalidCerts,
    color: false,
  };
}

/** Whether a printer found on the network is already in the list: the same
 * host or address, by any scheme or path. */
export function alreadyListed(found: NetworkPrinter, printers: PrinterSettings[]): boolean {
  const hosts = [found.host, found.address].filter((h): h is string => !!h).map((h) => h.toLowerCase());
  return printers.some((p) => {
    if (p.connection.kind !== "ipp") return false;
    const host = /^ipps?:\/\/([^/:\s]+)/i.exec(p.connection.uri.trim())?.[1]?.toLowerCase();
    return host !== undefined && hosts.includes(host);
  });
}

/** Whether a row says where the printer is, so it can be checked or tested. */
export function hasTarget(connection: PrinterConnection): boolean {
  return connection.kind === "ipp" ? /^ipps?:\/\/[^/\s]+/.test(connection.uri.trim()) : connection.name.trim() !== "";
}

/** Where a printer is, in words. */
export function describeConnection(connection: PrinterConnection): string {
  return connection.kind === "ipp" ? connection.uri : `Windows printer "${connection.name}"`;
}

/** The address or Windows printer name to probe. */
export function probeTarget(connection: PrinterConnection): string {
  return connection.kind === "ipp" ? connection.uri : connection.name;
}

/** Keys are `dck_<id>_<secret>`; the secret is base64url, so it may hold `-` and `_`. */
export function looksLikeKey(key: string): boolean {
  return /^dck_[A-Za-z0-9]+_[A-Za-z0-9_-]+$/.test(key.trim());
}

/** Problems keyed by field (`apiUrl`, `key`, `printers.0.name`, ...); empty when it can be saved. */
export function problems(settings: Settings, keySet: boolean, newKey: string): Record<string, string> {
  const found: Record<string, string> = {};
  const url = settings.apiUrl.trim();
  if (!/^https?:\/\/[^/\s]+/.test(url)) {
    found.apiUrl = "Give Doc Chain's address, starting https://";
  } else if (url.startsWith("http://") && !/^http:\/\/(localhost|127\.0\.0\.1)(:\d+)?(\/|$)/.test(url)) {
    found.apiUrl = "Use https:// (http:// is only for a Doc Chain on this computer)";
  }
  const key = newKey.trim();
  if (key && !looksLikeKey(key)) found.key = "This isn't a whole print agent key (dck_…_…): copy it again from Doc Chain";
  if (!key && !keySet) found.key = "Paste the print agent's key from Doc Chain";

  const names = new Set<string>();
  settings.printers.forEach((printer, i) => {
    const name = printer.name.trim();
    if (!name) found[`printers.${i}.name`] = "Name the printer";
    else if (names.has(name.toLowerCase())) found[`printers.${i}.name`] = "Another printer has this name";
    names.add(name.toLowerCase());
    if (printer.connection.kind === "ipp") {
      if (!/^ipps?:\/\/[^/\s]+/.test(printer.connection.uri.trim())) {
        found[`printers.${i}.connection`] = "An address like ipp://192.168.1.20/ipp/print";
      }
    } else if (!printer.connection.name.trim()) {
      found[`printers.${i}.connection`] = "Choose a Windows printer";
    }
  });
  if (settings.printers.length > 500) found.printers = "At most 500 printers";
  if (!Number.isInteger(settings.watchMinutes) || settings.watchMinutes < 1 || settings.watchMinutes > 1440) {
    found.watchMinutes = "1 to 1440 minutes";
  }
  const user = settings.userName.trim();
  if (!user || user.length > 100) found.userName = "1 to 100 characters";
  return found;
}

/** The settings as saved: trimmed, and `acceptInvalidCerts` only where it means something. */
export function tidy(settings: Settings): Settings {
  return {
    ...settings,
    apiUrl: settings.apiUrl.trim().replace(/\/+$/, ""),
    userName: settings.userName.trim(),
    printers: settings.printers.map((printer) => ({
      ...printer,
      name: printer.name.trim(),
      connection:
        printer.connection.kind === "ipp"
          ? { kind: "ipp", uri: printer.connection.uri.trim() }
          : { kind: "queue", name: printer.connection.name },
      acceptInvalidCerts:
        printer.connection.kind === "ipp" && printer.connection.uri.trim().startsWith("ipps://")
          ? printer.acceptInvalidCerts
          : false,
    })),
  };
}
