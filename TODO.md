# TODO.md – 6M
(max ~30 řádků; hotové smaž nebo sbal)

## Teď (Úloha 4 = M5, kroky v ROADMAP)
- [ ] Opuštěný pokus o handshake (klient to vzdal, jeho close se ztratil) drží slot do idle timeoutu (10 s) → u plného serveru `ServerFull`. Řešení: převzetí session podle identity hráče (až bude identita) nebo kratší timeout pro neaktivní spojení
- [ ] `f32` daleko od počátku: při 1 000 km je krok `f32` 6 cm (pohyb za tick 17 cm) → souřadnice relativně k buňce s gridem (M5)
- [ ] Hodiny klienta a serveru: klient tikající rychleji než server přeplní frontu vstupů (8) a ztratí vstupy → korekce. Na jednom stroji se neprojevilo; řešit odhadem serverového ticku / jemným zrychlením klienta (M7, skutečná síť)
- [ ] Vyhlazení korekce (0,7/tick, skok ≥ 2 m) a redundance 4 vstupů jsou 🧪 – ověřit vizuálně v klientovi hry a při burst ztrátách (M7)
- [ ] M7: zátěžový test přes skutečnou síť (úzké hrdlo, burst ztráty, Linux server) – co spike neověřil
- [ ] Úloha 4, krok 4 (byte budget): 1024 hráčů v hustém rozmístění = tick 30+ ms (> 16 ms cíl p99): kódování pro každou session zvlášť (varinty ~18 ns/entita) a delta (třídění + rozdíl 768 entit, +4 ms) → omezit entity na tick, případně vlastní enkodér
- [ ] Delta: rozpočet historie 32 ticků / 4096 entit na session 🧪 – při 768 viditelných zbude 5 ticků (RTT > 166 ms = plné snapshoty); ověřit v M7. Při 20 % ztrátě v bodě zastavení interpolace 21–25 % (vícečásťové ticky) → byte budget
- [ ] Profil `perf` + `dev-insecure` není release, ale binárka s test tokenem nesmí na veřejný server (SECURITY §3)
- [ ] Rate limit nových spojení podle IP a ochrana proti opakovanému handshaku (SECURITY §8, P1); lifecycle události se v ticku zpracují bez stropu
- [ ] Regresní test timeoutu zápisu (klient nečte stream) – snapshoty jdou datagramy, stream nese jen `Welcome`/`Disconnect`, zatím nejde vyvolat
- [ ] Rozhodnout crypto backend `ring` vs. `aws-lc-rs` (ROADMAP › Rozhodnutí)
- [ ] Omezit logování odmítnutých zpráv (SECURITY §13, P1) – zatím `debug` na každou, `warn` jen při odpojení
- [ ] `connect` počítá rozpracované handshaky průchodem všech session (O(n), n ≤ max_clients) – při růstu limitu držet čítač
- [ ] Ověřit v Claude Code: názvy modelů, `model:` a `allowed-tools` ve skillech, syntaxe hooků

## Dev zkratky k odstranění (SECURITY §3)
| Zkratka | Odstraní milník |
|---|---|
| Test token místo autentizace (`dev-insecure`, `auth::AuthPolicy::DevToken`, env `SIXM_DEV_TOKEN`) | M8 |
| Benchmarkový svět (`dev-insecure`, `bench_world`, env `SIXM_BENCH_AREA`) – server hýbe entitami | M7 (nahradí zátěžové testy se skutečnými vstupy) |

Každá zkratka za `dev-insecure` se sem zapíše hned při vzniku s odkazem na milník, který ji odstraní.

## Později
- [ ] S1 spike game adapteru (po M2)
- [ ] Poskytovatel identity (před M8)
- [ ] Revize 🧪 čísel v `ARCHITECTURE.md` (po M7)
