# SECURITY.md – 6M (Security First)

**Verze:** 0.6 · **Datum:** 10. 12. 2026

Bezpečnost je součástí jádra od prvního dne. Žádná ochrana nezaručí stoprocentní bezpečnost. Cílem je omezit cheatování, zneužití chyb, podvrhování dat a útoky na server a stabilitu ostatních hráčů.

## Úrovně priority
- **P0:** v kódu od M0. Nutné, než server poslouchá jinde než na loopbacku.
- **P1:** nutné před veřejným testem s cizími hráči.
- **P2:** nutné před ostrým provozem nebo resources třetích stran.

## 1. Model hrozeb (v1, 10. 12. 2026)
Popisuje jádro, jak skutečně existuje po Úloze 2 (M0–M3): `sixm-proto`, `sixm-server`, `sixm-client`. `sixm-sim` a `fuzz/` jsou vývojové nástroje mimo model. Revize při každé nové zprávě, při M4 (vstupy), M8 (identita) a před poslechem mimo loopback.

### 1.1 Aktiva
| Aktivum | Kde žije | Dnes |
|---|---|---|
| Autoritativní stav světa (entity, pozice) | tick vlákno (`Server`) | klient ho nemůže měnit, žádná zpráva klient → server nenese stav |
| Dostupnost serveru a tick loop | tick vlákno, async I/O | hlavní cíl ochran v §8 |
| Kvalita spojení ostatních hráčů | fronty na spojení, snapshoty | jeden klient nesmí zhoršit ostatní |
| Tajemství: TLS klíč serveru, test token | soubor (`SIXM_KEY`), env (`SIXM_DEV_TOKEN`) | nikdy v logu ani `Debug` |
| Skrytá data (co hráč nemá vidět) | snapshoty | AOI 150 m 🧪 |
| Ekonomika, inventář, účty, admin | – | **zatím neexistují**, model se rozšíří s nimi |

### 1.2 Hranice důvěry a cesta vstupu
Vše, co přijde z UDP socketu, je nedůvěryhodné až do centrální validace. Vrstvy v pořadí, ve kterém je paket projde:
1. **Socket a QUIC (quinn):** retry token u každého spojení (ověření adresy proti spoofingu), max. `2 × max_clients` spojení, TLS 1.3 + ALPN `sixm` do 5 s, bez 0-RTT, limit zesílení odpovědí dle QUIC.
2. **Úloha spojení (async):** rámec max. 4096 B (stream) / 1100 B (datagram), rate limit 120/s + burst 60 na spojení a kanál, společná fronta do tick vlákna 4096 rámců, z ní každé spojení max. 32. Stream nad rate limitem = zavření spojení, nad kvótou čeká; datagram nad limitem nebo kvótou se zahodí.
3. **Tick vlákno, centrální validace (`validation.rs`):** rate limit podle typového bajtu ještě před parsováním (`SnapshotAck` 40/s a `PlayerInput` 40/s mají vlastní rozpočty, vše ostatní včetně neznámých bajtů sdílí 60/s + burst 30), stav session (`Hello` jen jednou a jako první, `SnapshotAck` a `PlayerInput` jen v `Active`), směr a kanál typu, bounded dekódování, pořadí vstupů (staré se zahodí, skok nad 256 = porušení), inbox 64; skóre porušení (+1 za každé, −1 každých 10 s 🧪) nad 8 = odpojení, chybná verze nebo token odpojí hned. Neznámé = odmítnuto.
4. **Svět:** mění ho jen tick podle validovaných příkazů. Klient posílá jen záměr (`PlayerInput`: osy −127..=127 a známé příznaky), nikdy pozici; rychlost a hranice určuje server (`sixm-movement`). Vstupy čekají v omezené frontě (8); tick aplikuje nejvýš jeden na hráče sdílenou funkcí `step` a vrací `last_processed_input` ve snapshotu.

Výstup: fronta 64 rámců na spojení, snapshoty se při plné frontě zahodí, `Welcome`/`Disconnect` při plné frontě = odpojení, zápis streamu max. 5 s. Tick nikdy neblokuje na síti.

### 1.3 Aktéři
| Aktér | Co zkouší | Vstupní bod dnes |
|---|---|---|
| Cheatující klient | falešné vstupy a výsledky, teleport, spam událostí, čtení skrytých dat | ověřené spojení s platným tokenem |
| Externí útočník | zahlcení, malformované pakety, replay, spoofing adres, vyčerpání slotů | UDP socket bez tokenu |
| Útočník na síťové cestě | odposlech, podvržený server, úprava paketů | mezi klientem a serverem |
| Chyba v našem kódu nebo závislosti | panic, přetečení, neomezená alokace, zranitelnost v `quinn`/`rustls` | každý vstup |
| Autor resource/pluginu, admin účet | únik ze sandboxu, privilegované akce | **zatím neexistuje** (resources P2, identita a role M8) |

### 1.4 Hrozby, ochrany a zbytková rizika
Testy k ochranám jsou v [`docs/security-tests.md`](docs/security-tests.md).

| # | Hrozba | Ochrana v kódu | Zbytkové riziko → kde se řeší |
|---|---|---|---|
| H1 | Malformovaný, neúplný nebo obří paket shodí nebo zahltí server | bounded typy, max. velikost rámce i zprávy, dekódování bez alokace podle hodnoty od klienta, lints bez `unwrap`/`panic`/indexování, fuzz v CI | žádné známé |
| H2 | Neznámý typ, opačný směr nebo zpráva v nesprávném stavu | centrální validace, odmítnutí, počítání porušení, odpojení | žádné známé |
| H3 | Záplava zpráv jedním klientem | rate limit spojení (před tickem) i session, inbox, `commands_per_tick`; datagramy nad limitem se zahodí bez trestu (ztráta je u datagramů normální) | per-tick datagramy (`SnapshotAck`, `PlayerInput`) mají vlastní rozpočty; další typy v M4+ dostanou vlastní při vzniku (§8 P1) |
| H4 | Záplava z mnoha spojení zaplní společnou frontu do ticku | každé spojení má ve frontě kvótu 32 rámců a součet kvót se do fronty vejde (kontrola při startu); nad kvótou se datagramy zahodí a stream se nečte (backpressure) | fronta se může zaplnit jen krátce rámci právě zavřených spojení; opraveno 10. 12. 2026 s regresním testem |
| H5 | Vyčerpání spojení a slotů (mnoho handshaků, pomalý handshake) | retry token, max. spojení, timeout QUIC handshaku a `Hello` 5 s, max. 16 rozpracovaných handshaků | **bez limitu podle IP** (jedna adresa obsadí sloty) → TODO, §8 P1; opuštěný pokus drží slot do idle timeoutu 10 s → TODO |
| H6 | Spoofing zdrojové adresy, zesílení odpovědí | retry token před alokací spojení, QUIC limit zesílení | volumetrický DDoS řeší hosting (§8 P2) |
| H7 | Replay a úprava paketů | TLS 1.3 (AEAD), bez 0-RTT, čísla paketů QUIC | test token je statický sdílený klíč: kdo ho zná, připojí se → jen `dev-insecure`, nahradí M8 |
| H8 | Podvržený server, odposlech | klient důvěřuje jen jednomu připnutému certifikátu, ALPN | ruční distribuce dev certifikátu, bez rotace → před veřejným testem (P1) |
| H9 | Obejití autentizace | release build zná jen `DenyAll`; `dev-insecure` v release = chyba kompilace; token 16–64 tisknutelných znaků, porovnání bez předčasného konce | binárka profilu `perf` s `dev-insecure` nesmí na veřejný server → TODO; reálná identita M8 |
| H10 | Klient podvrhuje stav nebo výsledky (teleport, rychlost) | klient posílá jen vstupy, ne pozice; každý vstup se použije nejvýš jednou a v pořadí, server spotřebuje max. jeden za tick, přebytek ve frontě (8) vytlačí nejstarší → rychlejší odesílání nedává rychlejší pohyb; `SnapshotAck` jen na odeslaný tick | delty (v7): ack jen vybírá z historie pohledů vlastní session, nic nealokuje a cizí session neovlivní; lživý ack poškodí jen vlastní obraz klienta (test `deltas_follow_acks_and_fall_back_to_full`) |
| H11 | Čtení skrytých dat (ESP) | snapshot pro každou session zvlášť, jen entity v AOI 150 m | uvnitř poloměru se posílá vše, bez zákrytu → M5+ |
| H12 | Pomalý nebo nečtoucí klient zdrží server | omezené výstupní fronty, zahazování snapshotů, timeout zápisu 5 s | regresní test timeoutu zápisu chybí → TODO |
| H13 | Vyhladovění ticku | stropy událostí a příkazů na tick | lifecycle události (připojení/odpojení) bez stropu na tick, ale omezené počtem spojení; `connect` O(n) → TODO |
| H14 | Únik tajemství | `Debug` bez tokenu a klíče, tajemství jen ze souboru/env | log každého odmítnutí na úrovni `debug` není omezený (zahlcení logu) → TODO, §13 P1 |
| H15 | Zranitelná závislost | `cargo deny` + `cargo audit` v CI (i pro `fuzz/Cargo.lock`), zamčené verze | `ring` je v rustls označen za zastaralý → rozhodnutí v ROADMAP |
| H16 | Trest nevinných porušení | ztráta a přeházení datagramů se netrestá; porušení jen za chyby, které poctivý klient nedělá; skóre porušení klesá o 1 každých 10 s, takže občasné chyby se odpustí, ale záplava i vytrvalé zneužívání (2 za interval) odpojí | váhy podle závažnosti a ukládání důkazů (§6) až s herními událostmi |
| H17 | Vyčerpání paměti stavem pro delty (klient nikdy nepotvrdí) nebo zlomyslný server zahltí klienta | server: historie pohledů na session max. 32 ticků a 4096 entit 🧪 (~100 kB), starší než ack se zahodí; klient: delta jen nad kompletní bází, rozpor = tick se zahodí (fail closed), stav ticku max. 4096 entit, buffer omezený počtem ticků; fuzz `snapshot_buffer` | součet přes 1024 session v nejhorším případě ~130 MB (32 B na entitu) → globální rozpočet paměti zvážit v M7. Odchozí provoz na klienta omezen byte budgetem (krok 4); klient, který neackuje, dostává jen opakování první várky, nezvětší ho |

### 1.5 Předpoklady
- Server poslouchá jen na loopbacku (`ConfigError::NonLoopbackBind`), dokud nejsou hotové P0 a P1 z tabulky výše.
- OS, hosting a soubor s TLS klíčem jsou důvěryhodné. Klientský počítač není.
- Čísla limitů jsou 🧪 hypotézy (`ARCHITECTURE.md`), ověří M7.

## 2. Principy
Nikdy nedůvěřovat klientovi · deny by default · fail closed · vše omezené (velikost, frekvence, fronty, paměť) · nejmenší oprávnění · bezpečné výchozí konfigurace.

## 3. Politika prototypu (řeší konflikt „rychlý prototyp × security first“)
Prototyp M0–M7 je **dev-only**:
- Server výchozně naslouchá jen na `127.0.0.1`. Jiná adresa vyžaduje explicitní konfiguraci a P0 musí být hotové.
- **Neodkladné i v prototypu (P0):** rámování zpráv s limity velikosti, omezené fronty, centrální validace s odmítnutím neznámého, bounded dekódování, žádné panics na cizím vstupu, šifrovaný/ověřený transport dle ADR-001.
- **Odložitelné jen za feature flagem `dev-insecure`**, který je v release buildu zakázán kompilací: náhrada reálné autentizace testovacím tokenem.
- Nic odloženého se nesmí „zapomenout“: u každé zkratky je položka v `TODO.md` s odkazem na milník, který ji odstraní.

## 4. Server authority [P0]
Klient nesmí sám určovat ani potvrzovat: pozici a rychlost (výjimka: vlastní postava v režimu `client_movement`, viz níže), teleport, zdraví/poškození/smrt, zásahy a kadenci, munici a vlastnictví zbraní, inventář, peníze, vlastnictví a stav vozidel, vznik a zánik entit, oprávnění a admin funkce.
Klient neposílá „způsobil jsem 100 poškození“. Pošle požadavek na útok a server vyhodnotí, zda je možný a s jakým výsledkem.

## 5. Validace událostí [P0]
Každá zpráva od klienta projde **jednou centrální vrstvou**, která ověří:
existenci typu zprávy · oprávnění hráče · strukturu a datové typy · rozsahy hodnot · pořadí (sekvence) · frekvenci · soulad s aktuálním herním stavem.
Neznámé nebo nepovolené události se odmítnou. Žádná událost nemá důvěru jen proto, že přišla z oficiálního klienta.

## 6. Anti-cheat kontroly [P1]
- **Pohyb:** preferuj server-side simulaci z inputu před heuristikami nad pozicemi. Kde klient posílá pozice, kontroluj rychlost, nemožné skoky a teleport. **Herní klient (rozhodnutí 2026-12-10):** server nemá kolize ani terén hry, proto ve hře platí `PlayerState` od klienta, ale jen po kontrole: vodorovná a svislá rychlost proti limitu režimu (pěšky / vozidlo), skok mezi ticky, hranice světa, pořadí a frekvence; neplatný stav = odmítnutí + porušení, pozice zůstane poslední platná. Zbytkové riziko: pohyb v rámci limitů (speedhack pod limitem, průchod zdí, nárok na „vozidlo“) nejde bez herních dat poznat → statistika a nahlášení v M7/M8.
- **Střelba:** kadence, munice, vlastnictví zbraně, zásah přes lag compensation s pevným oknem.
- **Entity:** zákaz vytváření a měnění cizích entit.
- **Reakce:** odmítnout, opravit stav, omezit požadavky, zalogovat, odpojit.
- **Ban nikdy z jednoho signálu.** Skórování chování v čase, u závažných případů uchovat důkazy ke kontrole.
- **Limity:** server authority nezastaví aimbot ani ESP. Nepřeposílat klientovi skrytá data (AOI).

## 7. Síťová komunikace
- [P0] Ověřený transport (ADR-001), žádná vlastní kryptografie. Integrita, ověření spojení, replay ochrana (bez 0-RTT), kontrola pořadí.
- [P0] Každá zpráva má definovanou strukturu, maximální velikost a formát. Server nealokuje paměť podle hodnoty od klienta bez horního limitu.
- [P0] Časová platnost citlivých požadavků, bezpečné ukončení neplatných spojení.
- [P0] Spolehlivé doručení pro důležité události, nespolehlivé pro časté pohyby.

## 8. DoS a zahlcení
- [P0] Omezené fronty, backpressure, jeden klient nezastaví tick loop.
- [P0] Limit velikosti paketů, limit neověřených spojení, časové limity neaktivních spojení.
- [P1] Rate limiting podle IP, účtu a session; limity po typech zpráv; ochrana proti opakovanému handshaku; ověření adresy (např. retry token).
- [P2] Volumetrické DDoS řešit na úrovni hostingu a síťového poskytovatele. Samotný herní server je spolehlivě nevyřeší.

## 9. Autentizace a oprávnění [P1]
- Ověřená identita a vlastní session. Krátkodobé podepsané tokeny, okamžité zneplatnění, ochrana proti krádeži a opakovanému použití.
- Rotace citlivých přístupových údajů.
- Identita oddělena od oprávnění. Role jsou definované **na serveru** (hráč, moderátor, administrátor, vlastník, systémová služba). Klient svou roli nezmění.
- Každá privilegovaná akce kontroluje oprávnění.
- [P2] Admin rozhraní: vícefaktorové ověření, bezpečné relace, audit log všech důležitých akcí.

## 10. Sandbox pro resources a pluginy [P2]
Každý resource je nedůvěryhodný, dokud není ověřen. Izolované prostředí (např. WASM s limity paměti a CPU/„fuel“), oprávnění po funkcích, omezení přístupu k souborům a síti, limit počtu událostí, okamžité ukončení resource, kontrola integrity a podpisů, evidence závislostí. Překročení limitu vede k omezení nebo ukončení resource, nikdy k pádu serveru. Resource nesmí měnit interní stav jádra, číst tajemství ani spouštět systémové příkazy.

## 11. Databáze a ekonomika [P1]
Serverová kontrola každé transakce · atomické změny inventáře a peněz · idempotence (ID transakce proti duplicitě) · kontrola vlastnictví a maximálních hodnot · parametrizované dotazy · oddělená DB oprávnění · [P2] pravidelné zálohy a **ověřený test obnovy**. Klient není nikdy zdrojem pravdy o zůstatku nebo vlastnictví.

## 12. Robustnost kódu [P0]
Kontrola mezí a přetečení (`checked_*` na hranicích), bounded deserializace, žádný `unwrap`/`expect` na vnějších datech, zákaz path traversal, minimum `unsafe` (`#![forbid(unsafe_code)]` v `sixm-proto`), bezpečné výchozí konfigurace. Chybná nebo škodlivá zpráva nesmí shodit proces; chyba jednoho klienta nebo resource neovlivní ostatní.

## 13. Logování a monitoring [P1]
Strukturované bezpečnostní události: neplatné požadavky, podezřelý pohyb a poškození, pokusy o změnu inventáře, ekonomické anomálie, opakované porušování limitů, neúspěšné ověření session, admin zásahy, změny resources a konfigurace. Žádná hesla ani tokeny v logu. Logování samo je omezené (ochrana proti zaplavení logů). Vyhodnocování v čase, ne jen jednotlivých událostí.

## 14. Bezpečnostní testování
- [P0] Fuzzing dekodéru protokolu (`cargo-fuzz`) a testy chybných, neúplných a příliš velkých paketů, spouštěné v CI od M2.
- [P0] `cargo deny` / `cargo audit` v CI.
- [P1] Replay, neoprávněné události, rate limity, oprávnění, manipulace s inventářem a ekonomikou, přetížení, reconnecty a výpadky, ztrátovost paketů.
- [P2] Sandbox resources, obnova ze záloh.
- **Každá opravená bezpečnostní chyba má regresní test.**

## 15. Aktualizace a integrita [P2]
Podepsané balíčky, ověření podpisu před instalací, ochrana proti podvrženým aktualizacím, bezpečný návrat k předchozí verzi, evidence verzí a závislostí, ochrana konfigurace. Platí pro klienta, server i resources.
