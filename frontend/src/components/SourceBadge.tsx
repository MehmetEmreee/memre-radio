import type { Band } from '../api/types';
import type { Card } from '../lib/stations';

export const BAND_LABEL: Record<Band, string> = { dab: 'DAB+', fm: 'FM' };

/** Yalın kaynak rozeti; eşleşmiş istasyonda yedek kaynak sönük görünür. */
export function SourceBadges({ card, active, className = '' }: { card: Card | undefined; active: Band; className?: string }) {
  const bands = (['dab', 'fm'] as const).filter((band) => band === active || card?.[band].length);
  return (
    <span data-testid="source-badges" className={`flex shrink-0 items-center gap-1 ${className}`}>
      {bands.map((band) => {
        const isCurrent = band === active;
        return (
          <span
            key={band}
            data-active={isCurrent}
            className={`rounded-[var(--radius-xs)] border px-1.5 py-0.5 text-[10px] leading-none font-semibold tracking-[0.1em] ${
              isCurrent
                ? 'border-[var(--accent-border)] bg-[var(--accent-soft)] text-[var(--ink-primary)]'
                : 'border-[var(--border-hairline)] bg-black/30 text-[var(--ink-muted)]'
            }`}
          >
            {BAND_LABEL[band]}
          </span>
        );
      })}
    </span>
  );
}
