---
name: adapter-spike
description: Časově omezený spike S1 pro 6M - zjistit, co lze u LarpCity/Darner číst, řídit a ověřit, a vyplnit tabulku schopností.
model: sonnet
---

# adapter-spike

Cíl: zjistit, zda server může skutečně **vlastnit** klíčový herní stav. Nic nevymýšlej. Co není doložené, je `unavailable` nebo `experimental`.

1. **Časový limit:** zeptej se uživatele, kolik času/kroků spike dostane, a drž se ho.
2. **Zdroje:** zjisti, k čemu máme přístup (dokumentace, API, skripty, binárky). Pokud nic nemáš, požádej uživatele o vstupy a skonči. Nehádej.
3. Pro každou schopnost uveď, zda ji lze **číst**, **řídit** a **ověřit**, a **důkaz** (soubor, funkce, odkaz):
   pozice a pohyb hráče · zdraví/poškození · inventář · vznik a zánik entit · NPC (stav, řízení) · vozidla · události · čas/tick · perzistence.
4. Výstup: `docs/adapter-capabilities.md`

| Schopnost | Číst | Řídit | Ověřit | Stav | Důkaz |
|---|---|---|---|---|---|

Stav: `supported` / `experimental` / `unavailable`.

5. **Rozhodnutí:** může server vlastnit klíčový stav (pozice, zdraví, inventář)? Pokud ne, napiš dopad na `ARCHITECTURE.md` a **zeptej se uživatele** před změnou architektury.
6. Zapiš výsledek do `ROADMAP › Rozhodnutí` (řádka „Schopnosti LarpCity/Darner“).
