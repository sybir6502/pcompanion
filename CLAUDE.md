# Zasady projektu

- Rozmowa i dokumentacja po polsku; kod, komentarze i nazwy w kodzie po angielsku.
  Wyjątek: `README.md` jest po angielsku, a `README.pl.md` to jego polska wersja;
  przy zmianach aktualizować oba.
- Tylko Linux (Ubuntu), audio i MIDI przez API JACK (w praktyce PipeWire).
- pcompanion to węzeł recordera (repozytorium `sybir6502/recorder`): klocki DSP
  (`dsp::synth`, pogłos, limiter) i protokół sieciowy (`netaudio`, w tym pakiet Sync)
  bierzemy stamtąd jako zależności ze ścieżki `../recorder/crates/...`. Oba repozytoria
  leżą obok siebie w jednym katalogu. Nowe ogólne klocki DSP dopisujemy w `dsp`, nie tutaj.
- Plan etapów: `docs/ARCHITECTURE.md` w recorderze (etap 11). Aktualizuj go razem z tym
  repozytorium.
- Biblioteka (`src/lib.rs`) nie zależy od JACK ani od UI i jest testowana offline:
  `sound` (wbudowane brzmienia), `kit` (zestawy WAV, `kit.json`, ustawienia
  instrumentu), `pattern` (wzorce, swing), `engine` (głosy, sekwencer co do próbki, miks,
  kolejki), `midi` (pady LPD8, General MIDI), `config` (zapis ustawień).
  `src/audio.rs` to callback JACK: najpierw miks z sieci, z niego i z Sync pozycja osi
  czasu recordera, potem silnik i wysyłka. `src/main.rs` uruchamia całość, `src/gui.rs`
  (egui) to okno, a `src/gui/network.rs` pasek sieci. Teksty w oknie po polsku.
- `src/link.rs` i `src/discovery.rs` to kopie z kcompanion (tam są też w gcompanion
  i acompanion). Poprawki przenosimy do wszystkich. `link.rs` ma tu dodatkowo pole `sync`.
  Muzyk nie wpisuje żadnych adresów.
- Czas: sekwencer liczy w ćwierćnutach. Z recorderem pozycja to
  (oś czasu − początek siatki) × tempo, a oś czasu w bloku to ramka miksu grana teraz
  (historia odtwarzania) minus przesunięcie z Sync. Strumień do recordera ma `heard`
  bez opóźnienia, bo perkusja i miks wychodzą razem. Limiter opóźnia wyjście, więc
  sekwencer gra o tyle do przodu.

## Wątek audio (callback JACK i wszystko, co wywołuje)

- Zero alokacji, locków, I/O, logowania i panik na danych wejściowych. Testy uruchamiają
  kod czasu rzeczywistego wewnątrz `assert_no_alloc`.
- Komunikacja z resztą programu tylko przez kolejki `rtrb`. Wzorce jadą przez kolejkę
  w całości (tablice, bez alokacji), a wymienione dźwięki i pogłosy wracają kolejką
  do zwolnienia w wątku okna.
- Dane z MIDI, z sieci i z plików są niezaufane: każdy komunikat jest walidowany przy
  dekodowaniu, wartości przycinane do zakresów.

## Przed commitem

`cargo fmt`, `cargo clippy --all-targets`, `cargo test` bez błędów i ostrzeżeń.
`PCOMPANION_SCREENSHOT=plik.ppm` zapisuje zrzut okna i zamyka program (przydaje się do
sprawdzania układu ze skryptu; okno musi być widoczne na ekranie).
