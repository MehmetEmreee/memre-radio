import { X } from 'lucide-react';
import { AnimatePresence, motion } from 'motion/react';
import { useEffect, useRef, type ReactNode } from 'react';
import { createPortal } from 'react-dom';

interface Props {
  open: boolean;
  onClose: () => void;
  title: string;
  /** Masaüstünde sağ çekmece ya da ortada pencere; telefonda hep alttan. */
  side?: boolean;
  /** Telefonda tam ekran yüksekliğinde. */
  tall?: boolean;
  children: ReactNode;
}

export function Sheet({ open, onClose, title, side = false, tall = false, children }: Props) {
  const panel = useRef<HTMLDivElement>(null);
  const close = useRef(onClose);
  close.current = onClose;

  useEffect(() => {
    if (!open) return;
    const previous = document.activeElement as HTMLElement | null;
    panel.current?.focus();
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') close.current();
    };
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('keydown', onKey);
      previous?.focus?.();
    };
  }, [open]);

  const wide = typeof window !== 'undefined' && window.matchMedia('(min-width: 640px)').matches;
  const hidden = wide && side ? { x: '100%' } : wide ? { y: 20, opacity: 0 } : { y: '100%' };

  return createPortal(
    <AnimatePresence>
      {open && (
        <motion.div
          className={`fixed inset-0 z-40 flex items-end justify-center ${
            side ? 'sm:items-stretch sm:justify-end' : 'sm:items-center sm:p-4'
          }`}
          initial="hidden"
          animate="shown"
          exit="hidden"
        >
          <motion.div
            className="absolute inset-0 bg-black/70 backdrop-blur-[4px]"
            variants={{ hidden: { opacity: 0 }, shown: { opacity: 1 } }}
            transition={{ duration: 0.2 }}
            onClick={onClose}
          />
          <motion.div
            ref={panel}
            role="dialog"
            aria-modal="true"
            aria-label={title}
            tabIndex={-1}
            variants={{ hidden, shown: { x: 0, y: 0, opacity: 1 } }}
            transition={{ type: 'spring', stiffness: 400, damping: 38 }}
            className={`surface-sheet relative flex max-h-[90dvh] w-full flex-col rounded-t-[var(--radius-xl)] outline-none flat:max-h-[96dvh] ${
              side
                ? 'sm:max-h-none sm:w-[420px] sm:rounded-none sm:rounded-l-[var(--radius-xl)] flat:max-h-none'
                : 'sm:w-[448px] sm:rounded-[var(--radius-xl)]'
            } ${tall ? '!h-[calc(100dvh-var(--safe-top)-12px)] !max-h-none sm:!h-auto' : ''}`}
          >
            {/* Mobil alt sayfa tutamacı */}
            <span
              aria-hidden
              className="mx-auto mt-2.5 h-1 w-9 shrink-0 rounded-full bg-white/18 sm:hidden"
            />
            <header className="flex shrink-0 items-center justify-between gap-3 border-b border-[var(--border-hairline)] px-5 pt-3 pb-3 sm:pt-5">
              <h2 className="text-[length:var(--text-title)] font-medium tracking-[-0.01em] text-[var(--ink-primary)]">
                {title}
              </h2>
              <button
                type="button"
                className="control-key grid size-11 shrink-0 place-items-center rounded-full"
                onClick={onClose}
                aria-label="Kapat"
              >
                <X className="size-5" strokeWidth={1.6} />
              </button>
            </header>
            <div className="min-h-0 overflow-x-hidden overflow-y-auto overscroll-contain px-5 pt-4 pb-[max(24px,var(--safe-bottom))]">
              {children}
            </div>
          </motion.div>
        </motion.div>
      )}
    </AnimatePresence>,
    document.body,
  );
}
