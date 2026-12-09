# TODO.md – 6M
(max ~30 řádků; hotové smaž nebo sbal)

## Teď (M0)
- [ ] Spike transportu podle ADR-0001 › Ověření (RTT, režie, ztráty), výsledek zapsat do ADR
- [ ] Rust workspace, CI (fmt, clippy, test, `cargo deny`, `cargo audit`)
- [ ] `sixm-proto`: rámování zpráv, max. velikosti, bounded dekódování, verze protokolu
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
