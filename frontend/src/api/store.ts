import { useSyncExternalStore } from 'react';
import type { AuthStatus, Band, FullState, Health, SignalMetrics, SourceSwitched } from './types';

/** Birleşik görünüm varsayılan; FM ve DAB+ yalnızca süzer. */
export type View = 'all' | Band;

export interface AppState {
  phase: 'loading' | 'locked' | 'ready' | 'offline';
  auth: AuthStatus | null;
  data: FullState | null;
  metrics: SignalMetrics | null;
  health: Health | null;
  online: boolean;
  view: View;
  /** Sunucudan yanıtı beklenen birleşik istasyon. */
  pendingId: string | null;
  /** Otomatik kaynak geçişi bildirimi. */
  switched: (SourceSwitched & { id: number; name: string }) | null;
  favoritesOnly: boolean;
  toast: { id: number; text: string; tone: 'info' | 'error' } | null;
}

let state: AppState = {
  phase: 'loading',
  auth: null,
  data: null,
  metrics: null,
  health: null,
  online: false,
  view: 'all',
  pendingId: null,
  switched: null,
  favoritesOnly: false,
  toast: null,
};
const listeners = new Set<() => void>();

export const getState = (): AppState => state;

export function setState(patch: Partial<AppState>): void {
  state = { ...state, ...patch };
  listeners.forEach((listener) => listener());
}

/** data içindeki bir alanı günceller (veri yoksa hiçbir şey yapmaz). */
export function setData(patch: Partial<FullState>): void {
  if (state.data) setState({ data: { ...state.data, ...patch } });
}

const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => listeners.delete(listener);
};

/** Seçici kararlı bir başvuru ya da ilkel değer döndürmeli. */
export function useApp<T>(selector: (s: AppState) => T): T {
  return useSyncExternalStore(subscribe, () => selector(state));
}

/** Yalnızca 'ready' aşamasında render edilen bileşenler için. */
export function useData<T>(selector: (d: FullState) => T): T {
  return useApp((s) => selector(s.data!));
}
