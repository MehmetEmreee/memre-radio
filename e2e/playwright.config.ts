import { defineConfig, devices } from '@playwright/test';
import path from 'node:path';

const PORT = 8766; // 8765 ve SDR kartı bu testlerde kullanılmaz.
const dist = path.resolve(import.meta.dirname, '../frontend/dist');

export default defineConfig({
  testDir: './tests',
  testIgnore: process.env.SHOTS ? [] : ['**/screenshots.spec.ts'],
  // Tek sunucu, tek veritabanı: testler sırayla çalışır.
  workers: 1,
  timeout: 45_000,
  expect: { timeout: 10_000 },
  reporter: 'list',
  use: {
    ...devices['Desktop Chrome'],
    baseURL: `http://127.0.0.1:${PORT}`,
    viewport: { width: 390, height: 844 },
    hasTouch: true,
    launchOptions: { args: ['--mute-audio'] },
  },
  webServer: {
    // Backend yeniden derlenirken etkilenmemek için ikilinin kopyası çalıştırılır.
    command:
      '([ -x .bin/memre-radio ] || (mkdir -p .bin && cp ../backend/target/release/memre-radio .bin/)) && rm -rf .data && exec .bin/memre-radio',
    url: `http://127.0.0.1:${PORT}/api/v1/health`,
    reuseExistingServer: false,
    env: {
      MEMRE_SOURCE: 'mock',
      MEMRE_PORT: String(PORT),
      MEMRE_HOST: '127.0.0.1',
      MEMRE_DATA_DIR: '.data',
      MEMRE_DEFAULT_AUDIO_OUTPUT: 'browser',
      MEMRE_LOCALHOST_BYPASS: 'false',
      MEMRE_FRONTEND_DIR: dist,
    },
  },
});
