import type { Station } from '../api/types';

export function formatMhz(freqKhz: number, band: 'fm' | 'dab' = 'fm'): string {
  return (freqKhz / 1000).toFixed(band === 'dab' ? 3 : 1);
}

export function stationName(station: Station): string {
  return station.custom_name || station.rds_ps?.trim() || station.name;
}

// Band III blokları (ETSI EN 300 401), kHz.
const CHANNELS: Record<number, string> = Object.fromEntries(
  `5A 174928 5B 176640 5C 178352 5D 180064 6A 181936 6B 183648 6C 185360 6D 187072 7A 188928 7B 190640
   7C 192352 7D 194064 8A 195936 8B 197648 8C 199360 8D 201072 9A 202928 9B 204640 9C 206352 9D 208064
   10A 209936 10N 210096 10B 211648 10C 213360 10D 215072 11A 216928 11N 217088 11B 218640 11C 220352
   11D 222064 12A 223936 12N 224096 12B 225648 12C 227360 12D 229072 13A 230784 13B 232496 13C 234208
   13D 235776 13E 237488 13F 239200`
    .trim()
    .split(/\s+/)
    .reduce<[string, string][]>((pairs, token, i, all) => (i % 2 ? pairs : [...pairs, [all[i + 1]!, token]]), []),
);

export const dabChannel = (freqKhz: number) => CHANNELS[freqKhz] ?? '';

// IEC 62106 program türleri (RDS PTY).
const PTY = [
  '', 'Haber', 'Güncel Olaylar', 'Danışma', 'Spor', 'Eğitim', 'Tiyatro', 'Kültür', 'Bilim',
  'Çeşitli', 'Pop Müzik', 'Rock Müzik', 'Hafif Müzik', 'Hafif Klasik', 'Klasik Müzik',
  'Diğer Müzik', 'Hava Durumu', 'Ekonomi', 'Çocuk', 'Sosyal Konular', 'Din', 'Telefon Hattı',
  'Seyahat', 'Hobi', 'Caz', 'Country', 'Yerli Müzik', 'Nostalji', 'Halk Müziği', 'Belgesel',
  'Alarm Testi', 'Acil Durum',
];

export function ptyText(pty?: number | null, label?: string | null): string | null {
  return label || (pty ? (PTY[pty] ?? null) : null);
}
