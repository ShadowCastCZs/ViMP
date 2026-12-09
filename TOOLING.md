# TOOLING.md – Claude Code, skills a úspora tokenů

**Verze:** 0.4 · **Datum:** 9. 12. 2026
Cíl: agent načítá co nejméně kontextu, drahý model se používá jen tam, kde se vyplatí, a výstupy příkazů jsou krátké.
Názvy modelů a nastavení si ověř v aktuálním Claude Code (`/model`, `/help`). Mění se.

## 1. Vstupní bod: CLAUDE.md
Claude Code automaticky načítá **`CLAUDE.md`**, ne `AGENTS.md`. V kořeni repozitáře vytvoř `CLAUDE.md`:

```
@AGENTS.md
```

Drž ho pod ~100 řádky. Podrobnosti patří do `ROADMAP/ARCHITECTURE/SECURITY.md`, které se načtou jen na vyžádání. Pravidla pro konkrétní crate dej do `crates/<crate>/CLAUDE.md`, načtou se jen při práci v té složce (např. `sixm-proto`: „každá zpráva má max. velikost, `#![forbid(unsafe_code)]`“).

## 2. Struktura `.claude/`
```
.claude/
  settings.json          # deny pravidla, hooky, výchozí model
  skills/
    milestone-task/SKILL.md
    new-message/SKILL.md
    security-review/SKILL.md
    bench-report/SKILL.md
    fuzz-run/SKILL.md
    adr/SKILL.md
    adapter-spike/SKILL.md
  agents/
    security-reviewer.md
    log-summarizer.md
```
Hotová šablona celé této složky je v balíčku vedle dokumentů (`.claude/`, `CLAUDE.md`, `STATUS.md`, `TODO.md`). Zkopíruj ji do kořene repozitáře. Frontmatter skills obsahuje `model:` a u review i `allowed-tools`. Pokud některý klíč tvoje verze Claude Code nepodporuje, ověř to v M0 (ROADMAP › Rozhodnutí) a model přepínej ručně.

Skills držet **úzké**. V kontextu je pořád jen krátký popis, celé tělo se načte až při použití. Každý popis jedna věta, každé tělo do ~60 řádků. Každý další skill nebo plugin přidává svůj popis do každého tasku, proto neinstaluj nic navíc „pro jistotu“.

## 3. Skills a doporučený model
| Skill | Co dělá | Od milníku | Model |
|---|---|---|---|
| `milestone-task` | načte jen aktuální úlohu z `ROADMAP.md`, `STATUS.md`, `TODO.md`; na konci projde Definition of done a zapíše stav | M0 | **nižší** |
| `new-message` | checklist nové zprávy: struktura, max velikost, validace, negativní test, fuzz target, rate limit | M1 | střední |
| `security-review` | kontroluje **jen diff** proti `SECURITY.md` (P0/P1/P2), výstup tabulkou nálezů | M1 | **nejsilnější** |
| `bench-report` | spustí benchmark/load sim a vypíše kompaktní tabulku p95/p99 a B/s na klienta proti rozpočtům | M1 (hlavně M5–M7) | **nižší** (čte čísla) |
| `fuzz-run` | časově omezený `cargo-fuzz`, minimalizace pádu, vytvoření regresního testu | M2 | střední |
| `adr` | krátká šablona rozhodnutí (kontext, volby, rozhodnutí, důsledky) | M0 | střední (nejsilnější u ADR-001) |
| `adapter-spike` | postup pro S1: zjistit schopnosti LarpCity/Darner, vyplnit tabulku `supported/experimental/unavailable` | S1 | střední |

Až v M9: `sandbox-review`, `admin-rbac-check` (do té doby by jen zabíraly kontext).

Požadovaný model u skillu nastav ve frontmatteru, pokud ho tvoje verze Claude Code podporuje. Jinak ho přepni ručně (`/model`).

## 4. Volba modelu (nižší stačí na lehké věci)
| Typ práce | Model | Proč |
|---|---|---|
| formátování, přejmenování, drobné opravy, boilerplate, doplnění testů podle vzoru | **nižší** | mechanické, vratné, ověří je kompilátor a testy |
| čtení výstupu testů/benchmarků a souhrn, aktualizace `STATUS.md`/`TODO.md`, shrnutí logů | **nižší** (subagent) | jen komprimuje, nerozhoduje |
| prohledání repozitáře, nalezení souborů (`Explore`) | **nižší** | vrací jen závěr |
| běžná implementace funkce podle jasné specifikace (nové zprávy, replikace, interpolace) | **střední** | hlavní pracovní kůň |
| ladění nejasných chyb, výkonnostní optimalizace, concurrency | střední, při neúspěchu **nejsilnější** | |
| **bezpečnostní review, návrh protokolu, ADR-001, lag compensation, sandbox, architektura** | **nejsilnější** | chyba je drahá a těžko viditelná |
| plánování větší změny (plan mode) | **nejsilnější**, implementace pak střední | |

**Pravidlo:** začni nižším modelem. Přejdi výš, pokud dvakrát selže, úkol zasahuje do bezpečnosti, protokolu nebo architektury, nebo když chyba nejde zachytit testem. Silnější model je levnější než dvě kola oprav špatného návrhu, ale ne u mechanické práce.

## 5. Subagenti (`.claude/agents/`)
- **`security-reviewer`**: model nejsilnější, jen čtení (Read, Grep, Glob, Bash omezené na `git diff`). Vrací tabulku nálezů, žádný kód.
- **`log-summarizer`**: model nižší, jen čtení. Dostane výstup testu/benchmarku a vrátí ≤ 15 řádků.
- **`Explore`** (vestavěný): široké prohledání repozitáře, vrací jen závěr.
Subagent má vlastní kontext. Do hlavního vlákna se vrací jen krátký výsledek.

## 6. `.claude/settings.json` (základ)
```json
{
  "permissions": {
    "deny": [
      "Read(./target/**)",
      "Read(./Cargo.lock)",
      "Read(./fuzz/corpus/**)",
      "Read(./fuzz/artifacts/**)",
      "Read(./**/*.pcap)",
      "Read(./bench-results/**)",
      "Read(./.env*)"
    ]
  },
  "hooks": {
    "PostToolUse": [
      { "matcher": "Edit|Write",
        "hooks": [ { "type": "command", "command": "cargo fmt --quiet" } ] }
    ]
  }
}
```
Syntaxi hooků a pravidel ověř v aktuální dokumentaci. Hook s `fmt` šetří tokeny, protože agent nemusí formátování sám opravovat. `clippy` raději nespouštěj po každé editaci (pomalé a hlučné), dej ho do skillu `milestone-task` na konec tasku.

## 7. Úspora tokenů v praxi
1. **Krátký výstup příkazů.** `cargo check` místo `build`, `cargo test -q`, `… 2>&1 | tail -n 40`. Benchmarky vypisují jen souhrn.
2. **Cílené testy.** `cargo test -p sixm-proto name`, celé testy až na konci tasku.
3. **Nečíst celé soubory.** Grep a čtení rozsahu řádků, `Explore` pro širší hledání.
4. **Jeden task = jeden cíl.** Mezi nezávislými úlohami `/clear`. U dlouhé úlohy `/compact` s pokynem, co zachovat.
5. **Plan mode** u větších změn, ať se nepíše kód špatným směrem.
6. **`STATUS.md` a `TODO.md` max ~30 řádků.** Starý obsah sbalit.
7. **Žádné neověřené integrace.** Co není nutné pro aktuální milník, nezapínej (MCP servery, pluginy).
8. **Cache-friendly práce.** Neměň `CLAUDE.md` a systémové nastavení zbytečně uprostřed tasku, drž ustálený prefix.
9. **Neposílej velké logy.** Nejdřív je filtruj skriptem nebo `log-summarizer`.

## 8. Kdy co zavést
| Milník | Zavést |
|---|---|
| M0 | `CLAUDE.md` (import `AGENTS.md`), `settings.json` s deny a hookem, skills `milestone-task`, `adr` |
| M1 | `new-message`, `security-review`, `security-reviewer`, `log-summarizer`, `bench-report` |
| M2 | `fuzz-run` |
| S1 | `adapter-spike` |
| M9 | `sandbox-review`, `admin-rbac-check` |
