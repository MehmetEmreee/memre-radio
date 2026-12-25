import { ListMusic, Radar, SlidersHorizontal, Speaker } from 'lucide-react';
import { toggleScan } from '../api/actions';
import { useApp, useData } from '../api/store';
import { Sheet } from '../design/Sheet';

interface Props {
  open: boolean;
  onClose: () => void;
  onList: () => void;
  onAudio: () => void;
  onFrequency: () => void;
}

/** Mobil (≤480 px) için ikincil işlemleri tek elle erişilebilir alt sayfada toplar. */
export function MoreSheet({ open, onClose, onList, onAudio, onFrequency }: Props) {
  const scanning = useData((d) => d.scan.status === 'running');
  const view = useApp((s) => s.view);
  const count = useData((d) => d.stations.length);

  const rowClass =
    'control-key flex min-h-[54px] w-full items-center gap-3.5 rounded-[var(--radius-md)] px-4 text-left';

  return (
    <Sheet open={open} onClose={onClose} title="İşlemler">
      <div className="space-y-2.5">
        <button
          type="button"
          onClick={() => {
            onClose();
            onList();
          }}
          className={rowClass}
        >
          <ListMusic className="size-5 shrink-0 text-[var(--accent-bright)]" strokeWidth={1.6} />
          <span className="min-w-0 flex-1">
            <span className="block text-[15px] font-medium text-[var(--ink-primary)]">İstasyon Listesi</span>
            <span className="block text-[12px] text-[var(--ink-tertiary)]">{count} kayıtlı istasyon ve favoriler</span>
          </span>
        </button>

        <button
          type="button"
          onClick={() => {
            void toggleScan();
            onClose();
          }}
          className={`${rowClass} ${scanning ? 'control-key-active' : ''}`}
        >
          <Radar
            className={`size-5 shrink-0 text-[var(--accent-bright)] ${scanning ? 'animate-spin' : ''}`}
            strokeWidth={1.6}
          />
          <span className="min-w-0 flex-1">
            <span className="block text-[15px] font-medium text-[var(--ink-primary)]">
              {scanning ? 'Taramayı Durdur' : 'İstasyonları Tara'}
            </span>
            <span className="block text-[12px] text-[var(--ink-tertiary)]">
              {scanning ? 'Devam eden taramayı sonlandır' : 'FM ve DAB+ yayınlarını yeniden tara'}
            </span>
          </span>
        </button>

        <button
          type="button"
          onClick={() => {
            onClose();
            onAudio();
          }}
          className={rowClass}
        >
          <Speaker className="size-5 shrink-0 text-[var(--accent-bright)]" strokeWidth={1.6} />
          <span className="min-w-0 flex-1">
            <span className="block text-[15px] font-medium text-[var(--ink-primary)]">Ses Çıkışı</span>
            <span className="block text-[12px] text-[var(--ink-tertiary)]">Mac, bu cihaz ve ses seviyeleri</span>
          </span>
        </button>

        {view !== 'dab' && (
          <button
            type="button"
            onClick={() => {
              onClose();
              onFrequency();
            }}
            className={rowClass}
          >
            <SlidersHorizontal className="size-5 shrink-0 text-[var(--accent-bright)]" strokeWidth={1.6} />
            <span className="min-w-0 flex-1">
              <span className="block text-[15px] font-medium text-[var(--ink-primary)]">Frekans Gir</span>
              <span className="block text-[12px] text-[var(--ink-tertiary)]">87.5–108.0 MHz arasında doğrudan ayarla</span>
            </span>
          </button>
        )}
      </div>
    </Sheet>
  );
}
