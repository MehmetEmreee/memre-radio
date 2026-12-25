import { motion, useTransform } from 'motion/react';
import { useRef, type ReactNode } from 'react';
import { useApp, useData } from '../api/store';
import { formatMhz, ptyText } from '../lib/format';
import { clamp, flow, smooth, stageLight, useBrowsing, useFlowCenter, useStage } from '../lib/stage';
import { cardSource, sourceStation } from '../lib/stations';
import { RadioText } from './RadioText';
import { SourceBadges } from './SourceBadge';

/** DAB+'ta anlık ölçüm yayımlanmaz; son tarama/seçim değeri gösterilir. */
function Signal({ fallback }: { fallback?: number }) {
  const metrics = useApp((s) => s.metrics);
  const snr = Number.isFinite(metrics?.snr_db) ? metrics!.snr_db : fallback;
  const bars = snr === undefined ? 0 : Math.min(5, Math.max(0, Math.ceil(snr / 7)));
  return (
    <span
      role="meter"
      aria-label="Sinyal gürültü oranı"
      aria-valuemin={0}
      aria-valuemax={40}
      aria-valuenow={Math.round(snr ?? 0)}
      title={Number.isFinite(metrics?.rssi_dbm) ? `${metrics!.rssi_dbm.toFixed(0)} dBm` : undefined}
      className="flex h-6 items-center gap-2 text-[12px] font-medium text-[var(--ink-secondary)] tabular-nums"
    >
      <span aria-hidden className="flex h-3 items-end gap-[2.5px]">
        {[1, 2, 3, 4, 5].map((level) => (
          <span
            key={level}
            className={`w-[2.5px] rounded-full transition-colors ${
              level <= bars ? 'bg-[var(--accent-bright)]' : 'bg-white/16'
            }`}
            style={{ height: `${24 + level * 15}%` }}
          />
        ))}
      </span>
      <span className="text-[var(--ink-tertiary)]">{snr === undefined ? '— dB' : `${snr.toFixed(0)} dB`}</span>
    </span>
  );
}

/** Sade mikro durum göstergesi (gürültülü çerçeve yığını yerine net durum noktası). */
function StatusFlag({ on = true, label }: { on?: boolean; label: string }) {
  return (
    <span
      className={`inline-flex items-center gap-1.5 text-[11px] font-semibold tracking-[0.1em] whitespace-nowrap uppercase ${
        on ? 'text-[var(--ink-secondary)]' : 'text-[var(--ink-muted)]'
      }`}
    >
      <span
        aria-hidden
        className={`size-1.5 rounded-full ${on ? 'bg-[var(--accent-primary)]' : 'bg-white/15'}`}
      />
      {label}
    </span>
  );
}

/** Bir istasyonun yazısı: kartıyla aynı yöne kayar, ortadan uzaklaştıkça söner. */
function usePresence(index: number, travelPx: number) {
  const x = useTransform(flow, (p) => (index < 0 ? 0 : clamp(index - p, -1, 1) * travelPx));
  const opacity = useTransform([flow, stageLight], ([p, light]: number[]) =>
    index < 0 ? 1 : light! * (1 - smooth(Math.abs(index - p!) / 0.6)),
  );
  return { x, opacity };
}

function Follow({ index, travelPx, className, hidden, children }: {
  index: number;
  travelPx: number;
  className?: string;
  /** Komşu istasyonun önizleme yazısı (ekran okuyucuya ve dokunmaya kapalı). */
  hidden?: boolean;
  children: ReactNode;
}) {
  const style = usePresence(index, travelPx);
  return (
    <motion.div
      aria-hidden={hidden || undefined}
      className={`will-change-[transform,opacity] ${hidden ? 'pointer-events-none' : ''} ${className ?? ''}`}
      style={style}
    >
      {children}
    </motion.div>
  );
}

/** Yayın metni ve göstergeler yerinde kalır; kartlar yer değiştirirken kısa bir nefesle kısılır. */
function Breath({ still, children }: { still: boolean; children: ReactNode }) {
  const opacity = useTransform([flow, stageLight], ([p, light]: number[]) =>
    still ? 1 : light! * (1 - 0.6 * smooth(Math.abs(p! - Math.round(p!)) * 2)),
  );
  return (
    <motion.div
      className="flex w-full min-w-0 shrink-0 flex-col items-center gap-[inherit] will-change-[opacity] wide:items-start"
      style={{ opacity }}
    >
      {children}
    </motion.div>
  );
}

/** Kartın yazı sütununda görünen yüzü. */
interface Face {
  name: string;
  dab: boolean;
  freq: number;
  ensemble?: string | null;
}

const titleClass =
  'block w-full min-w-0 truncate pb-0.5 text-[length:var(--text-display)] leading-[1.12] font-light tracking-[-0.02em] text-[var(--ink-primary)] short:text-[26px] flat:text-[24px]';
/** Ad ve frekans satırları komşularıyla aynı ızgara hücresinde üst üste durur. */
const layer = 'col-start-1 row-start-1 w-full min-w-0';

/** `live` yalnız çalan/seçilen istasyonda: test kimliği tek öğede kalır. */
function Frequency({ face, live }: { face: Face; live?: boolean }) {
  return (
    <span className="flex min-h-11 max-w-full items-center justify-center gap-2 leading-none wide:justify-start">
      <span className="inline-flex items-baseline gap-2">
        <span
          data-testid={live ? 'frequency' : undefined}
          className="text-[length:var(--text-freq)] font-light tracking-[-0.02em] text-[var(--ink-primary)] tabular-nums short:text-xl flat:text-2xl"
        >
          {formatMhz(face.freq, face.dab ? 'dab' : 'fm')}
        </span>
        <span className="text-[12px] font-medium tracking-[0.12em] text-[var(--ink-tertiary)]">MHz</span>
      </span>
      {face.dab && face.ensemble && (
        <>
          <span aria-hidden className="h-3.5 w-px bg-[var(--border-subtle)]" />
          <span className="min-w-0 truncate text-[13px] font-normal text-[var(--ink-secondary)]">{face.ensemble}</span>
        </>
      )}
    </span>
  );
}

const shell =
  '[overflow-x:clip] flex w-full max-w-xl min-w-0 shrink-0 flex-col items-center gap-1.5 px-5 text-center short:gap-1 wide:w-[36%] wide:max-w-[440px] wide:items-start wide:gap-2.5 wide:pr-4 wide:pl-8 wide:text-left lg:wide:w-[33%] lg:wide:pl-12 flat:gap-0.5 flat:pl-4';

export function NowPlaying({ onFrequency }: { onFrequency: () => void }) {
  const tuned = useData((d) => d.tuned);
  const stations = useData((d) => d.stations);
  const rds = useData((d) => d.rds);
  const dab = useData((d) => d.dab);
  const auto = useData((d) => d.settings.dab_fm_auto);
  const fallback = useData((d) => d.service_following.status === 'fm_fallback');
  const pendingId = useApp((s) => s.pendingId);
  const stereo = useApp((s) => s.metrics?.stereo);
  const rdsLocked = useApp((s) => s.metrics?.rds_locked);
  const metricsWeakFlag = useApp((s) => s.metrics?.weak_signal === true);
  const metricsFmWeak = useApp((s) => Number.isFinite(s.metrics?.snr_db) && s.metrics!.snr_db < 10);
  const metricsDabWeak = useApp((s) => {
    const q = s.metrics?.dab_quality;
    return Boolean(
      q?.locked === false ||
        (q?.snr_db != null && q.snr_db < 9) ||
        (q?.fic_crc_pct != null && q.fic_crc_pct < 90) ||
        (q?.aac_success_pct != null && q.aac_success_pct < 95),
    );
  });

  const { list, active: card, activeIndex } = useStage();
  const center = useFlowCenter();
  const browsing = useBrowsing();
  const faces = useRef(new Map<string, Face>());
  const pending = !!pendingId && card?.id === pendingId;
  const source = pending && card?.fm.length ? 'fm' : card ? cardSource(card, tuned, !pending, auto) : tuned.band;
  const station = card ? sourceStation(card, source, pending ? null : tuned.station_id) : undefined;
  const isDab = source === 'dab';
  const live = !pending && !isDab && rds.freq_khz === tuned.freq_khz ? rds : null;

  // Eşleşmiş istasyonda ad kaynak değişse de aynı kalır.
  const stable = card && (card.dab.length > 0 || stations.some((s) => s.id === station?.id && s.custom_name));
  const name = stable ? card.name : live?.ps?.trim() || card?.name || 'Bilinmeyen İstasyon';
  const freq = pending && station ? station.freq_khz : tuned.freq_khz;
  const pty = ptyText(live?.pty, live?.pty_label) ?? station?.rds_pty;
  const isStereo = (!pending && !isDab ? stereo : undefined) ?? station?.stereo ?? false;
  const rdsOn = rdsLocked ?? live?.locked ?? false;
  const ensemble = dab.ensemble ?? station?.ensemble;
  const weakSignal =
    !pending &&
    (metricsWeakFlag ||
      (isDab ? Boolean(dab.weak_signal || !dab.available || metricsDabWeak) : metricsFmWeak));

  // Kart ortadan ayrılırken son görünen yazısı değişmeden kayar.
  const face: Face = { name, dab: isDab, freq, ensemble };
  if (card) faces.current.set(card.id, face);
  const neighbours = list.flatMap((other, index) => {
    if (index === activeIndex || activeIndex < 0 || Math.abs(index - center) > 1) return [];
    const first = other.fm[0] ?? other.dab[0]!;
    const known = faces.current.get(other.id);
    return [
      {
        index,
        id: other.id,
        face: known ?? { name: other.name, dab: first.band === 'dab', freq: first.freq_khz, ensemble: first.ensemble },
      },
    ];
  });

  // Kart parmakla ortaya getirildi ama henüz bırakılmadı: üst etiket ve metin de onu anlatır.
  const preview = browsing ? neighbours.find((n) => n.index === center)?.face : undefined;

  return (
    <section data-testid="hero" className={shell}>
      {/* Kaynak üst etiketi */}
      <p className="eyebrow flex items-center gap-2 text-[var(--accent-bright)]">
        <span aria-hidden className="h-[2px] w-4 rounded-full bg-[var(--accent-primary)]" />
        {(preview?.dab ?? isDab) ? 'DAB+ Radyo' : 'FM Radyo'}
      </p>

      {/* İstasyon adı: kartlarla aynı eksende kayan yazı katmanları */}
      <div className="grid w-full min-w-0 shrink-0">
        {neighbours.map((n) => (
          <Follow key={n.id} index={n.index} travelPx={44} hidden className={layer}>
            <span className={titleClass}>{n.face.name}</span>
          </Follow>
        ))}
        <Follow key={card?.id ?? 'live'} index={activeIndex} travelPx={44} className={layer}>
          <h1 className={titleClass}>
            <span key={name} className="text-settle">
              {name}
            </span>
          </h1>
        </Follow>
      </div>

      {/* Frekans ve çoklayıcı bilgisi (FM'de 44px dokunma hedefli giriş düğmesi) */}
      <div className="grid w-full min-w-0 shrink-0">
        {neighbours.map((n) => (
          <Follow key={n.id} index={n.index} travelPx={26} hidden className={layer}>
            <Frequency face={n.face} />
          </Follow>
        ))}
        <Follow key={card?.id ?? 'live'} index={activeIndex} travelPx={26} className={`${layer} flex justify-center wide:justify-start`}>
          {isDab ? (
            <Frequency face={face} live />
          ) : (
            <button
              type="button"
              onClick={onFrequency}
              aria-label={`Frekans ${formatMhz(freq)} MHz, değiştirmek için dokunun`}
              className="-mx-2.5 inline-flex min-h-11 items-center rounded-[var(--radius-sm)] px-2.5 transition-colors hover:bg-white/[0.06] active:bg-white/[0.1]"
            >
              <Frequency face={face} live />
            </button>
          )}
        </Follow>
      </div>

      <Breath still={activeIndex < 0}>
        {/* Canlı RDS / DAB+ DLS yayın metni */}
        <RadioText
          text={pending || preview ? null : isDab ? (dab.dls ?? station?.dab_dls) : live?.rt?.trim() || station?.rds_rt}
          placeholder={
            preview
              ? 'Bırakınca çalar'
              : pending
              ? 'Bağlanıyor…'
              : `Canlı ${isDab ? 'DAB+' : 'FM'} yayını · ${isStereo ? 'Stereo' : 'Mono'}${!isDab && rdsOn ? ' · RDS' : ''}`
          }
        />

        {/* Sakin teknik telemetri şeridi */}
        <div className="flex flex-wrap items-center justify-center gap-x-3 gap-y-1.5 pt-1 wide:justify-start">
          <SourceBadges card={card} active={source} />
          {!isDab && pty && (
            <span className="rounded-[var(--radius-xs)] border border-[var(--border-hairline)] bg-white/[0.04] px-2 py-0.5 text-[11px] font-medium tracking-[0.04em] text-[var(--ink-secondary)]">
              {pty}
            </span>
          )}
          <StatusFlag on={isStereo} label="STEREO" />
          {!isDab && <StatusFlag on={rdsOn} label="RDS" />}
          {live?.ta && (
            <span className="rounded-[var(--radius-xs)] border border-amber-400/35 bg-amber-500/15 px-2 py-0.5 text-[11px] font-semibold tracking-[0.08em] text-amber-200">
              TRAFİK
            </span>
          )}
          <Signal fallback={isDab ? station?.signal_db : undefined} />
        </div>
      </Breath>

      {fallback && !pending && (
        <p className="text-[12px] font-medium text-amber-300/90">
          {dab.weak_signal ? 'FM’den çalıyor · DAB+ sinyali zayıf, aranıyor…' : 'FM’den çalıyor · DAB+ aranıyor…'}
        </p>
      )}
      {weakSignal && (
        <p role="status" className="text-[12px] font-medium text-amber-300">
          {isDab && dab.message ? dab.message : 'Sinyal zayıf — anten konumunu kontrol edin.'}
        </p>
      )}
    </section>
  );
}
