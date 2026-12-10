# Even Better Mail – prototyp e-mailového klienta nad Microsoft 365 a Outlookem

Klient pro Windows (později Android), který si načte poštu do šifrované místní databáze
a nabízí hledání jako v Gmailu:

- české tvary slov a hledání bez diakritiky (stemmer Snowball „czech“ 3.1.0, ručně přepsaný
  do Rustu a ověřený na celém referenčním slovníku Snowballu),
- části čísel (spisové značky, IČO, čísla faktur),
- operátory `from:`, `to:`, `subject:`, `label:`, `in:`, `is:`, `has:`, `filename:`,
  `after:`, `before:`, `newer_than:`, `older_than:`, fráze, `OR`, `-`, závorky,
- štítky = kategorie Outlooku, konverzace, klávesové zkratky Gmailu.

## Zdroje pošty

| Zdroj | Co potřebuje | Kde funguje |
|---|---|---|
| **Outlook v tomto počítači** | klasický Outlook přihlášený ke schránce; žádná registrace ani souhlas správce | Windows |
| **Microsoft 365** | registrace aplikace v Microsoft Entra správcem tenantu (návod pro správce zvlášť) | Windows, později Android |

Zdroj se volí při prvním spuštění (tlačítko „Účet“). Každý zdroj má vlastní databázi.

**Outlook v tomto počítači** čte poštu přes objektový model Outlooku (COM): všechna úložiště
v profilu Outlooku včetně připojených archivů PST (dotaz `in:pst`). Outlook může běžet na pozadí;
když neběží, aplikace ho spustí sama. Aby aplikace viděla celou schránku, musí ji Outlook držet
v počítači celou (nastavení účtu, posuvník offline pošty na „Vše“).

Obě cesty poštu **jen čtou**. Tlačítka Odpovědět, Odpovědět všem, Přeposlat, Nová zpráva
a Otevřít v Outlooku otevírají okno klasického Outlooku (s podpisem); odesílá se z Outlooku.
U zdroje Microsoft 365 se zpráva v Outlooku dohledá převodem identifikátoru
(`translateExchangeIds`, stačí oprávnění `User.Read`); bez klasického Outlooku se zpráva
otevře v Outlooku na webu.

## Struktura

| Složka | Obsah |
|---|---|
| `core/` | jádro: přihlášení (OAuth PKCE), Graph, synchronizace (delta i z Outlooku), SQLite/SQLCipher, index FTS5, hledání |
| `outlook/` | napojení na klasický Outlook (COM, pozdní vazba IDispatch), jen Windows; vlastní vlákno |
| `app/src-tauri/` | aplikace Tauri 2 (příkazy pro rozhraní) |
| `app/ui/` | rozhraní (HTML, CSS, JavaScript bez sestavovacích nástrojů) |
| `.github/workflows/` | automatické sestavení instalátoru pro Windows |

## Bezpečnost

- Data putují jen mezi zařízením a Microsoft 365, resp. Outlookem v témže počítači; žádný další server.
- Místní databáze je šifrovaná (SQLCipher); klíč je ve Správci přihlašovacích údajů Windows.
- Obnovovací token je uložen v téže šifrované databázi.
- HTML zprávy se zobrazují v izolovaném rámci bez skriptů a bez obrázků z internetu.
- Přehled „Diagnostika“ neobsahuje texty zpráv ani hesla (mohou v něm být názvy složek).

## Vývoj

```
cargo test -p posta-core -p posta-outlook   # testy (šifrovaná varianta)
cd app && npx @tauri-apps/cli@2 dev          # spuštění aplikace
```

Kontrolu kódu pro Windows lze spustit i jinde (potřebuje zdrojové kódy standardní knihovny):

```
RUSTC_BOOTSTRAP=1 cargo check -p posta-outlook --target x86_64-pc-windows-msvc -Zbuild-std=std,panic_abort
```

Interní identifikátor aplikace `cz.marcelkmet.posta` (i adresa pro návrat `cz.marcelkmet.posta://auth`)
a názvy balíčků `posta-*` zůstávají beze změny; na identifikátor odkazuje registrace v Entra.
