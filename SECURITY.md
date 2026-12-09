# SECURITY.md – 6M (Security First)

**Verze:** 0.4 · **Datum:** 9. 12. 2026

Bezpečnost je součástí jádra od prvního dne. Žádná ochrana nezaručí stoprocentní bezpečnost. Cílem je omezit cheatování, zneužití chyb, podvrhování dat a útoky na server a stabilitu ostatních hráčů.

## Úrovně priority
- **P0:** v kódu od M0. Nutné, než server poslouchá jinde než na loopbacku.
- **P1:** nutné před veřejným testem s cizími hráči.
- **P2:** nutné před ostrým provozem nebo resources třetích stran.

## 1. Model hrozeb (v1, upřesnit v M0)
| Aktér | Co zkouší | Co chráníme |
|---|---|---|
| Cheatující klient | falešné vstupy/výsledky, teleport, rychlost, spam událostí, duplikace předmětů | autoritativní stav, ekonomika, férovost |
| Externí útočník | zahlcení, malformované pakety, replay, spoofing adres | dostupnost, paměť, CPU |
| Autor resource/pluginu | únik z sandboxu, čtení tajemství, vyčerpání zdrojů | server, data, ostatní hráči |
| Kompromitovaný nebo zlý admin účet | privilegované akce | konfigurace, hráčská data |
| Chyba v našem kódu | panic, přetečení, neomezená alokace | stabilita procesu |

Aktiva: autoritativní herní stav, ekonomika a inventář, účty a tokeny, dostupnost serveru, stabilita ostatních hráčů.

## 2. Principy
Nikdy nedůvěřovat klientovi · deny by default · fail closed · vše omezené (velikost, frekvence, fronty, paměť) · nejmenší oprávnění · bezpečné výchozí konfigurace.

## 3. Politika prototypu (řeší konflikt „rychlý prototyp × security first“)
Prototyp M0–M7 je **dev-only**:
- Server výchozně naslouchá jen na `127.0.0.1`. Jiná adresa vyžaduje explicitní konfiguraci a P0 musí být hotové.
- **Neodkladné i v prototypu (P0):** rámování zpráv s limity velikosti, omezené fronty, centrální validace s odmítnutím neznámého, bounded dekódování, žádné panics na cizím vstupu, šifrovaný/ověřený transport dle ADR-001.
- **Odložitelné jen za feature flagem `dev-insecure`**, který je v release buildu zakázán kompilací: náhrada reálné autentizace testovacím tokenem.
- Nic odloženého se nesmí „zapomenout“: u každé zkratky je položka v `TODO.md` s odkazem na milník, který ji odstraní.

## 4. Server authority [P0]
Klient nesmí sám určovat ani potvrzovat: pozici a rychlost, teleport, zdraví/poškození/smrt, zásahy a kadenci, munici a vlastnictví zbraní, inventář, peníze, vlastnictví a stav vozidel, vznik a zánik entit, oprávnění a admin funkce.
Klient neposílá „způsobil jsem 100 poškození“. Pošle požadavek na útok a server vyhodnotí, zda je možný a s jakým výsledkem.

## 5. Validace událostí [P0]
Každá zpráva od klienta projde **jednou centrální vrstvou**, která ověří:
existenci typu zprávy · oprávnění hráče · strukturu a datové typy · rozsahy hodnot · pořadí (sekvence) · frekvenci · soulad s aktuálním herním stavem.
Neznámé nebo nepovolené události se odmítnou. Žádná událost nemá důvěru jen proto, že přišla z oficiálního klienta.

## 6. Anti-cheat kontroly [P1]
- **Pohyb:** preferuj server-side simulaci z inputu před heuristikami nad pozicemi. Kde klient posílá pozice, kontroluj rychlost, nemožné skoky a teleport.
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
