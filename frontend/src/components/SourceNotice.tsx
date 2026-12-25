import { RadioTower } from 'lucide-react';
import { AnimatePresence, motion } from 'motion/react';
import { useApp } from '../api/store';
import { BAND_LABEL } from './SourceBadge';

const TEXT = {
  dab_lost: 'DAB+ sinyali zayıf — FM’e geçildi',
  dab_unavailable: 'DAB+ alınamadı — FM’den çalınıyor',
  dab_recovered: 'DAB+’a dönüldü',
};

/** Otomatik DAB+ ↔ FM geçişinin kısa, düzeni kaydırmayan bildirimi. */
export function SourceNotice() {
  const notice = useApp((s) => s.switched);
  return (
    <AnimatePresence mode="wait">
      {notice && (
        <motion.div
          key={notice.id}
          role="status"
          data-testid="source-notice"
          initial={{ opacity: 0, y: -12, scale: 0.98 }}
          animate={{ opacity: 1, y: 0, scale: 1 }}
          exit={{ opacity: 0, y: -8 }}
          transition={{ duration: 0.28, ease: [0.22, 1, 0.36, 1] }}
          className="surface-sheet relative flex w-full max-w-sm items-center gap-3 overflow-hidden rounded-[var(--radius-lg)] !border-[var(--accent-border)] py-3 pr-4 pl-3"
        >
          <span className="grid size-10 shrink-0 place-items-center rounded-[var(--radius-md)] border border-[var(--accent-border)] bg-[var(--accent-soft)] text-[var(--accent-bright)]">
            <RadioTower className="size-5" strokeWidth={1.6} />
          </span>
          <span className="min-w-0 flex-1">
            <span className="block text-[13px] leading-snug font-semibold text-[var(--ink-primary)]">
              {TEXT[notice.reason]}
            </span>
            <span className="block truncate text-[12px] text-[var(--ink-secondary)]">
              {notice.name}
              {notice.from && ` · ${BAND_LABEL[notice.from]} → ${BAND_LABEL[notice.to]}`}
            </span>
          </span>
          <motion.span
            aria-hidden
            className="absolute bottom-0 left-0 h-[2px] bg-[var(--accent-primary)]"
            initial={{ width: '100%' }}
            animate={{ width: 0 }}
            transition={{ duration: 5, ease: 'linear' }}
          />
        </motion.div>
      )}
    </AnimatePresence>
  );
}
