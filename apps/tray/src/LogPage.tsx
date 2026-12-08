import { useEffect, useRef, useState } from "react";
import { api, type LogLine } from "./api.ts";
import { clock } from "./format.ts";
import { Callout } from "./ui.tsx";

/** How many lines the page keeps. */
const KEEP = 2000;

export function LogPage() {
  const [lines, setLines] = useState<LogLine[]>([]);
  const [problem, setProblem] = useState<string | null>(null);
  const [follow, setFollow] = useState(true);
  const after = useRef(0);
  const box = useRef<HTMLDivElement>(null);

  useEffect(() => {
    let stopped = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const run = async () => {
      try {
        const more = await api.log(after.current);
        if (stopped) return;
        setProblem(null);
        if (more.length) {
          after.current = more[more.length - 1]?.seq ?? after.current;
          setLines((old) => [...old, ...more].slice(-KEEP));
        }
      } catch (e) {
        if (!stopped) setProblem((e as Error).message);
      }
      if (!stopped) timer = setTimeout(run, 1500);
    };
    void run();
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  }, []);

  // Scroll to the end as lines arrive.
  useEffect(() => {
    if (follow && box.current) box.current.scrollTop = box.current.scrollHeight;
  }, [lines, follow]);

  return (
    <div className="log-page">
      <div className="row between">
        <span className="muted small">
          The service's recent log. Files with the full history are in C:\ProgramData\DocChain\PrintAgent\logs.
        </span>
        <div className="row">
          <label className="check">
            <input type="checkbox" checked={follow} onChange={(e) => setFollow(e.target.checked)} /> Follow
          </label>
          <button
            type="button"
            className="button"
            onClick={() =>
              void navigator.clipboard.writeText(
                lines.map((l) => `${l.at} ${l.level.toUpperCase()} ${l.message}`).join("\n"),
              )
            }
          >
            Copy
          </button>
        </div>
      </div>
      {problem && <Callout tone="bad">{problem}</Callout>}
      <div className="log" ref={box} role="log" aria-live="polite">
        {lines.length === 0 && !problem && <div className="muted">Nothing logged yet.</div>}
        {lines.map((line) => (
          <div key={line.seq} className={`log-line level-${line.level.toLowerCase()}`}>
            <span className="log-time">{clock(line.at)}</span>
            <span className="log-level">{line.level.toUpperCase()}</span>
            <span className="log-message">{line.message}</span>
          </div>
        ))}
      </div>
    </div>
  );
}
