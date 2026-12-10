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

## 🎯 Aktuální úloha pro agenta: Úloha 3 (M4 – vstupy, predikce, reconciliation)
**Úloha 3 je hotová** 2026-12-10: akceptace M4 splněna (0 korekcí bez ztráty i při 5 % ztrátě, při 20 % 0,1 % korekcí s p99 0,45 m bez skoků, upload 2,1–2,7 kB/s; čísla ve `STATUS.md`). Další úlohu vybrat podle priorit.

**Hotovo:** Úloha 1 (tenký řez M0–M3, 2026-12-09) a Úloha 2 (brány M0–M3: ack snapshotů, `Transport` trait, reconnect a retry handshaku, model hrozeb v1, konfigurační soubor, oprava H4; 2026-12-10).

Cíl: klient poprvé ovlivní svět, a to **jen vstupy** (směr a tlačítka), nikdy pozicí. Server simuluje pohyb ze vstupů, klient týmž kódem predikuje a podle `last_processed_input` dělá reconciliation.
1. ✅ **Sdílený pohybový kód:** čistá deterministická funkce `step(stav, vstup) → stav` použitá serverem i klientem (nový crate nebo modul, `#![forbid(unsafe_code)]`). Rychlost a hranice světa určuje server, vstup je jen kvantizovaný směr + příznaky. Jen sčítání, násobení a ořez v `f32` (bez `sin`/`cos` z knihovny, kvůli shodě napříč platformami); test determinismu.
2. ✅ **Zpráva `PlayerInput` (protokol v5, skill `new-message`):** datagram klient → server s `input_seq` a několika posledními vstupy pro odolnost proti ztrátě; `Snapshot` nese `last_processed_input` pro příjemce. Max. velikost, validace rozsahů, staré a přeskakující `input_seq`, negativní testy, fuzz. Změna protokolu → nejsilnější model.
3. ✅ **Server simuluje ze vstupů:** omezená vstupní fronta na session (hotová v kroku 2), jeden vstup na tick, chybějící vstup = žádný pohyb; limity rychlosti po typech zpráv (datagramy hotové v kroku 2) a **skórování porušení v čase** (SECURITY §6/§8 P1, H3, H16), protože vstup je první častá zpráva měnící stav.
4. ✅ **Klient: predikce a reconciliation:** omezená historie nepotvrzených vstupů, přehrání od potvrzeného stavu, vyhlazení korekce (malé plynule, velké skokem); testy se skriptovaným serverem.
5. ✅ **Měření a akceptace (`sixm-sim`):** simulovaní klienti posílají vstupy; měřit velikost korekcí a jejich výskyt, upload B/s (rozpočet 5 kB/s) a tick time při 64 klientech, přes proxy při ztrátě 0/5/20 % a RTT ~100 ms. Hypotéza 🧪: bez ztráty žádné korekce (deterministická shoda), při 5 % ztrátě p99 korekce ≤ 0,5 m.

Mimo rozsah: kolize, fyzika, vozidla, lag compensation (střelba), delty a grid (M5). Stále **žádný** launcher, scripting runtime, NPC AI, admin panel ani herní hooky. Hotovo = splněno Definition of done z `AGENTS.md`.

## Rozhodnutí
| Téma | Stav |
|---|---|
| ADR-001 Transport | **přijato 2026-12-09** ([0001](docs/adr/0001-transport.md)): QUIC přes `quinn`, datagramy + stream, bez 0-RTT; schváleny závislosti `quinn`, `rustls`, crypto backend, `tokio`; **potvrzeno spikem 2026-12-09** (ztráty 1/5/20 %, RTT ~100 ms; netcode záloha nepotřebná) |
| Dev certifikát pro QUIC | **přijato 2026-12-09**: `rcgen` (backend ring) jen v nástroji `sixm-sim` a v testech, ne v serverovém jádře; crypto backend celého stacku = `ring` (bez TLS 1.2) |
| Crypto backend: `ring` vs. `aws-lc-rs` | **otevřené**: rustls 0.23.48 označil `ring` za zastaralý (bez post-kvantové výměny klíčů); `aws-lc-rs` potřebuje na Windows build nástroje. Rozhodnout před veřejným testem (P1) |
| Opakování handshaku | **přijato 2026-12-09**: klient opakuje jen přechodné chyby (`Overloaded`, `HandshakeTimeout`, timeout, přerušené spojení) s exponenciálním backoffem a jitterem, max 8 pokusů; odmítnutí auth/verze/`ServerFull` a chyby TLS jsou konečné. Reconnect = vždy nová session a entita (bez identity hráče nelze starou převzít) |
| Formát konfiguračního souboru | **přijato 2026-12-10**: plochá podmnožina TOML (`klíč = hodnota`, komentáře, řetězce bez escape), vlastní parser bez nové závislosti (max. 16 KiB, neznámý/opakovaný klíč = chyba). Pořadí: výchozí hodnoty < soubor (`SIXM_CONFIG`) < env. Tajemství jen z env. Při potřebě sekcí nebo polí přejít na crate `toml` (nové rozhodnutí) |
| Sdílený pohybový kód | **přijato 2026-12-10**: crate `sixm-movement` (závisí jen na `sixm-proto`), `step` je čistá funkce; vstup = osy `i8` (−127..=127) + známé příznaky, rychlost/tick/hranice v serverových `MoveParams`; v `f32` jen správně zaokrouhlované operace (`+ − × ÷ sqrt`, porovnání), žádné `sin`/`cos`/FMA. Zlatý test (otisk 3 × 10 000 kroků) hlídá bitovou shodu platforem; změna otisku = změna verze protokolu. Osy: `x`/`y` vodorovně, `z` nahoru |
| Benchmarky s test tokenem | **přijato 2026-12-09**: profil `perf` (optimalizace jako release, `debug-assertions = true`), takže pojistka `dev-insecure` v release platí dál; jen pro měření, ne pro nasazení |
| Fuzzing | **přijato 2026-12-09**: `cargo-fuzz` + `libfuzzer-sys` jen v samostatném workspace `fuzz/` (mimo server a klienta), nightly jen pro fuzz; CI job 60 s na Linuxu, `cargo audit` i pro `fuzz/Cargo.lock` (cargo deny ne: licence NCSA u libFuzzer) |
| Datagramy nad rate limitem | **přijato 2026-12-09**: datagram od klienta nad limitem se zahodí a započítá (`datagram_drops`), **není porušením** – po zotavení QUIC ze ztrát chodí acky v dávkách (bez toho server při 5 % ztrátě odpojoval platné klienty). Zprávy na streamu nad limitem porušením zůstávají. Klient má malý send buffer datagramů (4 KB), zastaralé nehromadí |
| Poskytovatel identity (vlastní účty / Steam / Discord / jiný) | **otevřené**, uzavřít před M8 |
| ADR-002 Formát serializace zpráv | **přijato 2026-12-09** ([0002](docs/adr/0002-serializace.md)): `postcard` + bounded typy, od M5 bit-packing pro snapshoty (vlastní ADR) |
| Schopnosti LarpCity/Darner | **neznámé**, zjistí S1 |
| Cílové tick rate, počet hráčů, limity | hypotézy v `ARCHITECTURE.md` §1, ověří M7 |
| Názvy modelů a podpora `model:` ve skillech | ověřit v aktuálním Claude Code v M0 |
