#!/usr/bin/env python3
"""Rust derlemesine benzer ağır yük: sürekli yeni doğan, işlemci ve bellek kullanan kısa süreçler.

  yuk_uret.py <saniye> [süreç]     (en çok 40 sn; süre bitince ya da kesilince hepsini kapatır)
Süreçler normal öncelikte çalışır, çünkü `cargo build` de öyle çalışır. Yeni süreç, uzun süredir
hesap yapan sürece göre daha yüksek öncelikle başlar; derlemenin sesi asıl zorlayan yanı budur.
"""
import os, signal, sys, time


def burn(until):
    end = min(until, time.monotonic() + 0.4)
    block = bytearray(16 << 20)  # rustc gibi bellek de gezer
    while time.monotonic() < end:
        sum(i * i for i in range(20_000))
        block[::4096] = bytes(len(block[::4096]))


if __name__ == "__main__":
    until = time.monotonic() + min(float(sys.argv[1]), 40)
    count = int(sys.argv[2]) if len(sys.argv) > 2 else os.cpu_count() * 2
    children = set()

    def stop(*_):
        for pid in children:
            os.kill(pid, signal.SIGKILL)
        os._exit(0)

    signal.signal(signal.SIGTERM, stop)
    signal.signal(signal.SIGINT, stop)
    while time.monotonic() < until or children:
        while len(children) < count and time.monotonic() < until:
            pid = os.fork()
            if pid == 0:
                signal.signal(signal.SIGTERM, signal.SIG_DFL)
                burn(until)
                os._exit(0)
            children.add(pid)
        children.discard(os.wait()[0])
