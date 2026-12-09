# AGENTS.md – 6M

**Verze:** 0.4 · **Datum:** 9. 12. 2026

## Co je 6M
Serverové jádro multiplayeru (Rust) a klientské jádro pro LarpCity/Darner.
**Priorita:** výkonné, měřitelné a bezpečné serverové jádro. Launcher, vzhled menu, admin panel a scripting jsou vedlejší a přicházejí až po stabilním jádru.

## Dokumenty (načítej jen to, co task potřebuje)
| Soubor | Obsah | Kdy číst |
|---|---|---|
| `ROADMAP.md` | milníky, akceptace, **aktuální úloha**, otevřená rozhodnutí | vždy na začátku tasku |
| `ARCHITECTURE.md` | sync model, moduly, vlákna, transport, rozpočty | při práci na jádru, síti, replikaci |
| `SECURITY.md` | hrozby, požadavky P0/P1/P2, testy | při každé nové zprávě, oprávnění, vstupu od klienta |
| `TOOLING.md` | skills, subagenti, výběr modelu, úspora tokenů, `settings.json` | při nastavování prostředí nebo když se řeší model/skills |
| `STATUS.md`, `TODO.md` | stav a fronta práce (každý max ~30 řádků) | na začátku a na konci tasku |

> **Pozor:** Claude Code načítá automaticky `CLAUDE.md`. V kořeni repozitáře musí být `CLAUDE.md` s řádkem `@AGENTS.md`.

## Pravidla práce
1. Jeden task = **jeden měřitelný výsledek** + cílené testy.
2. Neprocházej opakovaně celý repozitář. Načti `AGENTS.md`, `ROADMAP.md` a jen soubory, kterých se task týká.
3. Nevymýšlej schopnosti LarpCity/Darner. Vše neověřené je `unavailable` nebo `experimental`.
4. Výkonnostní tvrzení jen s měřením (p95/p99 tick time, B/s na klienta). Čísla v dokumentech jsou hypotézy, dokud je neověří benchmark.
5. Po tasku aktualizuj `STATUS.md` a `TODO.md`. Co je rozhodnuto, zapiš do `ROADMAP.md` (sekce Rozhodnutí).

## Volba modelu a úspora tokenů (podrobně v `TOOLING.md`)
- Na lehké a mechanické věci stačí **nižší model** (formátování, drobné opravy, boilerplate, shrnutí výstupů a logů, aktualizace STATUS/TODO, prohledávání repozitáře).
- Běžná implementace: **střední**. Bezpečnostní review, návrh protokolu, ADR-001, lag compensation, architektura: **nejsilnější**.
- Začni nižším, přejdi výš až při dvou neúspěších nebo když se úkol dotýká bezpečnosti či protokolu.
- Výstupy příkazů vždy krátké (`cargo check`, `cargo test -q`, `| tail -n 40`). Velké soubory a logy nečti celé, použij Grep, rozsah řádků nebo subagenta.

## Bezpečnost – nepřekročitelná pravidla
- Klientovi se nikdy automaticky nedůvěřuje. Klient posílá **vstupy a požadavky**, nikdy výsledky.
- Každá nová síťová zpráva musí mít: definovanou strukturu, maximální velikost, validaci typů a rozsahů, limit frekvence a test (včetně chybného/příliš velkého vstupu).
- Žádná cesta ke změně herního stavu mimo centrální validační vrstvu.
- Chyba ověření = požadavek se odmítne (fail closed). Neznámé zprávy se zahodí.
- Žádný `unwrap`/`expect`/indexování bez kontroly na datech z vnějšku. Žádná alokace podle hodnoty od klienta bez horního limitu.
- Žádná vlastní kryptografie. Žádná tajemství ve zdrojovém kódu ani v logách.
- Nevypínej bezpečnostní kontroly ani „jen pro prototyp“. Dev zkratky jsou jen za feature flagem, který se nedá zapnout v release buildu (viz `SECURITY.md`, Politika prototypu).
- Bezpečnostní chyba se opraví dřív, než se přidá nová funkce, a dostane regresní test.

## Zeptej se před
- mazáním souborů, zásadní změnou architektury, změnou veřejného protokolu po jeho zmrazení,
- změnou produkčních dat, nevratnými operacemi,
- přidáním závislosti s `unsafe`, sítí nebo kryptografií (zapiš do ROADMAP › Rozhodnutí).

Běžné a vratné změny dělej autonomně.

## Definition of done (každý task)
- [ ] `cargo fmt`, `cargo clippy -- -D warnings`, `cargo test` projdou
- [ ] `cargo deny` / `cargo audit` bez nových nálezů
- [ ] nové zprávy mají limit, validaci a negativní test
- [ ] metriky (tick time, B/s) změřeny a nezhoršené, nebo je zhoršení vysvětleno
- [ ] `STATUS.md` a `TODO.md` aktualizovány

## Konvence (výchozí, lze změnit)
- Identifikátory a komentáře v kódu anglicky, dokumentace česky.
- Navržené crates: `sixm-proto` (zprávy, kódování, `#![forbid(unsafe_code)]`), `sixm-server`, `sixm-client`, `sixm-sim` (zátěžový simulátor a falešní klienti), později `sixm-adapter-*`.
- Konfigurace přes soubor + env, bezpečné výchozí hodnoty (server naslouchá jen na loopbacku, dokud to není explicitně změněno).
