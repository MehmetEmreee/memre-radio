import { audioEngine } from '../audio/engine';
import { backend, initBackend } from './backend';
import { setToken } from './auth';
import { ApiError, onUnauthorized } from './client';
import { buildCards, currentCard, inView, stationSources, visibleCards, type Card } from '../lib/stations';
import { getState, setData, setState, type View } from './store';
import type {
  AudioOutput,
  AudioState,
  ControlEvent,
  ScanScope,
  Settings,
  SettingsPatch,
  SourceSwitched,
  Station,
  TunedState,
} from './types';

export const FM_MIN = 87500;
export const FM_MAX = 108000;

let disconnect: (() => void) | null = null;
let toastId = 0;
let toastTimer: number | undefined;

export function toast(text: string, tone: 'info' | 'error' = 'info'): void {
  window.clearTimeout(toastTimer);
  setState({ toast: { id: ++toastId, text, tone } });
  toastTimer = window.setTimeout(() => setState({ toast: null }), 3500);
}

export function errorText(error: unknown): string {
  return error instanceof Error ? error.message : 'Beklenmeyen bir hata oluştu';
}

/** Hata olursa bildirim gösterir; başarıyı boolean olarak döndürür. */
async function attempt(task: () => Promise<unknown>): Promise<boolean> {
  try {
    await task();
    return true;
  } catch (error) {
    toast(errorText(error), 'error');
    return false;
  }
}

// ---------------------------------------------------------------- oturum

function lock(): void {
  disconnect?.();
  disconnect = null;
  audioEngine.stop();
  setToken(null);
  const auth = getState().auth;
  setState({
    phase: 'locked',
    data: null,
    metrics: null,
    online: false,
    auth: { auth_required: true, authenticated: false, is_localhost: auth?.is_localhost ?? false },
  });
}

export async function boot(): Promise<void> {
  await initBackend();
  onUnauthorized(() => {
    if (getState().phase !== 'locked') lock();
  });
  await refresh();
}

export async function refresh(): Promise<void> {
  try {
    const auth = await backend.authStatus();
    setState({ auth });
    if (auth.auth_required && !auth.authenticated) {
      lock();
      return;
    }
    const data = await backend.state();
    setState({ data, phase: 'ready' });
    syncMute(data.audio);
    disconnect?.();
    disconnect = backend.connectControl(handleEvent, handleStatus);
    void loadHealth();
  } catch (error) {
    if (error instanceof ApiError && error.status === 401) lock();
    else {
      setState({ phase: 'offline' });
      window.setTimeout(() => {
        if (getState().phase === 'offline') void refresh();
      }, 4000);
    }
  }
}

function handleStatus(open: boolean): void {
  setState({ online: open });
  if (open) return;
  // Oturum düştüyse PIN ekranına dön.
  backend
    .authStatus()
    .then((auth) => {
      if (auth.auth_required && !auth.authenticated && getState().phase === 'ready') lock();
    })
    .catch(() => undefined);
}

export async function login(pin: string): Promise<void> {
  await backend.login(pin);
  await refresh();
}

export async function logout(): Promise<void> {
  if (await attempt(() => backend.logout())) lock();
}

export async function loadHealth(): Promise<void> {
  try {
    setState({ health: await backend.health() });
  } catch {
    /* sağlık bilgisi isteğe bağlı */
  }
}

// ---------------------------------------------------------------- olaylar

function upsert(list: Station[], station: Station): Station[] {
  const index = list.findIndex((item) => item.id === station.id);
  if (index < 0) return [...list, station];
  const next = list.slice();
  next[index] = station;
  return next;
}

function syncMute(audio: AudioState): void {
  audioEngine.setMuted(audio.muted || audio.output === 'muted');
  if (audio.output === 'mac' && audioEngine.isRunning) audioEngine.stop();
}

function cards(): Card[] {
  const data = getState().data;
  return data ? buildCards(data.stations, data.unified_stations) : [];
}

let regroupTimer: number | undefined;

/**
 * İstasyon değişince eşleşmeler de değişebilir; birleşik listeyi gecikmeyle yenile.
 * Gecikme, FM'e geçerken RDS PS'in ~1 sn boş kalıp adla eşleşen kartı bölmesini de gizler.
 */
function regroup(): void {
  window.clearTimeout(regroupTimer);
  regroupTimer = window.setTimeout(async () => {
    try {
      setData({ unified_stations: await backend.unifiedStations() });
    } catch {
      /* sonraki anlık görüntü düzeltir */
    }
  }, 1200);
}

let noticeId = 0;
let noticeTimer: number | undefined;

function announceSwitch(event: SourceSwitched): void {
  const card = cards().find((c) => c.id === event.station_id || stationSources(c).some((s) => s.id === event.station_id));
  window.clearTimeout(noticeTimer);
  setState({ switched: { ...event, id: ++noticeId, name: card?.name ?? '' } });
  noticeTimer = window.setTimeout(() => setState({ switched: null }), 5000);
}

function applyTuned(tuned: TunedState, answered = false): void {
  const data = getState().data;
  if (!data) return;
  const previous = data.tuned;
  const moved =
    previous.freq_khz !== tuned.freq_khz ||
    previous.service_id !== tuned.service_id ||
    previous.band !== tuned.band;
  let flushNeeded = false;
  if (moved) {
    const list = cards();
    const from = currentCard(list, previous);
    // Aynı istasyonun kaynağı değişiyorsa tamponu boşaltma: ses kesintisiz aksın.
    flushNeeded = !from || from !== currentCard(list, tuned);
    setState({ metrics: null });
  }
  // Art arda gezerken geçilmiş bir ara istasyonun onayı sesi açmaz; son seçim çalınca açılır.
  if (answered || !passedBy(tuned)) audioEngine.release(flushNeeded);
  setData({ tuned });
  // Süzgeç çalan istasyonu gizliyorsa birleşik görünüme dön.
  const { view } = getState();
  if (moved && view !== 'all') {
    const card = currentCard(cards(), tuned);
    if (!card || !inView(card, view)) setState({ view: 'all' });
  }
}

/** Seçim başka bir istasyona geçmişken gelen onay mı? */
function passedBy(tuned: TunedState): boolean {
  const { pendingId } = getState();
  return pendingId !== null && currentCard(cards(), tuned)?.id !== pendingId;
}

let lateTimer: number | undefined;

/**
 * Sunucunun "tuned" olayı. Az önce geçilen bir istasyonun geç kalmış olayı kartı geri
 * zıplatmasın diye kısa süre bekletilir; ardından yenisi gelirse hiç uygulanmaz.
 */
function receiveTuned(tuned: TunedState): void {
  window.clearTimeout(lateTimer);
  const id = currentCard(cards(), tuned)?.id;
  const late = !getState().pendingId && id !== undefined && passed.has(id) && performance.now() - settledAt < LATE_WINDOW;
  if (late) lateTimer = window.setTimeout(() => applyTuned(tuned), LATE_HOLD);
  else applyTuned(tuned);
}

function handleEvent(event: ControlEvent): void {
  const data = getState().data;
  if (!data) return;
  switch (event.type) {
    case 'snapshot':
      setState({ data: event.payload });
      syncMute(event.payload.audio);
      break;
    case 'tuned':
      receiveTuned(event.payload);
      break;
    case 'signal_metrics':
      setState({ metrics: event.payload });
      break;
    case 'rds_update': {
      const rds = event.payload;
      setData({ rds: data.rds.freq_khz === rds.freq_khz ? { ...data.rds, ...rds } : rds });
      break;
    }
    case 'dab_update':
      setData({ dab: event.payload });
      break;
    case 'scan_progress': {
      const { found_station, ...scan } = event.payload;
      setData({
        scan,
        ...(found_station ? { stations: upsert(data.stations, found_station) } : {}),
      });
      if (data.scan.status === 'running' && scan.status !== 'running') void finishScan(scan.status, scan);
      break;
    }
    case 'service_following':
      setData({ service_following: event.payload });
      break;
    case 'source_switched': {
      announceSwitch(event.payload);
      break;
    }
    case 'station_updated': {
      const existing = data.stations.find((item) => item.id === event.payload.id);
      const needsRegroup =
        !existing ||
        existing.name !== event.payload.name ||
        existing.custom_name !== event.payload.custom_name ||
        existing.rds_pi !== event.payload.rds_pi ||
        existing.rds_ps !== event.payload.rds_ps ||
        existing.service_id !== event.payload.service_id ||
        existing.band !== event.payload.band ||
        existing.freq_khz !== event.payload.freq_khz;
      setData({ stations: upsert(data.stations, event.payload) });
      if (needsRegroup) regroup();
      break;
    }
    case 'audio_state':
      setData({ audio: event.payload });
      syncMute(event.payload);
      break;
    case 'hardware_status':
      setData({ hardware: event.payload });
      break;
  }
}

async function finishScan(status: string, scan: { found_count: number; message?: string | null }) {
  if (status === 'error') toast(scan.message ?? 'Tarama başarısız oldu', 'error');
  else {
    const lead = status === 'stopped' ? 'Tarama durduruldu' : 'Tarama tamamlandı';
    toast(`${lead} — ${scan.found_count} yayın bulundu`);
  }
  try {
    const [stations, unified_stations] = await Promise.all([backend.stations(), backend.unifiedStations()]);
    setData({ stations, unified_stations });
  } catch {
    /* sonraki anlık görüntü düzeltir */
  }
}

// ---------------------------------------------------------------- radyo

let tuneSequence = 0;
let tuneController: AbortController | null = null;

/** Bundan seyrek seçimler ayrı ayrıdır: istek beklemeden gider. */
const BURST_GAP = 300;
/** Art arda gezerken son istasyonun beklemesi: basış aralığından biraz uzun, bu sınırlar içinde. */
const SETTLE_MIN = 120;
const SETTLE_MAX = 260;
/** Son geçişten sonra bu süre içinde ara istasyonlardan gelen olaylar şüphelidir (ms). */
const LATE_WINDOW = 2000;
const LATE_HOLD = 400;

/** Seçilmiş ama isteği henüz gönderilmemiş istasyon. */
let waiting: Card | null = null;
let settleTimer: number | undefined;
let lastChoice = -Infinity;
let settledAt = -Infinity;
/** Son gezinmede üstünden geçilen istasyonlar. */
const passed = new Set<string>();

function isSupersededError(error: unknown): boolean {
  return (
    error instanceof ApiError &&
    (error.code === 'aborted' || (error.status === 409 && error.code === 'superseded'))
  );
}

async function tune(request: Parameters<typeof backend.tune>[0]): Promise<void> {
  window.clearTimeout(settleTimer);
  window.clearTimeout(lateTimer);
  waiting = null;
  const sequence = ++tuneSequence;
  tuneController?.abort();
  const controller = new AbortController();
  tuneController = controller;
  try {
    const tuned = await backend.tune(request, { signal: controller.signal });
    if (sequence === tuneSequence) {
      settledAt = performance.now();
      window.clearTimeout(lateTimer);
      applyTuned(tuned, true);
    }
  } catch (error) {
    if (isSupersededError(error)) {
      // Ortak sözleşme: daha yeni bir tune isteği eskisini geçersiz kıldı; hata gösterme.
      if (sequence === tuneSequence) audioEngine.release();
      return;
    }
    if (sequence === tuneSequence) {
      toast(errorText(error), 'error');
      audioEngine.release();
    }
  } finally {
    if (tuneController === controller) tuneController = null;
  }
}

export function tuneStation(station: Station): void {
  setState({ pendingId: null });
  const current = getState().data?.tuned;
  if (
    current &&
    (current.freq_khz !== station.freq_khz ||
      current.band !== station.band ||
      current.service_id !== (station.service_id ?? null))
  ) {
    audioEngine.hold();
  }
  void tune({
    band: station.band,
    freq_khz: station.freq_khz,
    station_id: station.id,
    ...(station.service_id ? { service_id: station.service_id } : {}),
  });
}

/** Birleşik istasyonu seçer; kaynağı (DAB+ / FM) sunucu belirler. */
export function tuneCard(card: Card): void {
  setState({ pendingId: card.id });
  // Başka istasyona geçilirken eski sesi tek seferde sustur; yeni istasyonun çerçeveleri gelince çalar.
  const data = getState().data;
  if (data && card.id !== currentCard(cards(), data.tuned)?.id) audioEngine.hold();
  void tune({ unified_station_id: card.id }).finally(() => {
    if (getState().pendingId === card.id) setState({ pendingId: null });
  });
}

/**
 * Karttan karta geçiş. Tek seçimde istek hemen gider. Art arda seçimde kart yine hemen
 * değişir ama ara istasyonlar için istek gönderilmez; durulan son istasyon çalar.
 * `held`: basılı tutarak gezinme, her adımı ara istasyon sayılır.
 */
export function chooseCard(card: Card, held = false): void {
  const now = performance.now();
  const gap = now - lastChoice;
  lastChoice = now;
  const single = !held && gap >= BURST_GAP;
  const previous = selectedCard(cards());
  if (single) passed.clear();
  else if (previous) passed.add(previous.id);
  passed.delete(card.id);
  if (single) {
    tuneCard(card);
    return;
  }
  // Yoldaki istek artık bir ara istasyona ait: yanıtı beklenmez, sesi açılmaz.
  tuneSequence += 1;
  tuneController?.abort();
  tuneController = null;
  waiting = card;
  setState({ pendingId: card.id });
  audioEngine.hold();
  window.clearTimeout(settleTimer);
  settleTimer = window.setTimeout(settleChoice, Math.min(SETTLE_MAX, Math.max(SETTLE_MIN, gap * 1.3)));
}

/** Gezinme bitti (tuş/parmak bırakıldı): bekleyen istasyon hemen çalar. */
export function settleChoice(): void {
  if (waiting) tuneCard(waiting);
}

/** Karusel yeniden sürükleniyor: bekleyen istasyonun isteği gönderilmez, yeni seçim beklenir. */
export function keepBrowsing(): void {
  window.clearTimeout(settleTimer);
}

export const choiceWaiting = (): boolean => waiting !== null;

/** Seçilmekte olan, yoksa çalan birleşik istasyon. */
export function selectedCard(list: Card[]): Card | undefined {
  const { data, pendingId } = getState();
  if (!data) return undefined;
  return list.find((c) => c.id === pendingId) ?? currentCard(list, data.tuned);
}

export function tuneFrequency(freqKhz: number): void {
  const freq = Math.min(FM_MAX, Math.max(FM_MIN, Math.round(freqKhz / 100) * 100));
  const match = getState().data?.stations.find((s) => s.band === 'fm' && s.freq_khz === freq);
  if (match) tuneStation(match);
  else {
    setState({ pendingId: null });
    const current = getState().data?.tuned;
    if (current && (current.band !== 'fm' || current.freq_khz !== freq)) audioEngine.hold();
    void tune({ band: 'fm', freq_khz: freq });
  }
}

/** FM iğnesinin yeri: FM çalıyorsa frekans, DAB+ çalıyorsa eşleşen FM yayını. */
export function needleFrequency(tuned: TunedState, card: Card | undefined): number {
  return tuned.band === 'fm' ? tuned.freq_khz : (card?.fm[0]?.freq_khz ?? 98000);
}

export function stepFrequency(direction: 1 | -1): void {
  const tuned = getState().data?.tuned;
  if (!tuned) return;
  let next = needleFrequency(tuned, currentCard(cards(), tuned)) + direction * 100;
  if (next > FM_MAX) next = FM_MIN;
  if (next < FM_MIN) next = FM_MAX;
  tuneFrequency(next);
}

/** Önceki/sonraki istasyon. Basılı tutarken (`held`) listenin ucunda durur; ilerlediyse true döner. */
export function stepStation(direction: 1 | -1, held = false): boolean {
  const { data, view, favoritesOnly } = getState();
  if (!data) return false;
  const all = cards();
  const list = visibleCards(all, view, favoritesOnly);
  if (!list.length) return false;
  const current = selectedCard(all);
  let index = list.findIndex((c) => c.id === current?.id);
  if (index < 0) {
    // Listede değilsek frekansa göre en yakın komşuya geç.
    const freq = data.tuned.freq_khz;
    const above = list.findIndex((c) => (c.fm[0]?.freq_khz ?? Infinity) > freq);
    index = direction === 1 ? (above < 0 ? list.length : above) - 1 : above < 0 ? list.length : above;
  }
  const next = index + direction;
  if (held && (next < 0 || next >= list.length)) return false;
  chooseCard(list[(next + list.length) % list.length]!, held);
  return true;
}

/** Basılı tutma bu kadar sürünce gezinme başlar, giderek hızlanır (ms). */
const HOLD_DELAY = 350;
const HOLD_SLOWEST = 190;
const HOLD_FASTEST = 75;

/**
 * Basılı tutarak gezinme. Dönen işlev bırakınca çağrılır: son istasyon hemen çalar;
 * basılı tutma gezinmeye dönüştüyse true döner.
 */
export function holdStep(direction: 1 | -1): () => boolean {
  let interval = HOLD_SLOWEST;
  let moved = false;
  let timer = window.setTimeout(function tick() {
    // Açılan bir panelin arkasında gezinme sürmez; listenin ucunda durur.
    if (document.querySelector('[role="dialog"]') || !stepStation(direction, true)) return;
    moved = true;
    timer = window.setTimeout(tick, interval);
    interval = Math.max(HOLD_FASTEST, interval * 0.86);
  }, HOLD_DELAY);
  return () => {
    window.clearTimeout(timer);
    if (moved) settleChoice();
    return moved;
  };
}

export function setView(view: View): void {
  setState({ view });
}

function applyStation(station: Station): void {
  const data = getState().data;
  if (data) setData({ stations: upsert(data.stations, station) });
}

/** Favoriyse tüm kaynaklardan kaldırır; değilse çalan (yoksa ana) kaynağı ekler. */
export async function toggleFavorite(card: Card): Promise<void> {
  const tunedId = getState().data?.tuned.station_id;
  const sources = stationSources(card);
  const favorite = !card.favorite;
  const targets = favorite
    ? [sources.find((s) => s.id === tunedId) ?? card.primary]
    : sources.filter((s) => s.favorite);
  targets.forEach((s) => applyStation({ ...s, favorite }));
  const ok = await attempt(() =>
    Promise.all(targets.map(async (s) => applyStation(await backend.patchStation(s.id, { favorite })))),
  );
  if (!ok) targets.forEach(applyStation);
}

export async function renameStation(id: string, name: string): Promise<boolean> {
  return attempt(async () => {
    const station = await backend.patchStation(id, { custom_name: name.trim() || null });
    const data = getState().data;
    if (data) setData({ stations: upsert(data.stations, station) });
    regroup();
  });
}

export async function changeLogo(id: string, file: File | null): Promise<boolean> {
  return attempt(async () => {
    const station = file ? await backend.uploadLogo(id, file) : await backend.deleteLogo(id);
    const data = getState().data;
    if (data) setData({ stations: upsert(data.stations, station) });
  });
}

export async function deleteStation(id: string): Promise<boolean> {
  return attempt(async () => {
    await backend.deleteStation(id);
    const data = getState().data;
    if (data) setData({ stations: data.stations.filter((s) => s.id !== id) });
    regroup();
  });
}

export async function toggleScan(): Promise<void> {
  const { data, view } = getState();
  if (!data) return;
  if (data.scan.status === 'running') {
    await attempt(() => backend.stopScan());
    return;
  }
  // Birleşik görünümde FM + DAB+ birlikte; süzgeç seçiliyse yalnız o bant.
  const scope: ScanScope = view;
  await attempt(async () => {
    const band = scope === 'fm' ? 'fm' : 'dab';
    setData({ scan: { status: 'running', scope, band, progress_pct: 0, found_count: 0 } });
    try {
      await backend.startScan(scope, scope === 'dab' ? undefined : true);
    } catch (error) {
      setData({ scan: data.scan });
      throw error;
    }
  });
}

// ---------------------------------------------------------------- ses

export const includesBrowser = (output: AudioOutput) => output === 'browser' || output === 'both';

/** Bu cihazın ses çalması bekleniyor mu? (Mac'in kendisinde "İkisi" çift ses yapar.) */
export function wantsLocalAudio(output: AudioOutput, isLocalhost: boolean): boolean {
  return output === 'browser' || (output === 'both' && !isLocalhost);
}

let audioSequence = 0;

export async function putAudio(patch: { output?: AudioOutput; mac_volume?: number; muted?: boolean }) {
  const data = getState().data;
  if (!data) return;
  const optimistic = { ...data.audio, ...patch };
  setData({ audio: optimistic });
  syncMute(optimistic);
  const sequence = ++audioSequence;
  const ok = await attempt(async () => {
    const audio = await backend.putAudio(patch);
    if (sequence !== audioSequence) return; // daha yeni bir istek yolda
    setData({ audio });
    syncMute(audio);
  });
  if (!ok) {
    setData({ audio: data.audio });
    syncMute(data.audio);
  }
}

/** Kullanıcı dokunuşundan çağrılır: iOS kilidi ilk await'ten önce açılır. */
export function selectOutput(output: AudioOutput): void {
  const { auth, data } = getState();
  if (!data) return;
  if (wantsLocalAudio(output, auth?.is_localhost ?? false)) {
    audioEngine.setMuted(false);
    audioEngine.start();
  } else {
    audioEngine.stop();
  }
  if (output === 'muted') {
    void putAudio({ output });
  } else {
    void putAudio({ output, muted: false });
  }
}

/** Ana Oynat/Sustur düğmesi ve boşluk tuşu. */
export function togglePlay(): void {
  const { auth, data } = getState();
  if (!data) return;
  const { output, muted } = data.audio;
  const silent = muted || output === 'muted';
  const needsLocal = wantsLocalAudio(output, auth?.is_localhost ?? false);

  if (!silent && needsLocal) {
    const status = audioEngine.getSnapshot().status;
    if (status === 'idle' || status === 'suspended' || status === 'error') {
      if (status === 'error') audioEngine.stop();
      audioEngine.start();
      // Başka cihazdan "Sesi Başlat": ses burada çalsın, Mac susup çift ses olmasın.
      if (output === 'both' && !(auth?.is_localhost ?? false)) void putAudio({ output: 'browser', muted: false });
      return;
    }
  }
  if (!silent) {
    void putAudio({ muted: true });
    return;
  }
  // Oynat'a basılan cihaz çalar: telefondan → "Bu Cihaz" (Mac susar), Mac'in kendisinden → hoparlör.
  // "İkisi" yalnız kullanıcı bilerek seçerse (çift ses yapar), burada kendiliğinden seçilmez.
  const local = auth?.is_localhost ?? false;
  const next: AudioOutput = !local ? 'browser' : output === 'muted' ? (data.audio.mac_available ? 'mac' : 'browser') : output;
  if (wantsLocalAudio(next, auth?.is_localhost ?? false)) {
    audioEngine.setMuted(false);
    audioEngine.start();
  }
  void putAudio({ output: next, muted: false });
}

// ---------------------------------------------------------------- donanım & ayarlar

export async function reconnectHardware(mode?: Settings['source_mode']): Promise<void> {
  await attempt(async () => {
    const hardware = await backend.reconnectHardware(mode);
    setData({ hardware });
    if (hardware.state === 'connected' || hardware.state === 'mock') toast('Donanım hazır');
    else toast(hardware.warning ?? 'Donanım hâlâ kullanılamıyor', 'error');
  });
}

let settingsSequence = 0;

export async function updateSettings(patch: SettingsPatch): Promise<boolean> {
  const data = getState().data;
  if (!data) return false;
  const optimistic: Settings = {
    ...data.settings,
    ...patch,
    ...(patch.rf_gain_mode !== undefined ? { rf_agc: patch.rf_gain_mode === 'hw_agc' } : {}),
  };
  setData({ settings: optimistic });
  const sequence = ++settingsSequence;
  const ok = await attempt(async () => {
    const next = await backend.putSettings(patch);
    if (sequence !== settingsSequence) return;
    setData({ settings: next });
  });
  if (!ok && sequence === settingsSequence) setData({ settings: data.settings });
  return ok;
}

export async function reloadSettings(): Promise<void> {
  try {
    setData({ settings: await backend.settings() });
  } catch {
    /* anlık görüntüdeki değerler kalır */
  }
}

export async function changePin(newPin: string, currentPin?: string): Promise<boolean> {
  const ok = await attempt(() => backend.changePin(newPin, currentPin));
  if (ok) toast('PIN değiştirildi');
  return ok;
}
