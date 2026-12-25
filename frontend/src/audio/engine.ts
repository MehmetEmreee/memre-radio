/**
 * Hibrit tarayıcı ses motoru.
 *  A) Güvenli bağlam: AudioWorklet halka tamponu
 *  B) Düz HTTP LAN (iPhone Safari): boşluksuz AudioBufferSourceNode zamanlayıcı
 *  C) İsteğe bağlı: /api/v1/audio/stream.wav üzerinden <audio> (arka plan / kilit ekranı)
 */
import { getToken, withToken, wsUrl } from '../api/auth';
import { parseFrame, SAMPLE_RATE, type AudioFrame } from './protocol';

export type EngineMode = 'worklet' | 'buffer' | 'wav';
export type EngineStatus = 'idle' | 'connecting' | 'playing' | 'suspended' | 'error';

export interface EngineSnapshot {
  status: EngineStatus;
  mode: EngineMode | null;
  volume: number;
  wavPreferred: boolean;
  error: string | null;
}

const VOLUME_KEY = 'memre.volume';
const WAV_KEY = 'memre.wav';
/** Başlangıç jitter payı: küçük başlar (hızlı ilk ses), tampon boşalırsa büyür ve kararlı akışta geri döner. */
const START_TARGET = 0.05;
const GROW_TARGET = 0.02;
const MAX_TARGET = 0.12;
/** Yumuşak geçiş süresi (sn) ve örnek sayısı (5 ms @ 48 kHz). */
const FADE_SEC = 0.005;
const FADE_SAMPLES = Math.round(SAMPLE_RATE * FADE_SEC);
/** hold() güvenlik üst sınırı (tune yanıt/hata/superseded ile erken bırakılır). */
const DEFAULT_HOLD_MAX_MS = 15_000;
/** Ön planda (iOS dışı) WAV tamponunun sınırsız büyümesini önleyen üst sınır (sn). */
const WAV_MAX_BUFFERED_SEC = 240;

const isIosDevice = (): boolean => {
  if (typeof navigator === 'undefined') return false;
  const ua = navigator.userAgent || '';
  return /iPad|iPhone|iPod/.test(ua) || (navigator.platform === 'MacIntel' && navigator.maxTouchPoints > 1);
};

function readStored(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

function store(key: string, value: string): void {
  try {
    localStorage.setItem(key, value);
  } catch {
    /* gizli sekme */
  }
}

class AudioEngine {
  private snapshot: EngineSnapshot;
  private listeners = new Set<() => void>();
  private ctx: AudioContext | null = null;
  private gain: GainNode | null = null;
  private bufferBus: GainNode | null = null;
  private worklet: AudioWorkletNode | null = null;
  private workletLoading: Promise<void> | null = null;
  private socket: WebSocket | null = null;
  private element: HTMLAudioElement | null = null;
  private retryTimer: number | undefined;
  private watchdog: number | undefined;
  private wavMaintainer: number | undefined;
  private lastFrameAt = 0;
  private holdUntil = 0;
  private flushedInHold = false;
  private attempts = 0;
  private running = false;
  private muted = false;
  private wasHidden = false;
  /** Her start/stop bunu artırır; eski asenkron işler kendini iptal eder. */
  private generation = 0;
  private wavGen = 0;
  private lastWavReloadAt = 0;

  // Mod B zamanlayıcı durumu
  private nextPlayTime = 0;
  private target = START_TARGET;
  private lastUnderrunAt = 0;
  private needsFadeIn = true;
  private scheduled = new Set<AudioBufferSourceNode>();
  private primedTimers = new Set<number>();

  constructor() {
    const stored = Number(readStored(VOLUME_KEY) ?? '1');
    this.snapshot = {
      status: 'idle',
      mode: null,
      volume: Number.isFinite(stored) ? Math.min(1, Math.max(0, stored)) : 1,
      wavPreferred: readStored(WAV_KEY) === '1',
      error: null,
    };
    document.addEventListener('visibilitychange', () => {
      if (document.visibilityState === 'hidden') {
        this.wasHidden = true;
        return;
      }
      if (document.visibilityState === 'visible') {
        const returning = this.wasHidden;
        this.wasHidden = false;
        this.recover(returning);
      }
    });
  }

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  getSnapshot = (): EngineSnapshot => this.snapshot;

  private update(patch: Partial<EngineSnapshot>): void {
    const keys = Object.keys(patch) as (keyof EngineSnapshot)[];
    if (keys.every((key) => this.snapshot[key] === patch[key])) return;
    this.snapshot = { ...this.snapshot, ...patch };
    this.listeners.forEach((listener) => listener());
  }

  get isRunning(): boolean {
    return this.running;
  }

  /** Aktif bir istasyon geçişi için ses bekletiliyor mu? */
  isHolding(): boolean {
    return this.holdUntil > performance.now();
  }

  /** MUTLAKA kullanıcı dokunuşu içinden, öncesinde await olmadan çağrılmalı (iOS). */
  start(): void {
    if (this.running) {
      this.recover(false);
      return;
    }
    this.running = true;
    this.generation += 1;
    this.attempts = 0;
    this.update({ status: 'connecting', error: null });
    if (this.snapshot.wavPreferred) this.startWav();
    else this.startPcm(this.generation);
  }

  stop(): void {
    this.running = false;
    this.holdUntil = 0;
    this.flushedInHold = false;
    this.generation += 1;
    this.teardownSocket();
    this.teardownWav();
    this.flushPcm();
    void this.ctx?.suspend().catch(() => undefined);
    this.update({ status: 'idle', mode: null, error: null });
  }

  setVolume(volume: number): void {
    const value = Math.min(1, Math.max(0, volume));
    store(VOLUME_KEY, String(value));
    this.update({ volume: value });
    this.applyGain();
  }

  setMuted(muted: boolean): void {
    this.muted = muted;
    this.applyGain();
  }

  /** Kullanıcı dokunuşu içinden çağrılmalı. */
  setWavPreferred(enabled: boolean): void {
    store(WAV_KEY, enabled ? '1' : '0');
    const wasRunning = this.running;
    if (wasRunning) this.stop();
    this.update({ wavPreferred: enabled });
    if (wasRunning) this.start();
  }

  /** İstasyon değişiminde bekleyen eski sesi yumuşak geçişle at. */
  flush(): void {
    if (this.snapshot.mode === 'wav') {
      // Kilit ekranında/arka planda src değiştirmek iOS Safari'de çalmayı durdurabilir; yalnız ön planda yenile.
      if (this.running && document.visibilityState === 'visible') {
        this.reloadWav();
      }
      return;
    }
    this.flushPcm();
  }

  private flushPcm(): void {
    this.worklet?.port.postMessage('reset');
    this.clearPrimedTimers();
    const ctx = this.ctx;
    const oldBus = this.bufferBus;
    const oldNodes = Array.from(this.scheduled);
    this.scheduled.clear();
    this.nextPlayTime = 0;
    this.needsFadeIn = true;

    if (ctx && oldNodes.length > 0 && oldBus) {
      const now = ctx.currentTime;
      try {
        oldBus.gain.cancelScheduledValues(now);
        oldBus.gain.setValueAtTime(oldBus.gain.value, now);
        oldBus.gain.linearRampToValueAtTime(0, now + FADE_SEC);
      } catch {
        /* bağlam kapalı olabilir */
      }
      // Yeni istasyonun kareleri hemen temiz bir alt-kazanç düğümünden başlar.
      const nextBus = ctx.createGain();
      nextBus.connect(this.gain!);
      this.bufferBus = nextBus;

      const stopAt = now + FADE_SEC + 0.002;
      oldNodes.forEach((node) => {
        node.onended = () => {
          try {
            node.disconnect();
          } catch {
            /* zaten ayrılmış */
          }
        };
        try {
          node.stop(stopAt);
        } catch {
          try {
            node.disconnect();
          } catch {
            /* zaten durmuş */
          }
        }
      });
      window.setTimeout(() => {
        try {
          oldBus.disconnect();
        } catch {
          /* zaten ayrılmış */
        }
      }, 30);
    } else {
      oldNodes.forEach((node) => {
        try {
          node.stop();
          node.disconnect();
        } catch {
          /* zaten durmuş */
        }
      });
    }
  }

  private clearPrimedTimers(): void {
    this.primedTimers.forEach((id) => window.clearTimeout(id));
    this.primedTimers.clear();
  }

  /** Ses fiilen duyulmaya başladığında (ilk çalma ya da yeniden dolum sonrası) bildirir; ölçüm/tanılama içindir. */
  private announceSound(mode: EngineMode): void {
    window.dispatchEvent(new CustomEvent('memre-audio-primed', { detail: { mode } }));
  }

  /**
   * İstasyon değiştirilirken (dokunuştan sunucu onayına dek): bekleyen eski sesi tek seferde
   * yumuşakça at ve eski istasyonun gelen çerçevelerini yok say. `release` ya da güvenlik üst
   * sınırı sürdürür; ardışık tıklamalarda ikinci kez flush üretmez.
   */
  hold(maxMs = DEFAULT_HOLD_MAX_MS): void {
    if (!this.running) return;
    const alreadyHeld = this.isHolding();
    this.holdUntil = performance.now() + maxMs;
    if (!alreadyHeld) {
      this.flushedInHold = true;
      if (this.snapshot.mode === 'wav') {
        // iOS dokunuş bağlamını korumak için ön plandaki WAV kaynağını hemen yenile.
        if (document.visibilityState === 'visible') this.reloadWav();
      } else {
        this.flushPcm();
      }
    }
  }

  /**
   * İstasyon geçişi tamamlandı (ya da hata/superseded oldu): yeni çerçeveleri kabul et.
   * `hold()` zaten bu geçişte boşaltma yaptıysa ikinci gereksiz flush atlanir;
   * `wav` modunda uzun süren geçiş (>400 ms) sonrası taze akışa dönülür.
   */
  release(flushIfNeeded = false): void {
    const hadFlush = this.flushedInHold;
    this.holdUntil = 0;
    this.flushedInHold = false;
    if (!this.running) return;
    if (this.snapshot.mode === 'wav') {
      if (
        flushIfNeeded &&
        document.visibilityState === 'visible' &&
        (!hadFlush || performance.now() - this.lastWavReloadAt > 400)
      ) {
        this.reloadWav();
      }
      return;
    }
    if (flushIfNeeded && !hadFlush) {
      this.flushPcm();
    }
  }

  private applyGain(): void {
    const value = this.muted ? 0 : this.snapshot.volume;
    if (this.gain && this.ctx) this.gain.gain.setTargetAtTime(value, this.ctx.currentTime, 0.02);
    if (this.element) {
      this.element.muted = this.muted;
      this.element.volume = this.snapshot.volume; // iOS bunu yok sayar
    }
  }

  private recover(returningFromBackground: boolean): void {
    if (!this.running || !this.snapshot.mode) return;
    if (this.snapshot.mode === 'wav') {
      if (returningFromBackground && this.element && document.visibilityState === 'visible') {
        const stats = this.wavBufferStats();
        if (stats && (stats.bufferedSec > WAV_MAX_BUFFERED_SEC || stats.lagSec > 3)) {
          this.reloadWav();
          return;
        }
      }
      if (this.element?.paused) this.playElement();
      return;
    }
    const ctx = this.ctx;
    if (ctx && ctx.state !== 'running') {
      void ctx.resume().then(() => {
        if (this.running && ctx.state === 'running') {
          this.flushPcm();
          this.update({ status: 'connecting' });
        }
      });
    } else if (returningFromBackground && !this.isHolding()) {
      // Arka planda birikmiş eski ses çerçevelerini temizle.
      this.flushPcm();
    }
    if (!this.socket || this.socket.readyState > WebSocket.OPEN) this.connect(this.generation);
  }

  private unlock(): AudioContext {
    // iOS 16.4+: sessiz anahtarı açıkken de medya sesi gibi çal.
    const session = (navigator as Navigator & { audioSession?: { type: string } }).audioSession;
    if (session) {
      try {
        session.type = 'playback';
      } catch {
        /* desteklenmiyor */
      }
    }
    if (!this.ctx) {
      const Ctor =
        window.AudioContext ??
        (window as Window & { webkitAudioContext?: typeof AudioContext }).webkitAudioContext!;
      this.ctx = new Ctor({ sampleRate: SAMPLE_RATE, latencyHint: 'interactive' });
      this.gain = this.ctx.createGain();
      this.gain.connect(this.ctx.destination);
      this.bufferBus = this.ctx.createGain();
      this.bufferBus.connect(this.gain);
      this.ctx.onstatechange = () => {
        if (!this.running || this.snapshot.mode === 'wav') return;
        if (this.ctx!.state !== 'running') this.update({ status: 'suspended' });
      };
    }
    void this.ctx.resume().catch(() => undefined);
    const silent = this.ctx.createBufferSource();
    silent.buffer = this.ctx.createBuffer(1, 1, this.ctx.sampleRate);
    silent.connect(this.ctx.destination);
    silent.start(0);
    this.applyGain();
    return this.ctx;
  }

  private startPcm(generation: number): void {
    // Tek yol: WAV öğesi çalıyorsa kapat (aynı anda iki ses yolu olmasın).
    this.teardownWav();
    let ctx: AudioContext;
    try {
      ctx = this.unlock();
    } catch {
      this.running = false;
      this.update({ status: 'error', error: 'Tarayıcı ses çıkışını açamadı' });
      return;
    }
    if (window.isSecureContext && ctx.audioWorklet) {
      this.workletLoading ??= ctx.audioWorklet.addModule('/audio-worklet-processor.js');
      this.workletLoading
        .then(() => {
          if (generation !== this.generation) return;
          if (!this.worklet) {
            this.worklet = new AudioWorkletNode(ctx, 'memre-pcm', {
              numberOfInputs: 0,
              outputChannelCount: [2],
            });
            this.worklet.connect(this.gain!);
            this.worklet.port.onmessage = () => this.announceSound('worklet');
          }
          this.update({ mode: 'worklet' });
          this.connect(generation);
        })
        .catch(() => {
          if (generation !== this.generation) return;
          this.workletLoading = null;
          this.update({ mode: 'buffer' });
          this.connect(generation);
        });
    } else {
      this.update({ mode: 'buffer' });
      this.connect(generation);
    }
  }

  private connect(generation: number): void {
    if (generation !== this.generation) return;
    this.teardownSocket();
    const socket = new WebSocket(wsUrl('/ws/audio'));
    socket.binaryType = 'arraybuffer';
    this.socket = socket;
    this.lastFrameAt = performance.now();

    socket.onmessage = (event) => {
      if (socket !== this.socket || !(event.data instanceof ArrayBuffer)) return;
      const frame = parseFrame(event.data);
      if (!frame) return;
      this.lastFrameAt = performance.now();
      this.attempts = 0;
      if (this.holdUntil > this.lastFrameAt) return; // istasyon değişiyor: eski çerçeveler atılır
      this.play(frame);
    };
    socket.onclose = () => {
      if (socket !== this.socket || generation !== this.generation) return;
      this.socket = null;
      this.update({ status: 'connecting' });
      const delay = Math.min(5000, 400 * 2 ** this.attempts++);
      this.retryTimer = window.setTimeout(() => this.connect(generation), delay);
    };
    this.watchdog = window.setInterval(() => {
      const limit = this.isHolding() ? 12_000 : 4000;
      if (this.ctx?.state === 'running' && performance.now() - this.lastFrameAt > limit) {
        this.update({ status: 'connecting' });
        this.connect(generation);
      }
    }, 2000);
  }

  private play(frame: AudioFrame): void {
    const ctx = this.ctx;
    if (!ctx || ctx.state !== 'running') return;
    this.update({ status: 'playing', error: null });
    if (this.snapshot.mode === 'worklet' && this.worklet) {
      this.worklet.port.postMessage([frame.left, frame.right], [frame.left.buffer, frame.right.buffer]);
      return;
    }
    this.schedule(ctx, frame);
  }

  private schedule(ctx: AudioContext, frame: AudioFrame): void {
    const now = ctx.currentTime;
    if (this.nextPlayTime < now + 0.005) {
      // İlk çerçeve ya da tampon boşaldı: jitter payıyla yeniden başla.
      if (this.nextPlayTime > 0) {
        this.target = Math.min(MAX_TARGET, this.target + GROW_TARGET);
        this.lastUnderrunAt = now;
      }
      this.nextPlayTime = now + this.target;
      this.needsFadeIn = true;
      const timerId = window.setTimeout(() => {
        this.primedTimers.delete(timerId);
        if (this.running && !this.isHolding()) this.announceSound('buffer');
      }, this.target * 1000);
      this.primedTimers.add(timerId);
    } else if (now - this.lastUnderrunAt > 15 && this.target > START_TARGET) {
      this.target = Math.max(START_TARGET, this.target - 0.01);
      this.lastUnderrunAt = now;
    }

    const backlog = this.nextPlayTime - now;
    if (backlog > 0.6) {
      this.flushPcm(); // ağ patlaması: yumuşak geçişle baştan senkronla
      this.nextPlayTime = now + this.target;
    } else if (backlog > this.target + 0.16) {
      this.needsFadeIn = true;
      return; // aşırı birikmede tek 20 ms'lik parçayı yumuşak girişle atla
    }

    if (this.needsFadeIn) {
      const n = Math.min(FADE_SAMPLES, frame.left.length);
      for (let i = 0; i < n; i++) {
        const g = (i + 1) / n;
        frame.left[i] = frame.left[i]! * g;
        frame.right[i] = frame.right[i]! * g;
      }
      this.needsFadeIn = false;
    }

    // Saat kaymasına karşı duyulmaz mikro oran düzeltmesi (±2000 ppm ≈ ±3.4 cent).
    let rate = 1;
    const low = Math.max(0.025, this.target - 0.02);
    const high = this.target + 0.05;
    if (backlog < low) {
      rate = 1 - Math.min(0.002, ((low - backlog) / low) * 0.002);
    } else if (backlog > high) {
      rate = 1 + Math.min(0.002, ((backlog - high) / 0.1) * 0.002);
    }

    const buffer = ctx.createBuffer(2, frame.left.length, SAMPLE_RATE);
    buffer.copyToChannel(frame.left, 0);
    buffer.copyToChannel(frame.right, 1);
    const source = ctx.createBufferSource();
    source.buffer = buffer;
    source.playbackRate.value = rate;
    source.connect(this.bufferBus ?? this.gain!);
    source.onended = () => {
      source.disconnect();
      this.scheduled.delete(source);
    };
    this.scheduled.add(source);
    source.start(this.nextPlayTime);
    this.nextPlayTime += buffer.duration / rate;
  }

  private wavUrl(): string {
    const base = `/api/v1/audio/stream.wav?g=${++this.wavGen}`;
    return getToken() ? withToken(base) : base;
  }

  private wavBufferStats(): { bufferedSec: number; lagSec: number } | null {
    const el = this.element;
    if (!el || !el.buffered || el.buffered.length === 0) return null;
    const start = el.buffered.start(0);
    const end = el.buffered.end(el.buffered.length - 1);
    return {
      bufferedSec: Math.max(0, end - start),
      lagSec: Math.max(0, end - (el.currentTime || 0)),
    };
  }

  /** Aynı kilidi açılmış <audio> öğesinde akışı yeniler (eski tamponu ve biriken RAM'i boşaltır). */
  private reloadWav(): void {
    if (!this.element || !this.running) return;
    this.lastWavReloadAt = performance.now();
    this.element.src = this.wavUrl();
    this.applyGain();
    this.playElement();
  }

  private startWav(): void {
    // Tek yol: PCM soketi ve zamanlayıcı/worklet sesi kapatılır.
    this.teardownSocket();
    this.flushPcm();
    void this.ctx?.suspend().catch(() => undefined);
    if (!this.element) {
      const element = document.createElement('audio');
      element.preload = 'none';
      element.hidden = true;
      element.setAttribute('playsinline', '');
      document.body.appendChild(element);
      element.onplaying = () => this.running && this.update({ status: 'playing', error: null });
      element.onwaiting = () => this.running && this.update({ status: 'connecting' });
      element.onpause = () => this.running && !element.error && this.update({ status: 'suspended' });
      element.onerror = () => {
        if (this.running && this.snapshot.mode === 'wav') {
          this.update({ status: 'error', error: 'WAV akışı açılamadı' });
        }
      };
      this.element = element;
    }
    this.update({ mode: 'wav' });
    this.reloadWav();

    // Ön planda uzun süreli dinlemede sıkıştırılmamış WAV tamponunun sınırsız büyümesini engelle.
    // iOS kilit ekranında/arka planda (hidden) veya iOS Safari'de kullanıcı dokunuşu olmadan src
    // değiştirmek çalmayı durdurabileceğinden iOS'ta ve arka planda otomatik yenileme yapılmaz.
    window.clearInterval(this.wavMaintainer);
    this.wavMaintainer = window.setInterval(() => {
      if (!this.running || this.snapshot.mode !== 'wav') return;
      if (document.visibilityState !== 'visible' || isIosDevice()) return;
      const stats = this.wavBufferStats();
      if (stats && stats.bufferedSec >= WAV_MAX_BUFFERED_SEC) {
        this.reloadWav();
      }
    }, 30_000);
  }

  private playElement(): void {
    void this.element?.play().catch((error: unknown) => {
      // Yalnızca otomatik oynatma engeli "duraklatıldı"dır; akış hatası onerror'da kalır.
      const blocked = error instanceof DOMException && error.name === 'NotAllowedError';
      if (this.running && blocked) this.update({ status: 'suspended' });
    });
  }

  private teardownSocket(): void {
    window.clearTimeout(this.retryTimer);
    window.clearInterval(this.watchdog);
    const socket = this.socket;
    this.socket = null;
    socket?.close();
  }

  private teardownWav(): void {
    window.clearInterval(this.wavMaintainer);
    if (!this.element) return;
    this.element.pause();
    this.element.removeAttribute('src');
    this.element.load();
  }
}

export const audioEngine = new AudioEngine();
