/** Özgün radyo dalgası simgesi + yalın kelime işareti. */
export function Brand({ large = false }: { large?: boolean }) {
  return (
    <div className="flex items-center gap-2 whitespace-nowrap select-none">
      <svg viewBox="0 0 24 24" aria-hidden className={large ? 'size-7 shrink-0' : 'size-[18px] shrink-0'}>
        <path
          d="M2.5 12h1.5M6.8 8.2v7.6M11.2 4.5v15M15.6 7.5v9M20 10v4"
          fill="none"
          stroke="var(--accent-bright)"
          strokeWidth="1.75"
          strokeLinecap="round"
        />
      </svg>
      <span
        className={
          large
            ? 'text-2xl font-light tracking-[-0.01em] text-[var(--ink-primary)]'
            : 'text-[14px] font-medium tracking-[-0.01em] text-[var(--ink-primary)] sm:text-[15px]'
        }
      >
        memre<span className="font-light text-[var(--ink-tertiary)]">-radio</span>
      </span>
    </div>
  );
}
