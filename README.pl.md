# pcompanion

[English](README.md) | **Polski**

Automat perkusyjny z sekwencerem krokowym, w stylu klasycznych maszyn perkusyjnych:
szesnaście instrumentów, wzorce A–H na siatce kroków, akcenty i swing. To węzeł
[recordera](https://github.com/sybir6502/recorder) w sieci LAN: sam go znajduje, gra
w tempie sesji i **w takt jego osi czasu** (start i stop razem z nagrywaniem), a nagranie
perkusji trafia na ścieżki recordera dokładnie tam, gdzie zagrała. Bez recordera gra
sam, we własnym tempie.

Status: **prototyp** (etap 11 w `docs/ARCHITECTURE.md` recordera).

## Jak to działa (dla początkujących)

- **Instrumenty** to wiersze siatki: stopa, werbel, klaśnięcie, rimshot, hi-hat
  zamknięty i otwarty, trzy tomy, crash, ride, krowi dzwonek, klawesy, shaker, konga,
  tamburyn.
- **Kroki** to kolumny: domyślnie 16 szesnastek, czyli jeden takt 4/4. Kliknięty krok
  świeci i instrument gra w tym miejscu taktu. Wzorzec gra w kółko.
- **Dynamika**: Shift+klik daje akcent (najgłośniej), prawy klik przełącza cicho,
  normalnie i akcent. Jaśniejszy kolor oznacza głośniejszy krok.
- **Swing**: co drugi krok gra trochę później i rytm zaczyna „bujać” (ok. 60–66 %).
- **Wzorce A–H**: kliknięcie pokazuje wzorzec i włącza go po końcu bieżącego (z Shift od
  razu), więc tak układa się zwrotkę, refren i przejście. Prawy klik na literze kopiuje
  albo czyści wzorzec. Na start A–D zawierają przykładowe rytmy: rock, disco, hip-hop
  i przejście na tomach.
- **Dogrywanie**: gdy przycisk „Dogrywaj” jest włączony, uderzenia w pady podczas grania
  trafiają do wzorca, wyrównane do najbliższego kroku.

## Pady i klawisze

| Co | Działanie |
|---|---|
| AKAI LPD8, program 1 (kanał 1), nuty 36–43 | instrumenty 1–8 |
| AKAI LPD8, program 2 (kanał 2) | instrumenty 9–16 |
| Perkusja General MIDI na kanale 10 | według mapy GM (36 stopa, 38 werbel, 42 hi-hat…) |
| `A S D F G H J K` | instrumenty 1–8 (`Shift` = akcent) |
| `Z X C V B N M ,` | instrumenty 9–16 |
| `Spacja` | start/stop |
| klik w nazwę instrumentu | zagraj i pokaż jego ustawienia |

Kanał i nuty padów zmienisz w panelu „Pady MIDI”. Program podpowiada nieprzypisaną nutę,
gdy jakiś pad wysyła coś innego.

## Własne sample

Zestawy leżą w `~/.local/share/pcompanion/kits/` (przycisk „Katalog zestawów”). Każdy
zestaw to podkatalog z plikami WAV (mono lub stereo, dowolna częstotliwość). Bez opisu
program rozpoznaje instrumenty po nazwach plików (`kick`, `snare`, `hat`, `open`,
`tom`, `crash`…). Plik `kit.json` pozwala nadać nazwy i zapisać licencję:

```json
{
  "name": "Moja perkusja",
  "author": "…",
  "license": "CC0 1.0",
  "source": "https://…",
  "instruments": [
    { "name": "Stopa", "file": "kick.wav" },
    { "name": "Werbel", "file": "snare.wav" },
    { "name": "Hi-hat zamknięty", "file": "hh_closed.wav", "choke": 1 },
    { "name": "Hi-hat otwarty", "file": "hh_open.wav", "choke": 1 }
  ]
}
```

Instrumenty z tym samym `choke` ucinają się nawzajem (zamknięty hi-hat ucisza otwarty).
Autor, licencja i źródło są widoczne w oknie. Wbudowany zestaw jest syntezowany
w programie (MIT), więc działa bez żadnych plików.

Dla każdego instrumentu można ustawić głośność, panoramę, strój (w półtonach, jak
w samplerze), długość wybrzmienia i wysyłkę na pogłos.

## Z recorderem

Po dołączeniu (pasek u góry, jak w kcompanion) perkusja gra w tempie sesji. Przycisk
„Graj z recorderem” sprawia, że rusza i staje razem z odtwarzaniem albo nagrywaniem
recordera, w jego taktach (od dowolnego miejsca na osi czasu). Recorder wysyła w tym celu
pakiet Sync (protokół w `docs/PROTOCOL.md` recordera). Starszy recorder bez Sync daje
tylko tempo, więc perkusja gra wtedy sama. Bez zaznaczenia „Z recorderem” też gra sama,
w tempie sesji.

## Uruchomienie

```bash
sudo apt install libjack-jackd2-dev pipewire-jack
```

Repozytorium recordera musi leżeć obok (`../recorder`), bo stamtąd pochodzą biblioteki
`dsp` i `netaudio`:

```bash
git clone https://github.com/sybir6502/recorder ../recorder
./install.sh
```

Skrypt buduje program i dodaje go do menu programów (z ikoną). Bez instalacji:
`cargo run --release`. Opcje: `--no-connect` zostawia porty JACK niepodłączone,
`--headless` gra z padów bez okna (Enter kończy).

Posłuchać wbudowanego zestawu można bez JACK i bez okna:

```bash
cargo run --release --example render -- wzorce.wav 100
```

Licencja: MIT.
