import { LoaderCircle, WifiOff } from 'lucide-react';
import { AnimatePresence, MotionConfig, motion } from 'motion/react';
import { useCallback, useEffect, useState } from 'react';
import { holdStep, refresh, stepStation, togglePlay } from './api/actions';
import { useApp } from './api/store';
import { AudioSheet } from './components/AudioSheet';
import { ControlDock, ScanProgress } from './components/ControlDock';
import { CoverFlow } from './components/CoverFlow';
import { useDabStatus } from './components/DabView';
import { FrequencyScale } from './components/FrequencyScale';
import { FrequencySheet } from './components/FrequencySheet';
import { HardwareWarningBanner } from './components/HardwareWarningBanner';
import { LogoUploaderModal } from './components/LogoUploaderModal';
import { MoreSheet } from './components/MoreSheet';
import { NowPlaying } from './components/NowPlaying';
import { PinLockScreen } from './components/PinLockScreen';
import { SettingsDrawer } from './components/SettingsDrawer';
import { SourceNotice } from './components/SourceNotice';
import { StationList } from './components/StationList';
import { TopBar } from './components/TopBar';
import { AmbientBackdrop } from './design/AmbientBackdrop';
import { Brand } from './design/Brand';
import { playingCard } from './lib/ambient';

type Overlay = { kind: 'audio' | 'settings' | 'frequency' | 'list' | 'more' } | { kind: 'logo'; stationId: string } | null;

function useKeyboard(enabled: boolean) {
  useEffect(() => {
    if (!enabled) return;
    let held: { key: string; stop: () => boolean } | null = null;
    const letGo = () => {
      held?.stop();
      held = null;
    };
    const onKeyUp = (event: KeyboardEvent) => {
      if (event.key === held?.key) letGo();
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.metaKey || event.ctrlKey || event.altKey) return;
      if (document.querySelector('[role="dialog"]')) return;
      const target = event.target as HTMLElement;
      if (target.matches('input, textarea, select')) return;
      if (event.key === 'ArrowLeft' || event.key === 'ArrowRight') {
        event.preventDefault();
        // Basılı tutunca işletim sisteminin tekrarı yerine kendi hızlanan gezinmemiz çalışır.
        if (event.repeat) return;
        const direction = event.key === 'ArrowRight' ? 1 : -1;
        letGo();
        stepStation(direction);
        held = { key: event.key, stop: holdStep(direction) };
      } else if (event.code === 'Space') {
        // Odaktaki düğmenin kendi boşluk davranışı yerine oynat/sustur.
        event.preventDefault();
        (document.activeElement as HTMLElement | null)?.blur();
        if (!event.repeat) togglePlay();
      }
    };
    window.addEventListener('keydown', onKey);
    window.addEventListener('keyup', onKeyUp);
    window.addEventListener('blur', letGo);
    return () => {
      letGo();
      window.removeEventListener('keydown', onKey);
      window.removeEventListener('keyup', onKeyUp);
      window.removeEventListener('blur', letGo);
    };
  }, [enabled]);
}

function Notices() {
  const toast = useApp((s) => s.toast);
  const offline = useApp((s) => s.phase === 'ready' && !s.online);
  return (
    <div className="pointer-events-none fixed inset-x-0 top-[calc(var(--safe-top)+108px)] z-50 flex flex-col items-center gap-2 px-4 sm:top-[calc(var(--safe-top)+76px)]">
      <SourceNotice />
      {offline && (
        <p
          role="status"
          className="surface-glass flex items-center gap-2 rounded-full !border-rose-400/30 !bg-[var(--status-danger-bg)] px-4 py-2 text-[13px] font-medium text-[var(--ink-primary)]"
        >
          <WifiOff className="size-4 shrink-0" />
          Sunucu bağlantısı koptu, yeniden deneniyor…
        </p>
      )}
      <AnimatePresence>
        {toast && (
          <motion.p
            key={toast.id}
            role={toast.tone === 'error' ? 'alert' : 'status'}
            initial={{ opacity: 0, y: -10 }}
            animate={{ opacity: 1, y: 0 }}
            exit={{ opacity: 0, y: -10 }}
            className={`surface-glass max-w-md rounded-[var(--radius-md)] px-4 py-2.5 text-center text-[13px] font-medium ${
              toast.tone === 'error' ? '!border-rose-400/35 !bg-[var(--status-danger-bg)]' : ''
            }`}
          >
            {toast.text}
          </motion.p>
        )}
      </AnimatePresence>
    </div>
  );
}

function Radio() {
  const view = useApp((s) => s.view);
  const [overlay, setOverlay] = useState<Overlay>(null);
  const close = useCallback(() => setOverlay(null), []);
  const openLogo = useCallback((stationId: string) => setOverlay({ kind: 'logo', stationId }), []);
  const openAudio = () => setOverlay({ kind: 'audio' });
  const dabStatus = useDabStatus();
  const status = view === 'dab' ? dabStatus : null;
  useKeyboard(true);

  return (
    <div className="flex h-dvh flex-col">
      <TopBar onAudio={openAudio} onSettings={() => setOverlay({ kind: 'settings' })} />
      <main className="no-scrollbar flex min-h-0 flex-1 flex-col overflow-x-hidden overflow-y-auto overscroll-contain">
        <div className="mx-auto w-full max-w-[1440px] shrink-0 px-4 pt-2 empty:hidden sm:px-6">
          <HardwareWarningBanner />
        </div>
        {status ? (
          <div className="flex flex-1 px-4 py-4">{status}</div>
        ) : (
          // Dikeyde karusel üstte, Şimdi Çalıyor altta; yatayda Şimdi Çalıyor solda.
          <div className="mx-auto flex min-h-0 w-full max-w-[1440px] flex-1 flex-col items-center justify-center gap-3 py-2 short:gap-1.5 wide:flex-row-reverse wide:gap-2 flat:py-0">
            <CoverFlow key={view} view={view} onLogo={openLogo} />
            <NowPlaying onFrequency={() => setOverlay({ kind: 'frequency' })} />
          </div>
        )}
      </main>
      <ScanProgress />
      <footer className="shrink-0 bg-gradient-to-t from-[var(--surface-canvas)]/75 via-[var(--surface-canvas)]/25 to-transparent pt-2 pr-[max(12px,var(--safe-right))] pb-[max(10px,var(--safe-bottom))] pl-[max(12px,var(--safe-left))] sm:px-6 sm:pt-2 sm:pb-5 flat:py-1">
        <div className="footer-stack mx-auto flex w-full max-w-5xl flex-col gap-2.5 sm:gap-3 short:gap-1.5 flat:flex-row flat:items-center flat:gap-3">
          <ControlDock
            onAudio={openAudio}
            onList={() => setOverlay({ kind: 'list' })}
            onMore={() => setOverlay({ kind: 'more' })}
          />
          {view !== 'dab' && (
            <div className="footer-scale w-full min-w-0 flat:flex-1">
              <FrequencyScale />
            </div>
          )}
        </div>
      </footer>

      <StationList open={overlay?.kind === 'list'} onClose={close} />
      <MoreSheet
        open={overlay?.kind === 'more'}
        onClose={close}
        onList={() => setOverlay({ kind: 'list' })}
        onAudio={openAudio}
        onFrequency={() => setOverlay({ kind: 'frequency' })}
      />
      <AudioSheet open={overlay?.kind === 'audio'} onClose={close} />
      <SettingsDrawer open={overlay?.kind === 'settings'} onClose={close} />
      <FrequencySheet open={overlay?.kind === 'frequency'} onClose={close} />
      <LogoUploaderModal stationId={overlay?.kind === 'logo' ? overlay.stationId : null} onClose={close} />
    </div>
  );
}

function Splash({ offline }: { offline: boolean }) {
  return (
    <main className="flex h-dvh flex-col items-center justify-center gap-5 px-8 text-center">
      <Brand large />
      {offline ? (
        <>
          <WifiOff className="size-8 text-[var(--ink-tertiary)]" />
          <p className="max-w-sm text-[length:var(--text-sm)] text-[var(--ink-secondary)]">
            Sunucuya ulaşılamıyor. memre-radio’nun çalıştığından ve aynı ağda olduğunuzdan emin olun.
          </p>
          <button
            type="button"
            onClick={() => void refresh()}
            className="control-primary h-11 rounded-full px-7 text-[length:var(--text-sm)] font-medium"
          >
            Tekrar Dene
          </button>
        </>
      ) : (
        <LoaderCircle className="size-7 animate-spin text-[var(--ink-tertiary)]" aria-label="Yükleniyor" />
      )}
    </main>
  );
}

export function App() {
  const phase = useApp((s) => s.phase);
  const title = useApp((s) => {
    const card = s.data && playingCard(s.data);
    return card ? `${card.name} · memre-radio` : 'memre-radio';
  });

  useEffect(() => {
    document.title = title;
  }, [title]);

  return (
    <MotionConfig reducedMotion="user">
      <AmbientBackdrop />
      {phase === 'ready' ? (
        <Radio />
      ) : phase === 'locked' ? (
        <PinLockScreen />
      ) : (
        <Splash offline={phase === 'offline'} />
      )}
      <Notices />
    </MotionConfig>
  );
}
