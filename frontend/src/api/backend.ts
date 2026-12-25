import { httpBackend } from './client';
import type { Backend } from './types';

export let backend: Backend = httpBackend;

/** Normal üretim derlemesinde taklit modülü pakete hiç girmez. */
export async function initBackend(): Promise<void> {
  if (import.meta.env.VITE_MOCK_API === 'true') {
    const { createMock } = await import('./mock');
    backend = createMock();
  }
}
