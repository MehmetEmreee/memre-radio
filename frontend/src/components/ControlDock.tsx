import { Ellipsis, Heart, ListMusic, Pause, Play, Radar, SkipBack, SkipForward, Speaker, Square } from 'lucide-react';
import { AnimatePresence, motion } from 'motion/react';
import { useEffect, useRef, type ReactNode } from 'react';
import { holdStep, selectedCard, stepStation, toggleFavorite, togglePlay, toggleScan, wantsLocalAudio } from '../api/actions';
import { useApp, useData } from '../api/store';
import { useAudioEngine } from '../audio/useAudioEngine';
import { dabChannel, formatMhz } from '../lib/format';
import { buildCards, inView } from '../lib/stations';

function UtilityButton(props: {
  label: string;
  caption: string;
  onClick: () => void;
  children: ReactNode;
  pressed?: boolean;
  disabled?: boolean;
  className?: string;
}) {
  return (
    <button
      type="button"
      onClick={props.onClick}
      aria-label={props.label}
      aria-pressed={props.pressed}
      disabled={props.disabled}
      className={`dock-utility-btn ${props.className ?? ''}`}
    >
      {props.children}
      <span className="dock-utility-caption truncate flat:hidden">{props.caption}</span>
    </button>
  );
}

/** Önceki/Sonraki: dokunuş bir istasyon geçer, basılı tutma hızlanarak gezdirir. */
function StepButton({ direction, label, caption, children }: { direction: 1 | -1; label: string; caption: string; children: ReactNode }) {
  const stop = useRef<(() => boolean) | null>(null);
  const travelled = useRef(false);
  const letGo = () => {
    if (stop.current?.()) travelled.current = true;
    stop.current = null;
  };
  useEffect(() => letGo, []);
  return (
    <button
      type="button"
      onPointerDown={(event) => {
        if (event.button !== 0) return;
        letGo();
        travelled.current = false;
        stop.current = holdStep(direction);
      }}
      onPointerUp={letGo}
      onPointerLeave={letGo}
      onPointerCancel={letGo}
      onContextMenu={(event) => event.preventDefault()}
      onClick={() => {
        // Gezinmeyi bitiren bırakış ayrıca bir istasyon daha atlatmaz.
        if (travelled.current) travelled.current = false;
        else stepStation(direction);
      }}
      aria-label={label}
      className="dock-step-btn"
    >
      {children}
      <span className="dock-step-caption">{caption}</span>
    </button>
  );
}

export function ScanProgress() {
  const scan = useData((d) => d.scan);
  const pct = Math.round(Math.min(100, Math.max(0, scan.progress_pct)));
  const band = scan.band ?? 'fm';
  return (
    <AnimatePresence initial={false}>
      {scan.status === 'running' && (
        <motion.div
          initial={{ height: 0, opacity: 0 }}
          animate={{ height: 'auto', opacity: 1 }}
          exit={{ height: 0, opacity: 0 }}
          className="shrink-0 overflow-hidden px-4 sm:px-6"
        >
          <div
            data-testid="scan-progress"
            className="surface-glass mx-auto mb-2 max-w-2xl rounded-[var(--radius-lg)] px-4 py-3"
          >
            <div className="mb-2 flex items-center justify-between gap-3">
              <div className="min-w-0" aria-live="polite">
                <p className="flex flex-wrap items-center gap-2 truncate text-[13px]">
                  <span className="font-semibold text-[var(--accent-bright)]">Taranıyor %{pct}</span>
                  {scan.scope === 'all' &&
                    (['dab', 'fm'] as const).map((stage, index) => (
                      <span
                        key={stage}
                        aria-current={band === stage ? 'step' : undefined}
                        className={`eyebrow !text-[10px] ${
                          band === stage ? 'text-[var(--ink-primary)]' : 'text-[var(--ink-muted)]'
                        }`}
                      >
                        {index + 1} · {stage === 'dab' ? 'DAB+' : 'FM'}
                      </span>
                    ))}
                </p>
                <p className="truncate text-[12px] text-[var(--ink-tertiary)]">
                  {band === 'dab' ? 'DAB+ kanal ' : 'FM bandı '}
                  {scan.current_freq_khz
                    ? `${band === 'dab' ? `${dabChannel(scan.current_freq_khz)} · ` : ''}${formatMhz(scan.current_freq_khz, band)} MHz`
                    : ''}{' '}
                  · {scan.found_count} yayın
                </p>
                {scan.message && (
                  <p className="truncate text-[11px] font-normal text-[var(--ink-tertiary)]">{scan.message}</p>
                )}
              </div>
              <button
                type="button"
                onClick={() => void toggleScan()}
                className="control-key flex min-h-11 shrink-0 items-center gap-2 rounded-full px-4 text-[12px] font-medium"
              >
                <Square className="size-3 fill-current" />
                Durdur
              </button>
            </div>
            <div
              role="progressbar"
              aria-label="Tarama ilerlemesi"
              aria-valuenow={pct}
              aria-valuemin={0}
              aria-valuemax={100}
              className="relative h-1 overflow-hidden rounded-full bg-white/10"
            >
              <div
                className="h-full rounded-full bg-[var(--accent-primary)] transition-[width] duration-300"
                style={{ width: `${pct}%` }}
              />
              <span className="absolute inset-y-0 left-0 w-1/3 animate-[sweep_1.6s_linear_infinite] bg-gradient-to-r from-transparent via-white/40 to-transparent" />
            </div>
          </div>
        </motion.div>
      )}
    </AnimatePresence>
  );
}

export function ControlDock({
  onAudio,
  onList,
  onMore,
}: {
  onAudio: () => void;
  onList: () => void;
  onMore: () => void;
}) {
  const isLocalhost = useApp((s) => s.auth?.is_localhost ?? false);
  const output = useData((d) => d.audio.output);
  const muted = useData((d) => d.audio.muted);
  const scanning = useData((d) => d.scan.status === 'running');
  const view = useApp((s) => s.view);
  // Favori düğmesi yalnızca görünen süzgeçteki istasyona uygulanır.
  const stations = useData((d) => d.stations);
  const unified = useData((d) => d.unified_stations);
  useData((d) => d.tuned);
  useApp((s) => s.pendingId);
  const selected = selectedCard(buildCards(stations, unified));
  const card = selected && inView(selected, view) ? selected : undefined;
  const engine = useAudioEngine();

  const silent = muted || output === 'muted';
  const needsStart =
    !silent &&
    wantsLocalAudio(output, isLocalhost) &&
    (engine.status === 'idle' || engine.status === 'suspended' || engine.status === 'error');
  const playLabel = needsStart ? 'Sesi Başlat' : silent ? 'Oynat' : 'Sustur';
  const icon = 'size-5 shrink-0';

  return (
    <div className="dock-container w-full flat:w-auto">
      <div className="dock-grid">
        {/* Birincil taşıma kontrolleri: yalnız Oynat/Sustur belirgin yuvarlak odak düğmesi */}
        <div className="dock-transport">
          <StepButton direction={-1} label="Önceki istasyon" caption="Önceki">
            <SkipBack className="size-5 shrink-0" strokeWidth={1.5} />
          </StepButton>

          <div className="relative flex flex-col items-center">
            <button
              type="button"
              onClick={togglePlay}
              aria-label={playLabel}
              title={playLabel}
              data-testid="play"
              className="control-primary relative grid size-[60px] shrink-0 place-items-center rounded-full sm:size-[62px] short:size-[54px] flat:size-12"
            >
              {needsStart && (
                <span
                  aria-hidden
                  className="pointer-events-none absolute -inset-1.5 animate-pulse rounded-full border border-[var(--accent-border)]"
                />
              )}
              <Play
                data-on={needsStart || silent}
                className="play-glyph size-6 translate-x-0.5 fill-current flat:size-5"
                strokeWidth={1.4}
              />
              <Pause
                data-on={!(needsStart || silent)}
                className="play-glyph size-6 fill-current flat:size-5"
                strokeWidth={1.4}
              />
            </button>
          </div>

          <StepButton direction={1} label="Sonraki istasyon" caption="Sonraki">
            <SkipForward className="size-5 shrink-0" strokeWidth={1.5} />
          </StepButton>
        </div>

        {/* İkincil kontroller: tablet/masaüstünde 4 yüzen ikon; mobilde (<=480 px) sadeleştirilmiş düzen */}
        <div className="dock-utilities">
          <div className="dock-group-left">
            <UtilityButton label="İstasyon Listesi" caption="Liste" onClick={onList} className="dock-item-list">
              <ListMusic className={icon} strokeWidth={1.5} />
            </UtilityButton>
            <UtilityButton
              label={scanning ? 'Taramayı durdur' : 'İstasyonları Tara'}
              caption={scanning ? 'Durdur' : 'Tara'}
              pressed={scanning}
              onClick={() => void toggleScan()}
              className="dock-item-scan"
            >
              <Radar className={`${icon} ${scanning ? 'animate-spin text-[var(--accent-bright)]' : ''}`} strokeWidth={1.5} />
            </UtilityButton>
          </div>

          <div className="dock-group-right">
            <UtilityButton
              label={card ? `${card.name}: ${card.favorite ? 'favorilerden çıkar' : 'favorilere ekle'}` : 'Favorilere ekle'}
              caption="Favori"
              pressed={card?.favorite ?? false}
              disabled={!card}
              onClick={() => card && void toggleFavorite(card)}
              className="dock-item-fav"
            >
              <Heart
                className={`${icon} ${card?.favorite ? 'fill-[var(--accent-bright)] text-[var(--accent-bright)]' : ''}`}
                strokeWidth={1.5}
              />
            </UtilityButton>
            <UtilityButton label="Ses Çıkışı" caption="Ses" onClick={onAudio} className="dock-item-audio">
              <Speaker className={icon} strokeWidth={1.5} />
            </UtilityButton>
            <UtilityButton
              label="Daha fazla işlem"
              caption="Diğer"
              pressed={scanning}
              onClick={onMore}
              className="dock-item-more"
            >
              <Ellipsis className={icon} strokeWidth={1.6} />
            </UtilityButton>
          </div>
        </div>
      </div>
    </div>
  );
}
