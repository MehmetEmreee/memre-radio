import { AnimatePresence, motion } from 'motion/react';
import { useLayoutEffect, useRef, useState, type CSSProperties } from 'react';

/** Her metin kendi genişliğini ölçer; taşarsa yumuşak kenar solmasıyla kayar. */
function Line({ value, muted }: { value: string; muted: boolean }) {
  const box = useRef<HTMLDivElement>(null);
  const inner = useRef<HTMLSpanElement>(null);
  const [shift, setShift] = useState(0);

  useLayoutEffect(() => {
    const measure = () => {
      if (box.current && inner.current) {
        const style = getComputedStyle(box.current);
        const pad = parseFloat(style.paddingLeft) + parseFloat(style.paddingRight);
        setShift(Math.max(0, inner.current.offsetWidth - (box.current.clientWidth - pad)));
      }
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(box.current!);
    observer.observe(inner.current!); // yazı tipi sonradan yüklenebilir
    return () => observer.disconnect();
  }, [value]);

  const maskStyle: CSSProperties | undefined = shift
    ? {
        WebkitMaskImage:
          'linear-gradient(90deg, transparent, #000 14px, #000 calc(100% - 14px), transparent)',
        maskImage:
          'linear-gradient(90deg, transparent, #000 14px, #000 calc(100% - 14px), transparent)',
      }
    : undefined;

  return (
    <div
      ref={box}
      style={maskStyle}
      className={shift ? 'overflow-hidden px-4 text-left' : 'overflow-hidden text-center wide:text-left'}
    >
      <span
        ref={inner}
        title={value}
        className={`inline-block text-[14px] leading-6 font-normal whitespace-nowrap sm:text-[15px] flat:text-[13px] ${
          muted ? 'text-[var(--ink-tertiary)]' : 'text-[var(--ink-secondary)]'
        }`}
        style={
          shift
            ? ({
                '--marquee-shift': `-${shift}px`,
                animation: `marquee ${Math.max(8, shift / 26)}s linear infinite alternate`,
              } as CSSProperties)
            : undefined
        }
      >
        {value}
      </span>
    </div>
  );
}

/** Sığmayan metni kaydıran, değişince yumuşak geçiş yapan tek satır (RT / DLS). */
export function RadioText({ text, placeholder }: { text: string | null | undefined; placeholder: string }) {
  const trimmed = text?.trim();
  const value = trimmed || placeholder;
  // RDS metni parça parça dolar: aynı iletinin uzaması geçiş animasyonunu yeniden başlatmaz.
  const message = useRef({ value, id: 0 });
  if (message.current.value !== value) {
    const grew = !!trimmed && value.startsWith(message.current.value);
    message.current = { value, id: message.current.id + (grew ? 0 : 1) };
  }
  return (
    <div className="relative h-6 w-full min-w-0 shrink-0 overflow-hidden" aria-live="polite">
      <AnimatePresence mode="wait" initial={false}>
        <motion.div
          key={message.current.id}
          initial={{ opacity: 0, y: 6 }}
          animate={{ opacity: 1, y: 0 }}
          exit={{ opacity: 0, y: -4, transition: { duration: 0.12, ease: 'easeIn' } }}
          transition={{ duration: 0.28, ease: [0.22, 1, 0.36, 1] }}
        >
          <Line value={value} muted={!trimmed} />
        </motion.div>
      </AnimatePresence>
    </div>
  );
}
