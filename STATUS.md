# STATUS.md – 6M
(max ~30 řádků; staré sbal do jedné řádky)

**Aktualizováno:** 10. 12. 2026

- **Milník:** M0–M4 jádro – **Úlohy 1, 2 a 3 hotové**. **Zvolena Úloha 4 (M5: grid, kvantizace, delty, byte budget)**, kroky v ROADMAP. **Krok 1 hotový:** `aoi::SpatialGrid` + `select_visible` (test shody s průchodem všemi entitami vč. přeplnění a hranic buněk). Výběr AOI pro 1024 diváků: 1k entit 0,6 vs 1,0 ms, 4k 1,1 vs 3,8 ms, 16k 2,4 vs 14,6 ms (grid vs průchod). Tick s 1024 hráči: 1000 m p99 3,0 ms (dřív 4,6), bod 17 ms (dřív 14,8; dominuje kódování, řeší kroky 3–4). Opravena skrytá chyba: při > 768 entitách ve stejné vzdálenosti mohl ořez vyhodit vlastní entitu. **Krok 2 hotový (protokol v6):** ostatní entity kvantované (1/128 m, offset od příjemce, varinty), vlastní entita přesně; části balené podle velikosti (max. 32); klientská maska částí rozšířena na 32 bitů (dřív by části 16+ nikdy nebyly kompletní). Živě 64 klientů down: bod **16,1 kB/s** (dřív 28,5 ⚠ → v rozpočtu), 300 m 9,7 (14,2), 1000 m 4,0 (4,4); predikce 0 korekcí, interpolace při 5 % ztrátě 0,01 % zastavení. Cena: tick s 1024 hráči v hustém rozmístění 20–22 ms (dřív 12–15; kódování varintů ~2× dražší) → řeší byte budget. **Další krok:** Úloha 4, krok 3 (delta snapshoty, protokol v7)
- **Úloha 1 (2026-12-09):** workspace, lints, CI (fmt, clippy, test, deny, audit, fuzz), `sixm-proto` (bounded postcard), tick loop, session a centrální validace, QUIC (`quinn`, TLS 1.3, retry token, bez 0-RTT), `sixm-client`, `sixm-sim`, snapshoty v datagramech, interpolace (4 ticky 🧪), metriky (`METRICS`), AOI 150 m 🧪, `bench_world`, fuzz `decode`, mapa testů `docs/security-tests.md`. Spike transportu: QUIC potvrzen (ADR-0001)
- **Úloha 2 (2026-12-10):** `SnapshotAck` (v4), `Transport` traity (server i klient, paměťový transport), reconnect + retry handshaku po timeoutu (`RetryPolicy`), model hrozeb v1 (`SECURITY.md` §1, H1–H16), oprava H4 (kvóta spojení ve frontě do ticku), konfigurační soubor `SIXM_CONFIG`
- **Úloha 3 (M4, 2026-12-10):**
  - `sixm-movement`: sdílená deterministická funkce `step` (jen správně zaokrouhlované `f32` operace), zlatý test bitové shody Windows = Linux
  - protokol v5: `PlayerInput` (datagram, 1–4 vstupy s redundancí, max. 18 B) a `Snapshot.last_processed_input`; rate limit podle typového bajtu před parsováním (ack i vstup vlastní rozpočet), staré vstupy bez trestu, skok sekvence > 256 = porušení
  - server: nejvýš jeden vstup na hráče za tick (fronta 8, rychlejší posílání nezrychlí), chybějící vstup = stání; skóre porušení klesá o 1 / 10 s
  - klient: `predict::Predictor` (okamžitá predikce, historie 128, přehrání od serverové pozice, vyhlazení 0,7/tick, skok ≥ 2 m); `sixm-sim clients` řídí hráče přes predikci a hlásí korekce
- **Akceptace M4 (64 klientů, profil `perf`, 20 s, `SIXM_BENCH_AREA=1000`):**
  | Síť | korekce / reconcile | velikost p50 / p99 / max | skoky | upload na klienta | tick p99 |
  |---|---|---|---|---|---|
  | loopback | 0 / 29 936 | – | 0 | 2,6 kB/s | 109 µs |
  | proxy RTT ~120 ms, 0 % | 0 / 42 313 | – | 0 | 2,7 kB/s | 254 µs |
  | proxy, 5 % ztráta | 0 / 40 728 | – | 0 | 2,6 kB/s | 132 µs |
  | proxy, 20 % ztráta (2 běhy) | 0,07–0,10 % | 0,15 / 0,45 / 0,45 m | 0 | 2,1 kB/s | 148 µs |
  Hypotéza ROADMAP splněna (bez ztráty 0 korekcí, při 5 % p99 ≤ 0,5 m – dokonce 0 korekcí). Korekce při 20 % = vstup ztracený za hranicí redundance (4+ datagramy po sobě); všechny se vyhladily bez skoku. Upload v rozpočtu 5 kB/s. Nepotvrzených vstupů na konci max. 7–9 (≈ RTT).
- **Testy:** 134 výchozí, 199 s `--all-features`
- **Rozděláno:** – · **Blokátory:** –
- **Benchmark AOI (loopback, 64 klientů, 150 m):** čtverec 1000 m: tick p99 132 µs, down 3,4 kB/s; 300 m: 14,2 kB/s; všichni v jednom bodě: 28,5 kB/s v5 → **16,1 kB/s v6**
