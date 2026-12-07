# Even Better Mail – prototyp e-mailového klienta pro Microsoft 365

Klient pro Windows (později Android), který si stáhne poštu ze schránky v Microsoft 365
přes Microsoft Graph do šifrované místní databáze a nabízí hledání jako v Gmailu:

- české tvary slov a hledání bez diakritiky (stemmer Snowball „czech“ 3.1.0, ručně přepsaný
  do Rustu a ověřený na celém referenčním slovníku Snowballu),
- části čísel (spisové značky, IČO, čísla faktur),
- operátory `from:`, `to:`, `subject:`, `label:`, `in:`, `is:`, `has:`, `filename:`,
  `after:`, `before:`, `newer_than:`, `older_than:`, fráze, `OR`, `-`, závorky,
- štítky = kategorie Outlooku, konverzace, klávesové zkratky Gmailu.

Prototyp poštu **jen čte** (oprávnění `Mail.Read`). Nic neodesílá a nic ve schránce nemění.

## Struktura

| Složka | Obsah |
|---|---|
| `core/` | jádro: přihlášení (OAuth PKCE), Graph, synchronizace (delta), SQLite/SQLCipher, index FTS5, hledání |
| `app/src-tauri/` | aplikace Tauri 2 (příkazy pro rozhraní) |
| `app/ui/` | rozhraní (HTML, CSS, JavaScript bez sestavovacích nástrojů) |
| `.github/workflows/` | automatické sestavení instalátoru pro Windows |

## Bezpečnost

- Data putují jen mezi zařízením a Microsoft 365; žádný další server.
- Místní databáze je šifrovaná (SQLCipher); klíč je ve Správci přihlašovacích údajů Windows.
- Obnovovací token je uložen v téže šifrované databázi.
- HTML zprávy se zobrazují v izolovaném rámci bez skriptů a bez obrázků z internetu.

## Vývoj

```
cargo test -p posta-core            # testy jádra (šifrovaná varianta)
cd app && npx @tauri-apps/cli@2 dev # spuštění aplikace
```

Registraci aplikace v Microsoft Entra popisuje samostatný návod pro správce.
Interní identifikátor aplikace `cz.marcelkmet.posta` (i adresa pro návrat `cz.marcelkmet.posta://auth`)
a názvy balíčků `posta-*` zůstávají beze změny; na identifikátor odkazuje registrace v Entra.
