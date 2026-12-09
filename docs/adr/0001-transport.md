# ADR-0001: Transport
Stav: přijato 2026-12-09 (podmíněně: potvrdit spikem, viz Ověření)
Datum: 2026-12-09

## Kontext
Server potřebuje dva kanály. Kritické události musí dojít spolehlivě a v pořadí. Časté pohyby se posílají nespolehlivě a zastaralé se zahazují.
Požadavky P0 (`SECURITY.md` §7, §8): šifrování, integrita, ověření spojení a replay ochrana, a to **bez vlastní kryptografie**. Dále limity velikosti, limit neověřených spojení a idle timeout.
Rozpočty (`ARCHITECTURE.md` §1, 🧪): tick 30 Hz, datagram ≤ 1200 B bez IP fragmentace, downstream ≤ 20/50 KB/s, upstream ≤ 5 KB/s na klienta.

## Možnosti
| Možnost | Pro | Proti |
|---|---|---|
| **QUIC přes `quinn` + `rustls`** | TLS 1.3 v protokolu; spolehlivé streamy i nespolehlivé datagramy (RFC 9221); ověření adresy retry tokenem; limity streamů a spojení; zralá a hojně auditovaná knihovna | režie hlaviček a AEAD na každém paketu; datagramy podléhají congestion controlu; nutná správa certifikátu; head-of-line blocking uvnitř jednoho streamu |
| UDP + netcode-styl (`renet` + `renet_netcode`) | nízká režie; herní vzor s šifrovanými connect tokeny (pasuje k auth službě) | menší ekosystém a méně auditů; spolehlivou vrstvu a fragmentaci řeší knihovna s menší historií; ověření adresy jen přes token |
| Vlastní protokol nad UDP | plná kontrola | vlastní kryptografie a replay ochrana, porušuje P0 → **zamítnuto** |
| TCP / WebSocket | jednoduché | head-of-line blocking celého spojení, nevhodné pro pohyb → zamítnuto |

## Rozhodnutí
**QUIC přes `quinn`** (s `rustls`), za vlastním traitem `Transport` v `sixm-server` a `sixm-client`, aby šel vyměnit.
- **Pohyb, vstupy a snapshoty** jdou přes nespolehlivé QUIC datagramy. Zprávu, která se nevejde do `max_datagram_size()`, odesílatel odmítne a nefragmentuje ji.
- **Spolehlivé události** (handshake, chat, interakce, inventář) jdou přes jeden obousměrný stream na relaci, později podle potřeby přes několik streamů podle kategorie.
- **0-RTT je vypnuté** (replay).
- **Ověření adresy:** retry token je zapnutý vždy, nebo nejpozději od limitu neověřených spojení (P1).
- **Limity:** `max_concurrent_bidi/uni_streams` malé, `max_idle_timeout`, limit souběžných handshaků, receive okna podle rozpočtu.
- **Dev certifikát:** self-signed, klient pinuje jeho otisk z konfigurace. Verifier „přijmi cokoli“ se nepoužije ani za `dev-insecure`.

netcode-styl zůstává záložní variantou, pokud spike ukáže, že režie nebo congestion control QUIC datagramů rozpočet nesplní.

## Důsledky
- Nové závislosti `quinn`, `rustls`, crypto backend (`ring` nebo `aws-lc-rs`) a `tokio` (`unsafe`, síť, kryptografie) uživatel schválil 2026-12-09 spolu s tímto ADR. Při přidání je zapsat do `deny.toml`. Jiné síťové nebo krypto závislosti vyžadují nové schválení.
- Užitečná velikost datagramu je menší než 1200 B (QUIC hlavička + AEAD tag). Rozpočet v `ARCHITECTURE.md` §1 se počítá z `max_datagram_size()`, ne z MTU.
- Congestion control může datagramy zdržet nebo zahodit. Replikace s tím musí počítat (byte budget, priority) a neposílat víc, než transport pustí.
- Asynchronní runtime (`tokio`) běží jen v síťových vláknech. Do tick loopu vedou omezené kanály (`ARCHITECTURE.md` §3).
- Klient potřebuje bezpečně doručený otisk certifikátu (zatím konfigurace, později server directory nebo auth služba).

## Ověření
Spike v `sixm-sim` běží na loopbacku a přes userspace UDP proxy se ztrátou a jitterem:
1. RTT p50/p99 a režie bajtů na datagram při 30 Hz × 64 klientů.
2. Doručení datagramů a zotavení streamu při ztrátě 1 %, 5 % a 20 % a jitteru 50 ms.
3. CPU serveru na spojení (handshake a ustálený stav).

Hranice pro přijetí 🧪: režie ≤ 10 % payloadu 1000 B; pevně daná zátěž se vejde do downstream rozpočtu; žádný panic ani neomezený růst paměti.
Přehodnotit, pokud spike hranice nesplní, nebo po M7, když B/s či CPU na spojení překročí rozpočet.
