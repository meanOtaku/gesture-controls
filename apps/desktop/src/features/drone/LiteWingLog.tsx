import { useState } from "react";
import { Button } from "../../components/ui/button";
import { Section } from "./LiteWingFields";
import type { LiteWingState } from "./liteWing";

/** What happened in this session: flight phases and why, settings written, and the drone's own messages. */
export function LiteWingLog({ state, onSave }: { state: LiteWingState; onSave: () => Promise<string> }) {
  const [clearedTo, setClearedTo] = useState(0);
  const [saved, setSaved] = useState<string | null>(null);
  const newest = state.events.at(-1)?.number ?? 0;
  // Numbers start again with a new connection.
  const events = state.events.filter((event) => newest < clearedTo || event.number > clearedTo);
  return (
    <Section title="Log" summary={state.events.at(-1)?.text ?? "Nothing yet"}>
      <div className="flex flex-wrap gap-2">
        <Button size="sm" variant="outline" disabled={events.length === 0} onClick={() => setClearedTo(newest)}>Clear log</Button>
        <Button
          size="sm"
          variant="outline"
          disabled={state.events.length === 0}
          onClick={() => void onSave().then((path) => setSaved(`Saved to ${path}`), (reason: unknown) => setSaved(String(reason)))}
        >
          Save log
        </Button>
      </div>
      {saved && <p className="subtitle" role="status" style={{ margin: 0 }}>{saved}</p>}
      <ol aria-label="Log" style={{ margin: 0, padding: 0, listStyle: "none", maxHeight: "16rem", overflowY: "auto", fontFamily: "monospace" }}>
        {[...events].reverse().map((event) => <li key={event.number}>{event.seconds.toFixed(1)} s · {event.text}</li>)}
      </ol>
    </Section>
  );
}
