import { describe, expect, it } from "vitest";
import { ago, stateLook } from "./format.ts";
import type { NetworkPrinter } from "./api.ts";
import { alreadyListed, fromNetwork, hasTarget, NEW_SETTINGS, newPrinter, problems, tidy } from "./settings.ts";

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
    expect(problems({ ...NEW_SETTINGS, apiUrl: "https://x.example" }, true, "dck_abc123").key).toMatch(/dck_/);
  });

  it("takes Doc Chain's keys, whose secret may hold - and _", () => {
    const ok = { ...NEW_SETTINGS, apiUrl: "https://docchain.app" };
    // The shape Doc Chain makes: dck_<12 lowercase or digits>_<43 base64url>.
    const real = "dck_0a1b2c3d4e5f_Xy-9_kLmNoPqRsTuVwXyZ0123456789-_abcdefghijkl";
    expect(problems(ok, false, real)).toEqual({});
    expect(problems(ok, false, ` ${real}\n`)).toEqual({});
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

describe("printers found on the network", () => {
  const hp: NetworkPrinter = {
    name: "HP ENVY Inspire 7900 series [C708C7]",
    makeModel: "HP ENVY Inspire 7900 series",
    location: null,
    host: "HP489EBDC708C7.local",
    address: "10.0.0.169",
    uri: "ipps://10.0.0.169/ipp/print",
    acceptInvalidCerts: true,
    color: true,
  };

  it("becomes a grayscale row named without its serial", () => {
    expect(fromNetwork(hp)).toEqual({
      name: "HP ENVY Inspire 7900 series",
      connection: { kind: "ipp", uri: "ipps://10.0.0.169/ipp/print" },
      acceptInvalidCerts: true,
      color: false,
    });
  });

  it("counts as listed by its address or host, by any scheme", () => {
    const row = (uri: string) => ({ ...newPrinter("ipp"), connection: { kind: "ipp" as const, uri } });
    expect(alreadyListed(hp, [row("ipp://10.0.0.169/ipp/print")])).toBe(true);
    expect(alreadyListed(hp, [row("ipps://hp489ebdc708c7.local:443/x")])).toBe(true);
    expect(alreadyListed(hp, [row("ipp://10.0.0.17/ipp/print"), newPrinter("queue")])).toBe(false);
  });

  it("can be tested once it says where it is", () => {
    expect(hasTarget(newPrinter("ipp").connection)).toBe(false);
    expect(hasTarget({ kind: "ipp", uri: "ipp://10.0.0.169/ipp/print" })).toBe(true);
    expect(hasTarget(newPrinter("queue").connection)).toBe(false);
    expect(hasTarget({ kind: "queue", name: "Brother" })).toBe(true);
  });
});
