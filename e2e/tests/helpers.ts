import { expect, test as base, type APIRequestContext, type Page, type WebSocketRoute } from '@playwright/test';

export const PIN = '2026';
export { expect };

/**
 * Her testte otomatik denetimler:
 *  - sayfa kendi origin'i dışına istek/WebSocket açmaz,
 *  - Mac hoparlörünü çaldıracak hiçbir ses isteği gönderilmez (gece kuralı),
 *  - yakalanmamış sayfa hatası ve CSP ihlali olmaz.
 */
export const test = base.extend<{ guard: void }>({
  guard: [
    async ({ context, baseURL }, use) => {
      const host = new URL(baseURL!).host;
      const problems: string[] = [];
      const check = (url: string) => {
        const u = new URL(url);
        if (!['data:', 'blob:'].includes(u.protocol) && u.host !== host) problems.push(`harici istek: ${url}`);
      };
      context.on('request', (request) => {
        check(request.url());
        if (request.url().endsWith('/api/v1/audio') && request.method() === 'PUT') {
          const output = request.postDataJSON()?.output;
          if (output === 'mac' || output === 'both') problems.push(`Mac sesi istendi: ${output}`);
        }
      });
      context.on('page', (page) => {
        page.on('websocket', (ws) => check(ws.url()));
        page.on('pageerror', (error) => problems.push(`sayfa hatası: ${error.message}`));
        page.on('console', (m) => {
          if (m.text().includes('Content Security Policy')) problems.push(m.text());
        });
      });
      await use();
      expect(problems).toEqual([]);
    },
    { auto: true },
  ],
});

export async function login(request: APIRequestContext): Promise<void> {
  expect((await request.post('/api/v1/auth/login', { data: { pin: PIN } })).ok()).toBeTruthy();
  // Uygulamanın kendi Mac ses düzeyi de sıfır (sistem sesine dokunmaz).
  expect((await request.put('/api/v1/audio', { data: { mac_volume: 0 } })).ok()).toBeTruthy();
}

export async function ensureStations(request: APIRequestContext): Promise<void> {
  const state = async () => (await request.get('/api/v1/state')).json();
  if ((await state()).stations.length >= 6) return;
  await request.post('/api/v1/scan/start', { data: { band: 'fm', rds_peek: true } });
  await expect.poll(async () => (await state()).scan.status, { timeout: 30_000 }).toBe('complete');
}

export async function openApp(page: Page): Promise<void> {
  await login(page.request);
  await page.goto('/');
  await expect(page.getByTestId('hardware-badge')).toBeVisible();
}

/** Testin başlangıç istasyonunu sunucudan ayarlar (karuselde konum belli olsun). */
export async function tuneTo(request: APIRequestContext, freqKhz: number): Promise<void> {
  const state = await (await request.get('/api/v1/state')).json();
  const station = state.stations.find((s: { freq_khz: number }) => s.freq_khz === freqKhz);
  const data = { band: 'fm', freq_khz: freqKhz, ...(station ? { station_id: station.id } : {}) };
  expect((await request.post('/api/v1/tune', { data })).ok()).toBeTruthy();
  if (station) await rdsSettled(request);
}

/** FM'de PS tamamlanmadan ayrılmak, adla kurulan DAB+ eşleşmesini geçici olarak koparır. */
export async function rdsSettled(request: APIRequestContext): Promise<void> {
  await expect.poll(async () => (await (await request.get('/api/v1/state')).json()).rds.ps).toBeTruthy();
}

export const card = (page: Page, mhz: string) => page.getByTestId('station-card').filter({ hasText: mhz });

export async function expectNoHorizontalOverflow(page: Page): Promise<void> {
  const overflow = await page.evaluate(() => {
    const main = document.querySelector('main')!;
    return Math.max(
      document.documentElement.scrollWidth - window.innerWidth,
      main.scrollWidth - main.clientWidth,
    );
  });
  expect(overflow).toBeLessThanOrEqual(0);
}

/** Birleşik seçim: kaynağı (DAB+ / FM) sunucu belirler. */
export async function tuneUnified(request: APIRequestContext, id: string): Promise<void> {
  expect((await request.post('/api/v1/tune', { data: { unified_station_id: id } })).ok()).toBeTruthy();
}

/**
 * Gerçek WS bağlantısını korur, ayrıca sunucu adına olay gönderebilir. Dönen işlev,
 * sunucunun ilk anlık görüntüsü iletilmeden göndermez (yoksa olayın üstüne yazılır).
 */
export async function controlSocket(page: Page): Promise<(type: string, payload: unknown) => Promise<void>> {
  let route: WebSocketRoute;
  let ready: () => void;
  const connected = new Promise<void>((resolve) => (ready = resolve));
  await page.routeWebSocket(/\/ws\/control/, (ws) => {
    route = ws;
    ws.connectToServer().onMessage((message) => {
      ws.send(message);
      ready();
    });
  });
  return async (type, payload) => {
    await connected;
    route.send(JSON.stringify({ type, payload }));
  };
}

/** Otomatik geçişin backend'deki olay sırası (bkz. radio/following.rs). */
export async function switchSource(
  send: (type: string, payload: unknown) => Promise<void>,
  to: 'fm' | 'dab',
): Promise<void> {
  const dab = to === 'dab';
  await send('tuned', {
    band: to,
    freq_khz: dab ? 225648 : 92000,
    service_id: dab ? '4830' : null,
    station_id: dab ? 'dab-225648-4830' : 'fm-92000',
    playing: true,
    active_source: to,
  });
  await send('source_switched', {
    station_id: 'fm-92000',
    from: dab ? 'fm' : 'dab',
    to,
    reason: dab ? 'dab_recovered' : 'dab_lost',
  });
  await send('service_following', { enabled: true, station_id: 'fm-92000', status: dab ? 'dab' : 'fm_fallback' });
}
