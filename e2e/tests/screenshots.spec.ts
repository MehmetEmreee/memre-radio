/**
 * `npm run shots` ile çalışır; screenshots/ klasörünü yeniler. Kart gerekmez, yayın uydurmadır (vitrin.ts).
 * Playwright büyük PNG yazar; depoya koymadan önce renk paletine indirilmelidir (dosya başına < 600 KB).
 */
import path from 'node:path';
import { expect, test } from './helpers';
import { HERO, showcase } from './vitrin';

type Page = import('@playwright/test').Page;
const out = (name: string) => path.resolve(import.meta.dirname, '../../screenshots', name);

test.use({ deviceScaleFactor: 2 });

async function shot(page: Page, name: string) {
  await page.evaluate(() => document.fonts.ready);
  await page.waitForTimeout(1500); // yay ve renk geçişleri otursun
  await page.screenshot({ path: out(name) });
}

async function prepare(page: Page, source: 'dab' | 'fm' = 'dab') {
  const stage = await showcase(page, HERO, source);
  await page.goto('/');
  await expect(page.getByTestId('hero').getByRole('heading')).toHaveText('Poyraz Radyo');
  await expect(page.getByTestId('hardware-badge')).not.toContainText('Simülasyon');
  return stage;
}

test('pin', async ({ page }) => {
  await page.goto('/');
  await expect(page.getByText('Devam etmek için PIN girin')).toBeVisible();
  await shot(page, 'mobil-pin.png');
});

test('mobil', async ({ page }) => {
  await prepare(page);
  await shot(page, 'mobil-ana.png');
  await page.getByRole('button', { name: /^Ses çıkışı:/ }).click();
  await shot(page, 'mobil-ses-cikisi.png');
  await page.keyboard.press('Escape');
  await page.getByRole('button', { name: 'Ayarlar' }).click();
  await shot(page, 'mobil-ayarlar.png');
  await page.keyboard.press('Escape');
  await page.getByRole('button', { name: 'İstasyon Listesi' }).click();
  await shot(page, 'mobil-liste.png');
});

test('mobil kaydırma: parmak yarı yoldayken', async ({ page }) => {
  await prepare(page);
  await page.waitForTimeout(1500);
  const box = (await page.getByTestId('station-card').filter({ hasText: 'Poyraz Radyo' }).first().boundingBox())!;
  const x = box.x + box.width / 2;
  const y = box.y + box.height / 2;
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x - 48, y, { steps: 12 });
  await shot(page, 'mobil-kaydirma.png');
  await page.mouse.up();
});

test('mobil geçiş bildirimi', async ({ page }) => {
  const stage = await prepare(page);
  await page.waitForTimeout(1000);
  stage.play(HERO, 'fm');
  stage.send('source_switched', { station_id: HERO, from: 'dab', to: 'fm', reason: 'dab_lost' });
  stage.send('service_following', { enabled: true, station_id: HERO, status: 'fm_fallback' });
  await expect(page.getByTestId('source-notice')).toBeVisible();
  await shot(page, 'mobil-gecis.png');
});

test('telefon yatay', async ({ page }) => {
  await page.setViewportSize({ width: 844, height: 390 });
  await prepare(page);
  await shot(page, 'telefon-yatay.png');
});

test('tablet', async ({ page }) => {
  await page.setViewportSize({ width: 768, height: 1024 });
  await prepare(page);
  await shot(page, 'tablet.png');
});

test('masaüstü', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const stage = await prepare(page, 'fm');
  await shot(page, 'masaustu.png');
  stage.play('fm-99000');
  await page.getByRole('button', { name: 'DAB+', exact: true }).click();
  await expect(page.getByTestId('station-card')).toHaveCount(7);
  await shot(page, 'masaustu-dab.png');
});
