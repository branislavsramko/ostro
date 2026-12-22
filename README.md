# Ostro

Ostrov (notch) na hornom okraji obrazovky pre Windows: hudba, schránka, polica na súbory, rýchle ovládanie,
pripomienky, widgety, spúšťač appiek a ďalšie.

Appka je po anglicky. Slovenčinu, češtinu, nemčinu, španielčinu alebo francúzštinu si vyberieš v nastaveniach
(**Settings → General**, úplne dole).

## Čo je nové vo verzii 1.1.0

- Notch ukazuje batériu, na počítači bez batérie sa nezobrazí.
- Stránky sa prepínajú potiahnutím dvoma prstami do strany a prechod cez hudbu už neseká.
- Vlastné farby, okraj a zaoblenie, šesť jazykov.
- Dock dole má náhľady okien, vlastné pripnuté appky a nastavenie veľkosti, zväčšenia a skrývania.
- Nižšia spotreba pamäte.

## Inštalácia

1. Stiahni [Ostro-instalator.exe](https://github.com/branislavsramko/ostro/raw/main/Ostro-instalator.exe).
2. Spusti ho a potvrď inštaláciu. Práva správcu netreba.
3. Ak Windows ukáže „Systém Windows ochránil váš počítač“, klikni na **Ďalšie informácie → Napriek tomu spustiť**.
   Inštalátor nie je podpísaný, preto ho Windows nepozná.

Nová verzia sa nainštaluje rovnako cez starú. Odinštaluješ ju v nastaveniach Windows medzi appkami.

## Na čom funguje

| Zariadenie | Podpora |
|---|---|
| Windows 11, bežný počítač (x64) | áno, tu sa Ostro skúša |
| Windows 10 vo verzii 2004 a novšej (x64) | má fungovať, na skutočnom PC zatiaľ neskúšané |
| Windows 11 na procesore ARM | má fungovať cez vstavanú emuláciu, zatiaľ neskúšané |
| 32‑bitový Windows, Windows 10 na ARM, Windows 8 a starší | nie |
| macOS, Linux, Android, iPhone | nie |

Funkcie, ktoré počítač nemá (jas, Bluetooth, batéria), ostanú nedostupné a zvyšok funguje ďalej.
Panel s webom potrebuje WebView2 Runtime od Microsoftu. Windows 11 ho má, do Windows 10 ho môže byť treba doinštalovať.

## Súkromie

Dáta ostávajú v počítači, v `%APPDATA%\Ostro` a `%LOCALAPPDATA%\Ostro`. Texty piesní a počasie používajú internet,
až keď ich zapneš. História schránky je zapnutá, vypneš ju v nastaveniach.

## Zostavenie zo zdrojového kódu

Treba iba [rustup](https://rustup.rs), správny toolchain si stiahne sám.

```powershell
cargo build --release
```

Inštalátor je to isté exe pod iným názvom:

```powershell
Copy-Item target\release\ostro.exe Ostro-instalator.exe
```
