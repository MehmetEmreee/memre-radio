import { getState, useApp } from '../api/store';
import { buildCards, currentCard } from './stations';

type Data = NonNullable<ReturnType<typeof getState>['data']>;

export const playingCard = (data: Data) => currentCard(buildCards(data.stations, data.unified_stations), data.tuned);

const pickColor = (which: 'dominant_color' | 'accent_color') => (s: ReturnType<typeof getState>) => {
  if (!s.data) return undefined;
  const { tuned, dab: live } = s.data;
  // DAB+ bilgisi önceki servise aitse (geçiş anı) rengi kullanılmaz.
  const current = tuned.band === 'dab' && (!live.service_id || !tuned.service_id || live.service_id === tuned.service_id);
  const dab = current ? live[which] : null;
  return dab ?? playingCard(s.data)?.primary[which];
};

const selectA = pickColor('dominant_color');
const selectB = pickColor('accent_color');

/** Etkin istasyonun ortam renkleri (yoksa DAB renkleri ya da varsayılan). */
export function useAmbientColors(): { a: string; b: string } {
  const a = useApp(selectA) ?? '#0c4a6e';
  const b = useApp(selectB) ?? '#38b6ff';
  return { a, b };
}
