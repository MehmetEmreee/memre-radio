import { Delete, LogIn } from 'lucide-react';
import { motion, useAnimationControls } from 'motion/react';
import { useCallback, useEffect, useState } from 'react';
import { errorText, login } from '../api/actions';
import { ApiError } from '../api/client';
import { Brand } from '../design/Brand';

const KEYS = ['1', '2', '3', '4', '5', '6', '7', '8', '9'];

export function PinLockScreen() {
  const [pin, setPin] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const controls = useAnimationControls();
  const ready = pin.length >= 4 && !busy;

  const press = useCallback((digit: string) => {
    setError(null);
    setPin((p) => (p.length < 8 ? p + digit : p));
  }, []);
  const erase = useCallback(() => setPin((p) => p.slice(0, -1)), []);

  const submit = useCallback(async () => {
    if (pin.length < 4 || busy) return;
    setBusy(true);
    try {
      await login(pin);
    } catch (e) {
      const wrong = e instanceof ApiError && (e.code === 'invalid_pin' || e.status === 401);
      setError(wrong ? 'PIN hatalı' : errorText(e));
      setPin('');
      void controls.start({ x: [0, -12, 12, -8, 8, -4, 0], transition: { duration: 0.4 } });
    } finally {
      setBusy(false);
    }
  }, [pin, busy, controls]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (/^\d$/.test(event.key)) press(event.key);
      else if (event.key === 'Backspace') erase();
      else if (event.key === 'Enter') {
        event.preventDefault();
        void submit();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [press, erase, submit]);

  const key = 'control-key grid aspect-square min-h-14 place-items-center rounded-full text-2xl font-light';

  return (
    <main className="flex h-dvh flex-col items-center justify-center gap-8 px-6 pt-[max(16px,var(--safe-top))] pb-[max(20px,var(--safe-bottom))] flat:flex-row flat:gap-12">
      <div className="flex flex-col items-center gap-6 flat:gap-4">
        <Brand large />
        <motion.div animate={controls} className="flex flex-col items-center gap-3">
          <p className="text-[length:var(--text-sm)] text-[var(--ink-secondary)]">Devam etmek için PIN girin</p>
          <div className="flex h-4 items-center gap-3" aria-label={`${pin.length} hane girildi`}>
            {Array.from({ length: Math.max(4, pin.length) }, (_, i) => (
              <span
                key={i}
                className={`size-2.5 rounded-full border transition-all duration-200 ${
                  i < pin.length
                    ? 'border-[var(--accent-bright)] bg-[var(--accent-bright)]'
                    : 'border-[var(--border-strong)] bg-transparent'
                }`}
              />
            ))}
          </div>
          <p role="alert" className="h-5 text-[length:var(--text-sm)] font-medium text-rose-400">
            {error}
          </p>
        </motion.div>
      </div>
      <div className="grid w-full max-w-[276px] grid-cols-3 gap-3.5 flat:max-w-[228px] flat:gap-2.5">
        {KEYS.map((digit) => (
          <button key={digit} type="button" className={key} onClick={() => press(digit)}>
            {digit}
          </button>
        ))}
        <button type="button" className={key} onClick={erase} disabled={!pin} aria-label="Sil">
          <Delete className="size-6" strokeWidth={1.6} />
        </button>
        <button type="button" className={key} onClick={() => press('0')}>
          0
        </button>
        <button
          type="button"
          className={`${key} ${ready ? 'control-primary' : ''}`}
          onClick={() => void submit()}
          disabled={!ready}
          aria-label="Giriş yap"
        >
          <LogIn className="size-6" strokeWidth={1.6} />
        </button>
      </div>
    </main>
  );
}
