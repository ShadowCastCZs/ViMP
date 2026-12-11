# TODO.md – 6M
(max ~30 řádků; hotové smaž nebo sbal)

## Teď (Úloha 5 = herní klient, kroky v ROADMAP)
- [ ] Úloha 5 mimo rozsah, později: vozidla (synchronizace aut), vstup (`IS_CONTROL_PRESSED`), vzhled postav, zbraně a poškození
- [ ] Loutky z vlastních postav (krok 4): vytvořit při příchodu hráče (model podle hráče), smazat při odchodu (`DELETE_ENTITY` neověřen), převzetí jako záloha; jiný build hry = převzetí
- [ ] Loutky při rychlém pohybu 3–4 teleporty/s (chyba > 3 m) – volnější práh při běhu, cíl dál dopředu, nebo rychlost úlohy; cíl akceptace p99 < 1 m při chůzi (krok 5)
- [ ] Korekce vlastní postavy vrací až po ~1 s (30 ticků) – ověřit, zda kratší neruší hru (krok 5)
- [ ] Pohyb klientem: první stav po připojení umístí postavu volně (spawn určí server v M8); příznak „ve vozidle“ (vyšší limit) server neověří; pohyb pod limity (speedhack, zdi) nepoznáme → statistika M7/M8
- [ ] Opuštěný pokus o handshake (klient to vzdal, jeho close se ztratil) drží slot do idle timeoutu (10 s) → u plného serveru `ServerFull`. Řešení: převzetí session podle identity hráče (až bude identita) nebo kratší timeout pro neaktivní spojení
- [ ] `f32` daleko od počátku: při 1 000 km je krok `f32` 6 cm (pohyb za tick 17 cm) → souřadnice relativně k buňce gridu (až podle velikosti mapy hry, S1)
- [ ] Hodiny klienta a serveru: klient tikající rychleji než server přeplní frontu vstupů (8) a ztratí vstupy → korekce. Na jednom stroji se neprojevilo; řešit odhadem serverového ticku / jemným zrychlením klienta (M7, skutečná síť)
- [ ] Vyhlazení korekce (0,7/tick, skok ≥ 2 m) a redundance 4 vstupů jsou 🧪 – ověřit vizuálně v klientovi hry a při burst ztrátách (M7)
- [ ] M7: zátěžový test přes skutečnou síť (úzké hrdlo, burst ztráty, Linux server) – co spike neověřil
- [ ] M7: 1024 hráčů v jednom davu = tick 35–50 ms (> 16 ms) – dominuje výběr AOI a třídění/rozdíl výhledu (768 na hráče) → menší výhled v davu, výběr jednou za několik ticků, nebo paralelizace
- [ ] Tick na hráče 2–4× dražší než v5 (64 klientů: p99 až 0,9 ms) – méně alokací na session (části, rámce, pohledy), levnější priorita (bez `sqrt`), menší `Candidate`; změřit profilerem
- [ ] Delta + budget 🧪: historie 32 ticků / 4096 entit na session (při 768 viditelných 5 ticků → RTT > 166 ms = plné snapshoty); rozpočet 12 kB/s a zastarání 1 s ověřit v M7. Klient bez acků dostane jen první várku entit (opakování spotřebuje rozpočet) – záměrné, ack je povinný. Při 20 % ztrátě v bodě zastavení interpolace ~19 % (v5 94 %) – ověřit na skutečné síti (M7)
- [ ] Profil `perf` + `dev-insecure` není release, ale binárka s test tokenem nesmí na veřejný server (SECURITY §3)
- [ ] Rate limit nových spojení podle IP a ochrana proti opakovanému handshaku (SECURITY §8, P1); lifecycle události v ticku bez stropu; `connect` počítá handshaky v O(n) → čítač
- [ ] Regresní test timeoutu zápisu (klient nečte stream) – snapshoty jdou datagramy, stream nese jen `Welcome`/`Disconnect`, zatím nejde vyvolat
- [ ] Rozhodnout crypto backend `ring` vs. `aws-lc-rs` (ROADMAP › Rozhodnutí)
- [ ] Omezit logování odmítnutých zpráv (SECURITY §13, P1) – zatím `debug` na každou, `warn` jen při odpojení

## Dev zkratky k odstranění (SECURITY §3)
| Zkratka | Odstraní milník |
|---|---|
| Test token místo autentizace (`dev-insecure`, `auth::AuthPolicy::DevToken`, env `SIXM_DEV_TOKEN`) | M8 |
| Benchmarkový svět (`dev-insecure`, `bench_world`, env `SIXM_BENCH_AREA`) – server hýbe entitami | M7 (nahradí zátěžové testy se skutečnými vstupy) |

Každá zkratka za `dev-insecure` se sem zapíše hned při vzniku s odkazem na milník, který ji odstraní.

## Později
- [ ] Poskytovatel identity (před M8)
- [ ] Revize 🧪 čísel v `ARCHITECTURE.md` (po M7)
