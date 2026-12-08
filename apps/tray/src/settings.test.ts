import { describe, expect, it } from "vitest";
import { ago, stateLook } from "./format.ts";
import { NEW_SETTINGS, newPrinter, problems, tidy } from "./settings.ts";

const KEY = "dck_abc123_secretpart";

describe("settings problems", () => {
  it("needs an address and a key the first time", () => {
    expect(problems(NEW_SETTINGS, false, "")).toMatchObject({
      apiUrl: expect.any(String),
      key: expect.any(String),
    });
    const ok = { ...NEW_SETTINGS, apiUrl: "https://docchain.app" };
    expect(problems(ok, false, KEY)).toEqual({});
    expect(problems(ok, true, "")).toEqual({});
  });

  it("allows http:// only for a Doc Chain on this computer", () => {
    expect(problems({ ...NEW_SETTINGS, apiUrl: "http://localhost:3001" }, true, "")).toEqual({});
    expect(problems({ ...NEW_SETTINGS, apiUrl: "http://docchain.example" }, true, "").apiUrl).toMatch(/https/);
  });

  it("refuses something that is not a key", () => {
    expect(problems({ ...NEW_SETTINGS, apiUrl: "https://x.example" }, true, "sk_live_123").key).toMatch(/dck_/);
  });

  it("checks each printer", () => {
    const ipp = { ...newPrinter("ipp"), name: "Lab" };
    const twin = { ...newPrinter("queue"), name: "lab" };
    const found = problems({ ...NEW_SETTINGS, apiUrl: "https://x.example", printers: [ipp, twin] }, true, "");
    expect(found).toEqual({
      "printers.0.connection": expect.stringContaining("ipp://"),
      "printers.1.name": "Another printer has this name",
      "printers.1.connection": "Choose a Windows printer",
    });
  });

  it("tidies before saving", () => {
    const printer = {
      ...newPrinter("ipp"),
      name: " Lab ",
      connection: { kind: "ipp" as const, uri: " ipp://lab/ipp/print " },
      acceptInvalidCerts: true,
    };
    const saved = tidy({ ...NEW_SETTINGS, apiUrl: "https://x.example/ ", printers: [printer] });
    expect(saved.apiUrl).toBe("https://x.example");
    expect(saved.printers[0]).toMatchObject({
      name: "Lab",
      connection: { uri: "ipp://lab/ipp/print" },
      acceptInvalidCerts: false,
    });
  });
});

describe("format", () => {
  it("says how long ago", () => {
    const now = new Date("2026-12-08T12:00:00Z");
    expect(ago("2026-12-08T11:59:40Z", now)).toBe("just now");
    expect(ago("2026-12-08T11:57:00Z", now)).toBe("3 minutes ago");
    expect(ago(null, now)).toBe("never");
  });

  it("names the state", () => {
    expect(stateLook("online", null)).toEqual({ label: "Online", tone: "good" });
    expect(stateLook(null, "notRunning").label).toBe("Service not running");
  });
});
