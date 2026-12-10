# STATUS.md – 6M
(max ~30 řádků; staré sbal do jedné řádky)

**Aktualizováno:** 10. 12. 2026

- **Milník:** M0–M4 jádro – **Úlohy 1, 2 a 3 hotové**. **Úloha 4 (M5: grid, kvantizace, delty, byte budget)**, kroky v ROADMAP:
  - **Krok 1–2:** `aoi::SpatialGrid` (1024 diváků, 16k entit: 2,4 vs 14,6 ms průchodem); v6 kvantizace 1/128 m relativně k příjemci, vlastní entita přesně, části podle velikosti (max. 32)
  - **Krok 3 (v7):** delta snapshoty proti poslednímu potvrzenému ticku (`base_tick`, `moved` = offset od báze, `removed`, nové od `origin`); bez potvrzené báze v historii plný stav. Server: historie odeslaných pohledů na session (max. 32 ticků a 4096 entit 🧪, starší než ack se zahodí). Klient: delta jen kompletní a nad kompletní bází, jinak se tick nezobrazí ani nepotvrdí (fail closed), stav max. 4096 entit. Nový fuzz target `snapshot_buffer` (CI 30 s)
  - **Měření v6 → v7** (64 klientů, down kB/s): bez ztráty 1000 m 4,0 → 3,7, 300 m 9,7 → 7,4, bod 16,1 → 12,6; proxy RTT ~120 ms, 5 %: 300 m 9,5 → 6,2, bod 15,5 → 9,9; 20 %: bod 14,7–14,9 → 11,1–13,6. Interpolace ani korekce se nezhoršily
  - **Krok 4 (bez změny protokolu):** byte budget 12 kB/s payloadu na klienta 🧪 (400 B/tick při 30 Hz). Server vybírá změny proti bázi podle priority (doba zastarání × blízkost, pod 10 m stejná váha; co čeká ≥ 1 s 🧪, jde dřív, mezi nimi nejstarší); odebrání vždy; hodnota poslaná po bázi se opakuje beze změny, dokud ji ack nedožene → klient nikdy neukáže starší stav (test s mutační kontrolou). Neposlané změny klient vidí jako „beze změny“. Metriky `deferred_changes`, `max_deferred_age`. Při acku o `L` ticků pozadu obnoví rozpočet ~budget / (L + 1) entit za tick
  - **Měření kroku 4:** 1024 hráčů (vše se hýbe, ack hned): **430 B/tick na klienta místo 4,4–4,6 kB**, tick −20–30 % proti plným (zbytek 35–50 ms = výběr AOI a třídění výhledu, ne kódování). 64 klientů: rozpočet se uplatní jen v bodě se ztrátou (5 %: 11,2 kB/s, nejhorší zastarání 15 ticků; 20 %: 12,8 kB/s, 40 ticků), jinak beze změny proti v7; interpolace a korekce jako v7
  - **Další krok:** Úloha 4, krok 5 (měření a akceptace M5)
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
- **Testy:** 152 výchozí, 220 s `--all-features`; fuzz `decode` 970k a `snapshot_buffer` 815k běhů bez pádu
- **Rozděláno:** – · **Blokátory:** –
- **Down v bodě (64 klientů, loopback):** 28,5 kB/s v5 → 16,1 v6 → **12,6 kB/s v7**
