/* memre-radio: halka tamponlu PCM oynatıcı (yalnızca güvenli bağlamda). */
const SOURCE_RATE = 48000;
const CAPACITY = SOURCE_RATE; // 1 sn
const TARGET = Math.round(SOURCE_RATE * 0.1); // kararlı durumdaki hedef tampon (100 ms)
const START = Math.round(SOURCE_RATE * 0.04); // başlangıç: küçük tampon, hızlı ilk ses (40 ms)
const GROW = Math.round(SOURCE_RATE * 0.02); // her boşalmada bu kadar büyür (20 ms)
const MAX_FILL = Math.round(SOURCE_RATE * 0.3); // en çok tampon (300 ms)
const FADE_SAMPLES = 240; // ~5 ms yumuşak geçiş (patlama/çıtlama önleyici)
const DRIFT_LOW = Math.round(SOURCE_RATE * 0.035); // 35 ms altı: hafif yavaşlat
const DRIFT_HIGH = Math.round(SOURCE_RATE * 0.14); // 140 ms üstü: hafif hızlandır
const DRIFT_HARD_HIGH = Math.round(SOURCE_RATE * 0.22); // 220 ms üstü: aşırı birikmede biraz daha hızlı toparla
const MAX_SUB_JND = 0.002; // ±2000 ppm (~±3.4 cent, insan perde eşiği altı)
const MAX_RECOVERY = 0.006; // yalnız aşırı taşma yaklaşırken
const DECAY_INTERVAL = SOURCE_RATE * 20; // 20 sn boşalmasız akışta prime geri küçülür

class MemrePcmProcessor extends AudioWorkletProcessor {
  constructor() {
    super();
    this.left = new Float32Array(CAPACITY);
    this.right = new Float32Array(CAPACITY);
    this.write = 0;
    this.read = 0; // kesirli olabilir (yeniden örnekleme + saat kayması düzeltmesi)
    this.fill = 0;
    this.primed = false;
    this.prime = START; // dolum eşiği; boşalırsa büyür, kararlı akışta geri küçülür
    this.stableSamples = 0;
    this.rateAdj = 0; // yumuşatılmış mikro hız düzeltmesi
    // Patlamasız kesme/başlama durumu (sıfır ayırım)
    this.lastL = 0;
    this.lastR = 0;
    this.fadeInLeft = 0;
    this.fadeOutLeft = 0;
    this.fadeOutL = 0;
    this.fadeOutR = 0;

    this.port.onmessage = (event) => {
      if (event.data === 'reset') {
        if (this.primed || Math.abs(this.lastL) > 1e-4 || Math.abs(this.lastR) > 1e-4) {
          this.fadeOutL = this.lastL;
          this.fadeOutR = this.lastR;
          this.fadeOutLeft = FADE_SAMPLES;
        }
        this.write = this.read = this.fill = 0;
        this.primed = false;
        this.fadeInLeft = 0;
        this.stableSamples = 0;
        this.rateAdj = 0;
        // Temiz istasyon geçişinde şişmiş prime eşiğini kademeli geri çek.
        this.prime = Math.max(START, this.prime - GROW);
        return;
      }
      const [l, r] = event.data;
      for (let i = 0; i < l.length; i++) {
        this.left[this.write] = l[i];
        this.right[this.write] = r[i];
        this.write = (this.write + 1) % CAPACITY;
      }
      this.fill += l.length;
      // Gecikme üst sınırı aşıldıysa 5 ms çapraz geçişle hedef seviyeye atla (tıklamasız).
      if (this.fill > MAX_FILL) {
        const oldRead = this.read;
        const skip = this.fill - TARGET;
        const newRead = (oldRead + skip) % CAPACITY;
        const blend = Math.min(FADE_SAMPLES, TARGET);
        const oldBase = Math.floor(oldRead);
        const newBase = Math.floor(newRead);
        for (let k = 0; k < blend; k++) {
          const w = k / blend;
          const oIdx = (oldBase + k) % CAPACITY;
          const nIdx = (newBase + k) % CAPACITY;
          this.left[nIdx] = this.left[oIdx] * (1 - w) + this.left[nIdx] * w;
          this.right[nIdx] = this.right[oIdx] * (1 - w) + this.right[nIdx] * w;
        }
        this.read = newRead;
        this.fill -= skip;
      }
    };
  }

  process(_inputs, outputs) {
    const out = outputs[0];
    const l = out[0];
    const r = out[1] || out[0];

    if (!this.primed && this.fill >= this.prime) {
      this.primed = true;
      this.fadeOutLeft = 0;
      this.fadeInLeft = FADE_SAMPLES;
      this.port.postMessage('primed'); // ölçüm/tanılama: ses fiilen başladı
    }

    if (!this.primed) {
      if (this.fadeOutLeft > 0) {
        for (let i = 0; i < l.length; i++) {
          if (this.fadeOutLeft > 0) {
            const g = (this.fadeOutLeft - 1) / FADE_SAMPLES;
            const sl = this.fadeOutL * g;
            const sr = this.fadeOutR * g;
            l[i] = sl;
            r[i] = sr;
            this.lastL = sl;
            this.lastR = sr;
            this.fadeOutLeft--;
          } else {
            l[i] = 0;
            r[i] = 0;
            this.lastL = 0;
            this.lastR = 0;
          }
        }
      } else {
        this.lastL = 0;
        this.lastR = 0;
      }
      return true;
    }

    // Saat kaymasına karşı duyulmaz mikro oran düzeltmesi (ölü bölge: 35–140 ms).
    let desiredAdj = 0;
    if (this.fill < DRIFT_LOW) {
      const ratio = (DRIFT_LOW - this.fill) / DRIFT_LOW;
      desiredAdj = -Math.min(MAX_SUB_JND, ratio * MAX_SUB_JND);
    } else if (this.fill > DRIFT_HIGH) {
      if (this.fill > DRIFT_HARD_HIGH) {
        const extra = (this.fill - DRIFT_HARD_HIGH) / (MAX_FILL - DRIFT_HARD_HIGH);
        desiredAdj = Math.min(MAX_RECOVERY, MAX_SUB_JND + extra * (MAX_RECOVERY - MAX_SUB_JND));
      } else {
        const ratio = (this.fill - DRIFT_HIGH) / (DRIFT_HARD_HIGH - DRIFT_HIGH);
        desiredAdj = Math.min(MAX_SUB_JND, ratio * MAX_SUB_JND);
      }
    }
    this.rateAdj += (desiredAdj - this.rateAdj) * 0.015;

    const step = (SOURCE_RATE / sampleRate) * (1 + this.rateAdj);
    for (let i = 0; i < l.length; i++) {
      if (this.fill < step + 1) {
        // Tampon boşaldı: sert sıfıra düşmek yerine 5 ms yumuşak söndür.
        this.primed = false;
        this.stableSamples = 0;
        this.prime = Math.min(TARGET, this.prime + GROW);
        this.fadeOutL = this.lastL;
        this.fadeOutR = this.lastR;
        this.fadeOutLeft = FADE_SAMPLES;
        for (let j = i; j < l.length; j++) {
          if (this.fadeOutLeft > 0) {
            const g = (this.fadeOutLeft - 1) / FADE_SAMPLES;
            const sl = this.fadeOutL * g;
            const sr = this.fadeOutR * g;
            l[j] = sl;
            r[j] = sr;
            this.lastL = sl;
            this.lastR = sr;
            this.fadeOutLeft--;
          } else {
            l[j] = 0;
            r[j] = 0;
            this.lastL = 0;
            this.lastR = 0;
          }
        }
        return true;
      }
      const index = Math.floor(this.read);
      const next = (index + 1) % CAPACITY;
      const frac = this.read - index;
      let sl = this.left[index] + (this.left[next] - this.left[index]) * frac;
      let sr = this.right[index] + (this.right[next] - this.right[index]) * frac;
      if (this.fadeInLeft > 0) {
        const g = (FADE_SAMPLES - this.fadeInLeft + 1) / FADE_SAMPLES;
        sl *= g;
        sr *= g;
        this.fadeInLeft--;
      }
      l[i] = sl;
      r[i] = sr;
      this.lastL = sl;
      this.lastR = sr;
      this.read = (this.read + step) % CAPACITY;
      this.fill -= step;
    }

    // Uzun süreli boşalmasız akışta prime eşiğini kademeli olarak START'a döndür.
    if (this.prime > START) {
      this.stableSamples += l.length;
      if (this.stableSamples >= DECAY_INTERVAL) {
        this.stableSamples = 0;
        this.prime = Math.max(START, this.prime - GROW);
      }
    }
    return true;
  }
}

registerProcessor('memre-pcm', MemrePcmProcessor);
