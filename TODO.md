# TODO.md – 6M
(max ~30 řádků; hotové smaž nebo sbal)

## Teď (M0 / Úloha 1)
- [ ] Krok 3: QUIC transport (ADR-0001), síťová vlákna → `Server` přes omezený kanál, handshake s test tokenem za `dev-insecure`, simulovaní klienti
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
| (zatím žádná) | |

Každá zkratka za `dev-insecure` se sem zapíše hned při vzniku s odkazem na milník, který ji odstraní.

## Později
- [ ] S1 spike game adapteru (po M2)
- [ ] Poskytovatel identity (před M8)
- [ ] Revize 🧪 čísel v `ARCHITECTURE.md` (po M7)
