# ADR-0002: Formát serializace zpráv
Stav: přijato 2026-12-09
Datum: 2026-12-09

## Kontext
`sixm-proto` kóduje všechny zprávy mezi klientem a serverem. Požadavky P0 (`SECURITY.md` §7, §12):
- maximální velikost každé zprávy,
- bounded dekódování a žádná alokace podle délky od klienta,
- žádný panic na cizím vstupu,
- `#![forbid(unsafe_code)]` v crate,
- verze protokolu v handshaku.

Výkon (`ARCHITECTURE.md` §4–5): datagram ≤ 1200 B, později kvantizace a delta snapshoty (M5), takže hot path se časem posune k bitovému kódování.

## Možnosti
| Možnost | Pro | Proti |
|---|---|---|
| **`postcard` (serde)** | stabilní a zdokumentovaný drátový formát (1.x); malý výstup (varint); dekóduje ze slice; délky kolekcí jsou omezené velikostí vstupu | byte-aligned (pro kvantované pozice plýtvá bity); limity kolekcí musíme vynutit vlastními typy |
| Vlastní bit-packing (`BitWriter`/`BitReader`) | nejmenší výstup; přesná kontrola kvantizace a delt | vlastní kód dekodéru = víc chyb, nutný fuzz; pomalejší vývoj |
| `bincode` 2 | rychlý; globální `limit` | drátový formát méně formálně specifikovaný; limit jen globální, ne na kolekci |
| Protobuf (`prost`) | schéma, kompatibilita napříč jazyky | `repeated`/`bytes` bez limitů, generovaný kód, větší režie; jazykovou nezávislost nepotřebujeme |
| FlatBuffers / Cap'n Proto / `rkyv` | zero-copy | složitý verifier nebo `unsafe` cesty; víc plochy pro útok |
| `bitcode` | velmi malý a rychlý | formát není stabilní napříč verzemi crate → nevhodné pro verzovaný protokol |

## Rozhodnutí
**Fáze 1 (Úloha 1, M0–M4):** všechny zprávy se kódují přes **`postcard`**.
- **Rámec:** `msg_type: u8` + payload. Délku dává datagram, nebo u streamu prefix `u16`.
- **Limit velikosti** se kontroluje před dekódováním, pro každý typ zprávy zvlášť (`MAX_SIZE` konstanta u každé zprávy).
- **Kolekce** jen jako `BoundedVec<T, N>` / `BoundedString<N>` (vlastní serde typy v `sixm-proto`), které odmítnou víc než N prvků ještě před alokací. `Vec`/`String` bez limitu jsou v typech zpráv zakázané (clippy `disallowed_types`).
- **Dekódování** vrací `Result`. Zbylé bajty za zprávou jsou chyba. Neznámý `msg_type` se zahodí.
- **Verze protokolu** je `u16` v handshaku. Nesoulad znamená slušné odmítnutí.

**Fáze 2 (M5):** snapshoty, delty a vstupy přejdou na vlastní bounded bit-packing v `sixm-proto` (bez `unsafe`, s fuzz targetem). Řídicí a spolehlivé zprávy zůstanou na `postcard`. Přechod dostane vlastní ADR s měřením B/s.

Zamítnuto: `bincode` (slabší specifikace formátu, limit jen globální), protobuf (bez přínosu, nutné dolimitovat), zero-copy formáty (`unsafe` / složitost verifieru), `bitcode` (nestabilní formát).

## Důsledky
- Závislosti `serde` a `postcard` (bez sítě a kryptografie). Před přidáním ověřit `unsafe` a licenci přes `cargo deny`.
- Každá nová zpráva podle skillu `new-message`: `MAX_SIZE`, bounded typy, validace rozsahů, negativní test a fuzz vstup.
- Změna pořadí polí nebo typu je změna drátového formátu. Do zmrazení protokolu (M8) je povolená, jen se zvýší verze protokolu.
- Ve fázi 1 je snapshot větší, než bude po bit-packingu. B/s v Úloze 1 slouží jako baseline, ne jako cílová hodnota.

## Ověření
- Unit testy: round-trip; zpráva přes limit; zkrácený vstup; zbylé bajty; `BoundedVec` s N+1 prvky; neznámý typ.
- Fuzz target dekodéru (`cargo-fuzz`) v Úloze 1, krok 7, a v CI od M2.
- Měření: velikost snapshotu 1 entity a 64 entit v bajtech, B/s na klienta při 30 Hz (baseline pro fázi 2).

Přehodnotit v M5 (fáze 2), nebo dřív, když baseline B/s překročí 2× rozpočet a nedá se to vyřešit AOI.
