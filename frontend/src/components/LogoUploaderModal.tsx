import { ImageUp, Trash2 } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { changeLogo, deleteStation, renameStation, toast } from '../api/actions';
import { useApp } from '../api/store';
import type { Station } from '../api/types';
import { Sheet } from '../design/Sheet';
import { StationArt } from '../design/StationArt';

const TYPES = ['image/png', 'image/jpeg', 'image/webp'];
const MAX_BYTES = 5 * 1024 * 1024;

function Editor({ station, onClose }: { station: Station; onClose: () => void }) {
  const input = useRef<HTMLInputElement>(null);
  const [file, setFile] = useState<File | null>(null);
  const [preview, setPreview] = useState<string | null>(null);
  const [over, setOver] = useState(false);
  const [busy, setBusy] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [name, setName] = useState(station.custom_name ?? '');

  useEffect(() => {
    if (!file) return setPreview(null);
    const url = URL.createObjectURL(file);
    setPreview(url);
    return () => URL.revokeObjectURL(url);
  }, [file]);

  const pick = (next: File | undefined) => {
    if (!next) return;
    if (!TYPES.includes(next.type)) return toast('Yalnızca PNG, JPG veya WebP yüklenebilir', 'error');
    if (next.size > MAX_BYTES) return toast('Dosya 5 MB’tan büyük olamaz', 'error');
    setFile(next);
  };

  const run = async (task: () => Promise<boolean>, after?: () => void) => {
    setBusy(true);
    if (await task()) after?.();
    setBusy(false);
  };

  return (
    <div className="space-y-4">
      <div
        onDragOver={(e) => {
          e.preventDefault();
          setOver(true);
        }}
        onDragLeave={() => setOver(false)}
        onDrop={(e) => {
          e.preventDefault();
          setOver(false);
          pick(e.dataTransfer.files[0]);
        }}
        className={`flex flex-col items-center gap-3.5 rounded-[var(--radius-lg)] border border-dashed p-5 transition-colors ${
          over ? 'border-[var(--accent-border)] bg-[var(--accent-soft)]' : 'border-[var(--border-strong)] bg-white/[0.02]'
        }`}
      >
        {preview ? (
          <img
            src={preview}
            alt="Seçilen logo önizlemesi"
            className="size-36 rounded-[var(--radius-lg)] border border-[var(--border-subtle)] object-cover"
          />
        ) : (
          <StationArt
            station={station}
            freqKhz={station.freq_khz}
            className="size-36 rounded-[var(--radius-lg)] border border-[var(--border-subtle)]"
          />
        )}
        <button
          type="button"
          onClick={() => input.current?.click()}
          className="control-key flex h-11 items-center gap-2 rounded-full px-5 text-[length:var(--text-sm)] font-medium"
        >
          <ImageUp className="size-4" strokeWidth={1.6} />
          Dosya Seç
        </button>
        <p className="text-center text-[length:var(--text-xs)] text-[var(--ink-tertiary)]">
          veya buraya sürükleyin · PNG, JPG, WebP · en çok 5 MB
        </p>
        <input
          ref={input}
          type="file"
          accept={TYPES.join(',')}
          hidden
          onChange={(e) => {
            pick(e.target.files?.[0]);
            e.target.value = '';
          }}
        />
      </div>

      {file && (
        <button
          type="button"
          disabled={busy}
          onClick={() => void run(() => changeLogo(station.id, file), () => setFile(null))}
          className="control-primary h-12 w-full rounded-full text-[length:var(--text-body)] font-medium"
        >
          {busy ? 'Yükleniyor…' : 'Logoyu Yükle'}
        </button>
      )}
      {!file && station.logo_source === 'manual' && (
        <button
          type="button"
          disabled={busy}
          onClick={() => void run(() => changeLogo(station.id, null))}
          className="control-key h-11 w-full rounded-full text-[length:var(--text-sm)] font-medium"
        >
          Özel Logoyu Kaldır
        </button>
      )}

      <form
        className="space-y-2"
        onSubmit={(e) => {
          e.preventDefault();
          void run(() => renameStation(station.id, name), () => {
            toast('İstasyon adı kaydedildi');
            onClose();
          });
        }}
      >
        <label htmlFor="custom-name" className="block text-[length:var(--text-sm)] font-medium text-[var(--ink-secondary)]">
          İstasyona özel ad
        </label>
        <div className="flex gap-2">
          <input
            id="custom-name"
            value={name}
            maxLength={64}
            placeholder={station.rds_ps?.trim() || station.name}
            onChange={(e) => setName(e.target.value)}
            className="surface-recessed h-11 min-w-0 flex-1 rounded-[var(--radius-md)] px-3.5 text-[var(--ink-primary)] placeholder:text-[var(--ink-muted)]"
          />
          <button
            disabled={busy}
            type="submit"
            className="control-key h-11 shrink-0 rounded-full px-5 text-[length:var(--text-sm)] font-medium"
          >
            Kaydet
          </button>
        </div>
      </form>

      <button
        type="button"
        disabled={busy}
        onClick={() => {
          if (!confirmDelete) return setConfirmDelete(true);
          void run(() => deleteStation(station.id), onClose);
        }}
        className="flex h-11 w-full items-center justify-center gap-2 rounded-full text-[length:var(--text-sm)] font-medium text-rose-400 transition-colors hover:bg-rose-500/10"
      >
        <Trash2 className="size-4" strokeWidth={1.6} />
        {confirmDelete ? 'Emin misiniz? Silmek için tekrar dokunun' : 'İstasyonu Sil'}
      </button>
    </div>
  );
}

export function LogoUploaderModal({ stationId, onClose }: { stationId: string | null; onClose: () => void }) {
  const station = useApp((s) => s.data?.stations.find((item) => item.id === stationId));
  return (
    <Sheet open={!!station} onClose={onClose} title="Logo ve İstasyon Adı">
      {station && <Editor key={station.id} station={station} onClose={onClose} />}
    </Sheet>
  );
}
