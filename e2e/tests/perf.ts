/** Ortak test yardımcıları: sentetik istasyon listesi, WS sarmalayıcı ve ölçüm kancaları. */
import type { Page } from '@playwright/test';
import type { CDPSession } from '@playwright/test';

type Json = Record<string, any>;

/** 43 istasyonluk gerçekçi (FM + DAB+) sentetik liste; sunucu yanıtları bununla değiştirilir. */
export function synthStations(count = 43): { stations: Json[]; unified: Json[] } {
  const stations: Json[] = [];
  const unified: Json[] = [];
  const hue = (i: number) => (i * 47) % 360;
  for (let i = 0; i < count; i++) {
    const freq = 87500 + i * 450;
    const fm: Json = {
      id: `fm-${freq}`, band: 'fm', freq_khz: freq, name: `Radyo ${i + 1}`, signal_db: 12 + (i % 20), stereo: i % 3 !== 0,
      favorite: i % 11 === 0, logo_source: 'generated', dominant_color: `hsl(${hue(i)} 60% 30%)`, accent_color: `hsl(${hue(i) + 30} 80% 55%)`,
      rds_ps: `RADYO ${i + 1}`,
    };
    stations.push(fm);
    const group: Json = { id: fm.id, name: fm.name, fm: [fm], dab: [], links: [], active_source: null };
    if (i % 2 === 0) {
      const dab: Json = { ...fm, id: `dab-${220352 + i}-${4800 + i}`, band: 'dab', freq_khz: 220352, service_id: String(4800 + i), ensemble: 'TRT' };
      stations.push(dab);
      group.dab = [dab];
      group.links = [{ fm_id: fm.id, dab_id: dab.id, evidence: 'fig' }];
    }
    unified.push(group);
  }
  return { stations, unified };
}

/** Sunucunun durumunu (HTTP ve WS anlık görüntüsü) 43 istasyonlu sentetik listeyle değiştirir. */
export interface SynthOptions {
  count?: number;
  /** Yalnız signal_metrics gönder (rds_update yok). */
  metricsOnly?: boolean;
  /** Başlangıç ses çıkışı ve cihazın "Mac'in kendisi" olup olmadığı (telefon = false). */
  output?: 'mac' | 'browser' | 'both' | 'muted';
  localhost?: boolean;
  /** tune isteğine verilecek yanıtın gecikmesi (ms). */
  tuneDelay?: number;
}

export async function useSyntheticStations(page: Page, opts: SynthOptions = {}): Promise<void> {
  const { stations, unified } = synthStations(opts.count ?? 43);
  if (opts.localhost !== undefined) {
    await page.route('**/api/v1/auth/status', async (route) => {
      const response = await route.fetch();
      await route.fulfill({ response, json: { ...(await response.json()), is_localhost: opts.localhost } });
    });
  }
  const patch = (state: Json) => {
    if (opts.output) state.audio = { ...state.audio, output: opts.output, muted: opts.output === 'muted' };
    state.stations = stations;
    state.unified_stations = unified;
    state.tuned = { ...state.tuned, band: 'fm', freq_khz: stations[0].freq_khz, station_id: stations[0].id, service_id: null, playing: true };
    return state;
  };
  await page.route('**/api/v1/state', async (route) => {
    const response = await route.fetch();
    await route.fulfill({ response, json: patch(await response.json()) });
  });
  await page.route('**/api/v1/stations/unified', (route) => route.fulfill({ json: { stations: unified } }));
  await page.route('**/api/v1/stations', (route) => route.fulfill({ json: { stations } }));
  // Sentetik sunucu: seçilen istasyonu sahte bir "tuned" yanıtıyla onaylar.
  await page.route('**/api/v1/tune', async (route) => {
    if (opts.tuneDelay) await new Promise((r) => setTimeout(r, opts.tuneDelay));
    const body = route.request().postDataJSON() as Json;
    const group = unified.find((g) => g.id === body.unified_station_id);
    const source = group?.dab[0] ?? group?.fm[0] ?? stations[0];
    await route.fulfill({
      json: { band: source.band, freq_khz: source.freq_khz, service_id: source.service_id ?? null, station_id: source.id, playing: true, active_source: source.band },
    });
  });
  await page.routeWebSocket(/\/ws\/control/, (ws) => {
    const server = ws.connectToServer();
    // Gerçek cihaz gibi ~5 ileti/sn signal_metrics, saniyede bir rds_update.
    let n = 0;
    const timer = setInterval(() => {
      n++;
      const wobble = Math.sin(n / 3);
      ws.send(JSON.stringify({ type: 'signal_metrics', payload: { freq_khz: 87500, rssi_dbm: -60 + wobble * 5, snr_db: 18 + wobble * 4, stereo: true, pilot_locked: true, rds_locked: true, audio_level: 0.5 + wobble * 0.3 } }));
      if (!opts.metricsOnly && n % 5 === 0) ws.send(JSON.stringify({ type: 'rds_update', payload: { freq_khz: 87500, ps: 'RADYO 1', rt: `Şimdi çalan ${n}`, pty: 10, tp: false, ta: false, locked: true } }));
    }, 200);
    ws.onClose(() => clearInterval(timer));
    server.onMessage((message) => {
      try {
        const event = JSON.parse(String(message));
        if (event.type === 'snapshot') event.payload = patch(event.payload);
        // Sentetik liste dışındaki istasyon güncellemeleri yok sayılır.
        if (event.type === 'station_updated' || event.type === 'tuned') return;
        ws.send(JSON.stringify(event));
      } catch {
        ws.send(message);
      }
    });
    ws.onMessage((message) => server.send(message));
  });
}

export async function throttle(page: Page, rate: number): Promise<CDPSession> {
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('Emulation.setCPUThrottlingRate', { rate });
  return cdp;
}

/** Sayfaya: long task, kare süresi ve WS ileti işleme süresi toplayıcıları. */
export const INSTRUMENT = () => {
  const w = window as any;
  w.__perf = { longTasks: [] as number[], frames: [] as number[], wsMs: [] as number[], wsCount: 0, audioSockets: 0, sockets: [] as string[], socketObjs: [] as WebSocket[] };
  try {
    new PerformanceObserver((list) => list.getEntries().forEach((e) => w.__perf.longTasks.push(e.duration))).observe({ type: 'longtask', buffered: true });
  } catch {
    /* longtask yok */
  }
  let last = 0;
  let running = false;
  w.__perf.startFrames = () => {
    w.__perf.frames = [];
    last = 0;
    running = true;
    const tick = (t: number) => {
      if (!running) return;
      if (last) w.__perf.frames.push(t - last);
      last = t;
      requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);
  };
  w.__perf.stopFrames = () => {
    running = false;
  };
  // WS: ileti işleyicisi + React'in eşzamanlı render'ı (mikro görev) süresi.
  const Native = window.WebSocket;
  const wrapped = function (this: any, url: string | URL, protocols?: string | string[]) {
    const socket: WebSocket = protocols ? new Native(url, protocols) : new Native(url);
    const u = String(url);
    w.__perf.sockets.push(u);
    w.__perf.socketObjs.push(socket);
    if (u.includes('/ws/audio')) w.__perf.audioSockets++;
    if (u.includes('/ws/control')) {
      let handler: ((e: MessageEvent) => void) | null = null;
      Object.defineProperty(socket, 'onmessage', {
        configurable: true,
        get: () => handler,
        set: (fn) => {
          handler = fn;
          Native.prototype.addEventListener.call(socket, 'message', (e: MessageEvent) => {
            const t0 = performance.now();
            fn?.call(socket, e);
            queueMicrotask(() => {
              w.__perf.wsMs.push(performance.now() - t0);
              w.__perf.wsCount++;
            });
          });
        },
      });
    }
    return socket;
  } as unknown as typeof WebSocket;
  wrapped.prototype = Native.prototype;
  Object.assign(wrapped, { CONNECTING: 0, OPEN: 1, CLOSING: 2, CLOSED: 3 });
  window.WebSocket = wrapped;
};
