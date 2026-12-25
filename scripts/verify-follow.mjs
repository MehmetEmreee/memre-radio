import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

const [out] = process.argv.slice(2);
const base = 'http://127.0.0.1:8765/api/v1';
const get = async (path, options) => {
    const result = await fetch(base + path, { ...options, signal: AbortSignal.timeout(5000) });
    if (!result.ok) throw new Error(await result.text());
    return result.json();
};
const initial = await get('/state');
if (initial.audio.output !== 'browser' || initial.tuned.active_source !== 'dab') {
    throw new Error('DAB+ ve sessiz test durumu gerekli');
}
const gain = (value, agc) => get('/settings', {
    method: 'PUT', headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ rf_gain_db: value, rf_agc: agc }),
});
const ws = new WebSocket('ws://127.0.0.1:8765/ws/control');
const audio = new WebSocket('ws://127.0.0.1:8765/ws/audio');
audio.binaryType = 'arraybuffer';
const audioStats = { frames: 0, sequence_gaps: 0, max_silence_ms: 0 };
let sequence;
let silent = 0;
audio.addEventListener('message', ({ data }) => {
    const frame = new DataView(data);
    const current = frame.getUint32(8, true);
    if (sequence !== undefined && ((sequence + 1) >>> 0) !== current) audioStats.sequence_gaps++;
    sequence = current;
    audioStats.frames++;
    const hasPcm = new Uint8Array(data, 16).some((byte) => byte !== 0);
    silent = hasPcm ? 0 : silent + 20;
    audioStats.max_silence_ms = Math.max(audioStats.max_silence_ms, silent);
});
const events = [];
ws.addEventListener('message', ({ data }) => {
    const value = JSON.parse(data);
    if (['source_switched', 'tuned', 'service_following'].includes(value.type)) {
        events.push({ at: new Date().toISOString(), ...value });
    }
});
const waitFor = async (reason, timeout) => {
    const deadline = Date.now() + timeout;
    while (Date.now() < deadline) {
        const event = events.find((value) => value.payload.reason === reason);
        if (event) return event;
        await delay(100);
    }
    return null;
};
const outcome = {};
try {
    await Promise.race([
        new Promise((resolve, reject) => {
            ws.addEventListener('open', resolve, { once: true });
            ws.addEventListener('error', reject, { once: true });
        }),
        delay(3000).then(() => { if (ws.readyState !== WebSocket.OPEN) throw new Error('WS zaman aşımı'); }),
    ]);
    await gain(0, false);
    outcome.fallback = await waitFor('dab_lost', 9000);
    await gain(initial.settings.rf_gain_db, initial.settings.rf_agc);
    if (outcome.fallback) outcome.recovery = await waitFor('dab_recovered', 48000);
    outcome.end = (await get('/state')).tuned;
} finally {
    try {
        await gain(initial.settings.rf_gain_db, initial.settings.rf_agc);
    } finally {
        ws.close();
        audio.close();
        await writeFile(join(out, 'live-follow.json'), JSON.stringify({ ...outcome, audio: audioStats, events }, null, 2));
    }
}
