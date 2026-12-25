import { Laptop, MonitorSpeaker, Settings, Smartphone, VolumeX } from 'lucide-react';
import { motion } from 'motion/react';
import { useEffect, useState } from 'react';
import { setView } from '../api/actions';
import { useApp, useData } from '../api/store';
import type { AudioOutput, HardwareStatus } from '../api/types';
import { Brand } from '../design/Brand';

const HARDWARE: Record<HardwareStatus['state'], [string, string, string]> = {
  connected: ['B210 Bağlı', 'B210', 'var(--status-ok)'],
  mock: ['Simülasyon', 'Simülasyon', 'var(--status-warn)'],
  busy: ['Meşgul', 'Meşgul', 'var(--status-danger)'],
  disconnected: ['Bağlı değil', 'Yok', 'var(--status-danger)'],
  error: ['Donanım hatası', 'Hata', 'var(--status-danger)'],
};

const OUTPUT: Record<AudioOutput, [string, typeof Laptop]> = {
  mac: ['Mac', Laptop],
  browser: ['Telefon', Smartphone],
  both: ['İkisi', MonitorSpeaker],
  muted: ['Sessiz', VolumeX],
};

const time = new Intl.DateTimeFormat('tr-TR', { hour: '2-digit', minute: '2-digit' });

function Clock() {
  const [now, setNow] = useState(() => time.format(new Date()));
  useEffect(() => {
    const timer = window.setInterval(() => setNow(time.format(new Date())), 5000);
    return () => window.clearInterval(timer);
  }, []);
  return (
    <span className="hidden text-[15px] font-light tracking-[0.04em] text-[var(--ink-secondary)] tabular-nums md:block">
      {now}
    </span>
  );
}

const iconBtn =
  'grid size-11 shrink-0 place-items-center rounded-full text-[var(--ink-secondary)] transition-colors hover:bg-white/[0.06] hover:text-[var(--ink-primary)] active:bg-white/[0.11]';

export function TopBar(props: { onAudio: () => void; onSettings: () => void }) {
  const view = useApp((s) => s.view);
  const state = useData((d) => d.hardware.state);
  const output = useData((d) => d.audio.output);
  const [hwLabel, hwShort, hwColor] = HARDWARE[state];
  const [outLabel, OutIcon] = OUTPUT[output];

  return (
    <header className="relative shrink-0 pt-[max(6px,var(--safe-top))] pr-[max(16px,var(--safe-right))] pl-[max(16px,var(--safe-left))] sm:px-6 sm:pt-0 flat:pt-0">
      <div className="mx-auto grid max-w-[1440px] grid-cols-[1fr_auto] items-stretch gap-x-3 sm:h-[60px] sm:grid-cols-[1fr_auto_1fr] flat:h-12 flat:grid-cols-[1fr_auto_1fr]">
        {/* Sol: Marka */}
        <div className="order-1 flex items-center justify-start py-1 sm:py-0">
          <Brand />
        </div>

        {/* Tek <nav>: header'ın alt kenarına tam yaslı (0 px boşluk), aktif çizgi ayırıcı çizgiyle aynı hizada */}
        <nav
          aria-label="Kaynak"
          className="order-3 col-span-2 flex w-full items-stretch justify-center gap-2 sm:order-2 sm:col-span-1 sm:w-auto sm:gap-4 flat:order-2 flat:col-span-1 flat:w-auto flat:gap-2"
        >
          {(['all', 'fm', 'dab'] as const).map((band) => {
            const active = view === band;
            return (
              <button
                key={band}
                type="button"
                onClick={() => setView(band)}
                aria-pressed={active}
                className={`relative flex min-h-11 flex-1 items-center justify-center px-4 text-[14px] tracking-[0.06em] transition-colors sm:min-w-[88px] sm:flex-none sm:text-[15px] ${
                  active
                    ? 'font-medium text-[var(--ink-primary)]'
                    : 'font-normal text-[var(--ink-tertiary)] hover:text-[var(--ink-secondary)]'
                }`}
              >
                <span>{band === 'all' ? 'Tümü' : band === 'fm' ? 'FM' : 'DAB+'}</span>
                {active && (
                  <motion.span
                    layoutId="band-line"
                    data-testid="tab-indicator"
                    className="tab-indicator"
                    transition={{ type: 'spring', stiffness: 420, damping: 36 }}
                  />
                )}
              </button>
            );
          })}
        </nav>

        {/* Sağ: Saat, sakin donanım göstergesi, kutusuz 44px ses çıkışı ve ayarlar */}
        <div className="order-2 flex items-center justify-end gap-1 py-1 sm:order-3 sm:gap-1.5 sm:py-0 flat:order-3">
          <Clock />
          <span
            title={hwLabel}
            aria-label={`Donanım: ${hwLabel}`}
            data-testid="hardware-badge"
            className="flex h-9 items-center gap-2 px-2 text-[12px] font-medium text-[var(--ink-secondary)] sm:ml-2"
          >
            <span className="size-2 shrink-0 rounded-full" style={{ background: hwColor }} />
            <span className="hidden min-[380px]:inline lg:hidden">{hwShort}</span>
            <span className="hidden lg:inline">{hwLabel}</span>
          </span>
          <button
            type="button"
            onClick={props.onAudio}
            aria-label={`Ses çıkışı: ${outLabel}`}
            title={outLabel}
            className={iconBtn}
          >
            <OutIcon className="size-[19px]" strokeWidth={1.5} />
          </button>
          <button type="button" onClick={props.onSettings} aria-label="Ayarlar" className={iconBtn}>
            <Settings className="size-[19px]" strokeWidth={1.5} />
          </button>
        </div>
      </div>
      {/* Alt ayırıcı ince çizgi: aktif sekmenin mavi göstergesiyle tam aynı y tabanında (bottom: 0) */}
      <div
        aria-hidden
        data-testid="topbar-divider"
        className="pointer-events-none absolute inset-x-0 bottom-0 h-px bg-gradient-to-r from-transparent via-white/[0.12] to-transparent"
      />
    </header>
  );
}
