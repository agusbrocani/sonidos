import { useState } from "react";
import { displayWarning } from "../libraryDisplay";

export function LibraryWarnings({ warnings }: { warnings: string[] }) {
  const [dismissed, setDismissed] = useState<Set<string>>(() => new Set());
  const visible = [...new Set(warnings)].filter((warning) => !dismissed.has(warning));
  if (!visible.length) return null;
  return (
    <section className="library-warnings" aria-label="Avisos de la biblioteca">
      {visible.map((warning) => (
        <div className="inline-warning" key={warning}>
          <span>{displayWarning(warning)}</span>
          <button type="button" className="icon-button" title="Cerrar aviso" aria-label="Cerrar aviso"
            onClick={() => setDismissed((previous) => new Set(previous).add(warning))}>×</button>
        </div>
      ))}
    </section>
  );
}
