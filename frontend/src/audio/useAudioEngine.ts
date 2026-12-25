import { useSyncExternalStore } from 'react';
import { audioEngine } from './engine';

export function useAudioEngine() {
  return useSyncExternalStore(audioEngine.subscribe, audioEngine.getSnapshot);
}
