# TODO.md – 6M
(max ~30 řádků; hotové smaž nebo sbal)

## Teď (M0 / Úloha 1)
- [ ] Skill `fuzz-run`: doplnit krok s DLL AddressSanitizeru na Windows (viz `docs/security-tests.md`; změna konfigurace agenta – potvrdí uživatel)
- [ ] Další úloha: vybrat z ROADMAP (spike transportu, P1 bezpečnost)
- [ ] M5: grid místo O(n²) průchodu AOI; delty + kvantizace (64 klientů v jednom bodě = 28,5 kB/s > 20 kB/s)
- [ ] Skill `bench-report`: upravit na profil `perf` a řádek `METRICS` (změna konfigurace agenta – potvrdí uživatel)
- [ ] Profil `perf` + `dev-insecure` není release, ale binárka s test tokenem nesmí na veřejný server (SECURITY §3)
- [ ] Ověřit zpoždění interpolace (4 ticky) na skutečné síti při spiku; upravit ARCHITECTURE §4
- [ ] Rate limit nových spojení podle IP a ochrana proti opakovanému handshaku (SECURITY §8, P1); lifecycle události se v ticku zpracují bez stropu
- [ ] Regresní test timeoutu zápisu (klient nečte stream) – snapshoty jdou datagramy, stream nese jen `Welcome`/`Disconnect`, zatím nejde vyvolat
- [ ] Rozhodnout crypto backend `ring` vs. `aws-lc-rs` (ROADMAP › Rozhodnutí)
- [ ] Omezit logování odmítnutých zpráv (SECURITY §13, P1) – zatím `debug` na každou, `warn` jen při odpojení
- [ ] Porušení session nikdy neubývají ani v čase → nahradit skórováním v čase (SECURITY §6, P1)
- [ ] `connect` počítá rozpracované handshaky průchodem všech session (O(n), n ≤ max_clients) – při růstu limitu držet čítač
- [ ] Spike transportu podle ADR-0001 › Ověření (RTT, režie, ztráty), výsledek zapsat do ADR
- [ ] Konfigurační soubor (zatím jen env) – `AGENTS.md` › Konvence
- [ ] Model hrozeb v1 (`SECURITY.md` §1 upřesnit)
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
