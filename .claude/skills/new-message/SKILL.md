---
name: new-message
description: Checklist pro přidání nové síťové zprávy v 6M - struktura, limity, validace, rate limit, negativní testy a fuzz.
model: sonnet
---

# new-message

Každá nová síťová zpráva musí splnit všechno níže. Nic nevynechávej kvůli prototypu.

1. **Definice** v `sixm-proto`: struktura, popis polí, verze protokolu dotčená změnou.
2. **Směr a doručení:** klient→server nebo server→klient; spolehlivé v pořadí (události) nebo nespolehlivé (časté pohyby, zastaralé zahodit).
3. **Maximální velikost** jako konstanta. Velikost listů a řetězců má horní limit. Žádná alokace podle hodnoty od klienta bez limitu.
4. **Bounded dekódování:** žádné `unwrap`/`expect`/nekontrolované indexování, `checked_*` na aritmetice.
5. **Centrální validace** (jediné místo): existuje typ, hráč smí zprávu poslat, správné datové typy a rozsahy, správné pořadí (sekvence), frekvence, soulad s aktuálním stavem hry. Zprávy od klienta jsou **požadavky**, ne výsledky.
6. **Rate limit** pro tento typ zprávy.
7. **Chování při chybě:** odmítnout (fail closed), bezpečnostní událost do logu bez citlivých dat, při opakování omezit nebo odpojit.
8. **Negativní testy:** neúplná zpráva, příliš velká, neplatné hodnoty, špatné pořadí, špatný stav, neoprávněný odesílatel, replay.
9. **Fuzz:** zpráva je pokrytá fuzz targetem dekodéru.
10. **Metrika:** velikost a četnost zprávy se započítá do B/s na klienta.

Na konci vypiš odškrtnutý seznam 1–10 (jedna řádka každý bod).
