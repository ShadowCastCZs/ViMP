# STATUS.md – 6M
(max ~30 řádků; staré sbal do jedné řádky)

**Aktualizováno:** 9. 12. 2026

- **Milník:** M0–M3 (Úloha 1, kroky 1–5 hotové)
- **Dříve:** dokumenty v0.4, prostředí agenta, git (GitHub ShadowCastCZs/ViMP, SHA-256), ADR-0001/0002; krok 1 = workspace, lints, CI, `sixm-proto`; krok 2 = `EntityRegistry`, session (omezená fronta, rate limit, handshake timeout, limit rozpracovaných handshaků), centrální validace, tick loop.
- **Kroky 3–4 (dříve):** protokol v2/v3, QUIC, `sixm-client`, `sixm-sim`, auth za `dev-insecure`; `Snapshot` v datagramech (48 entit/část, max 16 částí), klientský interpolační buffer (zpoždění 4 ticky 🧪 ze simulace).
- **Krok 5:** `metrics::TrafficReport` (B/s na klienta: UDP ze statistik QUIC + užitečná data, RTT, ztráty; průměr/p95/max) a kontrola rozpočtů (`TrafficBudget`, varování v logu); `RunningServer::metrics()`; server na konci vypíše řádek `METRICS key=value`; klient `connect_with_retry` (backoff po `Overloaded`); profil `perf` pro benchmarky s test tokenem
- **Testy:** 101 s `--all-features` (12 end-to-end přes QUIC)
- **Rozděláno:** –
- **Blokátory:** –
- **Další krok:** Úloha 1, krok 6 (AOI poloměr) – sníží B/s při 64 klientech pod rozpočet; spike transportu
- **Benchmark (profil `perf`, loopback, entity stojí, 15 s pod zátěží):**
  | Klienti | tick p95 / p99 / max | down UDP na klienta (průměr) | z toho data | up UDP | RTT p95 | ztráty |
  |---|---|---|---|---|---|---|
  | 2 | 17 / 32 / 82 µs | 2,2 kB/s | 1,0 kB/s | 1,0 kB/s | 5,4 ms | 0 |
  | 10 | 27 / 30 / 59 µs | 5,6 kB/s | 4,4 kB/s | 1,0 kB/s | 6,9 ms | 0 |
  | 32 | 35 / 40 / 50 µs | 14,8 kB/s | 13,6 kB/s | 1,0 kB/s | 7,3 ms | 0 |
  | 64 | 62 / 84 / 195 µs | **28,5 kB/s ⚠ > 20 kB/s** | 27,2 kB/s | 1,1 kB/s | 6,4 ms | 0 |
  Tick hluboko pod rozpočtem (16 ms). Down při 64 klientech překračuje typický rozpočet (plný stav všech entit, bez AOI a delt), špičku 50 kB/s ne.
