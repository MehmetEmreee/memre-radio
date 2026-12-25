import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

const [directory, ...frequencies] = process.argv.slice(2);
const base = 'http://127.0.0.1:8765';
const api = async (path, body) => {
    const response = await fetch(base + '/api/v1/' + path, body && {
        method: 'POST', headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(body),
    });
    if (!response.ok) throw new Error(await response.text());
    return response.json();
};

const initial = await api('state');
if (initial.audio.output !== 'browser' || initial.hardware.state !== 'connected') {
    throw new Error('B210 veya sessiz test ayarı doğrulanamadı');
}
if (initial.scan.status === 'running') throw new Error('FM taraması hâlâ sürüyor');
await writeFile(join(directory, 'scan.json'), JSON.stringify(initial, null, 2));
const ws = new WebSocket('ws://127.0.0.1:8765/ws/control');
let events = [];
ws.addEventListener('message', ({ data }) => {
    const event = JSON.parse(data);
    if (['rds_update', 'signal_metrics'].includes(event.type)) events.push(event);
});
try {
    for (const freq of frequencies.map(Number)) {
        events = [];
        await api('tune', { band: 'fm', freq_khz: freq });
        if (freq === 102800) {
            await delay(2000);
            const response = await fetch(base + '/api/v1/audio/stream.wav');
            if (!response.ok) throw new Error(await response.text());
            const reader = response.body.getReader();
            const chunks = [];
            let bytes = 0;
            while (bytes < 384044) {
                const { value, done } = await reader.read();
                if (done) throw new Error('WAV akışı erken bitti');
                chunks.push(value);
                bytes += value.length;
            }
            await reader.cancel();
            await writeFile(join(directory, '102800.wav'), Buffer.concat(chunks));
        }
        await delay(Number(process.env.MEMRE_MEASURE_MS ?? 12000));
        const state = await api('state');
        await writeFile(join(directory, freq + '.json'), JSON.stringify({
            tuned: state.tuned, rds: state.rds, events,
        }, null, 2));
        console.log(freq, JSON.stringify(state.rds));
    }
} finally {
    ws.close();
}
