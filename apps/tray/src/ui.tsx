import { type ReactNode, useEffect, useRef, useState } from "react";
import type { Tone } from "./format.ts";

export function Pill({ tone, children }: { tone: Tone; children: ReactNode }) {
  return <span className={`pill pill-${tone}`}>{children}</span>;
}

export function Callout({ tone, title, children }: { tone: Tone; title?: string; children?: ReactNode }) {
  return (
    <div className={`callout callout-${tone}`} role={tone === "bad" ? "alert" : "status"}>
      {title && <strong>{title}</strong>}
      {children && <div>{children}</div>}
    </div>
  );
}

export function Section({ title, actions, children }: { title: string; actions?: ReactNode; children: ReactNode }) {
  return (
    <section className="section">
      <header className="section-head">
        <h2>{title}</h2>
        {actions && <div className="section-actions">{actions}</div>}
      </header>
      {children}
    </section>
  );
}

/** The UAC shield, for actions that ask for an administrator. */
export function Shield() {
  return (
    <svg className="shield" viewBox="0 0 16 16" aria-hidden="true">
      <path d="M8 1 2.5 3v4.2c0 3.4 2.3 6.4 5.5 7.8 3.2-1.4 5.5-4.4 5.5-7.8V3L8 1Z" fill="#2563eb" />
      <path d="M8 1v14c3.2-1.4 5.5-4.4 5.5-7.8V3L8 1Z" fill="#f59e0b" />
    </svg>
  );
}

/** Runs `load` now and every `ms` while the window is visible; `tick` reruns it at once. */
export function usePoll<T>(load: () => Promise<T>, ms: number) {
  const [value, setValue] = useState<T | null>(null);
  const [error, setError] = useState<unknown>(null);
  const [tick, setTick] = useState(0);
  const loadRef = useRef(load);
  loadRef.current = load;

  // `tick` reruns the poll at once.
  useEffect(() => {
    let stopped = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const run = async () => {
      if (!document.hidden) {
        try {
          const next = await loadRef.current();
          if (stopped) return;
          setValue(next);
          setError(null);
        } catch (e) {
          if (stopped) return;
          setError(e);
        }
      }
      if (!stopped) timer = setTimeout(run, ms);
    };
    void run();
    const wake = () => {
      if (!document.hidden) {
        clearTimeout(timer);
        void run();
      }
    };
    document.addEventListener("visibilitychange", wake);
    return () => {
      stopped = true;
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", wake);
    };
  }, [ms, tick]);

  return { value, error, refresh: () => setTick((t) => t + 1) };
}
