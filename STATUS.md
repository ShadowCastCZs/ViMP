# STATUS.md – 6M
(max ~30 řádků; staré sbal do jedné řádky)

**Aktualizováno:** 9. 12. 2026

- **Milník:** M0–M2 (Úloha 1, kroky 1–3 hotové)
- **Dříve:** dokumenty v0.4, prostředí agenta, git (GitHub ShadowCastCZs/ViMP, SHA-256), ADR-0001/0002; krok 1 = workspace, lints, CI, `sixm-proto`; krok 2 = `EntityRegistry`, session (omezená fronta, rate limit, handshake timeout, limit rozpracovaných handshaků), centrální validace, tick loop.
- **Krok 3 (dříve):** protokol v2 (`Welcome`, `Disconnect`, token), QUIC transport, `sixm-client`, `sixm-sim`, auth za `dev-insecure`.
- **Krok 4:**
  - protokol v3: `Snapshot` (datagram, max 48 entit na část, max 16 částí = 768 entit/tick; pozice musí být konečná a v ±1 000 km)
  - server: každý tick plný snapshot všem aktivním session; přetečení 768 entit se počítá (`snapshot_truncations`); plná výstupní fronta zahodí datagram, ne session
  - klient: `interp` – omezený buffer seřazený podle ticku, slučování částí, odhad serverového času, interpolace bez extrapolace
- **Testy:** 97 s `--all-features` (11 end-to-end přes QUIC, z toho 2 na snapshoty; simulace 20 % ztrát + 50 ms jitter)
- **Interpolace (simulace, 30 Hz):** zpoždění 2/3/4/5 ticků → držení pozice 10,4 / 2,2 / 0,5 / 0,1 % snímků; zvoleno **4 ticky (≈133 ms)** 🧪, ARCHITECTURE předpokládala 2
- **Rozděláno:** –
- **Blokátory:** –
- **Další krok:** Úloha 1, krok 5 (metriky); spike transportu ověří zpoždění interpolace na skutečné síti
- **Poslední naměřené hodnoty (debug, loopback, `sixm-sim`):** snapshot payload na klienta 2 kl. 1,0 kB/s, 10 kl. 4,5 kB/s, 16 kl. 7,4 kB/s (bez režie QUIC/UDP); 30 snapshotů/s; tick p95 87 µs / p99 122 µs / max 173 µs při 16 session, 0 přetečení. 32 současně → 16 `Overloaded` (limit rozpracovaných handshaků)
