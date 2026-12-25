/**
 * Radyoya bağlanma süresi (frontend payı), mock sunucuda:
 *  - "Sesi Başlat" → ses fiilen başlar
 *  - istasyon düğmesine dokunma → tune isteği gider / yeni istasyonun sesi başlar
 *  - kaydırıp bırakma → tune isteği gider
 * Ölçümler 5 tekrarın ortancasıdır; MEASURE=1 ile sonuç ekrana ve test-results/baglanma-<etiket>.json'a yazılır.
 *   MEASURE=1 MEASURE_LABEL=once npx playwright test baglanma
 */
import fs from 'node:fs';
import { expect, login, openApp, test } from './helpers';

test.use({ viewport: { width: 390, height: 750 }, isMobile: true });

const RUNS = 5;
const median = (xs: number[]) => [...xs].sort((a, b) => a - b)[Math.floor(xs.length / 2)] ?? NaN;

const HOOKS = () => {
  const w = window as any;
  w.__t = { tap: 0, tunes: [] as number[], primed: [] as number[] };
  const nativeFetch = window.fetch.bind(window);
  window.fetch = (input: RequestInfo | URL, init?: RequestInit) => {
    if (String(input instanceof Request ? input.url : input).includes('/api/v1/tune')) w.__t.tunes.push(performance.now());
    return nativeFetch(input, init);
  };
  window.addEventListener('memre-audio-primed', () => w.__t.primed.push(performance.now()));
  // Dokunma/bırakma anı: yakalama aşamasında, uygulamanın kendi işleyicilerinden önce.
  for (const type of ['click', 'pointerup']) window.addEventListener(type, () => (w.__t.tap = performance.now()), true);
};

const read = (page: import('@playwright/test').Page) =>
  page.evaluate(() => ({ ...(window as any).__t }) as { tap: number; tunes: number[]; primed: number[] });
const reset = (page: import('@playwright/test').Page) =>
  page.evaluate(() => Object.assign((window as any).__t, { tap: 0, tunes: [], primed: [] }));

test('bağlanma süresi: ses başlatma, kart dokunma, kaydırıp bırakma', async ({ page }) => {
  test.setTimeout(60_000);
  await login(page.request);
  await page.addInitScript(HOOKS);
  await openApp(page);

  // 1) Sesi Başlat → ses (motor çalışmıyorken).
  const start: number[] = [];
  for (let i = 0; i < RUNS; i++) {
    await reset(page);
    await page.getByRole('button', { name: /^Ses çıkışı:/ }).click();
    const dialog = page.getByRole('dialog', { name: 'Ses Çıkışı' });
    await dialog.getByRole('button', { name: 'Sessiz', exact: true }).click(); // motoru durdur
    await expect(page.getByTestId('engine-status')).not.toContainText('Çalıyor');
    await reset(page);
    await dialog.getByRole('button', { name: 'Bu Cihaz', exact: true }).click();
    await expect.poll(async () => (await read(page)).primed.length, { timeout: 8000 }).toBeGreaterThan(0);
    const t = await read(page);
    start.push(t.primed[0]! - t.tap);
    await page.keyboard.press('Escape');
  }

  // 2) "Sonraki/Önceki istasyon" dokunuşu → tune isteği ve yeni istasyonun sesi.
  const tapRequest: number[] = [];
  const tapSound: number[] = [];
  for (let i = 0; i < RUNS; i++) {
    await reset(page);
    await page.getByRole('button', { name: i % 2 ? 'Önceki istasyon' : 'Sonraki istasyon' }).click();
    await expect.poll(async () => (await read(page)).primed.length, { timeout: 8000 }).toBeGreaterThan(0);
    const t = await read(page);
    tapRequest.push(t.tunes[0]! - t.tap);
    tapSound.push(t.primed[0]! - t.tap);
    await page.waitForTimeout(400);
  }

  // 3) Kaydırıp bırakma → tune isteği (bırakma anından).
  const swipeRequest: number[] = [];
  const box = (await page.getByTestId('coverflow').boundingBox())!;
  const y = box.y + box.height / 2;
  for (let i = 0; i < RUNS; i++) {
    await reset(page);
    const dir = i % 2 === 0 ? -1 : 1;
    await page.mouse.move(box.x + box.width / 2, y);
    await page.mouse.down();
    await page.mouse.move(box.x + box.width / 2 + dir * 120, y, { steps: 8 });
    await page.mouse.up();
    await expect.poll(async () => (await read(page)).tunes.length, { timeout: 8000 }).toBeGreaterThan(0);
    const t = await read(page);
    swipeRequest.push(t.tunes[0]! - t.tap);
    await page.waitForTimeout(500);
  }

  const result = {
    sesi_baslat_ilk_ses_ms: Math.round(median(start)),
    dokun_tune_istegi_ms: Math.round(median(tapRequest)),
    dokun_yeni_ses_ms: Math.round(median(tapSound)),
    kaydir_birak_tune_istegi_ms: Math.round(median(swipeRequest)),
    ham: { start, tapRequest, tapSound, swipeRequest },
  };
  console.log('BAGLANMA', JSON.stringify(result));
  if (process.env.MEASURE) {
    fs.mkdirSync('test-results', { recursive: true });
    fs.writeFileSync(`test-results/baglanma-${process.env.MEASURE_LABEL ?? 'olcum'}.json`, JSON.stringify(result, null, 2));
  }
  // Gevşek üst sınırlar (mock sunucuda); asıl amaç ölçüm.
  expect(result.dokun_yeni_ses_ms).toBeLessThan(2500);
});
