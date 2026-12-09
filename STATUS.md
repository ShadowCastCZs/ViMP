# STATUS.md – 6M
(max ~30 řádků; staré sbal do jedné řádky)

**Aktualizováno:** 9. 12. 2026

- **Milník:** M0–M3 – **Úloha 1 hotová** (kroky 0–7)
- **Dříve:** dokumenty v0.4, prostředí agenta, git (GitHub ShadowCastCZs/ViMP, SHA-256), ADR-0001/0002; krok 1 = workspace, lints, CI, `sixm-proto`; krok 2 = `EntityRegistry`, session (omezená fronta, rate limit, handshake timeout, limit rozpracovaných handshaků), centrální validace, tick loop.
- **Kroky 3–4 (dříve):** protokol v2/v3, QUIC, `sixm-client`, `sixm-sim`, auth za `dev-insecure`; `Snapshot` v datagramech (48 entit/část, max 16 částí), klientský interpolační buffer (zpoždění 4 ticky 🧪 ze simulace).
- **Krok 5 (dříve):** `TrafficReport` (B/s na klienta UDP + data, RTT, ztráty), kontrola rozpočtů, řádek `METRICS`, `connect_with_retry`, profil `perf`.
- **Krok 6 (dříve):** AOI poloměr 150 m 🧪, snapshot pro každou session zvlášť, `bench_world` za `dev-insecure`.
- **Krok 7:** fuzz target `fuzz/decode` (cargo-fuzz, všechny typy zpráv, oba kanály, skládání streamu) – lokálně 120 s, ~2 mil. vstupů, bez pádu; CI job `fuzz` 60 s; testy chybných/neúplných/příliš velkých paketů pro všechny typy (`proto/tests/malformed.rs`) a test útočícího klienta přes QUIC (soused bez výpadku snapshotů); mapa testů na požadavky v `docs/security-tests.md`
- **Testy:** 114 s `--all-features`
- **Rozděláno:** –
- **Blokátory:** –
- **Další krok:** spike transportu (ADR-0001 › Ověření), pak další úloha z ROADMAP (M1–M3 zbytek / P1 bezpečnost)
- **Benchmark AOI (profil `perf`, loopback, 64 klientů, poloměr 150 m, entity se pohybují):**
  | Rozmístění | tick p95 / p99 | down UDP na klienta průměr / max | z toho data |
  |---|---|---|---|
  | čtverec 1000 m | 116 / 132 µs | 3,4 / 5,6 kB/s | 2,2 kB/s |
  | čtverec 300 m | 166 / 206 µs | 14,2 / 21,3 kB/s | 13,0 kB/s |
  | všichni v jednom bodě (nejhorší) | 146 / 200 µs | **28,5 / 28,5 kB/s ⚠** | 27,2 kB/s |
  32 klientů na 1000 m: 2,6 / 3,9 kB/s. Tick roste (kódování pro každou session zvlášť), pořád ~1 % rozpočtu. Nejhorší případ nad 20 kB/s vyřeší až delty a kvantizace (M5).
