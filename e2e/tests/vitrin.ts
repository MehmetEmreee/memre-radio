/**
 * Ekran görüntüleri için uydurma yayın. Tarayıcıya giden durum, WebSocket ve logolar burada üretilir;
 * uygulama kodu değişmez. İstasyon adları ve logolar gerçek yayınlara ait değildir.
 */
import type { Page } from '@playwright/test';
import { login } from './helpers';

type Json = Record<string, any>;

const FONT = "font-family='Avenir Next, Helvetica Neue, Arial'";
const wrap = (w: number, h: number, body: string) =>
  `<svg xmlns='http://www.w3.org/2000/svg' width='${w}' height='${h}' viewBox='0 0 ${w} ${h}'>${body}</svg>`;

const LOGOS: Record<string, string> = {
  // 4:3 DAB+ slaytları
  poyraz: wrap(640, 480, `<defs><linearGradient id='g' x1='0' y1='0' x2='1' y2='1'><stop stop-color='#ff8a4c'/><stop offset='.55' stop-color='#d6246e'/><stop offset='1' stop-color='#45188a'/></linearGradient></defs><rect width='640' height='480' fill='url(#g)'/><g fill='none' stroke='#fff' stroke-opacity='.24' stroke-width='24' stroke-linecap='round'><path d='M300 96h170a44 44 0 1 0-44-44'/><path d='M250 158h300a48 48 0 1 1-48 48'/></g><text x='46' y='330' ${FONT} font-size='122' font-weight='700' fill='#fff'>Poyraz</text><text x='52' y='392' ${FONT} font-size='40' font-weight='500' fill='#fff' fill-opacity='.88'>akşam kuşağı</text>`),
  vapur: wrap(640, 480, `<rect width='640' height='480' fill='#0f5f6b'/><circle cx='476' cy='136' r='66' fill='#f6b73c'/><path d='M0 352q53-34 106 0t106 0 106 0 106 0 106 0 110 0V480H0Z' fill='#f3e3c3'/><path d='M150 338h250l-34 56H190Z' fill='#0b2f3a'/><path d='M206 292h136v46H206zM262 246h30v46h-30z' fill='#f3e3c3'/><text x='44' y='150' ${FONT} font-size='100' font-weight='700' fill='#f3e3c3'>Vapur</text>`),
  // Kare logolar
  mercan: wrap(512, 512, `<rect width='512' height='512' fill='#fff'/><circle cx='256' cy='204' r='112' fill='#e8453c'/><path d='M206 212a50 50 0 0 1 100 0M168 212a88 88 0 0 1 176 0' fill='none' stroke='#fff' stroke-width='20' stroke-linecap='round'/><circle cx='256' cy='220' r='16' fill='#fff'/><text x='256' y='420' text-anchor='middle' ${FONT} font-size='78' font-weight='800' fill='#3a1210'>MERCAN</text>`),
  plak: wrap(512, 512, `<rect width='512' height='512' fill='#111216'/><circle cx='256' cy='256' r='196' fill='#1d1f26'/><g fill='none' stroke='#343844' stroke-width='4'><circle cx='256' cy='256' r='170'/><circle cx='256' cy='256' r='144'/><circle cx='256' cy='256' r='118'/></g><circle cx='256' cy='256' r='92' fill='#ffd21f'/><text x='256' y='290' text-anchor='middle' ${FONT} font-size='92' font-weight='800' fill='#111216'>45</text>`),
  isik: wrap(512, 512, `<defs><linearGradient id='g' x1='0' y1='0' x2='0' y2='1'><stop stop-color='#0b1b4a'/><stop offset='1' stop-color='#0f8f7f'/></linearGradient></defs><rect width='512' height='512' fill='url(#g)'/><g fill='none' stroke='#9affd8' stroke-width='22' stroke-linecap='round' stroke-opacity='.85'><path d='M70 250q90-120 186-30t186-40'/><path d='M70 320q90-120 186-30t186-40' stroke-opacity='.45'/></g><text x='256' y='436' text-anchor='middle' ${FONT} font-size='72' font-weight='700' fill='#fff'>Kuzey Işığı</text>`),
};

/** ad, FM kHz, DAB+ var mı, tür, canlı metin, koyu renk, parlak renk, logo, favori */
const ROWS: [string, number, boolean, string, string, string, string, string?, boolean?][] = [
  ['Uçurtma FM', 88200, false, 'Pop Müzik', 'Sabah rüzgârı: günün ilk şarkıları', '#1d4f8f', '#5fb2ff'],
  ['Radyo Pusula', 89400, true, 'Haber', 'Günün özeti her saat başı', '#17345e', '#6d9bff'],
  ['Limon Radyo', 90600, false, 'Pop Müzik', 'Yaz listesi: sizin seçtikleriniz', '#6d6410', '#f0e14a', undefined, true],
  ['Kuzey Işığı', 92200, true, 'Hafif Müzik', 'Gece yolculuğu: ağır tempolu ezgiler', '#0e4f5c', '#5ff0c8', 'isik'],
  ['Plak 45', 94000, false, 'Eski Şarkılar', 'İğnenin altında: 70’ler özel', '#4a3d0c', '#ffd21f', 'plak', true],
  ['Poyraz Radyo', 95800, true, 'Pop Müzik', 'Şimdi: Deniz Kıyısında · Akşam Kuşağı', '#8f1d6b', '#ff7a5c', 'poyraz', true],
  ['Mercan FM', 97400, true, 'Rock Müzik', 'Canlı kayıt: Rıhtım konseri, ikinci bölüm', '#8a1f1a', '#ff6a5e', 'mercan'],
  ['Vapur FM', 99000, true, 'Türk Halk Müziği', 'Karşıdan karşıya: iki yakanın türküleri', '#0f5a5e', '#f6b73c', 'vapur'],
  ['Çınaraltı', 100800, false, 'Klasik Müzik', 'Öğle dinletisi: yaylılar için üç parça', '#235c33', '#7fe08a'],
  ['Turkuaz Caz', 102400, true, 'Caz Müzik', 'Kontrbas, piyano ve bir fincan kahve', '#0b5566', '#3fd8e8', undefined, true],
  ['Gece Treni', 104200, false, 'Elektronik', 'Son durak yok: kesintisiz karışım', '#3a2378', '#a58bff'],
  ['Nar Radyo', 105600, true, 'Kültür', 'Söyleşi: Bir şehrin sesleri', '#7a1733', '#ff6f91'],
  ['Saat Kulesi', 107200, false, 'Bilgi', 'Bugün tarihte neler oldu?', '#5b3a1c', '#f0a860'],
];

export const HERO = 'fm-95800';

function catalogue() {
  const stations: Json[] = [];
  const unified: Json[] = [];
  ROWS.forEach(([name, freq, hasDab, pty, text, dominant, accent, logo, favorite], i) => {
    const url = logo ? `/api/v1/logos/vitrin-${logo}.svg` : null;
    const base = {
      name, custom_name: null, signal_db: 19 + ((i * 7) % 15), stereo: true, favorite: !!favorite,
      logo_source: 'generated', logo_url: null, logo_thumb_url: null, dominant_color: dominant, accent_color: accent,
    } as Json;
    if (url) Object.assign(base, { logo_source: hasDab ? 'dab_mot' : 'manual', logo_url: url, logo_thumb_url: url });
    const fm = { ...base, id: `fm-${freq}`, band: 'fm', freq_khz: freq, service_id: null, rds_ps: name, rds_rt: text, rds_pty: pty };
    const group: Json = { id: fm.id, name, fm: [fm], dab: [], links: [], active_source: null };
    stations.push(fm);
    if (hasDab) {
      const sid = (0xf100 + i).toString(16).toUpperCase();
      const mux = i < 6 ? 220352 : 227360;
      const dab = { ...base, id: `dab-${mux}-${sid}`, band: 'dab', freq_khz: mux, service_id: sid, ensemble: 'Örnek DAB+', dab_dls: text };
      stations.push(dab);
      group.dab = [dab];
      group.links = [{ fm_id: fm.id, dab_id: dab.id, evidence: 'pi_sid' }];
    }
    unified.push(group);
  });
  return { stations, unified };
}

/** Uydurma yayını kurar. Dönen işlev sunucu adına olay gönderir; `play` bir istasyonu çaldırır. */
export async function showcase(page: Page, start = HERO, source: 'dab' | 'fm' = 'dab') {
  await login(page.request);
  const { stations, unified } = catalogue();
  const real = await (await page.request.get('/api/v1/state')).json();
  let push: (type: string, payload: unknown) => void = () => undefined;

  const pick = (id: string, prefer: 'dab' | 'fm' = 'dab') => {
    const group = unified.find((g) => g.id === id || [...g.fm, ...g.dab].some((s: Json) => s.id === id))!;
    return (prefer === 'dab' ? group.dab[0] : undefined) ?? group.fm[0];
  };
  const live = (s: Json) => {
    const dab = s.band === 'dab';
    return {
      tuned: { band: s.band, freq_khz: s.freq_khz, service_id: s.service_id, station_id: s.id, playing: true, active_source: s.band },
      rds: { freq_khz: dab ? 0 : s.freq_khz, pi: null, ps: s.rds_ps ?? null, rt: s.rds_rt ?? null, pty: null, pty_label: s.rds_pty ?? null, tp: false, ta: false, locked: !dab },
      dab: { available: true, weak_signal: false, message: null, ensemble: 'Örnek DAB+', service_id: s.service_id, label: dab ? s.name : null, dls: s.dab_dls ?? null, slideshow_url: dab ? s.logo_url : null, dominant_color: s.dominant_color, accent_color: s.accent_color },
    };
  };
  const metrics = (s: Json) => ({
    freq_khz: s.freq_khz, rssi_dbm: -54, snr_db: s.band === 'dab' ? 14 : 27, stereo: true, pilot_locked: s.band === 'fm', rds_locked: s.band === 'fm',
    audio_level: 0.5, weak_signal: false, dab_quality: s.band === 'dab' ? { snr_db: 14, fic_crc_pct: 100, aac_success_pct: 100, locked: true } : null,
  });
  let current = pick(start, source);
  const following = () => ({ enabled: true, station_id: unified.find((g) => [...g.fm, ...g.dab].includes(current))!.id, status: current.band === 'dab' ? 'dab' : 'idle' });
  const state = () => ({
    ...real, ...live(current), stations, unified_stations: unified, service_following: following(),
    hardware: { state: 'connected', source_mode: 'uhd', device_name: 'B210', serial: 'TEST0001', fpga_ok: true, fpga_message: null, warning: null },
    audio: { ...real.audio, output: 'mac', mac_volume: 0.7, muted: false, mac_available: true, mac_device_name: 'Mac Hoparlörü' },
    scan: { status: 'idle', progress_pct: 0, found_count: 0 },
  });
  const play = (id: string, prefer: 'dab' | 'fm' = 'dab') => {
    current = pick(id, prefer);
    const now = live(current);
    push('tuned', now.tuned);
    push('rds_update', now.rds);
    push('dab_update', now.dab);
    push('service_following', following());
    push('signal_metrics', metrics(current));
    return now.tuned;
  };

  await page.route('**/api/v1/state', (route) => route.fulfill({ json: state() }));
  await page.route('**/api/v1/stations/unified', (route) => route.fulfill({ json: { stations: unified } }));
  await page.route('**/api/v1/stations', (route) => route.fulfill({ json: { stations } }));
  await page.route('**/api/v1/health', async (route) => {
    const response = await route.fetch();
    await route.fulfill({ json: { ...(await response.json()), hardware: state().hardware, lan_urls: ['http://192.0.2.10:8765'] } });
  });
  await page.route('**/api/v1/tune', (route) => {
    const body = route.request().postDataJSON() as Json;
    return route.fulfill({ json: play(body.unified_station_id ?? body.station_id ?? HERO) });
  });
  // Ses isteği sunucuya hiç ulaşmaz: görüntü alırken hoparlör çalmaz.
  await page.route('**/api/v1/audio', (route) => route.fulfill({ json: state().audio }));
  await page.route('**/api/v1/logos/vitrin-*', (route) => {
    const name = /vitrin-(\w+)\.svg/.exec(route.request().url())![1]!;
    return route.fulfill({ contentType: 'image/svg+xml', body: LOGOS[name]! });
  });
  await page.routeWebSocket(/\/ws\/control/, (ws) => {
    push = (type, payload) => ws.send(JSON.stringify({ type, payload }));
    push('snapshot', state());
    push('signal_metrics', metrics(current));
  });
  return { send: (type: string, payload: unknown) => push(type, payload), play };
}
