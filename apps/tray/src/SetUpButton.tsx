import { useState } from "react";
import { api, type CommandError } from "./api.ts";
import { Shield } from "./ui.tsx";

/** Opens the settings window, through UAC. */
export function SetUpButton({ label }: { label: string }) {
  const [problem, setProblem] = useState<string | null>(null);
  return (
    <div className="row">
      <button
        type="button"
        className="button primary"
        onClick={() => {
          setProblem(null);
          api.openSettings().catch((e: CommandError) => {
            if (e.code !== "cancelled") setProblem(e.message);
          });
        }}
      >
        <Shield /> {label}
      </button>
      {problem && <span className="error small">{problem}</span>}
    </div>
  );
}
