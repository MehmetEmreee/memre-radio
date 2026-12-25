import type { View } from '../api/store';
import type { Band, Station, TunedState, UnifiedStation } from '../api/types';
import { stationName } from './format';

/** Arayüzdeki tek kart: aynı istasyonun DAB+ ve FM kaynakları. */
export interface Card {
  id: string;
  name: string;
  fm: Station[];
  dab: Station[];
  /** Ad ve renk için ana kaynak (DAB+ öncelikli); kaynak değişse de aynı kalır. */
  primary: Station;
  favorite: boolean;
}

export const stationSources = (card: Card): Station[] => [...card.dab, ...card.fm];

function makeCard(id: string, fm: Station[], dab: Station[]): Card {
  const all = [...dab, ...fm];
  const primary = all[0]!;
  const custom = all.find((s) => s.custom_name)?.custom_name;
  return {
    id,
    name: custom || (dab[0] ? dab[0].name : stationName(primary)),
    fm,
    dab,
    primary,
    favorite: all.some((s) => s.favorite),
  };
}

let cache: { stations: Station[]; unified: UnifiedStation[]; cards: Card[] } | null = null;

/**
 * Gruplar sunucunun birleşik listesinden, kayıtlar canlı istasyon listesinden gelir.
 * Henüz gruplanmamış (yeni bulunan) istasyonlar tek kaynaklı kart olur.
 */
export function buildCards(stations: Station[], unified: UnifiedStation[]): Card[] {
  if (cache?.stations === stations && cache.unified === unified) return cache.cards;
  const byId = new Map(stations.map((s) => [s.id, s]));
  const used = new Set<string>();
  const take = (list: Station[]) =>
    list.flatMap((source) => {
      const fresh = byId.get(source.id);
      if (!fresh || used.has(source.id)) return [];
      used.add(source.id);
      return [fresh];
    });
  const cards: Card[] = [];
  for (const group of unified) {
    const fm = take(group.fm);
    const dab = take(group.dab);
    if (fm.length || dab.length) cards.push(makeCard(group.id, fm, dab));
  }
  for (const s of stations) {
    if (!used.has(s.id)) cards.push(makeCard(s.id, s.band === 'fm' ? [s] : [], s.band === 'dab' ? [s] : []));
  }
  // FM frekans sırası; yalnız DAB+ olanlar sonda, ada göre.
  cards.sort(
    (a, b) =>
      (a.fm[0]?.freq_khz ?? Infinity) - (b.fm[0]?.freq_khz ?? Infinity) || a.name.localeCompare(b.name, 'tr'),
  );
  cache = { stations, unified, cards };
  return cards;
}

export const inView = (card: Card, view: View) => view === 'all' || card[view].length > 0;

export function visibleCards(cards: Card[], view: View, favoritesOnly: boolean): Card[] {
  return cards.filter((c) => inView(c, view) && (!favoritesOnly || c.favorite));
}

export function currentCard(cards: Card[], tuned: TunedState): Card | undefined {
  const matches = (s: Station) =>
    s.band === tuned.band &&
    s.freq_khz === tuned.freq_khz &&
    (!tuned.service_id || s.service_id === tuned.service_id);
  return (
    cards.find((c) => stationSources(c).some((s) => s.id === tuned.station_id)) ??
    cards.find((c) => stationSources(c).some(matches))
  );
}

/** Çalan kartta gerçek kaynak; diğerlerinde seçilince denenecek olan. */
export function cardSource(card: Card, tuned: TunedState, current: boolean, auto: boolean): Band {
  if (current) return tuned.active_source ?? tuned.band;
  return card.dab.length && (auto || !card.fm.length) ? 'dab' : 'fm';
}

export function sourceStation(card: Card, band: Band, tunedId?: string | null): Station {
  return card[band].find((s) => s.id === tunedId) ?? card[band][0] ?? card.primary;
}

/**
 * Kapak görseli: elle yüklenen logo > canlı DAB+ slaytı > kayıtlı MOT görseli > monogram.
 */
export function cardArt(card: Card, slideshow?: string | null): { station: Station; image: string | null } {
  const all = stationSources(card);
  const manual = all.find((s) => s.logo_source === 'manual' && s.logo_url);
  if (manual) return { station: manual, image: null };
  const stored = all.find((s) => s.logo_url);
  return { station: stored ?? card.primary, image: slideshow ?? null };
}
