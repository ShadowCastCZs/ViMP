# ARCHITECTURE.md – 6M

**Verze:** 0.4 · **Datum:** 9. 12. 2026
Čísla označená 🧪 jsou **pracovní hypotézy**. Po milníku M7 se revidují podle benchmarků.

## 1. Cíl a rozpočty
Synchronizovat hráče a entity s nízkou latencí, omezeným provozem a předvídatelným zatížením. „Lepší než Counter-Strike“ se neslibuje: jiný typ hry, jiný počet entit. Cílem jsou měřitelné hodnoty:

| Veličina | Počáteční cíl 🧪 |
|---|---|
| Simulační tick | 30 Hz (rozpočet 33,3 ms) |
| p99 tick time při 64 klientech | < 50 % rozpočtu (≈ 16 ms) |
| Downstream na klienta (typicky / špička) | ≤ 20 KB/s / ≤ 50 KB/s |
| Upstream na klienta | ≤ 5 KB/s |
| Velikost jednoho datagramu | ≤ 1200 B (bez IP fragmentace) |
| Cílový počet klientů pro první benchmark | 64 |
| Max. okno zpětného přehrání (lag compensation) | 250 ms |

## 2. Moduly a hranice
- **Server core (Rust):** sessions, entity registry, authoritative state, validační vrstva, event bus, replication scheduler, AOI, transport, metriky.
- **Client core:** connection, snapshot buffer, interpolace, prediction/reconciliation API, reconnect, diagnostika.
- **Auth/session služba:** vydává krátkodobé podepsané tokeny, server je jen ověřuje. Poskytovatel identity je otevřené rozhodnutí (viz ROADMAP).
- **Persistence:** databáze, ekonomika, inventář. Odděleno od tick loopu, přístup přes asynchronní frontu.
- **Game adapter:** samostatný adaptér pro LarpCity/Darner. Každá schopnost je `supported` / `experimental` / `unavailable`.
- **Server directory:** jednoduchá master služba, oddělená od realtime tick loopu.
- **Telemetrie / anti-cheat:** sbírá bezpečnostní události a skóruje chování v čase (viz `SECURITY.md`).

## 3. Vlákna a tick loop
```
[síť / async I/O] --bounded kanál--> [validace + vstupní fronty per klient]
                                              |
                                  [simulační tick (1 vlákno)]
                                              |
                         [replication scheduler → per-klient snapshot s byte budgetem]
                                              |
                                      [síť / async I/O]
```
- Simulace je jednovláknová a předvídatelná. Síť běží v oddělených vláknech/úlohách.
- **Všechny fronty jsou omezené.** Pomalý nebo škodlivý klient dostane backpressure nebo odpojení, nikdy nezastaví tick.
- Perzistence, logování a directory jsou mimo tick loop (asynchronně).
- Pokud tick nestíhá, server zahazuje práci podle priorit (kosmetika, vzdálená NPC), ne bezpečnostní kontroly.

## 4. Synchronizační model
- **Server-authoritative:** zdraví, inventář, výsledky interakcí, potvrzený stav entit, ekonomika.
- **Pohyb vlastní postavy ve hře (rozhodnutí 2026-12-10, S1):** fyzika, kolize a terén existují jen ve hře, server je nemá. Herní klient proto posílá stav vlastní postavy (`PlayerState`: pozice, rychlost, natočení, seq) a server ho **ověřuje** (rychlost podle režimu, skoky/teleport, hranice, pořadí, frekvence); neplatný stav odmítne, postava zůstane na poslední platné pozici a klient se na ni vrátí. Serverová simulace ze vstupů (`PlayerInput`, `sixm-movement`, predikce) zůstává pro klienty bez herní fyziky (`sixm-sim`, testy). Režim volí server (`client_movement`), ne klient.
- **Vstupy s číslem sekvence:** klient posílá vstupní příkazy s `input_seq`. Snapshot nese `last_processed_input`, podle něj klient provede reconciliation.
- **Client-side prediction:** lokální hráč reaguje okamžitě. Server potvrdí nebo koriguje. Korekce se vyhlazuje, aby neškubala. Klient a server sdílejí pohybový kód (`sixm-movement`, bitově deterministický). Klient (`sixm-client::predict`) drží max. 128 nepotvrzených vstupů, po snapshotu přehraje nepotvrzené od serverové pozice; rozdíl se zobrazí jako posun, který se každý tick zmenší na 70 % (pod 1 mm zmizí), rozdíl ≥ 2 m se provede skokem 🧪. Bez ztráty vstupů nevzniká žádná korekce (ověřeno i proti serveru přes QUIC).
- **Natočení (protokol v9):** ostatní entity nesou natočení jako 1/256 otáčky; klient ho interpoluje nejkratší cestou.
- **Interpolace:** vzdálené entity se zobrazují z bufferu snapshotů se zpožděním 4 snapshot intervaly (≈ 133 ms při 30 Hz; simulace i spike ADR-0001: ≤ 0,04 % zastavení do 5 % ztráty, 0,7 % při 20 %) 🧪 do M7. Extrapolace jen omezeně.
- **Čas:** všechny zprávy nesou číslo ticku. Klient odhaduje serverový tick z RTT.
- **Entity ID:** `index + generation`, aby nešlo omylem (nebo úmyslně) adresovat znovu použité ID.
- **Interest management (AOI):** spatial grid (`sixm-server::aoi`: vodorovné buňky o straně poloměru AOI, přestavba jednou za tick, dotaz přes 3 × 3 buňky; výběr nejbližších při přeplnění v O(n), vlastní entita vždy). Klient dostává jen relevantní okolí, interakce a skupiny. AOI je zároveň ochrana proti ESP/wallhackům: klient nikdy nedostane to, co nemá vidět.
- **Delta snapshots (protokol v7):** server si pro každou session pamatuje odeslané pohledy (seřazené podle entity, max. 32 ticků a 4096 entit 🧪) a posílá jen změny proti nejnovějšímu ticku, který klient potvrdil jako kompletní: nové entity (offset od `origin`), posunuté (offset od pozice v bázi) a odebrané; nezměněné se neposílají. Bez potvrzené báze v historii jde plný stav. Klient složí delta tick až ze všech částí a z kompletní báze, jinak tick nezobrazí ani nepotvrdí. Pozice ostatních entit se kvantizují na 1/128 m (protokol v6, varinty); vlastní entita jde přesně, protože z ní klient dělá reconciliation.
- **Prioritní replikace:** každý klient má v ticku byte budget (`snapshot_budget_bps`, 12 kB/s payloadu 🧪). Ze změn proti bázi jdou nejdřív odebrání a hodnoty poslané po bázi (opakují se beze změny, dokud je ack nedožene, takže klient nikdy neukáže starší stav), pak podle priority doba zastarání × blízkost; změny čekající ≥ 1 s 🧪 mají přednost (nejstarší první). Co se nevejde, klient vidí jako nezměněné a příště to dostane vyšší prioritu.
- **Různé frekvence:** hráč, vozidlo, NPC AI, inventář a kosmetika mají každé svůj update rate.
- **Event-driven:** neměnný stav se neposílá opakovaně.
- **Verzování protokolu:** handshake nese verzi. Nekompatibilní klient je slušně odmítnut.

## 5. Transport (rozhodnutí ADR-001, uzavřít v M0)
Kritické události: spolehlivě a v pořadí. Časté pohyby: nespolehlivě, zastaralé zahodit. Integrita, šifrování a ochrana proti replay **nesmíme implementovat sami**.

| Varianta | Pro | Proti |
|---|---|---|
| **QUIC (např. `quinn`)** | šifrování + integrita + ověření adresy v protokolu, spolehlivé streamy i nespolehlivé datagramy | vyšší režie, head-of-line blocking uvnitř jednoho streamu, nutno ladit datagramy |
| UDP + ověřená knihovna s šifrovanými connect tokeny (netcode-styl) | nízká režie, zavedený herní vzor | menší ekosystém, vlastní spolehlivá vrstva |
| Vlastní UDP protokol | plná kontrola | nejvyšší riziko chyb v kryptografii a replay ochraně → **zamítnuto** |

**Výchozí doporučení:** QUIC s datagramy pro pohyb a streamy pro spolehlivé události. 0-RTT se nepoužívá (replay). Transport je za rozhraním (`Transport` trait), aby šel vyměnit. Rozhodnutí potvrdit krátkým spikem v M0 (latence, B/s, chování při ztrátách).

## 6. Lag compensation
Autoritativní zásahy vyžadují historii pozic. Server drží ring buffer posledních stavů (okno 🧪 max. 250 ms) a zásah vyhodnotí proti stavu světa, který klient viděl. Okno je pevně omezené, aby ping nešlo zneužít. Zavádí se v M8, před jakýmkoli combatem.

## 7. Ragdoll, NPC, vozidla
- **Ragdoll:** neposílat kosti každý frame. Server potvrdí příčinu/začátek, gameplay důsledky a kompaktní parametry. Klient přehraje vizuální fyziku lokálně. Pokud fyzika ovlivňuje gameplay, posílají se korekce nebo autoritativní výsledek.
- **NPC:** server vlastní rozhodnutí a stav. AI simuluje podle relevance (vzdálená a klidová NPC pomaleji nebo zjednodušeně). Vizuální animace může dopočítat klient.
- **Vozidla:** samostatný experiment: simulation owner, serverová validace, předávání vlastnictví. Nepředpokládá se deterministická fyzika mezi PC.

## 8. Jak snížit zátěž serveru
Spatial grid, adaptivní frekvence, delta + kvantizace, event-driven aktualizace, rozpočty (CPU/tick, pakety, entity, události) a profilování od začátku: CPU/tick, p95/p99, B/s na klienta, jitter, packet loss, počet entit/klientů.

## 9. Game adapter a největší riziko
Celý model předpokládá, že server může skutečně vlastnit stav hry. Co to u LarpCity/Darner znamená (co lze číst, řídit, ověřit), se musí zjistit **brzy**, ne až na konci. Proto existuje časově omezený spike S1 (viz ROADMAP). Výstup je tabulka schopností se stavy `supported` / `experimental` / `unavailable`, nic se nepředpokládá.

## 10. Co architektura nevyřeší
Server authority nezastaví aimbot ani ESP na straně klienta. AOI a nepřeposílání skrytých informací riziko snižují, ale zcela ho neodstraní.
