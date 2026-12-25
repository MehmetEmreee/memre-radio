import { RefreshCw, TriangleAlert } from 'lucide-react';
import { useState } from 'react';
import { reconnectHardware } from '../api/actions';
import { useData } from '../api/store';

export function HardwareWarningBanner() {
  const hardware = useData((d) => d.hardware);
  const [working, setWorking] = useState(false);
  const { state } = hardware;
  const bad = state === 'busy' || state === 'error' || state === 'disconnected' || !hardware.fpga_ok;
  if (!bad) return null;

  const title =
    state === 'busy'
      ? 'SDR cihazı meşgul'
      : state === 'disconnected'
        ? 'SDR cihazı bağlı değil'
        : !hardware.fpga_ok
          ? 'FPGA imajı doğrulanamadı'
          : 'Donanım hatası';
  const detail =
    state === 'busy'
      ? (hardware.warning ?? 'Gqrx veya SDRangel cihazı kullanıyor olabilir. Kapatıp yeniden bağlanın.')
      : ((!hardware.fpga_ok ? hardware.fpga_message : null) ??
        hardware.warning ??
        'USB kablosunu denetleyip yeniden bağlanın.');

  return (
    <section
      role="alert"
      className="surface-glass mb-1 flex shrink-0 flex-wrap items-center gap-3 rounded-[var(--radius-lg)] !border-amber-400/35 !bg-[var(--status-warn-bg)] px-4 py-3"
    >
      <TriangleAlert className="size-5 shrink-0 text-amber-300" strokeWidth={1.6} />
      <div className="min-w-0 flex-1 basis-44">
        <p className="text-[length:var(--text-sm)] font-semibold text-[var(--ink-primary)]">{title}</p>
        <p className="text-[length:var(--text-xs)] break-words text-[var(--ink-secondary)]">{detail}</p>
      </div>
      <button
        type="button"
        disabled={working}
        onClick={async () => {
          setWorking(true);
          await reconnectHardware();
          setWorking(false);
        }}
        className="control-key ml-auto flex h-11 items-center gap-2 rounded-full px-4 text-[length:var(--text-sm)] font-medium"
      >
        <RefreshCw className={`size-4 ${working ? 'animate-spin' : ''}`} strokeWidth={1.6} />
        Yeniden Bağlan
      </button>
    </section>
  );
}
