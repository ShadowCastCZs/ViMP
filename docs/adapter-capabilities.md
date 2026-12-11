# Schopnosti herního adaptéru (spike S1)

**Stav:** spike S1 uzavřen (prototyp synchronizace funguje) · **Datum:** 10. 12. 2026 · **Cíl:** Xbox Series build hry 1.0.2.1 (PE timestamp 1794606036) spuštěný na PC vrstvou LarpCity v1.2.4–1.3.0 (GPL-3.0). Darner a VIctory jsou jiné vrstvy téhož druhu; netestováno.

## Jak se adaptér dostane do hry
- LarpCity sám načítá `.dll`/`.asi` ze složky `Larp\mods` (bez proxy DLL). Rozhraní pro mody nemá (žádné callbacky, natives ani vstup) – vše si adaptér zajišťuje sám.
- `sixm-game` (náš crate, `cdylib`): najde obraz hry (`larp-image-*.dll`, ≥ 64 MB), v `.text` podle `.pdata` najde obslužné funkce natives podle tvaru (kontrola `argc` → `js` → `mov r64, imm64` s 64bit ID), háčky (`retour`) na šesti často volaných natives (`natives::TICK_SOURCES`) dostane tick ve skriptovém vlákně hry – první volání ve snímku. Nezávislé na ViceHook; technika popsána ViceHookem (MIT), ID natives z jeho tabulky (CC BY 4.0, viz `crates/sixm-game/NOTICE.md`).
- Kód ani data hry nejsou v repozitáři; jen jména a ID natives, které adaptér volá.

## Tabulka schopností

| Schopnost | Číst | Řídit | Ověřit | Stav | Důkaz |
|---|---|---|---|---|---|
| Načtení do hry, nalezení natives | – | – | ✅ | `supported` | sonda v1/v2: 6820 natives, 0 nejednoznačných, bez pádu |
| Tick ve hře | ✅ | – | ✅ | `experimental` | hra ~25 fps (19–60) na testovacím PC; jen háček `PLAYER_PED_ID`: pěšky 100 %, v autě 65–90 % snímků; šest háčků (Úloha 5 krok 3, 2026-12-11): 100 % snímků i při jízdě (měřeno přesně: vynechané snímky mezi ticky), volání háčků ~1–3 tis./s, tick průměr 6 µs, max. 110 µs |
| Pozice a pohyb hráče | ✅ | ✅ | ✅ | `supported` (čtení), `experimental` (zápis) | `GET_ENTITY_COORDS` → vektor 2 buňky (x, y v první, z ve druhé), ověřeno při chůzi a jízdě; `SET_ENTITY_COORDS` nastaví x, y přesně, z o ~1 m výš (posun kořene) → `SET_ENTITY_COORDS_NO_OFFSET` neověřen |
| Natočení | ✅ | ✅ | ✅ | `supported` | `GET`/`SET_ENTITY_HEADING` v radiánech 0–2π, zápis přečten zpět přesně |
| Zdraví / poškození | ✅ | ✅ | ✅ | `supported` (hodnota), `unavailable` (zdroj poškození) | `GET`/`SET_ENTITY_HEALTH` ověřeno (120 → 90 → zpět); kdo a čím poškodil: natives existují (`HAS_ENTITY_BEEN_DAMAGED_BY_ENTITY`), neověřeno |
| Inventář / zbraně | ? | ? | ✗ | `unavailable` | 49 natives zbraní/nábojů v tabulce, nic neověřeno |
| Vznik a zánik entit | ✅ | ✅ | ✗ | `experimental` | žádný `CREATE_PED`; vznik asynchronními `VI_CREATE_*_ASYNC` → úloha skriptového runtime, nutné připnutí silným handlem (pomocné funkce enginu, RVA jen pro build 1794606036, ověřeno jako začátky funkcí v `.pdata`), model = MurmurHash3 jména. **Ověřeno 2026-12-11** (sonda `sixm-game::spawn`, zapíná `sixm-spawn.cfg`): blok skriptů pod LarpCity v TLS slotu 19 (ViceHook pod VIctory 16), tokeny typů úloh z volajícího programu (jiné v každém programu – pevná hodnota by hru shodila), objekt `prop_am_gurney_01a` za 8 snímků, postava `player_story000_00` za 2 snímky, pin uvolněn po dokončení bez pádu; zánik (smazání) neověřen. **Náhrada ověřena:** převzetí existující postavy (`GET_CLOSEST_PED` s výstupním ukazatelem, `SET_ENTITY_AS_MISSION_ENTITY`, blokování událostí, nesmrtelnost, bez ragdollu) a vrácení hře (`SET_PED_AS_NO_LONGER_NEEDED`) |
| NPC (stav, řízení) | ✅ | ✅ | ✗ | `experimental` | `TASK_GO_TO_COORD_ANY_MEANS` (cíl, rychlost 1/2/3 = chůze/běh/sprint) chodí s animací, ověřeno 2026-12-11; `TASK_GO_STRAIGHT_TO_COORD` nespolehlivé (s časovým limitem stojí), `…_RELATIVE_TO_ENTITY` skáče; `GET_CLOSEST_PED` vrací i řidiče – přemístěný mimo auto je neviditelný a pevný → `IS_PED_IN_ANY_VEHICLE` je vyřadí; ostatní `TASK_*` neověřeny |
| Vozidla | ? | ? | ✗ | `unavailable` | 237 natives, nic neověřeno |
| Vstup hráče | ? | ? | ✗ | `unavailable` | `IS_CONTROL_PRESSED`, `GET_CONTROL_NORMAL` v tabulce; neověřeno |
| Události | ✗ | ✗ | ✗ | `unavailable` | jen UI a „shocking“ události; herní události (zásah, smrt) zjišťovat polováním stavu |
| Čas / tick | ✅ | ? | ✅ | `supported` (čtení) | `GET_GAME_TIMER` (ms), `GET_FRAME_COUNT`; `SET_CLOCK_TIME` neověřen |
| Perzistence | – | – | – | `unavailable` | hra offline; perzistence jen na straně serveru |
| Síťový režim hry | ✗ | ✗ | ✗ | `unavailable` | Xbox build bez online; multiplayer jen naším jádrem |
| **Synchronizace hráčů přes 6M** | ✅ | ✅ | ✅ | `experimental` | prototyp 2026-12-10: `sixm-game` se připojí (QUIC, dev token), posílá `PlayerState` každý snímek, server v režimu `client_movement` ověřuje; robot `sixm-sim follow` zobrazen na převzaté postavě, krouží a sleduje hráče (potvrzeno uživatelem vizuálně); po skoku při načtení 1 odmítnutí, korekce na serverovou pozici, spojení stabilní ~1 min. Doplněno v Úloze 5: natočení ve snapshotu (v9), chůze herní úlohou (chyba p50 ~1 m, teleport > 3 m). Chybí: vozidla (loutka v autě jen teleportuje), vlastní postavy |

## Zjištění důležitá pro architekturu
1. **Fyzika a kolize jsou jen ve hře.** Server nemá mapu, kolize ani terén, takže nemůže pohyb simulovat sám. → rozhodnuto 2026-12-10: klient posílá stav postavy, server ho ověřuje (`ROADMAP › Rozhodnutí: autorita nad pohybem`).
2. **Tick klienta je pod 30 Hz** (hra na testovacím PC ~25 fps, adaptér tikne v každém snímku) – klient musí snést nepravidelný tick; server 30 Hz zůstává.
3. **Vznik postav vyžaduje interní funkce enginu** (adresy závislé na buildu) – každý build hry = nová kalibrace.
4. **Synchronizace funguje i bez spawnu.** Převzetí existujících postav stačí na prototyp; pro hru potřebujeme vlastní vznik postav (model, vzhled) a animaci pohybu (`TASK_*` místo teleportu) – další úloha.

## Jak test zopakovat (dev)
1. Server: `SIXM_CLIENT_MOVEMENT=true` (+ `SIXM_CERT`, `SIXM_KEY`, `SIXM_DEV_TOKEN`), profil `perf` s `dev-insecure`.
2. Robot: `sixm-sim follow` se `SIXM_FOLLOW_START=x,y,z` u hráče (jinak je mimo AOI).
3. Hra: `sixm_game.dll` a `sixm-game.cfg` (`server = …`, `cert = …`) v `Larp\mods`, hra spuštěná s `SIXM_DEV_TOKEN` v prostředí; log `sixm-game.log` vedle DLL.
