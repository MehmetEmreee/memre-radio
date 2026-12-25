import { Radar, RadioTower } from 'lucide-react';
import { toggleScan } from '../api/actions';
import { useApp, useData } from '../api/store';

function StatusCard({ title, detail, scan }: { title: string; detail: string; scan?: boolean }) {
  const scanning = useData((d) => d.scan.status === 'running');
  return (
    <section className="surface-glass m-auto flex max-w-md flex-col items-center gap-4 rounded-[var(--radius-xl)] p-8 text-center flat:gap-2 flat:p-5">
      <RadioTower className="size-10 text-[var(--accent-bright)] flat:size-7" strokeWidth={1.3} />
      <h1 className="text-[length:var(--text-title)] font-medium tracking-[-0.01em] text-[var(--ink-primary)]">{title}</h1>
      <p className="max-w-sm text-[length:var(--text-sm)] leading-relaxed text-[var(--ink-secondary)]">{detail}</p>
      {scan && (
        <button
          type="button"
          onClick={() => void toggleScan()}
          disabled={scanning}
          className="control-primary flex h-11 items-center gap-2 rounded-full px-7 text-[length:var(--text-sm)] font-medium"
        >
          <Radar className="size-4" strokeWidth={1.6} />
          {scanning ? 'Taranıyor…' : 'Bandı Tara'}
        </button>
      )}
    </section>
  );
}

/** DAB+ kullanılamıyorsa ya da servis yoksa açıklayıcı durum; aksi halde null. */
export function useDabStatus() {
  const health = useApp((s) => s.health);
  const dab = useData((d) => d.dab);
  const empty = useData((d) => !d.stations.some((s) => s.band === 'dab'));

  if (health?.dab_available === false) {
    return (
      <StatusCard
        title="DAB+ kullanılamıyor"
        detail={
          health.dab_message ??
          'Sunucuda DAB+ çözücüsü (welle-cli) veya B210 donanımı hazır değil. Kurulum tamamlandığında bu sekme kendiliğinden kullanılabilir olur.'
        }
      />
    );
  }
  if (empty) {
    return (
      <StatusCard
        title={dab.weak_signal ? 'DAB+ sinyali zayıf' : 'Henüz DAB+ servisi yok'}
        detail={
          dab.weak_signal
            ? (dab.message ?? 'Anten konumunu kontrol edip yeniden Band III taraması yapın.')
            : 'Band III taraması yaparak yakınınızdaki DAB+ yayınlarını bulun. Yayın yoksa bu bölüm boş kalır.'
        }
        scan
      />
    );
  }
  return null;
}
