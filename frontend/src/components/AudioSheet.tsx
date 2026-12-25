import { Laptop, MonitorSpeaker, Smartphone, VolumeX } from 'lucide-react';
import { useRef } from 'react';
import { putAudio, selectOutput, wantsLocalAudio } from '../api/actions';
import { useApp, useData } from '../api/store';
import type { AudioOutput } from '../api/types';
import { audioEngine } from '../audio/engine';
import { useAudioEngine } from '../audio/useAudioEngine';
import { Slider, Toggle } from '../design/controls';
import { Sheet } from '../design/Sheet';

const OPTIONS: { value: AudioOutput; label: string; icon: typeof Laptop }[] = [
  { value: 'mac', label: 'Mac Hoparlörü', icon: Laptop },
  { value: 'browser', label: 'Bu Cihaz', icon: Smartphone },
  { value: 'both', label: 'İkisi Birden', icon: MonitorSpeaker },
  { value: 'muted', label: 'Sessiz', icon: VolumeX },
];

/** Seçime göre, sesin nerede çaldığını açıkça söyleyen satır. */
function describe(output: AudioOutput, isLocalhost: boolean): string {
  switch (output) {
    case 'mac':
      return isLocalhost ? 'Ses yalnızca Mac hoparlöründen çalar.' : 'Ses yalnızca Mac hoparlöründen çalar; bu cihaz susar.';
    case 'browser':
      return isLocalhost ? 'Ses yalnızca bu tarayıcıdan çalar; Mac hoparlörü susar.' : 'Ses yalnızca bu cihazdan çalar; Mac hoparlörü susar.';
    case 'both':
      return isLocalhost
        ? 'Bu tarayıcı Mac’in kendisinde olduğundan yalnızca Mac hoparlörü çalar.'
        : 'Mac ve bu cihaz aynı anda çalar; ses iki kere duyulur. Tek cihaz için “Bu Cihaz” seçin.';
    case 'muted':
      return 'Hiçbir cihazdan ses çıkmaz.';
  }
}

const percent = (v: number) => `%${Math.round(v * 100)}`;

const MODE = {
  worklet: 'AudioWorklet (düşük gecikme)',
  buffer: 'Zamanlayıcı tamponu (yerel ağ uyumlu)',
  wav: 'WAV akışı',
};
const STATUS = {
  idle: 'Kapalı',
  connecting: 'Bağlanıyor…',
  playing: 'Çalıyor',
  suspended: 'Duraklatıldı — başlatmak için Oynat’a dokunun',
  error: 'Hata',
};

function AudioControls() {
  const audio = useData((d) => d.audio);
  const isLocalhost = useApp((s) => s.auth?.is_localhost ?? false);
  const engine = useAudioEngine();
  const lastSent = useRef(0);
  // Önerilen: dokunulan cihazın kendisi (telefonda "Bu Cihaz", Mac'te "Mac Hoparlörü").
  const recommended: AudioOutput = isLocalhost && audio.mac_available ? 'mac' : 'browser';

  return (
    <div className="space-y-4">
      <div className="grid grid-cols-2 gap-2.5">
        {OPTIONS.map(({ value, label, icon: Icon }) => {
          const active = audio.output === value;
          return (
            <button
              key={value}
              type="button"
              aria-pressed={active}
              disabled={value === 'mac' && !audio.mac_available}
              onClick={() => selectOutput(value)}
              className={`control-key flex min-h-24 flex-col items-center justify-center gap-2 rounded-[var(--radius-lg)] px-3 py-3 text-[13px] font-medium ${
                active ? 'control-key-active' : 'text-[var(--ink-secondary)]'
              }`}
            >
              <Icon className={`size-6 ${active ? 'text-[var(--accent-bright)]' : ''}`} strokeWidth={1.6} />
              <span>{label}</span>
              {value === recommended && (
                <span aria-hidden className="-mt-1 text-[11px] font-medium text-[var(--accent-bright)]">
                  Önerilen
                </span>
              )}
              {value === 'both' && (
                <span aria-hidden className="-mt-1 text-[11px] font-normal text-[var(--ink-muted)]">
                  çift ses
                </span>
              )}
            </button>
          );
        })}
      </div>

      <p
        data-testid="output-hint"
        className={`text-[length:var(--text-xs)] leading-relaxed ${
          audio.output === 'both' && !isLocalhost ? 'text-amber-300/90' : 'text-[var(--ink-tertiary)]'
        }`}
      >
        {describe(audio.output, isLocalhost)}
      </p>

      <div className="surface-card space-y-3 p-4">
        <div>
          <Slider
            label="Mac Ses Seviyesi"
            min={0}
            max={1}
            step={0.01}
            value={audio.mac_volume}
            format={percent}
            disabled={!audio.mac_available}
            onInput={(v) => {
              if (Date.now() - lastSent.current < 150) return;
              lastSent.current = Date.now();
              void putAudio({ mac_volume: v });
            }}
            onCommit={(v) => void putAudio({ mac_volume: v })}
          />
          <p className="truncate text-[length:var(--text-xs)] text-[var(--ink-tertiary)]">
            {audio.mac_available ? audio.mac_device_name : 'Mac ses çıkışı kullanılamıyor'}
          </p>
        </div>

        <div className="border-t border-[var(--border-hairline)] pt-3">
          <Slider
            label="Bu Cihaz Ses Seviyesi"
            min={0}
            max={1}
            step={0.01}
            value={engine.volume}
            format={percent}
            onInput={(v) => audioEngine.setVolume(v)}
            onCommit={(v) => audioEngine.setVolume(v)}
          />
        </div>
      </div>

      <div className="surface-card px-4 py-2.5">
        <Toggle
          label="Safari Arka Plan Akışı (WAV)"
          hint="Ekran kilitliyken de çalar; gecikme daha yüksektir. iPhone’da ses düzeyini yan tuşlarla ayarlayın."
          checked={engine.wavPreferred}
          onChange={(checked) => {
            audioEngine.setWavPreferred(checked);
            if (checked && wantsLocalAudio(audio.output, isLocalhost)) audioEngine.start();
          }}
        />
      </div>

      <p className="text-[length:var(--text-xs)] text-[var(--ink-tertiary)]" data-testid="engine-status">
        Bu cihaz: {STATUS[engine.status]}
        {engine.mode ? ` · ${MODE[engine.mode]}` : ''}
        {engine.error ? ` · ${engine.error}` : ''}
      </p>
    </div>
  );
}

export function AudioSheet({ open, onClose }: { open: boolean; onClose: () => void }) {
  return (
    <Sheet open={open} onClose={onClose} title="Ses Çıkışı">
      <AudioControls />
    </Sheet>
  );
}
