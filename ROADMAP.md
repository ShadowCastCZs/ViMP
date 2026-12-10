# ROADMAP.md – 6M

**Verze:** 0.4 · **Datum:** 9. 12. 2026
Jedno pořadí pro jádro i bezpečnost. Každý milník má výstup, **bezpečnostní bránu** a akceptaci. Milník je hotový, až splní všechno.

## Pořadí

### M0 – Základ a bezpečnostní základna
- Rust workspace, config, logging, tracing, metriky, CI (fmt, clippy, test, `cargo deny`, `cargo audit`).
- Model hrozeb v1 (`SECURITY.md` §1 upřesnit), politika prototypu.
- **ADR-001 Transport:** krátký spike (latence, B/s, ztráty) a rozhodnutí. Za rozhraním `Transport`.
- `sixm-proto`: rámování zpráv, maximální velikosti, bounded dekódování, verze protokolu.
- **Prostředí agenta (`TOOLING.md`):** `CLAUDE.md` s `@AGENTS.md`, `.claude/settings.json` (deny pravidla + hook `cargo fmt`), skills `milestone-task` a `adr`.
- **Brána:** žádný panic na cizím vstupu, server výchozně jen na loopbacku, ADR zapsáno, prostředí agenta nastaveno.

### M1 – Tick loop, entity, session
- Tick loop (konfigurovatelný rate), entity registry s `index + generation`, jednoduchý world state.
- Session objekt, omezené vstupní fronty per klient, centrální validační vrstva (zatím pár zpráv).
- **Brána:** fronty omezené a otestované, neznámá zpráva se odmítne.
- **Akceptace:** tick time (průměr, p95, p99) a dodržení rozpočtu se měří.

### M2 – Transport a handshake
- Verzovaný handshake mezi dvěma testovacími klienty. Autentizace jen testovacím tokenem za `dev-insecure`.
- Pořadí zpráv, replay ochrana, limity spojení, idle timeouty.
- **Brána:** fuzz dekodéru běží v CI; testy malformovaných, neúplných a obřích paketů; reconnect a timeout.

### M3 – Snapshot replikace a interpolace
- Snapshot zprávy, klientský interpolation buffer, ack snapshotů.
- **Akceptace:** vzdálené entity se zobrazují plynule při ztrátě a jitteru (simulované).

### S1 – Spike: game adapter (paralelně, časově omezený)
- Zjistit, co lze u LarpCity/Darner číst, řídit a ověřit. Výstup: tabulka schopností `supported` / `experimental` / `unavailable`.
- **Rozhodnutí po spiku:** pokud server nemůže vlastnit klíčový stav, upravit architekturu **teď**, ne po M7.

### M4 – Prediction a reconciliation
- Vstupy s `input_seq`, predikce lokálního pohybu, reconciliation, vyhlazení korekcí.
- Serverová validace pohybu (preferovaně simulace z inputu).
- **Akceptace:** lokální pohyb reaguje okamžitě, korekce neškubou.

### M5 – AOI a delta snapshoty
- Spatial grid, byte budget na klienta, prioritní replikace, delty proti ack, kvantizace.
- **Akceptace:** klient dostává jen relevantní entity a jen změny; B/s na klienta v rozpočtu.

### M6 – NPC jako server-owned entity
- Několik stavů, adaptivní frekvence podle vzdálenosti a aktivity.
- **Akceptace:** CPU/tick roste přijatelně s počtem NPC.

### M7 – Zátěž a odolnost
- `sixm-sim`: 2/10/32/64 simulovaných klientů, simulace ztrát, jitteru, přetížení, soak test.
- **Brána:** p99 tick time a B/s v rozpočtu, přetížení neshodí server, benchmarky v CI nebo reprodukovatelně spustitelné.
- **Po M7 revidovat všechna 🧪 čísla v `ARCHITECTURE.md`.**

### M8 – Autentizace, role, perzistence, lag compensation
- Reálná autentizace a session tokeny (poskytovatel identity dle rozhodnutí), role na serveru, odstranění `dev-insecure`.
- Perzistence, atomické transakce, idempotence. Bezpečnostní logování a skórování chování.
- Lag compensation (okno max. 250 ms 🧪) před jakýmkoli combatem.
- **Brána P1:** všechny P1 položky v `SECURITY.md` hotové a otestované → možný veřejný test.

### M9 – Až potom
Herní adaptér (dle S1), resources a sandbox (P2), admin panel (RBAC, MFA, audit log), podepsané aktualizace, server directory, experiment s vozidly. **Nezačínat před stabilním jádrem a splněnými P1.**

## Skills, subagenti a model podle milníku (detail v `TOOLING.md`)
| Milník | Zavést | Model |
|---|---|---|
| M0 | `CLAUDE.md`, `settings.json`, skills `milestone-task`, `adr` | rutina nižší; **ADR-001 a protokol nejsilnější** |
| M1 | skills `new-message`, `security-review`, `bench-report`; subagenti `security-reviewer`, `log-summarizer` | implementace střední; **security review nejsilnější**; shrnutí výstupů nižší |
| M2 | skill `fuzz-run` | střední |
| S1 | skill `adapter-spike` | střední |
| M3–M7 | stávající sada, bez nových skills | implementace střední, benchmarky a shrnutí nižší, **změny protokolu a optimalizace úzkých míst nejsilnější** |
| M8 | beze změny | **lag compensation, autentizace a transakce nejsilnější** |
| M9 | `sandbox-review`, `admin-rbac-check` | **nejsilnější** |

**Pravidlo výběru modelu:** na lehké a mechanické věci (formátování, drobné opravy, boilerplate, shrnutí výstupů a logů, STATUS/TODO, prohledávání) stačí **nižší model**. Přejít výš, až při dvou neúspěších nebo u bezpečnosti, protokolu a architektury.

## Akceptační testy
| Oblast | Ověření |
|---|---|
| Tick time | průměr, p95, p99, dodržení rozpočtu |
| Síť | B/s na klienta, velikost paketů, jitter, packet loss |
| Replikace | klient dostává jen relevantní entity a delty |
| Predikce | okamžitá odezva, korekce neškubou |
| Odolnost | reconnect, timeout, neplatné zprávy, přetížení |
| Škálování | benchmarky 2/10/32/64 klientů |
| Bezpečnost | fuzz dekodéru, malformované/obří pakety, replay, rate limity, oprávnění (od M2, plně do M8) |

## 🎯 Aktuální úloha pro agenta: Úloha 4 (M5 – grid, kvantizace, delty, byte budget) – ✅ hotová, M5 přijat 2026-12-10 (akceptace ve `STATUS.md`); další úlohu vybrat
**Hotovo:** Úloha 1 (tenký řez M0–M3), Úloha 2 (brány M0–M3), Úloha 3 (M4: vstupy, predikce, reconciliation; akceptace ve `STATUS.md`).

Cíl: provoz na klienta v rozpočtu i v nejhorším případě (dnes 64 klientů v jednom bodě = **28,5 kB/s** > 20 kB/s) a AOI bez průchodu všemi entitami pro každého klienta. Každý krok měří B/s a tick time před a po.
1. ✅ **Spatial grid pro AOI:** rovnoměrná mřížka (velikost buňky odvozená od poloměru AOI), entity v buňkách aktualizované při pohybu, dotaz jen přes sousední buňky; výsledek shodný s dnešním průchodem (test proti hrubé síle), benchmark tick time pro 64 a ~2000 entit.
2. ✅ **Kvantizace pozic (protokol v6):** pozice na drátě jako buňka + offset v pevné řádové čárce (cílová přesnost ≤ 1 cm 🧪) místo 3 × `f32`; limity a validace rozsahů, negativní testy, fuzz (skill `new-message`). Změna protokolu → nejsilnější model.
3. ✅ **Delta snapshoty proti ack (protokol v7):** server drží pro každou session omezenou historii odeslaných stavů; posílá jen změněné, nové a zaniklé entity proti poslednímu potvrzenému ticku, bez potvrzení plný stav. Klient skládá stav z báze; neznámá báze = plný stav. Paměť na session omezená, žádná alokace podle hodnot od klienta (ack je jen výběr z historie serveru).
4. ✅ **Byte budget a prioritní replikace:** rozpočet bajtů na klienta a tick; priorita podle vzdálenosti a doby od poslední aktualizace, vlastní entita vždy; omezená doba, po kterou entita v AOI zůstane bez aktualizace.
5. ✅ **Měření a akceptace (`sixm-sim`):** rozmístění 1000 m / 300 m / jeden bod, 64 klientů, ztráta 0/5/20 %: down B/s na klienta, tick p99, interpolační zastavení, korekce predikce (nesmí se zhoršit). Hypotéza 🧪: nejhorší případ ≤ 20 kB/s průměr a ≤ 50 kB/s špička, tick p99 se nezhorší o víc než 2×, predikce dál 0 korekcí bez ztráty.

Mimo rozsah: různé frekvence podle typu entity (až s NPC a vozidly v M6), zákryt (occlusion), kolize. Stále **žádný** launcher, scripting runtime, NPC AI, admin panel ani herní hooky. Hotovo = splněno Definition of done z `AGENTS.md`.

## Rozhodnutí
| Téma | Stav |
|---|---|
| ADR-001 Transport | **přijato 2026-12-09** ([0001](docs/adr/0001-transport.md)): QUIC přes `quinn`, datagramy + stream, bez 0-RTT; schváleny závislosti `quinn`, `rustls`, crypto backend, `tokio`; **potvrzeno spikem 2026-12-09** (ztráty 1/5/20 %, RTT ~100 ms; netcode záloha nepotřebná) |
| Dev certifikát pro QUIC | **přijato 2026-12-09**: `rcgen` (backend ring) jen v nástroji `sixm-sim` a v testech, ne v serverovém jádře; crypto backend celého stacku = `ring` (bez TLS 1.2) |
| Crypto backend: `ring` vs. `aws-lc-rs` | **otevřené**: rustls 0.23.48 označil `ring` za zastaralý (bez post-kvantové výměny klíčů); `aws-lc-rs` potřebuje na Windows build nástroje. Rozhodnout před veřejným testem (P1) |
| Opakování handshaku | **přijato 2026-12-09**: klient opakuje jen přechodné chyby (`Overloaded`, `HandshakeTimeout`, timeout, přerušené spojení) s exponenciálním backoffem a jitterem, max 8 pokusů; odmítnutí auth/verze/`ServerFull` a chyby TLS jsou konečné. Reconnect = vždy nová session a entita (bez identity hráče nelze starou převzít) |
| Formát konfiguračního souboru | **přijato 2026-12-10**: plochá podmnožina TOML (`klíč = hodnota`, komentáře, řetězce bez escape), vlastní parser bez nové závislosti (max. 16 KiB, neznámý/opakovaný klíč = chyba). Pořadí: výchozí hodnoty < soubor (`SIXM_CONFIG`) < env. Tajemství jen z env. Při potřebě sekcí nebo polí přejít na crate `toml` (nové rozhodnutí) |
| Sdílený pohybový kód | **přijato 2026-12-10**: crate `sixm-movement` (závisí jen na `sixm-proto`), `step` je čistá funkce; vstup = osy `i8` (−127..=127) + známé příznaky, rychlost/tick/hranice v serverových `MoveParams`; v `f32` jen správně zaokrouhlované operace (`+ − × ÷ sqrt`, porovnání), žádné `sin`/`cos`/FMA. Zlatý test (otisk 3 × 10 000 kroků) hlídá bitovou shodu platforem; změna otisku = změna verze protokolu. Osy: `x`/`y` vodorovně, `z` nahoru |
| Kvantizace pozic (protokol v6) | **přijato 2026-12-10**: ostatní entity jako offset od počátku snapshotu (= pozice příjemce) v 1/128 m (7,8 mm) jako zigzag varinty, části balené podle skutečné velikosti (max. 128 entit / 32 částí, viditelných max. 768); **vlastní entita přesně v `f32`** (pole `own`, část 0), aby predikce zůstala bitově přesná. Odmítnuto: celočíselná simulace (velký zásah, patří k řešení přesnosti `f32` daleko od počátku). Cena: kódování entity ~2× dražší (varinty v postcardu), vyváží byte budget v kroku 4 |
| Delta snapshoty (protokol v7) | **přijato 2026-12-10**: báze = nejnovější tick, který klient potvrdil jako kompletní a server ho ještě drží (max. `MAX_BASE_AGE` 32 ticků, historie na session max. 32 ticků a 4096 entit 🧪, starší než ack se zahodí); jinak plný stav. Snapshot nese `base_tick`, nové entity (offset od `origin`), `moved` (offset od pozice v bázi) a `removed`; vlastní entita dál přesně v každém ticku. Klient skládá jen kompletní tick nad kompletní bází, rozpor = tick zahodit (fail closed). Odmítnuto: delta po částech (část by šla použít sama, ale klient by nepoznal nezměněné entity ze ztracené části) a báze z historie acků (`history` bitmapa) místo nejnovějšího acku (složitější, bez měřitelného přínosu při ack lag ~RTT). Cena: třídění a rozdíl pohledu na session (u 1024 hráčů v bodě +4 ms) → byte budget v kroku 4 |
| Byte budget a priorita (krok 4) | **přijato 2026-12-10**: bez změny protokolu – server vybírá změny proti bázi v rozpočtu payloadu na klienta (`snapshot_budget_bps` 12 kB/s 🧪), priorita = doba zastarání × blízkost (do 10 m stejná váha), změny zastaralé ≥ `max_stale` (1 s 🧪) první a mezi sebou podle stáří; odebrání vždy; hodnota poslaná po bázi se opakuje beze změny, dokud ji ack nedožene (klient nikdy neukáže starší stav). Výběr přísně podle priority (u první, která se nevejde, konec), obnova opakované hodnoty stojí jen rozdíl bajtů. Odmítnuto: potvrzování po entitách / paketech (Tribes, větší změna protokolu, zvážit v M7, pokud davy potřebují víc než budget / (L + 1) obnov za tick); opakování s čerstvou hodnotou (stejné entity se obnovovaly pořád a ostatní hladověly) |
| Akceptace M5 | **přijato 2026-12-10**: down v nejhorším případě 29,5 → 14,2 kB/s, interpolace i korekce lepší nebo stejné; hypotéza „tick p99 nejvýš 2× proti v5“ **nesplněna** (2–4×, p99 max. 0,9 ms), přijato, protože absolutní tick je < 6 % cíle 16 ms. Tick 1024 hráčů v jednom davu (35–50 ms) se odkládá do M7: cíl platí pro 64 klientů a skutečnou hustotu hráčů ukáže S1/M7 |
| Benchmarky s test tokenem | **přijato 2026-12-09**: profil `perf` (optimalizace jako release, `debug-assertions = true`), takže pojistka `dev-insecure` v release platí dál; jen pro měření, ne pro nasazení |
| Fuzzing | **přijato 2026-12-09**: `cargo-fuzz` + `libfuzzer-sys` jen v samostatném workspace `fuzz/` (mimo server a klienta), nightly jen pro fuzz; CI job 60 s na Linuxu, `cargo audit` i pro `fuzz/Cargo.lock` (cargo deny ne: licence NCSA u libFuzzer) |
| Datagramy nad rate limitem | **přijato 2026-12-09**: datagram od klienta nad limitem se zahodí a započítá (`datagram_drops`), **není porušením** – po zotavení QUIC ze ztrát chodí acky v dávkách (bez toho server při 5 % ztrátě odpojoval platné klienty). Zprávy na streamu nad limitem porušením zůstávají. Klient má malý send buffer datagramů (4 KB), zastaralé nehromadí |
| Poskytovatel identity (vlastní účty / Steam / Discord / jiný) | **otevřené**, uzavřít před M8 |
| ADR-002 Formát serializace zpráv | **přijato 2026-12-09** ([0002](docs/adr/0002-serializace.md)): `postcard` + bounded typy, od M5 bit-packing pro snapshoty (vlastní ADR) |
| Schopnosti LarpCity/Darner | **S1 uzavřen 2026-12-10**: adaptér `sixm-game` se načte do LarpCity bez dalších nástrojů, čte i zapisuje pozici/natočení/zdraví a prototyp synchronizace přes 6M funguje (druhý hráč zobrazen na převzaté postavě, server ověřuje pohyb). Vlastní vznik postav, animace, vstup, NPC a vozidla neověřeny – tabulka v [`docs/adapter-capabilities.md`](docs/adapter-capabilities.md) |
| Autorita nad pohybem ve hře | **přijato 2026-12-10** (uživatel, po S1): fyzika a kolize jsou jen ve hře, proto herní klient posílá stav vlastní postavy (`PlayerState`) a server ho ověřuje (rychlost, skoky, hranice, pořadí, frekvence), vše ostatní (zdraví, inventář, peníze, interakce, spawn) zůstává na serveru. Režim volí server (`client_movement`). Odmítnuto: serverová simulace pohybu (vyžadovala by kolizní data a fyziku hry na serveru) |
| `unsafe` v `sixm-game` a závislost `retour` | **přijato 2026-12-10** (uživatel): `unsafe` jen v modulu `ffi` (vstup DLL, čtení obrazu hry, volání natives, háček), každé místo se zdůvodněním `SAFETY`; data ze sítě do `ffi` nejdou. `retour` 0.3 (BSD-2) pro háček; obsahuje C knihovnu `libudis86` (BSD-2) pro dekódování instrukcí – používá se jen při instalaci háčku nad kódem hry. Serverové a protokolové crates dál `forbid(unsafe_code)` |
| Cílové tick rate, počet hráčů, limity | hypotézy v `ARCHITECTURE.md` §1, ověří M7 |
| Názvy modelů a podpora `model:` ve skillech | ověřit v aktuálním Claude Code v M0 |
