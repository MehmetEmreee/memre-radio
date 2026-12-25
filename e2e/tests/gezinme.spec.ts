/** Hızlı istasyon değiştirme: basış kaybolmaz, ara istasyonlara istek gitmez, geç yanıt kartı geri zıplatmaz. */
import type { Page, WebSocketRoute } from '@playwright/test';
import { expect, login, openApp, test } from './helpers';
import { synthStations, useSyntheticStations } from './perf';

const { unified } = synthStations(43);
const id = (index: number) => unified[index].id as string;
const active = (page: Page) => page.locator('[data-testid="station-card"][data-active="true"] .sr-only');
const shows = (page: Page, index: number) => expect(active(page)).toHaveText(new RegExp(` ${index + 1} [\\d.]+ MHz$`));

/** Gönderilen tune istekleri (sırayla birleşik kimlikler) ve basıştan isteğe geçen süre. */
async function start(page: Page, tuneDelay = 60): Promise<string[]> {
  await login(page.request);
  await useSyntheticStations(page, { metricsOnly: true, output: 'muted', tuneDelay });
  const tunes: string[] = [];
  page.on('request', (r) => {
    if (r.url().endsWith('/api/v1/tune')) tunes.push(r.postDataJSON().unified_station_id);
  });
  await openApp(page);
  await shows(page, 0);
  return tunes;
}

/** Kart karuselin tam ortasında mı? */
const centred = (page: Page) =>
  expect
    .poll(() =>
      page.evaluate(() => {
        const art = document.querySelector('[data-testid="hero-art"]')!.getBoundingClientRect();
        const flow = document.querySelector('[data-testid="coverflow"]')!.getBoundingClientRect();
        return Math.abs(art.x + art.width / 2 - flow.x - flow.width / 2);
      }),
    )
    .toBeLessThan(3);

test.use({ viewport: { width: 1000, height: 800 } });

test('tek basış: istek beklemeden gider', async ({ page }) => {
  await start(page);
  const wait = await page.evaluate(
    () =>
      new Promise<number>((resolve) => {
        const native = window.fetch.bind(window);
        const t0 = performance.now();
        window.fetch = (input, init) => {
          if (String(input).includes('/tune')) resolve(performance.now() - t0);
          return native(input, init);
        };
        document.querySelector<HTMLButtonElement>('button[aria-label="Sonraki istasyon"]')!.click();
      }),
  );
  expect(wait).toBeLessThan(50);
});

test('art arda 10 basış: hiçbiri kaybolmaz, yalnız ilk ve son istasyon istenir', async ({ page }) => {
  const tunes = await start(page);
  for (let i = 1; i <= 10; i++) {
    await page.keyboard.press('ArrowRight');
    await shows(page, i); // sunucu yanıtı ve animasyon beklenmeden
    await page.waitForTimeout(60);
  }
  await expect.poll(() => tunes.at(-1)).toBe(id(10));
  expect(tunes).toEqual([id(1), id(10)]);
  await expect(page.getByTestId('hero').getByRole('heading')).toHaveText(/ 11$/);
  await centred(page);
  await expect(page.getByRole('alert')).toHaveCount(0);
});

test('basılı tutunca hızlanarak gezer, bırakınca son istasyon hemen çalar', async ({ page }) => {
  const tunes = await start(page);
  const position = async () => {
    const text = (await active(page).textContent())!.trim();
    return Number(/ (\d+) [\d.]+ MHz$/.exec(text)![1]) - 1;
  };
  for (const hold of [
    { down: () => page.keyboard.down('ArrowRight'), up: () => page.keyboard.up('ArrowRight') },
    {
      down: async () => {
        await page.getByRole('button', { name: 'Sonraki istasyon' }).hover();
        await page.mouse.down();
      },
      up: () => page.mouse.up(),
    },
  ]) {
    const from = await position();
    const sent = tunes.length;
    await hold.down();
    await page.waitForTimeout(900);
    const early = await position();
    await page.waitForTimeout(900);
    const late = await position();
    expect(early - from).toBeGreaterThanOrEqual(3);
    expect(late - early).toBeGreaterThan(early - from);
    // Klavyede ilk basışın isteği gider; gezinirken yenisi gönderilmez.
    expect(tunes.length - sent).toBeLessThanOrEqual(1);
    await hold.up();
    const stopped = await position();
    await expect.poll(() => tunes.at(-1), { timeout: 400 }).toBe(id(stopped));
    await page.waitForTimeout(400);
    expect(await position()).toBe(stopped); // bırakış fazladan istasyon atlatmaz
    expect(tunes.length - sent).toBeLessThanOrEqual(2);
  }
});

test('geç kalan eski onay ve 409 kartı geri zıplatmaz, hata göstermez', async ({ page }) => {
  await login(page.request);
  await useSyntheticStations(page, { metricsOnly: true, output: 'muted' });
  let socket: WebSocketRoute;
  await page.routeWebSocket(/\/ws\/control/, (ws) => {
    socket = ws;
  });
  const tuned = (index: number) => {
    const source = unified[index].dab[0] ?? unified[index].fm[0];
    return { band: source.band, freq_khz: source.freq_khz, service_id: source.service_id ?? null, station_id: source.id, playing: true, active_source: source.band };
  };
  // İlk istek yolda kalır ve sonunda "superseded" döner; sonuncusu hemen onaylanır.
  await page.route('**/api/v1/tune', async (route) => {
    const index = unified.findIndex((u) => u.id === route.request().postDataJSON().unified_station_id);
    if (index === 1) {
      await new Promise((r) => setTimeout(r, 700));
      await route.fulfill({ status: 409, json: { error: 'superseded', message: 'Daha yeni bir istasyon seçildi' } }).catch(() => undefined);
    } else await route.fulfill({ json: tuned(index) });
  });
  await openApp(page);
  await shows(page, 0);
  for (let i = 0; i < 4; i++) {
    await page.keyboard.press('ArrowRight');
    await page.waitForTimeout(50);
  }
  await shows(page, 4);
  await expect(page.getByTestId('hero')).not.toContainText('Bağlanıyor');
  // Ara istasyonların olayları son onaydan sonra ulaşıyor.
  await page.evaluate(() => {
    const w = window as any;
    w.__seen = new Set<string>();
    const look = () => {
      w.__seen.add(document.querySelector('[data-testid="station-card"][data-active="true"] .sr-only')!.textContent);
      w.__raf = requestAnimationFrame(look);
    };
    look();
  });
  for (const index of [1, 2, 4]) {
    socket!.send(JSON.stringify({ type: 'tuned', payload: tuned(index) }));
    await page.waitForTimeout(80);
  }
  await page.waitForTimeout(900);
  const seen = await page.evaluate(() => [...((window as any).__seen as Set<string>)]);
  expect(seen).toHaveLength(1);
  expect(seen[0]).toMatch(/ 5 [\d.]+ MHz$/);
  await expect(page.getByRole('alert')).toHaveCount(0);
  // Başka cihazdan gelen gerçek değişiklik yine uygulanır.
  socket!.send(JSON.stringify({ type: 'tuned', payload: tuned(20) }));
  await shows(page, 20);
});

test('art arda kaydırma ve tekerlek: durulan istasyon çalar', async ({ page }) => {
  const tunes = await start(page);
  const box = (await page.getByTestId('coverflow').boundingBox())!;
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  for (let i = 0; i < 6; i++) {
    await page.mouse.wheel(150, 0);
    await page.waitForTimeout(40);
  }
  await expect.poll(() => tunes.length).toBe(1);
  await page.waitForTimeout(300);
  expect(tunes).toHaveLength(1);
  await shows(page, unified.findIndex((u) => u.id === tunes[0]));
  await centred(page);
});

test('hareketi azalt: art arda basışta kart beklemeden değişir ve kayma olmaz', async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'reduce' });
  const tunes = await start(page);
  for (let i = 1; i <= 6; i++) {
    await page.keyboard.press('ArrowRight');
    await shows(page, i);
    await page.waitForTimeout(40);
  }
  await centred(page);
  await expect.poll(() => tunes).toEqual([id(1), id(6)]);
});
