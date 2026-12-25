import { getToken, setToken, wsUrl } from './auth';
import type { Backend, ControlEvent, Station, UnifiedStation } from './types';

export class ApiError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
  ) {
    super(message);
  }
}

const FALLBACK: Record<number, string> = {
  401: 'PIN doğrulaması gerekiyor',
  404: 'Kayıt bulunamadı',
  413: 'Dosya çok büyük',
  415: 'Desteklenmeyen dosya türü',
  429: 'Çok fazla deneme; biraz bekleyin',
};

let unauthorizedHandler: () => void = () => undefined;
export function onUnauthorized(handler: () => void): void {
  unauthorizedHandler = handler;
}

async function request<T>(method: string, path: string, body?: unknown, signal?: AbortSignal): Promise<T> {
  const headers: Record<string, string> = {};
  const token = getToken();
  if (token) headers.Authorization = `Bearer ${token}`;
  let payload: BodyInit | undefined;
  if (body instanceof FormData) payload = body;
  else if (body !== undefined) {
    headers['Content-Type'] = 'application/json';
    payload = JSON.stringify(body);
  }

  let response: Response;
  try {
    response = await fetch(`/api/v1${path}`, {
      method,
      headers,
      body: payload,
      credentials: 'same-origin',
      signal,
    });
  } catch (error) {
    if (error instanceof DOMException && error.name === 'AbortError') {
      throw new ApiError(0, 'aborted', 'İstek iptal edildi');
    }
    throw new ApiError(0, 'network', 'Sunucuya ulaşılamıyor');
  }
  const text = await response.text();
  let json: unknown;
  try {
    json = text ? JSON.parse(text) : undefined;
  } catch {
    json = undefined;
  }
  if (!response.ok) {
    const error = (json ?? {}) as { error?: string; message?: string };
    if (response.status === 401 && !path.startsWith('/auth/login')) unauthorizedHandler();
    throw new ApiError(
      response.status,
      error.error ?? 'error',
      error.message ?? FALLBACK[response.status] ?? `İstek başarısız (${response.status})`,
    );
  }
  return json as T;
}

const enc = encodeURIComponent;

export const httpBackend: Backend = {
  authStatus: () => request('GET', '/auth/status'),
  async login(pin) {
    const result = await request<{ ok: boolean; token: string }>('POST', '/auth/login', { pin });
    setToken(result.token);
  },
  async logout() {
    await request('POST', '/auth/logout');
    setToken(null);
  },
  async changePin(newPin, currentPin) {
    await request('PUT', '/auth/pin', {
      new_pin: newPin,
      ...(currentPin ? { current_pin: currentPin } : {}),
    });
  },
  health: () => request('GET', '/health'),
  state: () => request('GET', '/state'),
  reconnectHardware: (mode) =>
    request('POST', '/hardware/reconnect', mode ? { source_mode: mode } : undefined),
  async stations(band) {
    const result = await request<{ stations: Station[] }>('GET', `/stations${band ? `?band=${band}` : ''}`);
    return result.stations;
  },
  async unifiedStations() {
    const result = await request<{ stations: UnifiedStation[] }>('GET', '/stations/unified');
    return result.stations;
  },
  patchStation: (id, patch) => request('PATCH', `/stations/${enc(id)}`, patch),
  async deleteStation(id) {
    await request('DELETE', `/stations/${enc(id)}`);
  },
  uploadLogo(id, file) {
    const form = new FormData();
    form.append('file', file);
    return request('POST', `/stations/${enc(id)}/logo`, form);
  },
  deleteLogo: (id) => request('DELETE', `/stations/${enc(id)}/logo`),
  tune: (body, options) => request('POST', '/tune', body, options?.signal),
  startScan: (band, rdsPeek) =>
    request('POST', '/scan/start', { band, ...(rdsPeek === undefined ? {} : { rds_peek: rdsPeek }) }),
  async stopScan() {
    await request('POST', '/scan/stop');
  },
  putAudio: (patch) => request('PUT', '/audio', patch),
  settings: () => request('GET', '/settings'),
  putSettings: (patch) => request('PUT', '/settings', patch),

  connectControl(onEvent, onStatus) {
    let socket: WebSocket | null = null;
    let timer: number | undefined;
    let attempts = 0;
    let closed = false;

    const open = () => {
      if (closed) return;
      window.clearTimeout(timer);
      const previous = socket;
      const ws = new WebSocket(wsUrl('/ws/control'));
      socket = ws;
      if (previous && previous.readyState <= WebSocket.OPEN) previous.close();
      ws.onopen = () => {
        if (ws !== socket || closed) return;
        attempts = 0;
        onStatus(true);
      };
      ws.onmessage = (message) => {
        if (ws !== socket || closed) return;
        try {
          onEvent(JSON.parse(String(message.data)) as ControlEvent);
        } catch {
          /* bozuk ileti yok sayılır */
        }
      };
      ws.onclose = () => {
        if (ws !== socket || closed) return;
        socket = null;
        onStatus(false);
        timer = window.setTimeout(open, Math.min(5000, 500 * 2 ** attempts++));
      };
    };
    // iOS arka plandan dönünce soket ölü kalabiliyor.
    const onVisible = () => {
      if (document.visibilityState === 'visible' && (!socket || socket.readyState > WebSocket.OPEN)) {
        window.clearTimeout(timer);
        open();
      }
    };
    document.addEventListener('visibilitychange', onVisible);
    open();

    return () => {
      closed = true;
      window.clearTimeout(timer);
      document.removeEventListener('visibilitychange', onVisible);
      socket?.close();
    };
  },
};
