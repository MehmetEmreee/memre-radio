import { useRef, useState, type CSSProperties, type ReactNode } from 'react';

export function Slider(props: {
  label: string;
  value: number;
  min: number;
  max: number;
  step: number;
  format: (value: number) => string;
  disabled?: boolean;
  /** Sürüklerken sık çağrılır. */
  onInput?: (value: number) => void;
  /** Bırakınca bir kez. */
  onCommit: (value: number) => void;
}) {
  const [draft, setDraft] = useState<number | null>(null);
  const draftRef = useRef<number | null>(null);
  const value = draft ?? props.value;
  const span = props.max - props.min;
  const fill = span > 0 ? ((value - props.min) / span) * 100 : 0;
  const formatted = props.format(value);

  const commit = () => {
    const pending = draftRef.current;
    if (pending === null) return;
    draftRef.current = null;
    setDraft(null);
    props.onCommit(pending);
  };

  return (
    <label className="block space-y-1">
      <span className="flex items-baseline justify-between gap-3 text-[length:var(--text-sm)]">
        <span className="font-medium text-[var(--ink-secondary)]">{props.label}</span>
        <span className="font-medium tabular-nums text-[var(--ink-primary)]">{formatted}</span>
      </span>
      <input
        type="range"
        min={props.min}
        max={props.max}
        step={props.step}
        value={value}
        aria-valuetext={formatted}
        disabled={props.disabled}
        style={{ '--fill': `${fill}%` } as CSSProperties}
        onChange={(e) => {
          const next = Number(e.target.value);
          draftRef.current = next;
          setDraft(next);
          props.onInput?.(next);
        }}
        onPointerUp={commit}
        onPointerCancel={commit}
        onKeyUp={commit}
        onBlur={commit}
      />
    </label>
  );
}

export function Toggle(props: {
  label: string;
  hint?: ReactNode;
  checked: boolean;
  onChange: (checked: boolean) => void;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={props.checked}
      onClick={() => props.onChange(!props.checked)}
      className="flex min-h-12 w-full items-center justify-between gap-4 py-1 text-left"
    >
      <span className="min-w-0 flex-1 space-y-0.5">
        <span className="block text-[length:var(--text-sm)] font-medium text-[var(--ink-primary)]">{props.label}</span>
        {props.hint && (
          <span className="block text-[length:var(--text-xs)] leading-relaxed text-[var(--ink-tertiary)]">{props.hint}</span>
        )}
      </span>
      <span
        className={`relative h-7 w-12 shrink-0 rounded-full border transition-colors duration-200 ${
          props.checked
            ? 'border-[var(--accent-border)] bg-[var(--accent-primary)]'
            : 'border-[var(--border-subtle)] bg-white/10'
        }`}
      >
        <span
          className={`absolute top-[3px] left-[3px] size-5 rounded-full bg-white shadow-[0_1px_4px_rgb(0_0_0/0.45)] transition-transform duration-200 ${
            props.checked ? 'translate-x-5' : ''
          }`}
        />
      </span>
    </button>
  );
}

export function Segmented<T extends string | number>(props: {
  label: string;
  value: T;
  options: { value: T; label: string }[];
  onChange: (value: T) => void;
}) {
  return (
    <div className="space-y-2">
      <p className="text-[length:var(--text-sm)] font-medium text-[var(--ink-secondary)]">{props.label}</p>
      <div
        role="radiogroup"
        aria-label={props.label}
        className="surface-recessed grid grid-flow-col auto-cols-fr gap-1 rounded-[var(--radius-md)] p-1"
      >
        {props.options.map((option) => {
          const active = props.value === option.value;
          return (
            <button
              key={option.value}
              type="button"
              role="radio"
              aria-checked={active}
              onClick={() => props.onChange(option.value)}
              className={`min-h-11 rounded-[var(--radius-sm)] px-3 text-[length:var(--text-xs)] font-medium transition-colors ${
                active
                  ? 'control-key-active border text-[var(--ink-primary)]'
                  : 'border border-transparent text-[var(--ink-tertiary)] hover:text-[var(--ink-secondary)]'
              }`}
            >
              {option.label}
            </button>
          );
        })}
      </div>
    </div>
  );
}
