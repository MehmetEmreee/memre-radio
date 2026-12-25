import { Check, Copy, LogOut, RefreshCw } from 'lucide-react';
import { useEffect, useRef, useState, type ReactNode } from 'react';
import {
  changePin,
  loadHealth,
  logout,
  reconnectHardware,
  reloadSettings,
  toast,
  updateSettings,
} from '../api/actions';
import { useApp, useData } from '../api/store';
import type { GainMode } from '../api/types';
import { Segmented, Slider, Toggle } from '../design/controls';
import { Sheet } from '../design/Sheet';

const Card = ({ title, children }: { title: string; children: ReactNode }) => (
  <section className="surface-card space-y-3.5 p-4">
    <h3 className="eyebrow text-[var(--accent-bright)]">{title}</h3>
    {children}
  </section>
);

/** Düz HTTP'de navigator.clipboard yoktur; eski yönteme düş. */
async function copyText(text: string): Promise<boolean> {
  try {
    if (navigator.clipboard) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch {
    /* aşağıdaki yedek */
  }
  const area = document.createElement('textarea');
  area.value = text;
  area.setAttribute('readonly', '');
  area.style.position = 'fixed';
  area.style.opacity = '0';
  document.body.appendChild(area);
  area.select();
  area.setSelectionRange(0, text.length);
  const ok = document.execCommand('copy');
  area.remove();
  return ok;
}

function LanCard() {
  const urls = useApp((s) => s.health?.lan_urls);
  const [copied, setCopied] = useState<string | null>(null);
  return (
    <Card title="TELEFONDAN ERİŞİM (LAN)">
      <p className="text-[length:var(--text-xs)] leading-relaxed text-[var(--ink-tertiary)]">
        Telefonunuz aynı Wi-Fi ağındayken şu adresi açın:
      </p>
      {urls?.length ? (
        urls.map((url) => (
          <button
            key={url}
            type="button"
            onClick={async () => {
              if (await copyText(url)) setCopied(url);
              else toast('Kopyalanamadı; adresi elle seçin', 'error');
            }}
            aria-label={`${url} adresini kopyala`}
            className="control-key flex min-h-12 w-full items-center justify-between gap-3 rounded-[var(--radius-md)] px-3.5 text-left"
          >
            <span className="min-w-0 text-[13px] break-all select-text text-[var(--ink-primary)]">{url}</span>
            {copied === url ? (
              <Check className="size-4 shrink-0 text-emerald-400" />
            ) : (
              <Copy className="size-4 shrink-0 text-[var(--ink-tertiary)]" />
            )}
          </button>
        ))
      ) : (
        <p className="text-[length:var(--text-sm)] text-[var(--ink-tertiary)]">Yerel ağ adresi bulunamadı.</p>
      )}
    </Card>
  );
}

function PinForm() {
  const isLocalhost = useApp((s) => s.auth?.is_localhost ?? false);
  const [current, setCurrent] = useState('');
  const [next, setNext] = useState('');
  const [again, setAgain] = useState('');
  const [error, setError] = useState<string | null>(null);

  const field = (label: string, value: string, set: (v: string) => void, autoComplete: string) => (
    <input
      type="password"
      inputMode="numeric"
      autoComplete={autoComplete}
      maxLength={8}
      placeholder={label}
      aria-label={label}
      value={value}
      onChange={(e) => {
        set(e.target.value.replace(/\D/g, ''));
        setError(null);
      }}
      className="surface-recessed h-11 w-full rounded-[var(--radius-md)] px-3.5 text-[var(--ink-primary)] placeholder:text-[var(--ink-muted)]"
    />
  );

  return (
    <Card title="PIN DEĞİŞTİR">
      <form
        className="space-y-2.5"
        onSubmit={async (e) => {
          e.preventDefault();
          if (!isLocalhost && !current) return setError('Mevcut PIN’i girin');
          if (!/^\d{4,8}$/.test(next)) return setError('Yeni PIN 4–8 rakam olmalı');
          if (next !== again) return setError('Yeni PIN’ler eşleşmiyor');
          if (await changePin(next, current || undefined)) {
            setCurrent('');
            setNext('');
            setAgain('');
          }
        }}
      >
        {field(isLocalhost ? 'Mevcut PIN (isteğe bağlı)' : 'Mevcut PIN', current, setCurrent, 'current-password')}
        {field('Yeni PIN', next, setNext, 'new-password')}
        {field('Yeni PIN (tekrar)', again, setAgain, 'new-password')}
        {error && (
          <p role="alert" className="text-[length:var(--text-sm)] font-medium text-rose-400">
            {error}
          </p>
        )}
        <button type="submit" className="control-key h-11 w-full rounded-full text-[length:var(--text-sm)] font-medium">
          PIN’i Güncelle
        </button>
      </form>
    </Card>
  );
}

function Body() {
  const settings = useData((d) => d.settings);
  const tunedBand = useData((d) => d.tuned.band);
  const hardware = useData((d) => d.hardware);
  const metrics = useApp((s) => s.metrics);
  const authRequired = useApp((s) => s.auth?.auth_required ?? false);
  const sourceMode = settings.source_mode === 'mock' ? 'mock' : 'auto';
  const gainMode: GainMode = settings.rf_gain_mode ?? (settings.rf_agc ? 'hw_agc' : 'manual');
  const dabGainMode: GainMode = settings.dab_gain_mode ?? 'channel_auto';
  const gainTimer = useRef<number | undefined>(undefined);
  const lastGainSent = useRef(0);

  useEffect(() => {
    void loadHealth();
    void reloadSettings();
    return () => window.clearTimeout(gainTimer.current);
  }, []);

  const pushManualGainLive = (rf_gain_db: number, immediate: boolean) => {
    window.clearTimeout(gainTimer.current);
    const now = performance.now();
    if (immediate || now - lastGainSent.current >= 90) {
      lastGainSent.current = now;
      void updateSettings({ rf_gain_mode: 'manual', rf_gain_db });
    } else {
      gainTimer.current = window.setTimeout(() => {
        lastGainSent.current = performance.now();
        void updateSettings({ rf_gain_mode: 'manual', rf_gain_db });
      }, 90 - (now - lastGainSent.current));
    }
  };

  const rows: [string, string][] = [
    ['Cihaz', hardware.device_name ?? '—'],
    ['Seri no', hardware.serial ?? '—'],
    ['FPGA', hardware.fpga_ok ? 'Doğrulandı' : 'Sorunlu'],
  ];

  return (
    <div className="space-y-4">
      <Card title="DAB+ / FM">
        <Toggle
          label="DAB+ öncelikli otomatik geçiş"
          hint="DAB+ sinyali koparsa aynı istasyonun FM yayınına geçer, DAB+ geri gelince döner."
          checked={settings.dab_fm_auto}
          onChange={(dab_fm_auto) => void updateSettings({ dab_fm_auto })}
        />
      </Card>

      <Card title="ALICI">
        <Segmented<GainMode>
          label="RF Kazanç Modu"
          value={gainMode}
          options={[
            { value: 'channel_auto', label: 'Kanal Oto' },
            { value: 'hw_agc', label: 'Donanım AGC' },
            { value: 'manual', label: 'Manuel' },
          ]}
          onChange={(rf_gain_mode) => void updateSettings({ rf_gain_mode })}
        />
        {(gainMode === 'channel_auto' || (tunedBand === 'dab' && dabGainMode === 'channel_auto')) && (
          <div className="flex items-center justify-between gap-3 text-[length:var(--text-xs)] text-[var(--ink-secondary)]">
            <span>
              {tunedBand === 'dab' ? 'DAB+ ensemble oto kazancı: ' : 'Aktif kanal kazancı: '}
              <strong className="font-medium tabular-nums text-[var(--ink-primary)]">
                {metrics?.actual_gain_db != null ? `${metrics.actual_gain_db} dB` : 'Ayarlanıyor'}
              </strong>
            </span>
            <button
              type="button"
              onClick={() =>
                void updateSettings(
                  tunedBand === 'dab'
                    ? { dab_gain_mode: 'channel_auto', optimize_dab_gain: true }
                    : { rf_gain_mode: 'channel_auto', optimize_channel_gain: true },
                )
              }
              className="control-key min-h-11 shrink-0 rounded-full px-3.5 text-[length:var(--text-xs)] font-medium"
            >
              Yeniden Ölç
            </button>
          </div>
        )}
        <Slider
          label="Manuel RF Kazancı"
          min={0}
          max={76}
          step={1}
          value={settings.rf_gain_db}
          disabled={gainMode !== 'manual'}
          format={(v) => `${v} dB`}
          onInput={(rf_gain_db) => pushManualGainLive(rf_gain_db, false)}
          onCommit={(rf_gain_db) => pushManualGainLive(rf_gain_db, true)}
        />
        <Toggle
          label="Çift Anten Birleştirme (FM MRC)"
          hint="RX1 ve RX2 antenlerini faz hizalı birleştirir. Yakın iç mekan antenlerinde gürültü ilişkiliyse faydası sınırlı olduğundan varsayılan kapalıdır."
          checked={settings.fm_diversity ?? false}
          onChange={(fm_diversity) => void updateSettings({ fm_diversity })}
        />
        <Segmented
          label="De-emphasis"
          value={settings.deemphasis_us}
          options={[
            { value: 50, label: '50 µs (Türkiye/Avrupa)' },
            { value: 75, label: '75 µs' },
          ]}
          onChange={(deemphasis_us) => void updateSettings({ deemphasis_us })}
        />
        <Slider
          label="FM Tarama Eşiği"
          min={0}
          max={40}
          step={1}
          value={settings.fm_scan_threshold_db}
          format={(v) => `${v} dB`}
          onCommit={(fm_scan_threshold_db) => void updateSettings({ fm_scan_threshold_db })}
        />
      </Card>

      <Card title="KAYNAK">
        <Segmented
          label="Kaynak Modu"
          value={sourceMode}
          options={[
            { value: 'auto', label: 'Otomatik B210' },
            { value: 'mock', label: 'Simülasyon' },
          ]}
          onChange={async (source_mode) => {
            if (await updateSettings({ source_mode })) await reconnectHardware(source_mode);
          }}
        />
        <button
          type="button"
          onClick={() => void reconnectHardware()}
          className="control-key flex h-11 w-full items-center justify-center gap-2 rounded-full text-[length:var(--text-sm)] font-medium"
        >
          <RefreshCw className="size-4" strokeWidth={1.6} />
          Yeniden Bağlan
        </button>
      </Card>

      <Card title="DONANIM VE FPGA">
        <dl className="space-y-2 text-[length:var(--text-sm)]">
          {rows.map(([term, value]) => (
            <div key={term} className="flex justify-between gap-3">
              <dt className="text-[var(--ink-tertiary)]">{term}</dt>
              <dd className="min-w-0 text-right font-medium break-all text-[var(--ink-primary)]">{value}</dd>
            </div>
          ))}
        </dl>
        {hardware.fpga_message && (
          <p className="text-[length:var(--text-xs)] break-words text-[var(--ink-tertiary)]">{hardware.fpga_message}</p>
        )}
        {hardware.warning && (
          <p className="text-[length:var(--text-xs)] break-words text-amber-300">{hardware.warning}</p>
        )}
      </Card>

      <LanCard />
      <PinForm />

      {authRequired && (
        <button
          type="button"
          onClick={() => void logout()}
          className="flex h-11 w-full items-center justify-center gap-2 rounded-full text-[length:var(--text-sm)] font-medium text-rose-400 transition-colors hover:bg-rose-500/10"
        >
          <LogOut className="size-4" strokeWidth={1.6} />
          Oturumu Kapat
        </button>
      )}
    </div>
  );
}

export function SettingsDrawer({ open, onClose }: { open: boolean; onClose: () => void }) {
  return (
    <Sheet open={open} onClose={onClose} title="Ayarlar" side>
      <Body />
    </Sheet>
  );
}
