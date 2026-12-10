# STATUS.md – 6M
(max ~30 řádků; staré sbal do jedné řádky)

**Aktualizováno:** 10. 12. 2026

- **Milník:** M0–M3 – **Úloha 1 a 2 hotové**
- **Dříve:** dokumenty v0.4, prostředí agenta, git (GitHub ShadowCastCZs/ViMP, SHA-256), ADR-0001/0002; krok 1 = workspace, lints, CI, `sixm-proto`; krok 2 = `EntityRegistry`, session (omezená fronta, rate limit, handshake timeout, limit rozpracovaných handshaků), centrální validace, tick loop.
- **Kroky 3–4 (dříve):** protokol v2/v3, QUIC, `sixm-client`, `sixm-sim`, auth za `dev-insecure`; `Snapshot` v datagramech (48 entit/část, max 16 částí), klientský interpolační buffer (zpoždění 4 ticky 🧪 ze simulace).
- **Krok 5 (dříve):** `TrafficReport` (B/s na klienta UDP + data, RTT, ztráty), kontrola rozpočtů, řádek `METRICS`, `connect_with_retry`, profil `perf`.
- **Krok 6 (dříve):** AOI poloměr 150 m 🧪, snapshot pro každou session zvlášť, `bench_world` za `dev-insecure`.
- **Krok 7:** fuzz target `fuzz/decode` (cargo-fuzz, všechny typy zpráv, oba kanály, skládání streamu) – lokálně 120 s, ~2 mil. vstupů, bez pádu; CI job `fuzz` 60 s; testy chybných/neúplných/příliš velkých paketů pro všechny typy (`proto/tests/malformed.rs`) a test útočícího klienta přes QUIC (soused bez výpadku snapshotů); mapa testů na požadavky v `docs/security-tests.md`
- **Testy:** 105 výchozí, 154 s `--all-features`
- **Rozděláno:** –
- **Blokátory:** –
- **Spike transportu (ADR-0001):** `sixm-sim proxy` (ztráta, zpoždění, jitter) + měření na klientovi; QUIC potvrzen: doručení 99/95/80 % při ztrátě 1/5/20 %, interpolace 4 ticky ≤ 0,04 % zastavení do 5 %, režie ~20–40 B/datagram, paměť stabilní 13 MB; při 20 % ztrátě 1–3 z 64 nedokončí handshake do 5 s. Podrobně v ADR-0001 › Výsledek spiku
- **Úloha 2, krok 1 (ack snapshotů):** protokol v4 `SnapshotAck` (datagram, `last_tick` + 32bitová historie, max 15 B); server přijme jen ack na tick, který session poslal, vlastní rate limit 40/s; přeházené a opakované acky neškodí; klientský `SnapshotBuffer::ack()`, `send_ack`; metriky `ack_lag` a `datagram_drops`. Živě 64 klientů: ack lag 1 tick (loopback), 4–7 ticků při RTT ~110 ms; upload +0,35 kB/s. **Nalezeno a opraveno:** při 5 % ztrátě server odpojoval platné klienty (dávky acků po zotavení QUIC přes obecný rate limit) → datagramy nad limitem se jen zahazují
- **Úloha 2, krok 2 (rozhraní `Transport`):** server `ServerTransport` (`poll`/`send`/`close`, bez blokování, omezené fronty), tick vlákno generické v `runner::TickThread`, QUIC jako `QuicServerTransport`; paměťový transport a 4 testy celého tick vlákna bez QUIC; klient `ClientTransport` + `ClientSession<T>` (+ 4 testy se skriptovaným transportem). Výkon beze změny (64 klientů: tick p99 120 µs, down 3,8 kB/s, up 1,4 kB/s)
- **Úloha 2, krok 3 (reconnect a timeout, brána M2):** klient opakuje i handshake, který vypršel nebo se přerušil (`ClientError::is_transient`, `RetryPolicy`: 8 pokusů, 50 ms → max 2 s + jitter); auth, verze a plný server jsou konečné. Testy: reconnect = nová session a stará entita zmizí (paměťový transport), klient se ztracenou sítí bez QUIC close zmizí po idle timeoutu a připojí se znovu, retry po timeoutu přes přerušitelný relay. Proxy 20 % ztráta, RTT ~100 ms, 64 klientů, 3 běhy: připojeno 64/64/63 (dřív 61–63), 12–15 klientů opakovalo (7–12× Overloaded, 1–5× timeout), handshake p50 1,5 s, p99 7,6–10,9 s. Jediné selhání = `ServerFull`: opuštěný pokus drží slot do idle timeoutu (viz TODO)
- **Úloha 2, krok 4 (model hrozeb v1):** `SECURITY.md` §1 podle skutečného jádra: aktiva, 4 vrstvy hranice důvěry s limity, aktéři, 16 hrozeb s ochranou v kódu a zbytkovým rizikem (odkazy do TODO), předpoklady. Nové zjištění: plná společná fronta do ticku může odpojit poctivého klienta (H4, TODO)
- **Oprava H4 (bezpečnost):** hluční klienti mohli zaplnit společnou frontu do ticku a odpojit poctivého klienta při handshaku (regresní test to před opravou potvrdil). Teď má každé spojení kvótu 32 rámců (semafor), součet kvót se do fronty vejde (`NetLimits::validate` při startu); nad kvótou se datagramy zahodí a stream čeká. Výkon beze změny (64 klientů: tick p99 96 µs, down 3,8 kB/s, up 1,4 kB/s)
- **Úloha 2, krok 5 (konfigurační soubor):** `SIXM_CONFIG` = plochá podmnožina TOML, vlastní parser bez závislosti (max. 16 KiB, neznámý/opakovaný klíč, tajemství v souboru a chybná syntaxe = chyba s číslem řádku, bez opakování obsahu); výchozí hodnoty < soubor < env, stejná validace (loopback); relativní cesty od složky souboru; vzor `config/server.example.toml` (test ověřuje, že odpovídá výchozím hodnotám)
- **Úloha 2 hotová.** **Zvolena Úloha 3 (M4: vstupy, predikce, reconciliation)**, kroky v ROADMAP. **Krok 1 hotový:** crate `sixm-movement` (`MoveInput` jen přes validující konstruktor, `MoveParams` od serveru, `step` bez panic i při chybných parametrech), 8 testů vč. zlatého testu bitové shody (debug = release na Windows; Linux ověří CI). **Další krok:** Úloha 3, krok 2 (`PlayerInput`, protokol v5)
- **Benchmark AOI (profil `perf`, loopback, 64 klientů, poloměr 150 m, entity se pohybují):**
  | Rozmístění | tick p95 / p99 | down UDP na klienta průměr / max | z toho data |
  |---|---|---|---|
  | čtverec 1000 m | 116 / 132 µs | 3,4 / 5,6 kB/s | 2,2 kB/s |
  | čtverec 300 m | 166 / 206 µs | 14,2 / 21,3 kB/s | 13,0 kB/s |
  | všichni v jednom bodě (nejhorší) | 146 / 200 µs | **28,5 / 28,5 kB/s ⚠** | 27,2 kB/s |
  32 klientů na 1000 m: 2,6 / 3,9 kB/s. Tick roste (kódování pro každou session zvlášť), pořád ~1 % rozpočtu. Nejhorší případ nad 20 kB/s vyřeší až delty a kvantizace (M5).
