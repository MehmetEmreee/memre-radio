import { Heart } from 'lucide-react';
import { motion } from 'motion/react';
import { useEffect, useRef } from 'react';
import { selectedCard, toggleFavorite, tuneCard } from '../api/actions';
import { setState, useApp, useData } from '../api/store';
import { Sheet } from '../design/Sheet';
import { StationArt } from '../design/StationArt';
import { formatMhz } from '../lib/format';
import { buildCards, cardArt, cardSource, sourceStation, visibleCards } from '../lib/stations';
import { SourceBadges } from './SourceBadge';

function Rows({ onClose }: { onClose: () => void }) {
  const view = useApp((s) => s.view);
  const favoritesOnly = useApp((s) => s.favoritesOnly);
  const stations = useData((d) => d.stations);
  const unified = useData((d) => d.unified_stations);
  const tuned = useData((d) => d.tuned);
  const auto = useData((d) => d.settings.dab_fm_auto);
  const rds = useData((d) => d.rds);
  const dls = useData((d) => d.dab.dls);
  useApp((s) => s.pendingId);
  const cards = buildCards(stations, unified);
  const list = visibleCards(cards, view, favoritesOnly);
  const activeId = selectedCard(cards)?.id;
  const selected = useRef<HTMLLIElement>(null);

  useEffect(() => {
    selected.current?.scrollIntoView({ block: 'center' });
  }, []);

  return (
    <>
      <div className="sticky -top-4 z-10 -mx-5 mb-2 border-b border-[var(--border-hairline)] bg-[var(--surface-base)]/95 px-5 py-2.5 backdrop-blur-md">
        <div className="surface-recessed flex h-11 items-center gap-1 rounded-[var(--radius-md)] p-1">
          {[false, true].map((only) => {
            const active = favoritesOnly === only;
            return (
              <button
                key={String(only)}
                type="button"
                aria-pressed={active}
                onClick={() => setState({ favoritesOnly: only })}
                className={`relative flex h-full flex-1 items-center justify-center rounded-[var(--radius-sm)] text-[13px] tracking-[0.04em] transition-colors ${
                  active ? 'font-semibold text-[var(--ink-primary)]' : 'font-medium text-[var(--ink-tertiary)]'
                }`}
              >
                {active && (
                  <motion.span
                    layoutId="list-pill"
                    className="control-key-active absolute inset-0 rounded-[var(--radius-sm)] border"
                    transition={{ type: 'spring', stiffness: 420, damping: 36 }}
                  />
                )}
                <span className="relative z-10">{only ? 'Favoriler' : 'Tümü'}</span>
              </button>
            );
          })}
        </div>
      </div>

      {!list.length && (
        <p className="py-12 text-center text-[length:var(--text-sm)] text-[var(--ink-tertiary)]">
          {favoritesOnly ? 'Favori istasyon yok. Kalbe dokunarak ekleyin.' : 'Henüz istasyon yok.'}
        </p>
      )}

      <ul className="divide-y divide-[var(--border-hairline)]">
        {list.map((card) => {
          const active = card.id === activeId;
          const source = cardSource(card, tuned, active, auto);
          const station = sourceStation(card, source, tuned.station_id);
          const art = cardArt(card);
          const fm = card.fm[0];
          const live =
            active && source === 'fm' && rds.freq_khz === station.freq_khz ? rds.rt : active ? dls : null;
          const preview =
            source === 'fm'
              ? live?.trim() || station.rds_rt || station.rds_pty
              : live?.trim() || station.dab_dls || station.ensemble;
          return (
            <li
              key={card.id}
              ref={active ? selected : undefined}
              data-testid="station-row"
              className={`relative flex min-h-16 items-center transition-colors ${
                active ? 'bg-[var(--accent-soft)]' : 'hover:bg-white/[0.03]'
              }`}
            >
              {active && (
                <span
                  aria-hidden
                  className="absolute inset-y-2.5 left-0 w-[3px] rounded-r-full bg-[var(--accent-bright)]"
                />
              )}
              <button
                type="button"
                onClick={() => {
                  tuneCard(card);
                  onClose();
                }}
                aria-current={active}
                className="flex min-w-0 flex-1 items-center gap-3.5 py-3 pr-2 pl-3 text-left"
              >
                <StationArt
                  station={art.station}
                  name={card.name}
                  freqKhz={art.station.freq_khz}
                  thumb
                  className="size-12 shrink-0 rounded-[var(--radius-md)] border border-[var(--border-subtle)]"
                />
                <span className="min-w-0 flex-1 space-y-1">
                  <span className="flex items-baseline justify-between gap-2">
                    <span
                      className={`truncate text-[15px] tracking-[-0.01em] ${
                        active ? 'font-semibold text-[var(--ink-primary)]' : 'font-normal text-[var(--ink-primary)]'
                      }`}
                    >
                      {card.name}
                    </span>
                    <span
                      className={`shrink-0 text-[13px] font-medium tabular-nums ${
                        active ? 'text-[var(--accent-bright)]' : 'text-[var(--ink-tertiary)]'
                      }`}
                    >
                      {fm ? formatMhz(fm.freq_khz) : formatMhz(station.freq_khz, 'dab')}
                    </span>
                  </span>
                  <span className="flex items-center gap-2">
                    <SourceBadges card={card} active={source} />
                    <span className="min-w-0 truncate text-[12px] text-[var(--ink-tertiary)]">{preview}</span>
                  </span>
                </span>
              </button>
              <button
                type="button"
                onClick={() => void toggleFavorite(card)}
                aria-pressed={card.favorite}
                aria-label={`${card.name}: ${card.favorite ? 'favorilerden çıkar' : 'favorilere ekle'}`}
                className="grid size-12 shrink-0 place-items-center rounded-full text-[var(--ink-tertiary)] transition-colors hover:text-[var(--ink-primary)]"
              >
                <Heart
                  strokeWidth={1.6}
                  className={`size-5 ${card.favorite ? 'fill-[var(--accent-bright)] text-[var(--accent-bright)]' : ''}`}
                />
              </button>
            </li>
          );
        })}
      </ul>
    </>
  );
}

export function StationList({ open, onClose }: { open: boolean; onClose: () => void }) {
  return (
    <Sheet open={open} onClose={onClose} title="İstasyon Listesi" side tall>
      <Rows onClose={onClose} />
    </Sheet>
  );
}
