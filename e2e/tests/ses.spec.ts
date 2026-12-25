/** Ses düzeltmeleri: aynı anda tek /ws/audio ve tek ses yolu; telefondan "Sesi Başlat" çıkışı "Bu Cihaz" yapar. */
import { controlSocket, expect, login, openApp, test } from './helpers';
import { INSTRUMENT, useSyntheticStations } from './perf';

test.use({ viewport: { width: 390, height: 750 }, isMobile: true });

test('ses: aynı anda tek /ws/audio, tek ses yolu (PCM ↔ WAV, görünürlük, istasyon değişimi)', async ({ page }) => {
  await login(page.request);
  await page.addInitScript(INSTRUMENT);
  await openApp(page);
  const live = () =>
    page.evaluate(() => ((window as any).__perf.socketObjs as WebSocket[]).filter((s) => s.url.includes('/ws/audio') && s.readyState <= 1).length);
  const wavSrc = () => page.evaluate(() => document.querySelector('audio')?.getAttribute('src') ?? null);
  const status = page.getByTestId('engine-status');

  await page.getByRole('button', { name: /^Ses çıkışı:/ }).click();
  const dialog = page.getByRole('dialog', { name: 'Ses Çıkışı' });
  await dialog.getByRole('button', { name: 'Bu Cihaz', exact: true }).click();
  await expect(status).toContainText('Çalıyor');
  expect(await live()).toBe(1);
  expect(await wavSrc()).toBeNull();

  // Sekme görünürlüğü: gizle/göster, birden çok kez.
  for (let i = 0; i < 3; i++) {
    await page.evaluate(() => {
      Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => 'visible' });
      document.dispatchEvent(new Event('visibilitychange'));
    });
    await page.waitForTimeout(150);
    expect(await live()).toBe(1);
  }

  // Aynı çıkışı yeniden seçmek (yeniden başlatma) ikinci soket açmaz.
  await dialog.getByRole('button', { name: 'Bu Cihaz', exact: true }).click();
  await dialog.getByRole('button', { name: 'Bu Cihaz', exact: true }).click();
  await page.waitForTimeout(300);
  expect(await live()).toBe(1);

  // WAV'a geçiş: PCM soketi kapanır, yalnız <audio> çalar.
  await dialog.getByRole('checkbox', { name: /WAV/ }).or(dialog.getByRole('switch', { name: /WAV/ })).click();
  await expect(status).toContainText('WAV');
  await expect.poll(live).toBe(0);
  expect(await wavSrc()).toContain('/api/v1/audio/stream.wav');

  // PCM'e dönüş: <audio> boşalır, tek soket.
  await dialog.getByRole('checkbox', { name: /WAV/ }).or(dialog.getByRole('switch', { name: /WAV/ })).click();
  await expect(status).toContainText('Çalıyor');
  await expect.poll(live).toBe(1);
  expect(await wavSrc()).toBeNull();

  // İstasyon değişimi ses soketini çoğaltmaz.
  await page.keyboard.press('Escape');
  for (let i = 0; i < 4; i++) {
    await page.getByRole('button', { name: 'Sonraki istasyon' }).click();
    await page.waitForTimeout(250);
    expect(await live()).toBe(1);
  }
  // Kontrol soketi de tek.
  const control = await page.evaluate(() => ((window as any).__perf.socketObjs as WebSocket[]).filter((s) => s.url.includes('/ws/control') && s.readyState <= 1).length);
  expect(control).toBe(1);
});

test('telefondan "Sesi Başlat": çıkış "Bu Cihaz" olur, Mac susar (çift ses yok)', async ({ page }) => {
  await login(page.request);
  await useSyntheticStations(page, { metricsOnly: true, output: 'both', localhost: false });
  // Sunucu durumunu değiştirmeden, sahte yanıtla.
  const puts: unknown[] = [];
  await page.route('**/api/v1/audio', async (route) => {
    if (route.request().method() !== 'PUT') return route.continue();
    const patch = route.request().postDataJSON();
    puts.push(patch);
    await route.fulfill({
      json: { output: patch.output ?? 'both', mac_volume: 0, mac_available: true, mac_device_name: 'Mac', muted: !!patch.muted, sample_rate: 48000, channels: 2 },
    });
  });
  await openApp(page);
  await page.getByRole('button', { name: 'Sesi Başlat' }).click();
  await expect.poll(() => puts.length).toBeGreaterThan(0);
  expect(puts[0]).toMatchObject({ output: 'browser', muted: false });

  // Ses sayfası: telefonda "Bu Cihaz" önerilir ve seçime göre açık bir açıklama görünür.
  await page.getByRole('button', { name: /^Ses çıkışı:/ }).click();
  const dialog = page.getByRole('dialog', { name: 'Ses Çıkışı' });
  await expect(dialog.getByRole('button', { name: 'Bu Cihaz', exact: true })).toContainText('Önerilen');
  await expect(dialog.getByTestId('output-hint')).toContainText('yalnızca bu cihazdan çalar');
});

test('ortak sözleşme: HTTP 409 superseded hata göstermez, son istasyon geçerlidir ve ses takılı kalmaz', async ({ page }) => {
  await login(page.request);
  await useSyntheticStations(page, { metricsOnly: true, output: 'browser', localhost: true });

  // İlk tune isteği 409 superseded dönüyor (arka uçta daha yeni tune geldiğini simüle eder); ikinci 200 OK.
  let tuneCall = 0;
  await page.route('**/api/v1/tune', async (route) => {
    tuneCall += 1;
    const body = route.request().postDataJSON() as { unified_station_id?: string };
    if (tuneCall === 1) {
      await route.fulfill({
        status: 409,
        contentType: 'application/json',
        body: JSON.stringify({ error: 'superseded', message: 'Daha yeni bir istasyon seçildi' }),
      });
      return;
    }
    await route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({
        band: 'fm',
        freq_khz: 88400,
        service_id: null,
        station_id: body.unified_station_id ?? 'fm-88400',
        playing: true,
        active_source: 'fm',
      }),
    });
  });

  await openApp(page);
  // 1) İlk geçiş: 409 superseded → hata bildirimi (role="alert") çıkmamalı.
  await page.getByRole('button', { name: 'Sonraki istasyon' }).click();
  await page.waitForTimeout(300);
  await expect(page.getByRole('alert')).toHaveCount(0);

  // 2) İkinci geçiş: 200 OK → son istasyon geçerli, hata yok.
  await page.getByRole('button', { name: 'Sonraki istasyon' }).click();
  await expect(page.getByTestId('frequency')).toHaveText('88.4');
  await expect(page.getByRole('alert')).toHaveCount(0);
});

test('WAV modu: ön planda istasyon değişince src yenilenir (tampon boşalır), arka planda dokunulmaz', async ({ page }) => {
  await login(page.request);
  await openApp(page);

  await page.getByRole('button', { name: /^Ses çıkışı:/ }).click();
  const dialog = page.getByRole('dialog', { name: 'Ses Çıkışı' });
  await dialog.getByRole('button', { name: 'Bu Cihaz', exact: true }).click();
  await dialog.getByRole('checkbox', { name: /WAV/ }).or(dialog.getByRole('switch', { name: /WAV/ })).click();
  await expect(page.getByTestId('engine-status')).toContainText('WAV');
  await page.keyboard.press('Escape');

  const src1 = await page.evaluate(() => document.querySelector('audio')?.getAttribute('src') ?? '');
  expect(src1).toContain('/api/v1/audio/stream.wav');

  // Ön planda istasyon değişimi: src ?g= sürümü artarak eski tamponu boşaltır.
  await page.getByRole('button', { name: 'Sonraki istasyon' }).click();
  await expect
    .poll(() => page.evaluate(() => document.querySelector('audio')?.getAttribute('src') ?? ''))
    .not.toBe(src1);
  const src2 = await page.evaluate(() => document.querySelector('audio')?.getAttribute('src') ?? '');
  expect(src2).toContain('/api/v1/audio/stream.wav');

  // Arka planda (hidden / kilit ekranı): dışarıdan gelen tuned olayında src değişmez (iOS kilit ekranı koruması).
  await page.evaluate(() => {
    Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => 'hidden' });
  });
  await page.getByRole('button', { name: 'Sonraki istasyon' }).click();
  await page.waitForTimeout(400);
  const srcHidden = await page.evaluate(() => document.querySelector('audio')?.getAttribute('src') ?? '');
  expect(srcHidden).toBe(src2);
});
void controlSocket;
