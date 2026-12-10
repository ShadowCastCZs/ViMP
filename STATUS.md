# STATUS.md – 6M
(max ~30 řádků; staré sbal do jedné řádky)

**Aktualizováno:** 10. 12. 2026

- **Milník:** M0–M5 jádro – **Úlohy 1–4 hotové, M5 přijat 2026-12-10**. **Rozděláno: S1 spike napojení na hru** (rozsah „velký“: průzkum, měřicí plugin, prototyp synchronizace)
- **S1 (2026-12-10):** hra = Xbox Series build pod LarpCity (GPL); `sixm-game` (Windows DLL z `Larp\mods`, samostatný bez ViceHook): najde 6820 natives, tick háčkem na `PLAYER_PED_ID` (pokrytí 82 % snímků při ~25 fps hry), ve hře ověřeno čtení pozice/natočení/zdraví a zápis natočení/zdraví (pozice s posunem ~1 m), tabulka v `docs/adapter-capabilities.md`. **Rozhodnutí uživatele:** pohyb vlastní postavy počítá hra, klient posílá `PlayerState` (protokol v8), server ho ověřuje (režim `client_movement`, rychlost pěšky 12 / vozidlo 90 / svisle 60 m/s 🧪, skoky, pořadí, frekvence). `unsafe` jen v `sixm-game::ffi`, háček `retour` (BSD-2, s C knihovnou `libudis86`). Další: síť v `sixm-game` a zobrazení cizí postavy
- **Úloha 4 (M5, 2026-12-10):** `aoi::SpatialGrid`; v6 kvantizace 1/128 m (vlastní entita přesně); v7 delta snapshoty proti poslednímu potvrzenému ticku (historie na session max. 32 ticků / 4096 entit 🧪, klient skládá fail closed, stav max. 4096 entit, fuzz `snapshot_buffer`); byte budget 12 kB/s payloadu 🧪 s prioritou (zastarání × blízkost, ≥ 1 s přednostně, opakování hodnot po bázi → klient nikdy neukáže starší stav), metriky `deferred_changes`, `max_deferred_age`
- **Akceptace M5** (64 klientů, proxy RTT ~120 ms, v5 = před Úlohou 4 → M5):
  | Rozmístění | down kB/s průměr / špička (0 %) | down při 5 / 20 % | zastavení interpolace 5 / 20 % | tick p99 |
  |---|---|---|---|---|
  | 1000 m | 4,3 / 6,4 → 3,6 / 4,5 | 4,2 / 4,2 → 3,4 / 3,6 | 0,01 / 0,21 → 0,00 / 0,25 % | 175–292 → 314–501 µs |
  | 300 m | 14,6 / 20,8 → 8,0 / 10,7 | 14,4 / 13,8 → 7,2 / 6,1 | 0,45 / 27 → 4,8* / 1,3 % | 176–325 → 727–810 µs |
  | jeden bod | **29,5** / 29,6 → **14,2** / 14,2 | 29,2 / 19,1 → 13,9 / 12,0 | 24 / 94 → 0,4 / 19 % | 291–349 → 627–874 µs |
  Splněno: nejhorší případ ≤ 20 / 50 kB/s (14,2 / 14,7), bez ztráty 0 korekcí, korekce při ztrátě ≤ v5 (max. 0,07 %). *300 m / 5 %: ve dvou dřívějších bězích 0,00 % (šum). **Nesplněno relativně:** tick 2–4× pomalejší než v5 (průměr 62–124 → 125–462 µs; víc práce na hráče: kvantizace, třídění, rozdíl, priorita, historie), absolutně p99 < 0,9 ms při cíli 16 ms → **přijato s vysvětlením**. 1024 hráčů v jednom davu (tick 35–50 ms) mimo rozsah cíle 64 klientů → M7
- **Úloha 1 (2026-12-09):** workspace, lints, CI (fmt, clippy, test, deny, audit, fuzz), `sixm-proto` (bounded postcard), tick loop, session a centrální validace, QUIC (`quinn`, TLS 1.3, retry token, bez 0-RTT), `sixm-client`, `sixm-sim`, snapshoty v datagramech, interpolace (4 ticky 🧪), metriky (`METRICS`), AOI 150 m 🧪, `bench_world`, fuzz `decode`, mapa testů `docs/security-tests.md`. Spike transportu: QUIC potvrzen (ADR-0001)
- **Úloha 2 (2026-12-10):** `SnapshotAck` (v4), `Transport` traity (server i klient, paměťový transport), reconnect + retry handshaku po timeoutu (`RetryPolicy`), model hrozeb v1 (`SECURITY.md` §1, H1–H16), oprava H4 (kvóta spojení ve frontě do ticku), konfigurační soubor `SIXM_CONFIG`
- **Úloha 3 (M4, 2026-12-10):** `sixm-movement` (deterministický `step`, zlatý test Windows = Linux), protokol v5 `PlayerInput` (1–4 vstupy s redundancí, max. 18 B), server max. jeden vstup na hráče za tick, skóre porušení klesá o 1 / 10 s, klient `predict::Predictor` (historie 128, vyhlazení 0,7/tick, skok ≥ 2 m). Akceptace M4 (64 klientů, 1000 m): bez ztráty a při 5 % 0 korekcí, při 20 % 0,07–0,10 % (p99 0,45 m, bez skoků), upload 2,1–2,7 kB/s
- **Testy:** 162 výchozí, 237 s `--all-features`; fuzz `decode` 1,04M a `snapshot_buffer` 815k běhů bez pádu
- **Rozděláno:** – · **Blokátory:** –
