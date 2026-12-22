import { ChevronRightIcon } from "lucide-react";
import { type ReactNode, useId, useState } from "react";
import { Button } from "../../components/ui/button";
import { Input } from "../../components/ui/input";
import { Switch } from "../../components/ui/switch";

/** One folded part of the LiteWing page. Its contents are only built while it is open. */
export function Section({ title, summary, children }: { title: string; summary: string; children: ReactNode }) {
  const [open, setOpen] = useState(false);
  return (
    <details className="advanced-section" open={open}>
      <summary onClick={(event) => { event.preventDefault(); setOpen(!open); }}>
        <ChevronRightIcon className="advanced-chevron size-4" aria-hidden="true" />
        <span className="advanced-title">{title}</span>
        <span className="advanced-summary">{summary}</span>
      </summary>
      {open && <div className="flex flex-col gap-4 advanced-body">{children}</div>}
    </details>
  );
}

export function Reading({ label, value }: { label: string; value: string }) {
  return (
    <div className="flex flex-col" role="group" aria-label={label}>
      <span className="subtitle" style={{ margin: 0 }}>{label}</span>
      <span style={{ fontVariantNumeric: "tabular-nums" }}>{value}</span>
    </div>
  );
}

export const Grid = ({ label, children }: { label: string; children: ReactNode }) => (
  <div className="grid gap-3" role="group" aria-label={label} style={{ gridTemplateColumns: "repeat(auto-fill, minmax(13rem, 1fr))" }}>
    {children}
  </div>
);

/**
 * A number that takes effect on Enter or on leaving the field. `per` converts what is shown to what is stored: 100
 * shows metres as centimetres. Outside the range it goes back to what it was.
 */
export function NumberField({ label, unit, value, min, max, per = 1, disabled, hint, onSet }: {
  label: string;
  unit: string;
  value: number;
  min: number;
  max: number;
  per?: number;
  disabled?: boolean;
  hint?: string;
  onSet: (value: number) => void;
}) {
  const id = useId();
  const shown = String(Number((value * per).toPrecision(5)));
  const [draft, setDraft] = useState<string | null>(null);
  const parsed = Number(draft);
  const valid = draft === null || (draft.trim() !== "" && Number.isFinite(parsed) && parsed >= min && parsed <= max);
  const commit = () => {
    if (draft !== null && valid && draft.trim() !== shown) onSet(parsed / per);
    setDraft(null);
  };
  return (
    <div className="flex flex-col gap-1">
      <label htmlFor={id}>{label}</label>
      <div className="flex items-center gap-2">
        <Input
          id={id}
          inputMode="decimal"
          value={draft ?? shown}
          disabled={disabled}
          aria-invalid={!valid}
          onChange={(event) => setDraft(event.target.value)}
          onBlur={commit}
          onKeyDown={(event) => {
            if (event.key === "Enter") commit();
          }}
          style={{ width: "6rem" }}
        />
        <span className="subtitle" style={{ margin: 0 }}>{unit} ({min} to {max})</span>
      </div>
      {hint && <span className="subtitle" style={{ margin: 0 }}>{hint}</span>}
    </div>
  );
}

export function Toggle({ label, on, disabled, hint, onSet }: {
  label: string;
  on: boolean;
  disabled?: boolean;
  hint?: string;
  onSet: (on: boolean) => void;
}) {
  const id = useId();
  return (
    <div className="flex items-start gap-3">
      <Switch id={id} checked={on} disabled={disabled} onCheckedChange={onSet} />
      <div className="flex flex-col">
        <label htmlFor={id}>{label}</label>
        {hint && <span className="subtitle" style={{ margin: 0 }}>{hint}</span>}
      </div>
    </div>
  );
}

/** One of a few, as a row of buttons. */
export function Choice<T extends string | number>({ label, value, options, disabled, onSet }: {
  label: string;
  value: T;
  options: { value: T; label: string }[];
  disabled?: boolean;
  onSet: (value: T) => void;
}) {
  return (
    <div className="flex flex-wrap items-center gap-2" role="group" aria-label={label}>
      {options.map((option) => (
        <Button
          key={option.value}
          size="sm"
          variant={option.value === value ? "default" : "outline"}
          aria-pressed={option.value === value}
          disabled={disabled}
          onClick={() => onSet(option.value)}
        >
          {option.label}
        </Button>
      ))}
    </div>
  );
}
