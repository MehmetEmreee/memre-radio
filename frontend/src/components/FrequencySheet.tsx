import { useState } from 'react';
import { FM_MAX, FM_MIN, tuneFrequency } from '../api/actions';
import { getState } from '../api/store';
import { Sheet } from '../design/Sheet';
import { formatMhz } from '../lib/format';

function FrequencyForm({ onClose }: { onClose: () => void }) {
  const [value, setValue] = useState(() => formatMhz(getState().data?.tuned.freq_khz ?? 98000));
  const [error, setError] = useState<string | null>(null);

  return (
    <form
      className="space-y-4"
      noValidate
      onSubmit={(event) => {
        event.preventDefault();
        const khz = Math.round(Number(value.trim().replace(',', '.')) * 1000);
        if (!Number.isFinite(khz) || khz < FM_MIN || khz > FM_MAX) {
          setError('87.5 ile 108.0 MHz arasında bir değer girin');
          return;
        }
        tuneFrequency(khz);
        onClose();
      }}
    >
      <label className="block text-center">
        <span className="sr-only">Frekans (MHz)</span>
        <input
          autoFocus
          inputMode="decimal"
          value={value}
          onFocus={(e) => e.target.select()}
          onChange={(e) => {
            setValue(e.target.value);
            setError(null);
          }}
          className="surface-recessed w-full rounded-[var(--radius-lg)] py-4 text-center !text-5xl font-light text-[var(--ink-primary)] tabular-nums"
        />
      </label>
      <p role="alert" className="min-h-5 text-center text-[length:var(--text-sm)] font-medium text-rose-400">
        {error}
      </p>
      <button type="submit" className="control-primary h-12 w-full rounded-full text-[length:var(--text-body)] font-medium">
        Ayarla
      </button>
    </form>
  );
}

export function FrequencySheet({ open, onClose }: { open: boolean; onClose: () => void }) {
  return (
    <Sheet open={open} onClose={onClose} title="Frekans Gir (MHz)">
      <FrequencyForm onClose={onClose} />
    </Sheet>
  );
}
