import path from 'node:path';
import {
  card,
  controlSocket,
  ensureStations,
  expect,
  expectNoHorizontalOverflow,
  login,
  openApp,
  PIN,
  rdsSettled,
  switchSource,
  test,
  tuneTo,
  tuneUnified,
} from './helpers';

const LOGO = path.resolve(import.meta.dirname, '../fixtures/logo.png');

test('PIN ekranı: hatalı PIN reddedilir, 2026 ile girilir', async ({ page }) => {
  await page.goto('/');
  await expect(page.getByText('Devam etmek için PIN girin')).toBeVisible();

  const key = (d: string) => page.getByRole('button', { name: d, exact: true });
  for (const d of '1111') await key(d).click();
  await page.getByRole('button', { name: 'Giriş yap' }).click();
  await expect(page.getByRole('alert')).toHaveText('PIN hatalı');
  await expect(page.getByTestId('hardware-badge')).toHaveCount(0);

  for (const d of PIN) await key(d).click();
  await page.getByRole('button', { name: 'Giriş yap' }).click();
  await expect(page.getByTestId('hardware-badge')).toBeVisible();
});

test('birleşik tarama FM ve DAB+ için başlar, istasyonlar tek kartta birleşir', async ({ page }) => {
  await openApp(page);
  const scan = page.waitForRequest((r) => r.url().endsWith('/api/v1/scan/start'));
  await page.getByRole('button', { name: 'Daha fazla işlem' }).click();
  await page.getByRole('dialog', { name: 'İşlemler' }).getByRole('button', { name: /İstasyonları Tara/ }).click();
  expect((await scan).postDataJSON()).toMatchObject({ band: 'all' });
  await expect(page.getByText(/Tarama tamamlandı/)).toBeVisible({ timeout: 30_000 });

  // 6 FM + 2 DAB+ kaynak, 2'si eşleşmiş: 6 kart.
  await expect(page.getByTestId('station-card')).toHaveCount(6);
  for (const name of ['TRT Radyo FM', 'Kral-FM', 'PAL FM']) {
    await expect(page.getByTestId('station-card').filter({ hasText: name })).toHaveCount(1);
  }
  await expect(card(page, '92.0').getByTestId('source-badges')).toHaveText('DAB+FM');
  await expect(card(page, '106.0').getByTestId('source-badges')).toHaveText('FM');
});

test('tarama ilerlemesinde hangi aşamada olduğu görünür', async ({ page }) => {
  const send = await controlSocket(page);
  await openApp(page);
  const base = { status: 'running', scope: 'all', found_count: 2 };
  await send('scan_progress', { ...base, band: 'dab', phase: 'dab_channels', progress_pct: 20, current_freq_khz: 220352 });
  const progress = page.getByTestId('scan-progress');
  await expect(progress).toContainText('DAB+ kanal 11C · 220.352 MHz');
  await expect(progress.locator('[aria-current="step"]')).toHaveText('1 · DAB+');
  await send('scan_progress', { ...base, band: 'fm', phase: 'spectrum', progress_pct: 70, current_freq_khz: 99600 });
  await expect(progress).toContainText('FM bandı 99.6 MHz');
  await expect(progress.locator('[aria-current="step"]')).toHaveText('2 · FM');
});

test('eşleşmiş istasyon, DAB+ hızlı açılabiliyorsa FM’e uğramadan DAB+ ile başlar', async ({ page }) => {
  await login(page.request);
  await tuneTo(page.request, 95600);
  const switches: string[] = [];
  page.on('websocket', (ws) =>
    ws.on('framereceived', ({ payload }) => void (String(payload).includes('"source_switched"') && switches.push(String(payload)))),
  );
  await openApp(page);
  const response = await page.request.post('/api/v1/tune', { data: { unified_station_id: 'fm-92000' } });
  expect(response.ok()).toBeTruthy();
  expect(await response.json()).toMatchObject({ active_source: 'dab', freq_khz: 225648, service_id: '4830' });
  await expect(page.getByRole('navigation', { name: 'Kaynak' }).getByRole('button', { name: 'Tümü' })).toHaveAttribute('aria-pressed', 'true');
  const hero = page.getByTestId('hero');
  await expect(hero).toContainText('DAB+ Radyo');
  await expect(hero.getByRole('heading')).toHaveText('Kral-FM');
  await expect(hero.getByTestId('source-badges').locator('[data-active="true"]')).toHaveText('DAB+');
  await expect(page.getByTestId('frequency')).toHaveText('225.648');
  await expect(hero).not.toContainText('DAB+ aranıyor');
  expect(switches).toEqual([]);
});

// Mock DAB+ hep hızlı açılır. FM ile başlangıç bu yüzden otomatik geçiş kapalıyken yapılır; sonraki arama
// ve geçiş sunucunun kendi işidir. "Hızlı değilse FM" kararı backend/src/radio/tests.rs içinde sınanır.
test('eşleşmiş istasyon FM ile başladıysa DAB+ aranır, bulununca rozet DAB+ olur', async ({ page }) => {
  await login(page.request);
  const follow = async (enabled: boolean) =>
    expect((await page.request.put('/api/v1/settings', { data: { dab_fm_auto: enabled } })).ok()).toBeTruthy();
  await follow(false);
  try {
    await openApp(page);
    const response = await page.request.post('/api/v1/tune', { data: { unified_station_id: 'fm-92000' } });
    expect((await response.json()).active_source).toBe('fm');
    await rdsSettled(page.request);
    const hero = page.getByTestId('hero');
    const active = hero.getByTestId('source-badges').locator('[data-active="true"]');
    await expect(active).toHaveText('FM');
    await expect(hero).not.toContainText('DAB+ aranıyor');

    await follow(true);
    await expect(hero).toContainText('FM’den çalıyor · DAB+ aranıyor…');
    await expect(active).toHaveText('FM');
    await expect(active).toHaveText('DAB+');
    await expect(hero).toContainText('DAB+ Radyo');
    await expect(hero).not.toContainText('DAB+ aranıyor');
    await expect(hero.getByRole('heading')).toHaveText('Kral-FM');
    await expect(page.getByTestId('frequency')).toHaveText('225.648');
  } finally {
    await follow(true);
  }
});

test('FM ve DAB+ sekmeleri yalnızca süzer, yayını değiştirmez', async ({ page }) => {
  await login(page.request);
  await tuneUnified(page.request, 'fm-92000');
  await openApp(page);
  let tunes = 0;
  page.on('request', (r) => void (r.url().endsWith('/api/v1/tune') && tunes++));
  const tab = (name: string) => page.getByRole('navigation', { name: 'Kaynak' }).getByRole('button', { name, exact: true });

  await expect(page.getByTestId('hero')).toContainText('DAB+ Radyo');
  await tab('DAB+').click();
  await expect(page.getByTestId('station-card')).toHaveCount(2);
  await expect(page.getByRole('slider', { name: 'Frekans skalası' })).toHaveCount(0);
  await tab('FM').click();
  await expect(page.getByTestId('station-card')).toHaveCount(6);
  await expect(page.getByTestId('hero')).toContainText('DAB+ Radyo');
  await tab('Tümü').click();
  await page.waitForTimeout(500);
  expect(tunes).toBe(0);
});

test('otomatik geçişte bildirim ve rozet değişir, kart ve ad aynı kalır', async ({ page }) => {
  await login(page.request);
  await tuneUnified(page.request, 'fm-92000');
  const send = await controlSocket(page);
  await openApp(page);
  const hero = page.getByTestId('hero');
  const active = hero.getByTestId('source-badges').locator('[data-active="true"]');
  await expect(active).toHaveText('DAB+');

  await switchSource(send, 'fm');
  const notice = page.getByTestId('source-notice');
  await expect(notice).toContainText('DAB+ sinyali zayıf — FM’e geçildi');
  await expect(notice).toContainText('Kral-FM');
  await expect(active).toHaveText('FM');
  await expect(hero).toContainText('FM Radyo');
  await expect(hero).toContainText('FM’den çalıyor · DAB+ aranıyor…');
  await expect(hero.getByRole('heading')).toHaveText('Kral-FM');
  await expect(page.getByTestId('station-card').filter({ hasText: 'Kral-FM' })).toHaveAttribute('data-active', 'true');

  await switchSource(send, 'dab');
  await expect(notice).toContainText('DAB+’a dönüldü');
  await expect(active).toHaveText('DAB+');
  await expect(notice).toHaveCount(0, { timeout: 8000 });
});

test('DLS metni ve MOT görseli kartta gösterilir', async ({ page }) => {
  await login(page.request);
  await tuneUnified(page.request, 'fm-92000');
  const send = await controlSocket(page);
  await openApp(page);
  await expect(page.getByTestId('hero')).toContainText('DAB+ Radyo');
  const png = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==';
  await send('dab_update', { available: true, ensemble: 'Memre Test', service_id: '4830', label: 'Kral-FM', dls: 'Şimdi: Boğaziçi Şarkıları', slideshow_url: png });
  await expect(page.getByTestId('hero')).toContainText('Şimdi: Boğaziçi Şarkıları');
  await expect(page.getByTestId('hero-art').locator('img')).toHaveAttribute('src', png);
});

test('“DAB+ öncelikli otomatik geçiş” ayarı kalıcıdır; kapalıyken FM seçilir', async ({ page }) => {
  await login(page.request);
  await tuneTo(page.request, 95600);
  await openApp(page);
  await page.getByRole('button', { name: 'Ayarlar' }).click();
  const toggle = page.getByRole('switch', { name: /DAB\+ öncelikli otomatik geçiş/ });
  await expect(toggle).toHaveAttribute('aria-checked', 'true');
  await toggle.click();
  await expect.poll(async () => (await (await page.request.get('/api/v1/settings')).json()).dab_fm_auto).toBe(false);
  await page.keyboard.press('Escape');

  await card(page, '92.0').getByRole('button').first().click();
  await expect(page.getByTestId('frequency')).toHaveText('92.0');
  await expect(page.getByTestId('hero')).toContainText('FM Radyo');
  await rdsSettled(page.request);

  await page.getByRole('button', { name: 'Ayarlar' }).click();
  await expect(toggle).toHaveAttribute('aria-checked', 'false');
  await toggle.click();
  await expect.poll(async () => (await (await page.request.get('/api/v1/settings')).json()).dab_fm_auto).toBe(true);
});

test('karuselden seçim birleşik kimlikle tune eder', async ({ page }) => {
  await login(page.request);
  await tuneTo(page.request, 92000);
  await openApp(page);

  for (const [mhz, id, shown, name] of [
    ['95.6', 'fm-95600', '95.6', 'TRTRAD1'],
    ['92.0', 'fm-92000', '225.648', 'Kral-FM'],
  ] as const) {
    const tune = page.waitForRequest((r) => r.url().endsWith('/api/v1/tune') && r.method() === 'POST');
    await card(page, mhz).getByRole('button').first().click();
    expect((await tune).postDataJSON()).toEqual({ unified_station_id: id });
    await expect(page.getByTestId('frequency')).toHaveText(shown);
    await expect(page.getByTestId('hero').getByRole('heading')).toHaveText(name);
  }
});

test('favori ekleme kalıcıdır ve listede filtrelenir', async ({ page }) => {
  await login(page.request);
  await ensureStations(page.request);
  await tuneTo(page.request, 92000);
  await openApp(page);

  await page.getByRole('button', { name: 'Kral-FM: favorilere ekle' }).click();
  await expect(page.getByRole('button', { name: 'Kral-FM: favorilerden çıkar' })).toHaveAttribute('aria-pressed', 'true');
  await page.reload();
  await page.getByRole('button', { name: 'İstasyon Listesi' }).click();
  const list = page.getByRole('dialog', { name: 'İstasyon Listesi' });
  await expect(list.getByTestId('station-row')).toHaveCount(6);
  await list.getByRole('button', { name: 'Favoriler', exact: true }).click();
  await expect(list.getByTestId('station-row')).toHaveCount(1);
  await expect(list.getByTestId('station-row')).toContainText('Kral-FM');
  await page.keyboard.press('Escape');

  // Filtre karusele de uygulanır ve oradan kaldırılabilir.
  await expect(page.getByTestId('station-card')).toHaveCount(1);
  await page.getByRole('button', { name: 'Favoriler ✕' }).click();
  await expect(page.getByTestId('station-card')).toHaveCount(6);
});

test('listeden seçim istasyonu çalar ve paneli kapatır', async ({ page }) => {
  await login(page.request);
  await ensureStations(page.request);
  await tuneTo(page.request, 92000);
  await openApp(page);

  await page.getByRole('button', { name: 'İstasyon Listesi' }).click();
  const list = page.getByRole('dialog', { name: 'İstasyon Listesi' });
  await expect(list.locator('[aria-current="true"]')).toContainText('Kral-FM');
  await expect(list.getByTestId('station-row').filter({ hasText: 'Kral-FM' }).getByTestId('source-badges')).toHaveText('DAB+FM');
  await list.getByRole('button', { name: /PAL FM.*106\.0/ }).click();
  await expect(list).toHaveCount(0);
  await expect(page.getByTestId('frequency')).toHaveText('106.0');
});

test('karuseli kaydırınca ortaya gelen istasyon çalar', async ({ page }) => {
  await login(page.request);
  await ensureStations(page.request);
  await tuneTo(page.request, 92000);
  await openApp(page);
  await expect(page.getByTestId('frequency')).toHaveText('92.0');

  const flow = (await page.getByTestId('coverflow').boundingBox())!;
  const y = flow.y + flow.height / 3;
  const tune = page.waitForRequest((r) => r.url().endsWith('/api/v1/tune'));
  await page.mouse.move(flow.x + flow.width * 0.6, y);
  await page.mouse.down();
  await page.mouse.move(flow.x + flow.width * 0.6 - 110, y, { steps: 12 });
  await page.waitForTimeout(120); // savurma olmadan bırak
  await page.mouse.up();
  expect((await tune).postDataJSON()).toEqual({ unified_station_id: 'fm-95600' });
  await expect(page.getByTestId('hero').getByRole('heading')).toHaveText('TRTRAD1');
});

test('önceki/sonraki istasyon düğmeleri karuseli ortalar', async ({ page }) => {
  await login(page.request);
  await ensureStations(page.request);
  await tuneTo(page.request, 92000);
  await openApp(page);

  await page.getByRole('button', { name: 'Sonraki istasyon' }).click();
  await expect(page.getByTestId('frequency')).toHaveText('95.6');
  // Ortadaki kart ekranın ortasında durur.
  await expect
    .poll(async () => {
      const box = (await page.getByTestId('hero-art').boundingBox())!;
      return Math.abs(box.x + box.width / 2 - 195);
    })
    .toBeLessThan(3);
  await page.getByRole('button', { name: 'Önceki istasyon' }).click();
  await expect(page.getByTestId('frequency')).toHaveText('225.648');
});

test('frekans şeridi: sürükleme ve ±0,1 ile ince ayar', async ({ page }) => {
  await login(page.request);
  await ensureStations(page.request);
  await tuneTo(page.request, 92000);
  await openApp(page);

  const scale = page.getByRole('slider', { name: 'Frekans skalası' });
  await expect(scale).toHaveAttribute('aria-valuenow', '92');
  const box = (await scale.boundingBox())!;
  const tune = page.waitForRequest((r) => r.url().endsWith('/api/v1/tune'));
  await page.mouse.move(box.x + box.width / 2, box.y + 20);
  await page.mouse.down();
  await page.mouse.move(box.x + box.width / 2 - 58, box.y + 20, { steps: 8 }); // 58 px = 1,0 MHz
  await page.mouse.up();
  expect((await tune).postDataJSON()).toMatchObject({ band: 'fm', freq_khz: 93000 });
  await expect(page.getByTestId('frequency')).toHaveText('93.0');

  await page.getByRole('button', { name: '0,1 MHz ileri' }).click();
  await expect(page.getByTestId('frequency')).toHaveText('93.1');
  await page.getByRole('button', { name: '0,1 MHz geri' }).click();
  await expect(page.getByTestId('frequency')).toHaveText('93.0');
});

test('yüklenen logo hero kapağında görünür', async ({ page }) => {
  await login(page.request);
  await ensureStations(page.request);
  await tuneTo(page.request, 92000);
  await openApp(page);
  await card(page, '95.6').getByRole('button').first().click();
  await expect(page.getByTestId('frequency')).toHaveText('95.6');

  await page.getByRole('button', { name: 'Logo Yükle / Değiştir' }).click();
  const dialog = page.getByRole('dialog', { name: 'Logo ve İstasyon Adı' });
  await dialog.locator('input[type=file]').setInputFiles(LOGO);
  await dialog.getByRole('button', { name: 'Logoyu Yükle' }).click();
  await expect(dialog.getByRole('button', { name: 'Özel Logoyu Kaldır' })).toBeVisible();
  await page.keyboard.press('Escape');

  const image = page.getByTestId('hero-art').locator('img');
  await expect(image).toBeVisible();
  await expect.poll(() => image.evaluate((el: HTMLImageElement) => el.naturalWidth)).toBeGreaterThan(0);
});

test('Ses Çıkışı sayfası seçenekleri', async ({ page }) => {
  await openApp(page);
  await page.getByRole('button', { name: /^Ses çıkışı:/ }).click();
  const dialog = page.getByRole('dialog', { name: 'Ses Çıkışı' });
  for (const name of ['Mac Hoparlörü', 'Bu Cihaz', 'İkisi Birden', 'Sessiz']) {
    await expect(dialog.getByRole('button', { name, exact: true })).toBeVisible();
  }
  await expect(dialog.getByText('Mac Ses Seviyesi')).toBeVisible();
  await expect(dialog.getByRole('switch', { name: /Safari Arka Plan/ })).toBeVisible();

  // Yalnızca Mac'te ses çıkarmayan seçenekler tıklanır.
  await dialog.getByRole('button', { name: 'Sessiz', exact: true }).click();
  await expect(dialog.getByRole('button', { name: 'Sessiz', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await dialog.getByRole('button', { name: 'Bu Cihaz', exact: true }).click();
  await expect(dialog.getByRole('button', { name: 'Bu Cihaz', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await expect(dialog.getByTestId('engine-status')).toContainText('Çalıyor');
});

test('Ayarlar çekmecesi açılır ve kapanır', async ({ page }) => {
  await openApp(page);
  await page.getByRole('button', { name: 'Ayarlar' }).click();
  const dialog = page.getByRole('dialog', { name: 'Ayarlar' });
  for (const title of ['DAB+ / FM', 'ALICI', 'KAYNAK', 'DONANIM VE FPGA', 'PIN DEĞİŞTİR']) {
    await expect(dialog.getByRole('heading', { name: title })).toBeVisible();
  }
  await expect(dialog.getByRole('radio', { name: 'Kanal Oto' })).toBeVisible();
  await expect(dialog.getByRole('radio', { name: 'Donanım AGC' })).toBeVisible();
  await expect(dialog.getByRole('radio', { name: 'Manuel' })).toBeVisible();
  await expect(dialog.getByRole('switch', { name: /FM MRC/ })).toBeVisible();
  await expect(dialog.getByRole('radio', { name: /50 µs/ })).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
});

test('DAB+ süzgeci: çözücü yokken açıklayıcı durum', async ({ page }) => {
  await page.route('**/api/v1/health', async (route) => {
    const response = await route.fetch();
    await route.fulfill({ response, json: { ...(await response.json()), dab_available: false } });
  });
  await openApp(page);
  await page.getByRole('button', { name: 'DAB+', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'DAB+ kullanılamıyor' })).toBeVisible();
  await page.getByRole('button', { name: 'Tümü', exact: true }).click();
  await expect(page.getByTestId('hero')).toBeVisible();
});

test('RT/PTY yokken ve sinyal zayıfken hero düzgün görünür', async ({ page }) => {
  await login(page.request);
  await ensureStations(page.request);
  const state = await (await page.request.get('/api/v1/state')).json();
  const station = { ...state.stations[0], name: 'NT', rds_ps: null, rds_rt: null, rds_pty: null, stereo: false,
    logo_url: null, logo_thumb_url: null, dominant_color: '#05070a', accent_color: '#0a0d12' };
  await page.route('**/api/v1/state', (route) =>
    route.fulfill({
      json: {
        ...state,
        tuned: { band: 'fm', freq_khz: station.freq_khz, station_id: station.id, playing: true, active_source: 'fm' },
        unified_stations: [],
        rds: { freq_khz: station.freq_khz, tp: false, ta: false, locked: false },
        stations: [station],
      },
    }),
  );
  await page.routeWebSocket(/\/ws\/control/, () => {});
  await openApp(page);

  const hero = page.getByTestId('hero');
  await expect(hero).toContainText('Canlı FM yayını · Mono');
  await expect(hero.getByRole('heading')).toHaveText('NT');
  await expect(page.getByTestId('hero-art')).toContainText('NT');
  await expect(hero).toContainText('— dB');
});

test('DAB+ alanları doluyken servis, DLS ve görsel gösterilir', async ({ page }) => {
  await login(page.request);
  const state = await (await page.request.get('/api/v1/state')).json();
  const service = { id: 'dab-1', band: 'dab', freq_khz: 225648, service_id: '0x1', ensemble: 'ÖRNEK DAB+',
    name: 'TRT Nağme', signal_db: 20, stereo: true, favorite: false, logo_source: 'generated',
    dominant_color: '#6d28d9', accent_color: '#f472b6' };
  await page.route('**/api/v1/health', (route) =>
    route.fulfill({ json: { status: 'ok', version: '0', hardware: state.hardware, dab_available: true, lan_urls: [] } }),
  );
  await page.route('**/api/v1/state', (route) =>
    route.fulfill({
      json: {
        ...state,
        tuned: { band: 'dab', freq_khz: service.freq_khz, service_id: '0x1', station_id: 'dab-1', playing: true, active_source: 'dab' },
        unified_stations: [],
        dab: { available: true, ensemble: 'ÖRNEK DAB+', service_id: '0x1', label: 'TRT Nağme',
          dls: 'Şimdi: Boğaziçi Şarkıları', slideshow_url: null },
        stations: [service],
      },
    }),
  );
  await page.routeWebSocket(/\/ws\/control/, () => {});
  await openApp(page);

  await expect(page.getByRole('heading', { name: 'TRT Nağme' })).toBeVisible();
  await expect(page.getByText('Şimdi: Boğaziçi Şarkıları')).toBeVisible();
  await expect(page.getByTestId('frequency')).toHaveText('225.648');
  await expectNoHorizontalOverflow(page);
});

for (const [width, height] of [[375, 812], [390, 844], [390, 750], [390, 660], [768, 1024], [1440, 900], [844, 390], [667, 375]] as const) {
  test(`yerleşim ${width}×${height}: taşma yok, kapak belirgin`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await login(page.request);
    await ensureStations(page.request);
    await tuneUnified(page.request, 'fm-92000');
    await openApp(page);
    await expect(page.getByTestId('station-card')).toHaveCount(6);
    await expectNoHorizontalOverflow(page);
    if (height > width && width < 600) {
      // Kart ile bilgi bloğu arasında büyük boşluk kalmaz.
      await expect
        .poll(async () => {
          const art = (await page.getByTestId('hero-art').boundingBox())!;
          const hero = (await page.getByTestId('hero').boundingBox())!;
          return hero.y - (art.y + art.height);
        })
        .toBeLessThan(64);
    }

    // offsetWidth: giriş animasyonunun ölçeğinden etkilenmez.
    const artWidth = await page.getByTestId('hero-art').evaluate((el: HTMLElement) => el.offsetWidth);
    expect(artWidth).toBeGreaterThanOrEqual(height > 740 ? 160 : 90);
    // Telefonda tek ekran: dikey kaydırma gerekmez.
    const scroll = await page.locator('main').evaluate((el) => el.scrollHeight - el.clientHeight);
    expect(scroll).toBeLessThanOrEqual(1);
    if (width <= 480) {
      for (const name of ['İstasyon Listesi', 'Sonraki istasyon', 'Daha fazla işlem']) {
        await expect(page.getByRole('button', { name, exact: true })).toBeInViewport({ ratio: 1 });
      }
      await expect(page.getByRole('button', { name: /^Ses çıkışı:/ })).toBeInViewport({ ratio: 1 });
      await page.getByRole('button', { name: 'Daha fazla işlem', exact: true }).click();
      const more = page.getByRole('dialog', { name: 'İşlemler' });
      await expect(more.getByRole('button', { name: /İstasyonları Tara/ })).toBeVisible();
      await page.keyboard.press('Escape');
      await expect(more).toHaveCount(0);
    } else {
      for (const name of ['İstasyon Listesi', 'İstasyonları Tara', 'Sonraki istasyon', 'Ses Çıkışı']) {
        await expect(page.getByRole('button', { name, exact: true })).toBeInViewport({ ratio: 1 });
      }
    }
    for (const id of ['play', 'frequency']) {
      await expect(page.getByTestId(id)).toBeInViewport({ ratio: 1 });
    }
    await expect(page.getByRole('slider', { name: 'Frekans skalası' })).toBeInViewport({ ratio: 1 });
  });
}
