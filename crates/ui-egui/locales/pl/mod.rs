//! Polish (`pl`) first-pass interface catalog. Original AI-assisted wording from SoundCraft's
//! English source. The original catalog was reviewed by the contributor, a native Polish speaker.
//! Later changes are identified in ATTRIBUTION.md. Missing entries deliberately fall back to English.

/// Returns the Polish translation for a source-language UI string.
pub(super) fn translate(source: &str) -> Option<&'static str> {
    Some(match source {
        " \"{name}\" is used by {users}" => " „{name}” jest używany przez {users}",
        " It is used by {users}" => " Jest używany przez {users}",
        " The file stays on disk." => " Plik pozostaje na dysku.",
        " The files stay on disk." => " Pliki pozostają na dysku.",
        " The tracks inside the folder stay in the session." => " Ścieżki wewnątrz folderu pozostają w sesji.",
        " These plugins lose the audio they play: {plugins}." => " Te wtyczki utracą odtwarzany materiał dźwiękowy: {plugins}.",
        " They are used by {users}" => " Są używane przez {users}",
        " This plugin loses the audio it plays: {plugin}." => " Ta wtyczka utraci odtwarzany materiał dźwiękowy: {plugin}.",
        " samples" => " próbk.",
        " {n} of the files are used by {users}" => " {n} z tych plików jest używanych przez {users}",
        "+" => "+",
        "1" => "1",
        "1 bar" => "1 takt",
        "1 clip" => "1 klip",
        "1 clip was not stretched: its audio file is missing" => "Nie rozciągnięto 1 klipu: brakuje pliku dźwiękowego",
        "1 file" => "1 plik",
        "1/16 note" => "Szesnastka",
        "1/2 note" => "Półnuta",
        "1/32 note" => "Trzydziestodwójka",
        "1/4 note" => "Ćwierćnuta",
        "1/64 note" => "Sześćdziesięcioczwórka",
        "1/8 note" => "Ósemka",
        "1st Order Ambisonics" => "Ambisonika 1. rzędu",
        "2" => "2",
        "2nd Order Ambisonics" => "Ambisonika 2. rzędu",
        "3" => "3",
        "3rd Order Ambisonics" => "Ambisonika 3. rzędu",
        "4" => "4",
        "4th Order Ambisonics" => "Ambisonika 4. rzędu",
        "5" => "5",
        "5.0" => "5.0",
        "5.0.2" => "5.0.2",
        "5.0.4" => "5.0.4",
        "5.1" => "5.1",
        "5.1.2" => "5.1.2",
        "5.1.4" => "5.1.4",
        "5th Order Ambisonics" => "Ambisonika 5. rzędu",
        "6.0" => "6.0",
        "6.1" => "6.1",
        "6th Order Ambisonics" => "Ambisonika 6. rzędu",
        "7.0" => "7.0",
        "7.0 SDDS" => "7.0 SDDS",
        "7.0.2" => "7.0.2",
        "7.0.4" => "7.0.4",
        "7.0.6" => "7.0.6",
        "7.1" => "7.1",
        "7.1 SDDS" => "7.1 SDDS",
        "7.1.2" => "7.1.2",
        "7.1.4" => "7.1.4",
        "7.1.6" => "7.1.6",
        "7th Order Ambisonics" => "Ambisonika 7. rzędu",
        "9.0.4" => "9.0.4",
        "9.0.6" => "9.0.6",
        "9.1.4" => "9.1.4",
        "9.1.6" => "9.1.6",
        "A take recorded into a Media Folder stays on disk while the Media Catalog is off: save your work, turn the Media Catalog back on and restart SoundCraft, then recover “{name}” again to place it." => {
            "Ujęcie nagrane do folderu mediów pozostaje na dysku, gdy katalog mediów jest wyłączony. Zapisz pracę, włącz ponownie katalog mediów, uruchom ponownie SoundCraft i ponownie odzyskaj „{name}”, aby umieścić je w sesji."
        }
        "A take recorded into a Media Folder that isn't connected stays on disk: save your work, reconnect that folder and restart SoundCraft, then recover “{name}” again to place it." => {
            "Ujęcie nagrane do niepodłączonego folderu mediów pozostaje na dysku. Zapisz pracę, ponownie podłącz ten folder, uruchom ponownie SoundCraft i ponownie odzyskaj „{name}”, aby umieścić je w sesji."
        }
        "A take recorded into a folder that is no longer in the Media Folders list stays on disk: save your work, add that folder back to the Media Folders list in Settings, then recover “{name}” again to place it." => {
            "Ujęcie nagrane do folderu, którego nie ma już na liście folderów mediów, pozostaje na dysku. Zapisz pracę, dodaj ponownie ten folder do listy w Ustawieniach i ponownie odzyskaj „{name}”, aby umieścić je w sesji."
        }
        "AFL (After Fader Listen)" => "AFL (odsłuch za tłumikiem)",
        "ARA Note Overlay" => "Nakładka nut ARA",
        "ARA Plugins" => "Wtyczki ARA",
        "Ableton Link" => "Ableton Link",
        "About SoundCraft" => "O SoundCraft",
        "Accent" => "Akcent",
        "Activate HEAT" => "Aktywuj HEAT",
        "Add Key Change..." => "Dodaj zmianę tonacji...",
        "Add a row below" => "Dodaj wiersz poniżej",
        "Adds ±1 LSB triangular dither when writing 16- or 24-bit files. Leave it off when the master chain already dithers." => {
            "Dodaje dither trójkątny ±1 LSB przy zapisie plików 16- lub 24-bitowych. Pozostaw tę opcję wyłączoną, jeśli tor sumy już stosuje dither."
        }
        "After Playback" => "Po odtworzeniu",
        "All" => "Wszystko",
        "All Automation" => "Cała automatyka",
        "All MIDI Notes Off" => "Wyłącz wszystkie nuty MIDI",
        "All Marker Rulers" => "Wszystkie linijki znaczników",
        "Another preset already uses this file name" => "Inny preset już używa tej nazwy pliku",
        "Appearance" => "Wygląd",
        "Apply" => "Zastosuj",
        "Arrange" => "Rozmieść",
        "At Selection" => "W miejscu zaznaczenia",
        "At Transients" => "W punktach transjentów",
        "Attribute preset" => "Preset atrybutów",
        "Attributes" => "Atrybuty",
        "Audio as MIDI" => "Dźwięk jako MIDI",
        "Audio file" => "Plik dźwiękowy",
        "Audio relinked" => "Przywrócono powiązanie z plikiem dźwiękowym",
        "Audio sources that will stay linked outside the copy: {}." => "Źródła dźwięku, które pozostaną powiązane z plikami poza kopią: {}.",
        "Audio..." => "Dźwięk...",
        "AudioSuite" => "AudioSuite",
        "Auto Backup" => "Automatyczna kopia zapasowa",
        "Auto-Spot Clips" => "Automatyczne pozycjonowanie klipów",
        "Auto-Update Active Configuration" => "Automatycznie aktualizuj aktywną konfigurację",
        "Auto-update configuration" => "Automatycznie aktualizuj konfigurację",
        "Automation" => "Automatyka",
        "Automation Follows Edit" => "Automatyka podąża za edycją",
        "Autosave failed: {e}" => "Automatyczny zapis nie powiódł się: {e}",
        "BF-76" => "BF-76",
        "Bars per system" => "Takty na system",
        "Bars|Beats" => "Takty|Uderzenia",
        "Beat Detective" => "Wykrywanie rytmu",
        "Big Counter" => "Duży licznik",
        "Bit Depth" => "Głębia bitowa",
        "Blank session" => "Pusta sesja",
        "Bounce Mix..." => "Eksportuj miks...",
        "Bounce is available." => "Eksport miksu jest dostępny.",
        "Bounce..." => "Eksportuj...",
        "Bounces the edit selection, or the whole session when nothing is selected." => {
            "Eksportuje miks zaznaczenia edycyjnego, a gdy niczego nie zaznaczono – całej sesji."
        }
        "Bring to Front" => "Przenieś na wierzch",
        "Browse…" => "Przeglądaj…",
        "Browse… isn't available on this page yet: type the folder's path." => {
            "Przeglądaj… nie jest jeszcze dostępne na tej stronie: wpisz ścieżkę folderu."
        }
        "Built-in" => "Wbudowane",
        "Busses: {names}" => "Szyny: {names}",
        "Bypass" => "Pomiń",
        "Bypass Inserts" => "Pomiń inserty",
        "Calibration Mode" => "Tryb kalibracji",
        "Can't Redo" => "Nie można ponowić",
        "Can't Undo" => "Nie można cofnąć",
        "Cancel" => "Anuluj",
        "Capture..." => "Przechwyć...",
        "Cascade" => "Kaskadowo",
        "Center Playhead" => "Głowica odtwarzania na środku",
        "Change Duration..." => "Zmień czas trwania...",
        "Change Edit to Match Timeline" => "Dopasuj zaznaczenie edycyjne do osi czasu",
        "Change Meter..." => "Zmień metrum...",
        "Change Timeline to Match Edit" => "Dopasuj zaznaczenie osi czasu do edycyjnego",
        "Change Track Width" => "Zmień konfigurację kanałów ścieżki",
        "Change Velocity..." => "Zmień dynamikę nut...",
        "Channel Name" => "Nazwa kanału",
        "Channel Strip" => "Tor kanałowy",
        "Channel format" => "Format kanałów",
        "Check for Updates…" => "Sprawdź aktualizacje…",
        "Chord Symbols" => "Symbole akordów",
        "Clear" => "Wyczyść",
        "Clear All Clip Indicators" => "Skasuj wszystkie wskaźniki przesterowania",
        "Clear All Solos" => "Wyłącz wszystkie tryby solo",
        "Clear Recent" => "Wyczyść listę ostatnich sesji",
        "Clear Special" => "Wyczyść specjalnie",
        "Clear Trim Automation" => "Wyczyść automatykę korekt",
        "Click" => "Metronom",
        "Click on the beat to set the tempo" => "Klikaj w rytmie, aby ustawić tempo",
        "Click/Countoff..." => "Metronom / odliczanie...",
        "Clip" => "Klip",
        "Clip Effects" => "Efekty klipu",
        "Clip Effects Status" => "Stan efektów klipu",
        "Clip Gain" => "Wzmocnienie klipu",
        "Clip Gain Info" => "Informacja o wzmocnieniu klipu",
        "Clip Gain Line" => "Linia wzmocnienia klipu",
        "Clip Groups..." => "Grupy klipów...",
        "Clip List" => "Lista klipów",
        "Clip end pad ms" => "Margines na końcu klipu (ms)",
        "Clip start pad ms" => "Margines na początku klipu (ms)",
        "Close All Workspaces" => "Zamknij wszystkie obszary robocze",
        "Close Session" => "Zamknij sesję",
        "Close Window" => "Zamknij okno",
        "Close “{name}” without saving?" => "Zamknąć „{name}” bez zapisywania?",
        "Coalesce Clip Gain to Volume Automation" => "Przenieś wzmocnienie klipu do automatyki głośności",
        "Coalesce Pan Guide Automation" => "Scal automatykę prowadnic panoramy",
        "Coalesce Trim Automation" => "Scal automatykę korekt",
        "Coalesce VCA Controller Automation" => "Scal automatykę kontrolera VCA",
        "Coalesce Volume Automation to Clip Gain" => "Przenieś automatykę głośności do wzmocnienia klipu",
        "Collaboration" => "Współpraca",
        "Color Palette" => "Paleta kolorów",
        "Comments" => "Komentarze",
        "Commit..." => "Utrwal...",
        "Composer" => "Kompozytor",
        "Composite Playlist" => "Złożona lista automatyki",
        "Configurations" => "Konfiguracje",
        "Conform to Tempo" => "Dopasuj do tempa",
        "Consolidate" => "Skonsoliduj",
        "Constant..." => "Stałe...",
        "Continuous" => "Ciągłe",
        "Control-click to toggle Loop Playback when stopped" => {
            "Kliknij z naciśniętym Control, aby przełączyć odtwarzanie w pętli podczas zatrzymania"
        }
        "Convert Aux to Routing Folder" => "Konwertuj ścieżkę Aux na folder sygnałowy",
        "Convert Clip Gain to Volume Automation" => "Konwertuj wzmocnienie klipu na automatykę głośności",
        "Convert Volume Automation to Clip Gain" => "Konwertuj automatykę głośności na wzmocnienie klipu",
        "Copy" => "Kopiuj",
        "Copy Selection to..." => "Kopiuj zaznaczenie do...",
        "Copy Special" => "Kopiuj specjalnie",
        "Copy to" => "Kopiuj do",
        "Copy to Send..." => "Kopiuj na wysyłkę...",
        "Copy/Move Indicators" => "Wskaźniki kopiowania i przenoszenia",
        "Could not load the preset" => "Nie udało się wczytać presetu",
        "Could not preserve the unplaced recording. The session was not changed." => {
            "Nie udało się zachować nagrania, którego nie umieszczono w sesji. Sesja pozostała bez zmian."
        }
        "Could not save the preset" => "Nie udało się zapisać presetu",
        "Couldn't keep the open session's unsaved changes, so nothing was recovered. Save the open session, then recover again." => {
            "Nie udało się zachować niezapisanych zmian otwartej sesji, więc niczego nie odzyskano. Zapisz otwartą sesję i spróbuj ponownie."
        }
        "Couldn't recover “{name}”: {e}" => "Nie udało się odzyskać „{name}”: {e}",
        "Count Off" => "Odliczanie",
        "Counters" => "Liczniki",
        "Create" => "Utwórz",
        "Create Click Track" => "Utwórz ścieżkę metronomu",
        "Create up to 128 tracks at a time." => "Utwórz do 128 ścieżek naraz.",
        "Create..." => "Utwórz...",
        "Current Feet+Frames Position..." => "Bieżąca pozycja w stopach i klatkach...",
        "Current Time" => "Bieżący czas",
        "Current Timecode Position..." => "Bieżąca pozycja kodu czasowego...",
        "Custom" => "Niestandardowy",
        "Custom is the last set of colors of your own." => "Ustawienie niestandardowe to ostatni używany zestaw kolorów własnych.",
        "Cut" => "Wytnij",
        "Cut Special" => "Wytnij specjalnie",
        "Cut Time..." => "Wytnij czas...",
        "Czech" => "Czeski",
        "D-Verb" => "D-Verb",
        "DC Offset Removal" => "Usuwanie składowej stałej",
        "Dashboard..." => "Pulpit...",
        "Default" => "Domyślny",
        "Delay" => "Opóźnienie",
        "Delay Compensation" => "Kompensacja opóźnień",
        "Delete" => "Usuń",
        "Delete the track \"{name}\"?" => "Usunąć ścieżkę „{name}”?",
        "Delete {n} tracks ({names})?" => "Usunąć ścieżki (liczba: {n}; {names})?",
        "Demo session" => "Sesja demonstracyjna",
        "Designate as Target Playlist" => "Ustaw jako docelową listę ujęć",
        "Destructive Record" => "Nagrywanie destrukcyjne",
        "DestructivePunch" => "DestructivePunch",
        "Dim text" => "Przygaszony tekst",
        "Disk Allocation..." => "Przydział dysków...",
        "Disk Usage" => "Użycie dysku",
        "Display on All Channels" => "Wyświetl na wszystkich kanałach",
        "Dither (TPDF)" => "Dither (TPDF)",
        "Don't Save" => "Nie zapisuj",
        "Double Edit" => "Podwój zaznaczenie edycyjne",
        "Drag to change the tempo (Shift: fine steps), or click to type it" => {
            "Przeciągnij, aby zmienić tempo (Shift: małe kroki), lub kliknij, aby je wpisać"
        }
        "Dropped Video Frame Indicator" => "Wskaźnik pominiętych klatek wideo",
        "Duplicate" => "Powiel",
        "Duplicate Dolby Atmos Plugin Automation to Pan Automation" => "Powiel automatykę wtyczki Dolby Atmos jako automatykę panoramy",
        "Duplicate Pan Automation to Dolby Atmos Plugin Automation" => "Powiel automatykę panoramy jako automatykę wtyczki Dolby Atmos",
        "Duplicate and Extend Edit" => "Powiel i rozszerz zaznaczenie edycyjne",
        "Duplicate of Main Playlist" => "Kopia głównej listy ujęć",
        "Duplicate..." => "Powiel...",
        "Dyn3 Compressor/Limiter" => "Dyn3 Compressor/Limiter",
        "Dyn3 De-Esser" => "Dyn3 De-Esser",
        "Dyn3 Expander/Gate" => "Dyn3 Expander/Gate",
        "Dynamic Transport" => "Transport dynamiczny",
        "Dynamics" => "Dynamika",
        "EQ" => "Korektor",
        "EQ Curve" => "Krzywa korekcji",
        "EQ3 1-Band" => "EQ3 1-Band",
        "EQ3 7-Band" => "EQ3 7-Band",
        "Edit" => "Edycja",
        "Edit Lock/Unlock" => "Zablokuj / odblokuj edycję",
        "Edit Window Scrolling" => "Przewijanie okna edycji",
        "Edit Window Views" => "Widoki okna edycji",
        "Edit group" => "Grupa edycyjna",
        "Edit toolbar" => "Pasek narzędzi edycji",
        "Edit/Tool Mode Keyboard Lock" => "Blokada klawiszy trybu edycji i narzędzi",
        "Elastic Properties" => "Właściwości rozciągania w czasie",
        "Eleven Lite" => "Eleven Lite",
        "End to Fill Selection" => "Dopasuj koniec do zaznaczenia",
        "End to Insertion" => "Koniec do punktu wstawiania",
        "English" => "Angielski",
        "Event" => "Zdarzenie",
        "Every MIDI and instrument track plays this many samples later (earlier when negative), on top of its own MIDI Track Offset. Saved with the session; live MIDI input is not delayed." => {
            "Każda ścieżka MIDI i instrumentu jest odtwarzana o tyle próbek później (wcześniej przy wartości ujemnej), dodatkowo do własnego przesunięcia ścieżki MIDI. Ustawienie jest zapisywane z sesją; wejście MIDI na żywo nie jest opóźniane."
        }
        "Expanded" => "Rozwinięty",
        "Expanded Sends" => "Rozwinięte wysyłki",
        "Export" => "Eksportuj",
        "Exported {} clip(s) to {}" => "Wyeksportowano klipy (liczba: {}) do {}",
        "Exported {} clip(s) to {}. Cut off at full scale: {}. Choose 32f-bit to keep the level." => {
            "Wyeksportowano klipy (liczba: {}) do {}. Obcięcie przy pełnej skali: {}. Wybierz 32 bity zmiennoprzecinkowe, aby zachować poziom."
        }
        "Extend Edit Down" => "Rozszerz zaznaczenie edycyjne w dół",
        "Extend Edit Down to Members" => "Rozszerz zaznaczenie w dół na ścieżki grupy",
        "Extend Edit Selection To Marker Lane Above" => "Rozszerz zaznaczenie edycyjne na wyższy pas znaczników",
        "Extend Edit Selection To Marker Lane Below" => "Rozszerz zaznaczenie edycyjne na niższy pas znaczników",
        "Extend Edit Up" => "Rozszerz zaznaczenie edycyjne w górę",
        "Extend Edit Up to Members" => "Rozszerz zaznaczenie w górę na ścieżki grupy",
        "External Timecode Offset..." => "Przesunięcie zewnętrznego kodu czasowego...",
        "Extract" => "Wyodrębnij",
        "Extract Chords from Selection" => "Wyodrębnij akordy z zaznaczenia",
        "Extract MIDI to New Track" => "Wyodrębnij MIDI na nową ścieżkę",
        "Fade to End" => "Wygaszanie do końca",
        "Fade to Start" => "Narastanie od początku",
        "Fades" => "Zanikanie i narastanie",
        "Feet+Frames" => "Stopy+klatki",
        "File" => "Plik",
        "File path" => "Ścieżka pliku",
        "Find Talent" => "Znajdź wykonawców",
        "Finnish" => "Fiński",
        "Fit to Grid" => "Dopasuj do siatki",
        "Flatten" => "Spłaszcz",
        "Flatten Performance..." => "Utrwal wykonanie...",
        "Folder Lines" => "Linie folderów",
        "Folder path" => "Ścieżka folderu",
        "Follow Main Time Scale" => "Używaj głównej skali czasu",
        "Format" => "Format",
        "Freeze" => "Zamroź",
        "French" => "Francuski",
        "Gain" => "Wzmocnienie",
        "German" => "Niemiecki",
        "Get Info..." => "Pokaż informacje...",
        "Glide Pan Only" => "Płynnie zmień tylko panoramę",
        "Glide to All Enabled" => "Płynnie przejdź do wszystkich włączonych",
        "Glide to Current" => "Płynnie przejdź do bieżącej wartości",
        "Go back to SoundCraft's color" => "Przywróć kolor SoundCraft",
        "Grid" => "Siatka",
        "Grid mode ({fkey}; again for Relative); Shift-click: Snap to Grid in the other modes" => {
            "Tryb siatki ({fkey}; ponownie, aby przejść do trybu względnego); Shift+kliknięcie: przyciąganie do siatki w innych trybach"
        }
        "Group" => "Grupuj",
        "Group attributes" => "Atrybuty grupy",
        "Group..." => "Grupuj...",
        "HEAT" => "HEAT",
        "Half-Speed Playback" => "Odtwarzanie z połową prędkości",
        "Halve Edit" => "Zmniejsz zaznaczenie edycyjne o połowę",
        "Hardware..." => "Sprzęt...",
        "Harmonic" => "Harmonic",
        "Heal Separation" => "Scal rozdzielone fragmenty",
        "Hide All Floating Windows" => "Ukryj wszystkie okna pływające",
        "I have checked that this is the original audio" => "Potwierdzam, że to oryginalny plik dźwiękowy",
        "I/O" => "Wejścia/wyjścia",
        "I/O..." => "Wejścia/wyjścia...",
        "Identify Beat..." => "Wyznacz tempo i metrum...",
        "Identify Sync Point" => "Wyznacz punkt synchronizacji",
        "Import" => "Importuj",
        "Input Quantize..." => "Kwantyzacja wejścia...",
        "Insert Silence" => "Wstaw ciszę",
        "Insert Time..." => "Wstaw czas...",
        "Insert slots" => "Gniazda insertów",
        "Insert {} bypass" => "Pominięcie insertu {}",
        "Insert {} controls" => "Sterowanie insertem {}",
        "Insertion Follows Playback" => "Punkt wstawiania podąża za odtwarzaniem",
        "Inserts A-E" => "Inserty A–E",
        "Inserts F-J" => "Inserty F–J",
        "Instrument" => "Instrument",
        "Instruments" => "Instrumenty",
        "Interface scale" => "Skala interfejsu",
        "Invert" => "Odwróć",
        "Its place in the session couldn't be autosaved: fix that before you quit SoundCraft, or the take can't be recovered." => {
            "Nie udało się automatycznie zapisać jego położenia w sesji. Napraw to przed zamknięciem SoundCraft, inaczej ujęcia nie będzie można odzyskać."
        }
        "Its session file may have changed since, so save this recovery as a new session." => {
            "Plik sesji mógł się od tego czasu zmienić, dlatego zapisz odzyskane dane jako nową sesję."
        }
        "Keep the selected file available. Matching missing references will share this link." => {
            "Zachowaj dostępność wybranego pliku. Zgodne brakujące odwołania będą korzystać z tego powiązania."
        }
        "Key Signature" => "Tonacja",
        "Key Signature Staff" => "Pięciolinia z oznaczeniem tonacji",
        "Keyboard Shortcuts..." => "Skróty klawiaturowe...",
        "LCR" => "LCR",
        "LCRS" => "LCRS",
        "Language" => "Język",
        "Latch" => "Zatrzaskowy",
        "Layered Editing" => "Edycja warstwowa",
        "Learn" => "Nauka",
        "Let AI agents use this window" => "Zezwól agentom AI na korzystanie z tego okna",
        "Linear..." => "Liniowe...",
        "Link Timeline and Edit Selection" => "Powiąż zaznaczenie osi czasu i edycji",
        "Link Track and Edit Selection" => "Powiąż zaznaczenie ścieżek i edycji",
        "Link to the file instead of copying it" => "Powiąż z plikiem zamiast go kopiować",
        "Lo-Fi" => "Lo-Fi",
        "Look" => "Wygląd",
        "Look: {}" => "Wygląd: {}",
        "Loop Length" => "Długość pętli",
        "Loop Playback" => "Odtwarzanie w pętli",
        "Loop Record" => "Nagrywanie w pętli",
        "Loop Until End of Session or Next Clip" => "Zapętl do końca sesji lub następnego klipu",
        "Loop..." => "Zapętl...",
        "Low Latency Monitoring" => "Odsłuch z niskim opóźnieniem",
        "Low contrast with {}: {} to 1, needs {} to 1" => "Niski kontrast względem {}: {} do 1, wymagany {} do 1",
        "Lower Dock" => "Dolny dok",
        "MIDI" => "MIDI",
        "MIDI Beat Clock..." => "Zegar MIDI Beat Clock...",
        "MIDI Controls" => "Sterowanie MIDI",
        "MIDI Editor" => "Edytor MIDI",
        "MIDI Editors" => "Edytory MIDI",
        "MIDI Event List" => "Lista zdarzeń MIDI",
        "MIDI Input Devices..." => "Urządzenia wejściowe MIDI...",
        "MIDI Input Display" => "Wskaźnik wejścia MIDI",
        "MIDI Input Filter changed. Reopen it to edit the current settings." => {
            "Filtr wejścia MIDI uległ zmianie. Otwórz go ponownie, aby zmienić bieżące ustawienia."
        }
        "MIDI Input Filter..." => "Filtr wejścia MIDI...",
        "MIDI Keyboard" => "Klawiatura MIDI",
        "MIDI Live Mode" => "Tryb MIDI na żywo",
        "MIDI Operations" => "Operacje MIDI",
        "MIDI Operations Window" => "Okno operacji MIDI",
        "MIDI Real-Time Properties" => "Właściwości MIDI w czasie rzeczywistym",
        "MIDI Studio..." => "Studio MIDI...",
        "MIDI Thru" => "MIDI Thru",
        "MIDI Track Offsets" => "Przesunięcia ścieżek MIDI",
        "MIDI..." => "MIDI...",
        "Machine Track Arming" => "Uzbrajanie ścieżek urządzeń",
        "Machine Track Arming Profiles..." => "Profile uzbrajania ścieżek urządzeń...",
        "Main Counter" => "Główny licznik",
        "Main output" => "Wyjście główne",
        "Make Inactive" => "Dezaktywuj",
        "Make the track active to use its instrument" => "Aktywuj ścieżkę, aby użyć jej instrumentu",
        "Marker Controls" => "Sterowanie znacznikami",
        "Marker Displays" => "Widoczność znaczników",
        "Marker Target Follows First Selected Track" => "Cel znacznika podąża za pierwszą zaznaczoną ścieżką",
        "Markers" => "Znaczniki",
        "Markers 2" => "Znaczniki 2",
        "Markers 3" => "Znaczniki 3",
        "Markers 4" => "Znaczniki 4",
        "Markers 5" => "Znaczniki 5",
        "Markers Follow Edit" => "Znaczniki podążają za edycją",
        "Maxim" => "Maxim",
        "Melodyne" => "Melodyne",
        "Memory Locations" => "Zapamiętane pozycje",
        "Merge MIDI" => "Scal MIDI",
        "Merge Markers" => "Scal znaczniki",
        "Messages" => "Wiadomości",
        "Metadata Inspector" => "Inspektor metadanych",
        "Meter" => "Metrum",
        "Meters and Faders" => "Mierniki i tłumiki",
        "Mic Preamps" => "Przedwzmacniacze mikrofonowe",
        "Min strip duration ms" => "Minimalny czas usuwanej ciszy (ms)",
        "Min:Secs" => "Min:s",
        "Minimal" => "Minimalny",
        "Mirrored MIDI Editing" => "Lustrzana edycja MIDI",
        "Mix" => "Miks",
        "Mix Window Views" => "Widoki okna miksera",
        "Mix group" => "Grupa mikserska",
        "Mix in Separate Window" => "Mikser w osobnym oknie",
        "Mod Delay III" => "Mod Delay III",
        "Mode" => "Tryb",
        "Modulation" => "Modulacja",
        "Momentary" => "Chwilowy",
        "Mono" => "Mono",
        "Move Edit Left" => "Przesuń zaznaczenie edycyjne w lewo",
        "Move Edit Right" => "Przesuń zaznaczenie edycyjne w prawo",
        "Move Edit Selection To Marker Lane Above" => "Przenieś zaznaczenie edycyjne na wyższy pas znaczników",
        "Move Edit Selection To Marker Lane Below" => "Przenieś zaznaczenie edycyjne na niższy pas znaczników",
        "Move Selection to..." => "Przenieś zaznaczenie do...",
        "Move Song Start..." => "Przesuń początek utworu...",
        "Move to New Folder..." => "Przenieś do nowego folderu...",
        "Mute" => "Wycisz",
        "Mute Sends" => "Wycisz wysyłki",
        "Name" => "Nazwa",
        "Name:" => "Nazwa:",
        "Narrow Mix" => "Wąski mikser",
        "New Configuration..." => "Nowa konfiguracja...",
        "New Playlist" => "Nowa lista ujęć",
        "New Workspace" => "Nowy obszar roboczy",
        "New..." => "Nowy...",
        "Next" => "Następny",
        "No Recent Sessions" => "Brak ostatnich sesji",
        "No Scrolling" => "Bez przewijania",
        "No Time" => "Bez czasu",
        "No matches" => "Brak wyników",
        "No template: a blank session at the sample rate chosen." => "Bez szablonu: pusta sesja o wybranej częstotliwości próbkowania.",
        "No tracks, at the sample rate chosen below" => "Bez ścieżek, z częstotliwością próbkowania wybraną poniżej",
        "None" => "Brak",
        "None (blank session)" => "Brak (pusta sesja)",
        "Normalize" => "Normalizuj",
        "Normalize to -0.1 dBFS" => "Normalizuj do -0,1 dBFS",
        "Not applied: {}" => "Nie zastosowano: {}",
        "Not available yet." => "Jeszcze niedostępne.",
        "Nudge" => "Przesunięcie",
        "Number of Loops" => "Liczba powtórzeń",
        "OK" => "OK",
        "Object" => "Obiekt",
        "On Grid" => "W punktach siatki",
        "Open" => "Otwórz",
        "Open Recent" => "Otwórz ostatnie",
        "Options" => "Opcje",
        "Original Time Stamp" => "Pierwotny znacznik czasu",
        "Other" => "Inne",
        "Other Displays" => "Inne elementy widoku",
        "Outlines" => "Kontury",
        "Output Meters" => "Mierniki wyjściowe",
        "Overlap Shadows" => "Cienie nakładających się klipów",
        "Overlapped Crossfades" => "Nakładające się przejścia krzyżowe",
        "Overwrite Indicator" => "Wskaźnik nadpisywania",
        "PFL (Pre Fader Listen)" => "PFL (odsłuch przed tłumikiem)",
        "Page" => "Stronami",
        "Pan Automation" => "Automatyka panoramy",
        "Parabolic..." => "Paraboliczne...",
        "Paste" => "Wklej",
        "Paste Special" => "Wklej specjalnie",
        "Peak" => "Szczyt",
        "Peripherals..." => "Urządzenia peryferyjne...",
        "Pinned Tracks" => "Przypięte ścieżki",
        "Pitch II" => "Pitch II",
        "Pitch Shift" => "Zmiana wysokości dźwięku",
        "Pitch Shift Legacy" => "Pitch Shift Legacy",
        "Play Edit" => "Odtwórz zaznaczenie edycyjne",
        "Play Timeline" => "Odtwórz zaznaczenie osi czasu",
        "Playback Engine..." => "Silnik odtwarzania...",
        "Plugin Automation" => "Automatyka wtyczek",
        "Polish" => "Polski",
        "Russian" => "Rosyjski",
        "Portuguese (Brazil)" => "Portugalski (Brazylia)",
        "Power" => "Moc",
        "Pre-Fader Metering" => "Pomiar przed tłumikiem",
        "Pre/Post-Roll" => "Przedbieg / wybieg",
        "Preferences..." => "Preferencje...",
        "Prepare DPE Tracks" => "Przygotuj ścieżki DPE",
        "Preset name" => "Nazwa presetu",
        "Preview of {}" => "Podgląd: {}",
        "Previous" => "Poprzedni",
        "Print Score..." => "Drukuj partyturę...",
        "Pro Tools Projects" => "Projekty Pro Tools",
        "Pro Tools Search" => "Wyszukiwanie Pro Tools",
        "Processes selected clips offline" => "Przetwarza zaznaczone klipy poza czasem rzeczywistym",
        "Processing State" => "Stan przetwarzania",
        "Project..." => "Projekt...",
        "Quad" => "Kwadrofonia",
        "Quantize to Grid" => "Kwantyzuj do siatki",
        "Quantize..." => "Kwantyzuj...",
        "QuickPunch" => "QuickPunch",
        "Quit" => "Zakończ",
        "Raised panel" => "Uniesiony panel",
        "Rating" => "Ocena",
        "Reading the templates folder…" => "Odczytywanie folderu szablonów…",
        "Real-Time Properties" => "Właściwości w czasie rzeczywistym",
        "Recovered as a copy. Use Save As to keep it." => "Odzyskano jako kopię. Użyj polecenia Zapisz jako, aby ją zachować.",
        "Recovered “{name}”, but {n} audio file(s) are missing or cut off. Save it to keep the changes." => {
            "Odzyskano „{name}”, ale część plików dźwiękowych jest nieobecna lub niepełna (liczba: {n}). Zapisz, aby zachować zmiany."
        }
        "Recovered “{name}”. Save it to keep the changes." => "Odzyskano „{name}”. Zapisz, aby zachować zmiany.",
        "Recti-Fi" => "Recti-Fi",
        "Rectified" => "Wyprostowany",
        "Reduce visual effects" => "Ogranicz efekty wizualne",
        "Regroup" => "Grupuj ponownie",
        "Remove Duplicate Notes" => "Usuń powielone nuty",
        "Remove Edit from Bottom" => "Skróć zaznaczenie od dołu",
        "Remove Edit from Top" => "Skróć zaznaczenie od góry",
        "Remove Pitch Shift" => "Usuń zmianę wysokości dźwięku",
        "Remove Warp" => "Usuń rozciąganie",
        "Remove deletes the loop iterations and keeps the source clip. Flatten keeps each loop iteration as its own clip." => {
            "Usuń likwiduje powtórzenia pętli i zachowuje klip źródłowy. Spłaszcz zachowuje każde powtórzenie jako osobny klip."
        }
        "Remove this row" => "Usuń ten wiersz",
        "Remove {what} from the session?" => "Usunąć z sesji: {what}?",
        "Rename..." => "Zmień nazwę...",
        "Rename…" => "Zmień nazwę…",
        "Render" => "Renderuj",
        "Renderer" => "Moduł renderujący",
        "Renumber Bars..." => "Zmień numerację taktów...",
        "Repeat to Fill Selection" => "Powtarzaj do wypełnienia zaznaczenia",
        "Repeat..." => "Powtórz...",
        "Reset" => "Resetuj",
        "Reset all" => "Resetuj wszystko",
        "Reset section" => "Resetuj sekcję",
        "Restore Last Selection" => "Przywróć ostatnie zaznaczenie",
        "Restore Performance..." => "Przywróć wykonanie...",
        "Restore missing or invalid audio before copying (missing: {}, invalid: {})." => {
            "Przywróć brakujące lub nieprawidłowe pliki dźwiękowe przed kopiowaniem (brakujące: {}, nieprawidłowe: {})."
        }
        "Retrospective Record" => "Nagrywanie retrospektywne",
        "Reverb" => "Pogłos",
        "Reverse" => "Odwróć w czasie",
        "Revert Session to Saved..." => "Przywróć zapisaną wersję sesji...",
        "Revert “{name}” to its last saved version?" => "Przywrócić ostatnią zapisaną wersję „{name}”?",
        "Right-click or press Shift+F10 for playback options" => {
            "Kliknij prawym przyciskiem lub naciśnij Shift+F10, aby wyświetlić opcje odtwarzania"
        }
        "Ruler Lane Color" => "Kolor pasa linijki",
        "Ruler Lines" => "Linie linijek",
        "Rulers" => "Linijki",
        "S, Solo: Clear All Solos" => "S, Solo: wyłącz wszystkie tryby solo",
        "S-Curve..." => "Krzywa S...",
        "SIP (Solo In Place)" => "SIP (solo w miksie)",
        "Sample Rate" => "Częstotliwość próbkowania",
        "Samples" => "Próbki",
        "SansAmp PSA-1" => "SansAmp PSA-1",
        "Save As Template..." => "Zapisz jako szablon...",
        "Save Session" => "Zapisz sesję",
        "Save Session As..." => "Zapisz sesję jako...",
        "Save Session Copy In..." => "Zapisz kopię sesji w...",
        "Save Track Preset..." => "Zapisz preset ścieżki...",
        "Save changes to “{name}” before closing?" => "Zapisać zmiany w „{name}” przed zamknięciem?",
        "Save preset" => "Zapisz preset",
        "Saved preset {clean}" => "Zapisano preset {clean}",
        "Scale..." => "Skaluj...",
        "Scene And Take" => "Scena i ujęcie",
        "Sci-Fi" => "Sci-Fi",
        "Score Editor" => "Edytor partytury",
        "Score Setup..." => "Ustawienia partytury...",
        "Scroll to Track..." => "Przewiń do ścieżki...",
        "Search" => "Szukaj",
        "Search instruments…" => "Szukaj instrumentów…",
        "Select All" => "Zaznacz wszystko",
        "Select an instrument track" => "Zaznacz ścieżkę instrumentu",
        "Select/Split Notes..." => "Zaznacz / podziel nuty...",
        "Selected Tracks as New AAF/OMF..." => "Wybrane ścieżki jako nowy plik AAF/OMF...",
        "Selected Tracks as New Media Composer Compatible Session..." => "Wybrane ścieżki jako nowa sesja zgodna z Media Composer...",
        "Selected Tracks as New Session..." => "Wybrane ścieżki jako nowa sesja...",
        "Selection" => "Zaznaczenie",
        "Send A" => "Wysyłka A",
        "Send B" => "Wysyłka B",
        "Send C" => "Wysyłka C",
        "Send D" => "Wysyłka D",
        "Send E" => "Wysyłka E",
        "Send F" => "Wysyłka F",
        "Send G" => "Wysyłka G",
        "Send H" => "Wysyłka H",
        "Send I" => "Wysyłka I",
        "Send J" => "Wysyłka J",
        "Send To..." => "Wyślij do...",
        "Send to Back" => "Przenieś na spód",
        "Send {} level" => "Poziom wysyłki {}",
        "Send {} mute" => "Wyciszenie wysyłki {}",
        "Send {} pan" => "Panorama wysyłki {}",
        "Sends A-E" => "Wysyłki A–E",
        "Sends Default to" => "Domyślne ustawienie wysyłek",
        "Sends F-J" => "Wysyłki F–J",
        "Separate" => "Rozdziel",
        "Session" => "Sesja",
        "Session Audio Health" => "Diagnostyka dźwięku sesji",
        "Session Data..." => "Dane sesji...",
        "Session Info" => "Informacje o sesji",
        "Session Info as Text..." => "Informacje o sesji jako tekst...",
        "Session..." => "Sesja...",
        "Set Record Tracks to Auto Input" => "Przełącz ścieżki nagrywane na automatyczny odsłuch wejścia",
        "Set Record Tracks to Input Only" => "Przełącz ścieżki nagrywane na odsłuch samego wejścia",
        "Settings" => "Ustawienia",
        "Setup" => "Ustawienia",
        "Shift-click for Half-Speed Playback when stopped" => "Kliknij z naciśniętym Shift, aby odtwarzać z połową prędkości podczas zatrzymania",
        "Shift..." => "Przesuń...",
        "Show / Hide..." => "Pokaż / ukryj...",
        "Show Edit and Mix at once, e.g. one per monitor" => "Pokaż jednocześnie okno edycji i mikser, np. po jednym na każdym monitorze",
        "Show Target Playlist" => "Pokaż docelową listę ujęć",
        "Show grid lines" => "Pokaż linie siatki",
        "Show the picture in its own window, e.g. full screen on a second monitor" => {
            "Pokaż obraz w osobnym oknie, np. na pełnym ekranie drugiego monitora"
        }
        "Show track names" => "Pokaż nazwy ścieżek",
        "Show unavailable settings" => "Pokaż niedostępne ustawienia",
        "Shuffle is locked ({cmd}-click to unlock)" => "Tryb Shuffle jest zablokowany (kliknij z {cmd}, aby odblokować)",
        "Shuffle mode ({fkey}); {cmd}-click locks it out" => "Tryb Shuffle ({fkey}); kliknięcie z {cmd} blokuje jego wybór",
        "Sibelius" => "Sibelius",
        "Sibelius..." => "Sibelius...",
        "Sign In" => "Zaloguj się",
        "Signal Generator" => "Generator sygnału",
        "Simplified Chinese" => "Chiński uproszczony",
        "Sketch to Front" => "Przenieś szkic na wierzch",
        "Sketch..." => "Szkic...",
        "Slip mode ({fkey}); Shift-click adds Snap to Grid" => "Tryb Slip ({fkey}); Shift+kliknięcie włącza przyciąganie do siatki",
        "Snap to" => "Przyciągnij do",
        "Solo Mode" => "Tryb solo",
        "SoundCraft" => "SoundCraft",
        "SoundCraft hit an internal error (see the log). Restart SoundCraft to be safe." => {
            "Wystąpił wewnętrzny błąd SoundCraft (sprawdź dziennik). Dla bezpieczeństwa uruchom ponownie SoundCraft."
        }
        "SoundCraft hit an internal error (see the log). Your changes were autosaved: save them, then restart SoundCraft." => {
            "Wystąpił wewnętrzny błąd SoundCraft (sprawdź dziennik). Zmiany zapisano automatycznie: zapisz je, a następnie uruchom ponownie SoundCraft."
        }
        "SoundFlow" => "SoundFlow",
        "Soundbase" => "Soundbase",
        "Space Clips…" => "Rozmieść klipy…",
        "Spanish" => "Hiszpański",
        "Splice" => "Splice",
        "Split into Mono" => "Podziel na mono",
        "Spot mode ({fkey}); Shift-click adds Snap to Grid" => "Tryb Spot ({fkey}); Shift+kliknięcie włącza przyciąganie do siatki",
        "Start Collaboration..." => "Rozpocznij współpracę...",
        "Start from" => "Zacznij od",
        "Start from the demo session" => "Zacznij od sesji demonstracyjnej",
        "Start to Fill Selection" => "Dopasuj początek do zaznaczenia",
        "Start to Insertion" => "Początek do punktu wstawiania",
        "Step Input..." => "Wprowadzanie krokowe...",
        "Stereo" => "Stereo",
        "Stop recording before recovering other work." => "Zatrzymaj nagrywanie przed odzyskaniem innej pracy.",
        "Stop recording first" => "Najpierw zatrzymaj nagrywanie",
        "Stretch..." => "Rozciągnij...",
        "Strip Silence" => "Usuń ciszę",
        "Sub" => "Pomocniczy",
        "Sync Point" => "Punkt synchronizacji",
        "Synchronization" => "Synchronizacja",
        "System Usage" => "Użycie zasobów systemowych",
        "TCE Edit to Timeline Selection" => "Dopasuj długość klipu do zaznaczenia osi czasu (TCE)",
        "Tab to Transient" => "Tab do następnego transjentu",
        "Tap" => "Tap",
        "Tap Tempo" => "Tap – wystukaj tempo",
        "Target Playlist" => "Docelowa lista ujęć",
        "Task Manager" => "Menedżer zadań",
        "Template" => "Szablon",
        "Templates you save with File › Save As Template are listed here." => {
            "Tutaj znajdują się szablony zapisane poleceniem Plik › Zapisz jako szablon."
        }
        "Tempo" => "Tempo",
        "Tempo (BPM)" => "Tempo (BPM)",
        "Tempo Editor" => "Edytor tempa",
        "Tempo Operations" => "Operacje na tempie",
        "Tempo Operations Window" => "Okno operacji na tempie",
        "Text" => "Tekst",
        "The demo session, at its own sample rate of {hz} Hz." => "Sesja demonstracyjna o własnej częstotliwości próbkowania {hz} Hz.",
        "The demo song, at its own sample rate" => "Utwór demonstracyjny z własną częstotliwością próbkowania",
        "The list scrolls when a track has more plugins than fit. Its size follows the insert sections shown in the View menu: ten rows in the Mix window for two sections or more, and a column for each in the Edit window." => {
            "Jeśli ścieżka ma więcej wtyczek, niż mieści lista, można ją przewijać. Jej rozmiar zależy od sekcji insertów wyświetlanych w menu Widok: dwie sekcje lub więcej to dziesięć wierszy w oknie miksera, a każda sekcja ma oddzielną kolumnę w oknie edycji."
        }
        "The new recording isn't saved yet. If you don't save, it will be lost." => {
            "Nowe nagranie nie zostało jeszcze zapisane. Jeśli go nie zapiszesz, zostanie utracone."
        }
        "The note about a take that was being recorded can't be read, so that take isn't placed. Its audio may be in {folder}. SoundCraft offers “{name}” again at every start until you discard it." => {
            "Nie można odczytać informacji o nagrywanym ujęciu, więc nie umieszczono go w sesji. Jego plik dźwiękowy może znajdować się w {folder}. SoundCraft będzie proponować odzyskanie „{name}” przy każdym uruchomieniu, dopóki go nie odrzucisz."
        }
        "The question changed since Clear was chosen; read it again. Nothing was removed." => {
            "Od wybrania polecenia Wyczyść treść pytania uległa zmianie. Przeczytaj je ponownie. Niczego nie usunięto."
        }
        "The selected path is not valid Unicode." => "Wybrana ścieżka nie jest poprawnym tekstem Unicode.",
        "The session plays the file from where it is. Moving or changing the file changes the session." => {
            "Sesja odtwarza plik z jego aktualnego położenia. Przeniesienie lub zmiana pliku wpłynie na sesję."
        }
        "The session's folder" => "Folder sesji",
        "The template's tracks, routing and settings, with no clips, at the template's sample rate." => {
            "Ścieżki, trasowanie sygnału i ustawienia z szablonu, bez klipów, z częstotliwością próbkowania szablonu."
        }
        "The tracks changed since Delete was chosen; nothing was deleted." => {
            "Ścieżki zmieniły się od wybrania polecenia Usuń. Niczego nie usunięto."
        }
        "The unused playlists changed since the list opened; nothing was deleted." => {
            "Wykaz nieużywanych list ujęć zmienił się od jego otwarcia. Niczego nie usunięto."
        }
        "Theme" => "Motyw",
        "There is no autosave folder to keep the unplaced recording in, so it won't be placed in the session. The audio stays where it was recorded." => {
            "Brakuje folderu automatycznego zapisu dla nagrania, którego nie umieszczono w sesji, dlatego nagranie nie trafi do sesji. Plik dźwiękowy pozostaje w miejscu nagrania."
        }
        "These settings are saved as you change them; Cancel doesn't undo them." => "Te ustawienia są zapisywane na bieżąco; Anuluj nie cofa zmian.",
        "Thin" => "Przerzedź punkty",
        "Thin All" => "Przerzedź wszystkie punkty",
        "This preference is not available yet." => "Ta preferencja nie jest jeszcze dostępna.",
        "Threshold dB" => "Próg (dB)",
        "Ticks" => "Impulsy",
        "Tile" => "Sąsiadująco",
        "Tile Horizontal" => "Sąsiadująco w poziomie",
        "Tile Vertical" => "Sąsiadująco w pionie",
        "Time Compression Expansion" => "Kompresja i rozciąganie czasu",
        "Time Lock/Unlock" => "Zablokuj / odblokuj pozycję w czasie",
        "Time Operations" => "Operacje czasowe",
        "Time Operations Window" => "Okno operacji czasowych",
        "Time Shift" => "Zmiana czasu",
        "Timebase" => "Podstawa czasu",
        "Timecode" => "Kod czasowy",
        "Timecode 2" => "Kod czasowy 2",
        "Timecode Rate" => "Częstotliwość kodu czasowego",
        "Title" => "Tytuł",
        "To Current Automation Type" => "Do bieżącego typu automatyki",
        "To File Boundaries" => "Do granic pliku",
        "To File End" => "Do końca pliku",
        "To File Start" => "Do początku pliku",
        "To Fill Selection" => "Do wypełnienia zaznaczenia",
        "To Selection" => "Do zaznaczenia",
        "Toggle Recent Playlist" => "Przełącz na ostatnią listę ujęć",
        "Track" => "Ścieżka",
        "Track Color" => "Kolor ścieżki",
        "Track Lane" => "Pas ścieżki",
        "Track Lane Color" => "Kolor pasa ścieżki",
        "Track List" => "Lista ścieżek",
        "Track Number" => "Numer ścieżki",
        "Track Presets" => "Presety ścieżek",
        "Track Transcription Lane" => "Pas transkrypcji ścieżki",
        "Track kind" => "Rodzaj ścieżki",
        "Track {}" => "Ścieżka {}",
        "TrackPunch" => "TrackPunch",
        "Tracks" => "Ścieżki",
        "Transcript" => "Transkrypcja",
        "Transcription Settings..." => "Ustawienia transkrypcji...",
        "Transparency" => "Przezroczystość",
        "Transport" => "Transport",
        "Transport Online" => "Transport online",
        "Transpose..." => "Transponuj...",
        "Trim" => "Przytnij",
        "Trim Playlist" => "Lista automatyki korekt głośności",
        "Trim and Downmix" => "Korekta i miks do mniejszej liczby kanałów",
        "Trim to All Enabled" => "Skoryguj wszystkie włączone",
        "Trim to Current" => "Skoryguj do bieżącej wartości",
        "Type to search preferences" => "Wpisz, aby wyszukać preferencje",
        "UI Customization" => "Dostosowanie interfejsu",
        "Undo History" => "Historia cofania",
        "Ungroup" => "Rozgrupuj",
        "Ungroup All" => "Rozgrupuj wszystko",
        "Universe" => "Przegląd sesji",
        "Unloop..." => "Usuń zapętlenie...",
        "Update Active Configuration" => "Zaktualizuj aktywną konfigurację",
        "User Time Stamp" => "Znacznik czasu użytkownika",
        "User presets need the desktop app." => "Presety użytkownika wymagają aplikacji desktopowej.",
        "VENUE Channel Names as Track Names" => "Nazwy kanałów VENUE jako nazwy ścieżek",
        "Vari-Fi" => "Vari-Fi",
        "Video" => "Wideo",
        "Video Sync Offset..." => "Przesunięcie synchronizacji wideo...",
        "Video Track Online" => "Ścieżka wideo online",
        "Video Universe" => "Przegląd wideo",
        "Video and external plugin assets are not checked." => "Pliki wideo i zasoby zewnętrznych wtyczek nie są sprawdzane.",
        "Video in Separate Window" => "Wideo w osobnym oknie",
        "Video..." => "Wideo...",
        "View" => "Widok",
        "Wait for the bounce to finish publishing: nothing was saved and the session stays open" => {
            "Poczekaj na zakończenie zapisywania eksportu miksu: niczego nie zapisano, a sesja pozostaje otwarta"
        }
        "Waveforms" => "Przebiegi falowe",
        "Whole note" => "Cała nuta",
        "Window" => "Okno",
        "Window Configuration List" => "Lista konfiguracji okien",
        "Workspaces" => "Obszary robocze",
        "Write MIDI Real-Time Properties" => "Zapisz właściwości MIDI czasu rzeczywistego",
        "Write to All Enabled" => "Zapisz do wszystkich włączonych",
        "Write to Current" => "Zapisz do bieżącej wartości",
        "X-OR (Cancels Previous Solo)" => "X-OR (anuluje poprzednie solo)",
        "a clip on the timeline, which is removed too." => "klip na osi czasu, który także zostanie usunięty.",
        "in" => "w",
        "new" => "nowe",
        "none" => "brak",
        "the clip \"{name}\"" => "klip „{name}”",
        "the file \"{name}\"" => "plik „{name}”",
        "{bars} bars" => "Takty: {bars}",
        "{b}-bit" => "{b} bit",
        "{clips} and {files}" => "{clips} i {files}",
        "{names} and {n} more" => "{names} oraz pozostałe (liczba: {n})",
        "{name}: {bpm} BPM, {meter}, {hz} Hz" => "{name}: {bpm} BPM, {meter}, {hz} Hz",
        "{n} clip(s) were not looped: {reason}" => "Nie zapętlono klipów (liczba: {n}): {reason}",
        "{n} clips" => "klipy (liczba: {n})",
        "{n} clips on the timeline, which are removed too." => "klipy na osi czasu (liczba: {n}), które także zostaną usunięte.",
        "{n} clips were not stretched: their audio files are missing" => "Nie rozciągnięto klipów (liczba: {n}): brakuje ich plików dźwiękowych",
        "{n} files" => "pliki (liczba: {n})",
        "{n} more: type to narrow the list" => "Kolejne wyniki: {n}; wpisz tekst, aby zawęzić listę",
        "{n} tracks · {meter}" => "Ścieżki: {n} · {meter}",
        "{plugin} on {track}" => "{plugin} na ścieżce {track}",
        "{question} Your changes will be lost." => "{question} Wprowadzone zmiany zostaną utracone.",
        "{status} Autosave failed: {e}" => "{status} Automatyczny zapis nie powiódł się: {e}",
        "{}  (missing)" => "{}  (brak)",
        "{} color" => "Kolor: {}",
        "{} reset" => "Przywrócono: {}",
        "{}, hex color" => "{}, kolor w zapisie szesnastkowym",
        "“{}” already exists. Do you want to replace it?" => "„{}” już istnieje. Czy go zastąpić?",
        "−" => "−",
        // Original AI-assisted PL additions were reviewed by the contributor; later corrections are documented in ATTRIBUTION.md.
        " (alternate playlist)" => " (alternatywna lista ujęć)",
        " (resampled to the device rate)" => " (przepróbkowano do częstotliwości urządzenia)",
        " ticks" => " imp.",
        " · {place} of {of}" => " · {place} z {of}",
        "(redo) {r}" => "(ponów) {r}",
        "+ Marker" => "+ Znacznik",
        "+ Selection" => "+ Zaznaczenie",
        "1 automation lane left out: its parameter can't be automated on that plugin" => {
            "Pominięto 1 pas automatyki: nie można automatyzować jego parametru w tej wtyczce"
        }
        "1 copied track marker was skipped: its track is gone" => "Pominięto 1 skopiowany znacznik ścieżki: ścieżka już nie istnieje",
        "1 note is past the clip's end and won't play until the clip is extended." => {
            "1 nuta znajduje się za końcem klipu i nie zostanie odtworzona, dopóki klip nie zostanie wydłużony."
        }
        "1 plugin automation lane skipped: the session holds no current value for it" => {
            "Pominięto 1 pas automatyki wtyczki: sesja nie zawiera jego bieżącej wartości"
        }
        "1 track in Record Safe was not record-enabled" => "Nie włączono nagrywania na 1 ścieżce zabezpieczonej przed nagrywaniem",
        "1 track skipped: it has no Send {which}" => "Pominięto 1 ścieżkę: nie ma wysyłki {which}",
        "960 ticks = one quarter note" => "960 impulsów = jedna ćwierćnuta",
        "<ALL>" => "<WSZYSTKIE>",
        "<factory default>" => "<ustawienia fabryczne>",
        "@{}: {} PRs, {} commits, +{} / −{} lines (Δ {}), +{} / −{} binary assets, {} – {}" => {
            "@{}: PR-y {}, commity {}, +{} / −{} wierszy (Δ {}), +{} / −{} zasobów binarnych, {} – {}"
        }
        "A bounce is already running" => "Eksport już trwa",
        "A kept window stays open; the reusable one shows the next insert you click" => {
            "Zachowane okno pozostaje otwarte; okno wielokrotnego użytku wyświetla kolejny kliknięty insert"
        }
        "A negative offset plays the track earlier, a positive one later." => {
            "Ujemne przesunięcie powoduje wcześniejsze odtwarzanie ścieżki, dodatnie — późniejsze."
        }
        "A take couldn't be read from its Media Folder." => "Nie udało się odczytać ujęcia z jego folderu mediów.",
        "AAF imported, with {n} recording(s) offline." => "Zaimportowano AAF; nagrania niedostępne (liczba: {n}).",
        "Active audio end time is unknown (invalid session sample rate)" => {
            "Nieznany czas zakończenia aktywnego materiału audio (nieprawidłowa częstotliwość próbkowania sesji)"
        }
        "Active audio ends at {seconds:.2} seconds" => "Aktywny materiał audio kończy się po {seconds:.2} s",
        "Active plugin instances: {plugins}" => "Aktywne instancje wtyczek: {plugins}",
        "Add" => "Dodaj",
        "Add General MIDI Drum Names" => "Dodaj nazwy perkusji General MIDI",
        "Add a track, bring in audio or record to begin." => "Aby rozpocząć, dodaj ścieżkę, zaimportuj audio lub rozpocznij nagrywanie.",
        "Add an output device…" => "Dodaj urządzenie wyjściowe…",
        "Add folder…" => "Dodaj folder…",
        "Add for {format}" => "Dodaj dla formatu {format}",
        "All MIDI" => "Wszystkie MIDI",
        "All audio clips have loaded media within source bounds." => "Wszystkie klipy audio mają załadowany materiał w granicach źródła.",
        "All devices" => "Wszystkie urządzenia",
        "All effects" => "Wszystkie efekty",
        "All instruments" => "Wszystkie instrumenty",
        "All plugins" => "Wszystkie wtyczki",
        "Also showing: {names}" => "Widoczne również: {names}",
        "An import is using that file: wait for it to finish, or cancel it" => "Import używa tego pliku: zaczekaj na jego zakończenie lub anuluj go",
        "An insert can't go in the instrument slot: drop it on an insert slot" => {
            "Insert nie może trafić do gniazda instrumentu: upuść go w gnieździe insertu"
        }
        "An instrument goes only in another instrument or MIDI track's instrument slot" => {
            "Instrument może trafić tylko do gniazda instrumentu innej ścieżki instrumentu lub MIDI"
        }
        "An open-source digital audio workstation from the ArtCraft team." => "Otwartoźródłowa cyfrowa stacja robocza audio zespołu ArtCraft.",
        "Analyses the captured range on the selected tracks." => "Analizuje przechwycony zakres na zaznaczonych ścieżkach.",
        "Analyze" => "Analizuj",
        "Analyze at most {minutes} minutes at a time." => "Analizuj nie więcej niż {minutes} min jednocześnie.",
        "Another session is being opened: wait for it or cancel it first" => "Trwa otwieranie innej sesji: zaczekaj lub najpierw je anuluj",
        "Applies across the edit selection (constant: at the insertion point; scale: factor = end / start; stretch: factor = start / end)." => {
            "Obejmuje zaznaczony zakres edycji (stałe: w punkcie wstawiania; skalowanie: współczynnik = koniec / początek; rozciąganie: współczynnik = początek / koniec)."
        }
        "Applies to the next recording. Restore Performance brings back what you played." => {
            "Dotyczy następnego nagrania. Polecenie Przywróć wykonanie odtwarza to, co zagrano."
        }
        "Applies to the selected MIDI clips (or those under the selection)." => {
            "Dotyczy zaznaczonych klipów MIDI (lub klipów w zaznaczonym zakresie)."
        }
        "Apply to" => "Zastosuj do",
        "Apply to selected tracks (Shift: selected clips)" => "Zastosuj do zaznaczonych ścieżek (Shift: zaznaczone klipy)",
        "Arrow keys move, Enter turns a step on or off, plus and minus change its velocity." => {
            "Strzałki przesuwają fokus, Enter włącza lub wyłącza krok, plus i minus zmieniają jego dynamikę."
        }
        "Assign to VCA" => "Przypisz do VCA",
        "Audio load: not measured ({why})" => "Obciążenie audio: brak pomiaru ({why})",
        "Audio load: {} of {:.1} ms" => "Obciążenie audio: {} z {:.1} ms",
        "Audio system" => "System audio",
        "Auto Rename…" => "Zmień nazwy automatycznie…",
        "Beat Analysis" => "Analiza rytmu",
        "Bounced {} (peak {:.1} dBFS, {:.1} LUFS, true peak {:.1} dBTP)" => {
            "Wyeksportowano {} (szczyt {:.1} dBFS, {:.1} LUFS, szczyt rzeczywisty {:.1} dBTP)"
        }
        "Bouncing {name}" => "Eksportowanie {name}",
        "Bouncing {} ({:.0}%)" => "Eksportowanie {} ({:.0}%)",
        "Brought {n} recording(s) online." => "Przywrócone nagrania: {n}.",
        "Buffer size" => "Rozmiar bufora",
        "Bus" => "Szyna",
        "Bus name" => "Nazwa szyny",
        "Bus name: {name}" => "Nazwa szyny: {name}",
        "Busses" => "Szyny",
        "C major" => "C-dur",
        "CLAP and VST3 are switched off. Switch one on in the Plugin Manager to scan." => {
            "Formaty CLAP i VST3 są wyłączone. Aby rozpocząć skanowanie, włącz jeden z nich w menedżerze wtyczek."
        }
        "Can't be read: {reason}" => "Nie można odczytać: {reason}",
        "Cannot import: {}" => "Nie można zaimportować: {}",
        "Cannot play: “{name}” is not running. Use Reconnect audio device in Setup › Playback Engine." => {
            "Nie można odtwarzać: „{name}” nie działa. Użyj polecenia Połącz ponownie urządzenie audio w Ustawienia › Silnik odtwarzania."
        }
        "Cannot record: a take is already being recorded. Stop it first." => "Nie można nagrywać: trwa nagrywanie ujęcia. Najpierw je zatrzymaj.",
        "Cannot record: no MIDI input device is connected (Setup > Playback Engine lists them)" => {
            "Nie można nagrywać: nie podłączono urządzenia wejściowego MIDI (lista urządzeń znajduje się w Ustawienia > Silnik odtwarzania)"
        }
        "Cannot record: no record-enabled track can take audio or MIDI (an inactive track or a Basic Folder records nothing)" => {
            "Nie można nagrywać: żadna ścieżka z włączonym nagrywaniem nie może przyjmować audio ani MIDI (nieaktywna ścieżka lub zwykły folder niczego nie nagrywa)"
        }
        "Cannot record: the audio engine has not finished the previous record pass yet (is the audio device running?)" => {
            "Nie można nagrywać: silnik audio nie zakończył jeszcze poprzedniego przebiegu nagrywania (czy urządzenie audio działa?)"
        }
        "Cannot record: the audio output device has not answered yet." => "Nie można nagrywać: urządzenie wyjściowe audio jeszcze nie odpowiada.",
        "Cannot record: the last take couldn't be read from its Media Folder and is still waiting to be placed." => {
            "Nie można nagrywać: ostatniego ujęcia nie udało się odczytać z jego folderu mediów i nadal czeka na umieszczenie."
        }
        "Cannot record: {err}" => "Nie można nagrywać: {err}",
        "Cannot record: “{name}” is not running. Use Reconnect audio device in Setup › Playback Engine." => {
            "Nie można nagrywać: „{name}” nie działa. Użyj polecenia Połącz ponownie urządzenie audio w Ustawienia › Silnik odtwarzania."
        }
        "Capture Selection" => "Przechwyć zaznaczenie",
        "Captured analysis range from {start} to {end} samples." => "Przechwycono zakres analizy od próbki {start} do {end}.",
        "Category" => "Kategoria",
        "Change" => "Zmień",
        "Channel" => "Kanał",
        "Checks loaded media only, not files on disk, signal levels, plugins or routing." => {
            "Sprawdza tylko załadowane media, nie pliki na dysku, poziomy sygnału, wtyczki ani routing."
        }
        "Choose a folder of impulse responses first" => "Najpierw wybierz folder odpowiedzi impulsowych",
        "Choose the unused playlists to delete. The playlist each track plays stays." => {
            "Wybierz nieużywane listy ujęć do usunięcia. Lista ujęć odtwarzana przez każdą ścieżkę pozostanie."
        }
        "Clear All Key Names" => "Usuń wszystkie nazwy klawiszy",
        "Clear Impulse Response" => "Wyczyść odpowiedź impulsową",
        "Clear Name of {key}" => "Usuń nazwę klawisza {key}",
        "Clear…" => "Wyczyść…",
        "Click a take (or the selection) to promote it to the main playlist" => {
            "Kliknij ujęcie (lub zaznaczony zakres), aby przenieść je na główną listę ujęć"
        }
        "Click and hold keys to play the record-enabled or monitored instruments; while stopped, a click also step-enters the note into the selected MIDI clip at the insertion point." => {
            "Kliknij i przytrzymaj klawisze, aby grać na instrumentach z włączonym nagrywaniem lub odsłuchem. Po zatrzymaniu odtwarzania kliknięcie wstawia też krokowo nutę do zaznaczonego klipu MIDI w punkcie wstawiania."
        }
        "Click to add a MIDI clip to {name} at the insertion point." => "Kliknij, aby dodać klip MIDI do {name} w punkcie wstawiania.",
        "Click to change or remove the send · drag to move it · {alt}drag to copy it" => {
            "Kliknij, aby zmienić lub usunąć wysyłkę · przeciągnij, aby ją przenieść · {alt}przeciągnij, aby ją skopiować"
        }
        "Click to choose a plugin. Right-click for the quick menu. {many}" => {
            "Kliknij, aby wybrać wtyczkę. Kliknij prawym przyciskiem, aby otworzyć szybkie menu. {many}"
        }
        "Click to replace the plugin" => "Kliknij, aby zastąpić wtyczkę",
        "Click to select, double-click to insert with this preset" => "Kliknij, aby zaznaczyć; kliknij dwukrotnie, aby wstawić z tym presetem",
        "Click: open instrument · right-click: change · drag to another instrument or MIDI track to move it · {alt}drag to copy it" => {
            "Kliknij: otwórz instrument · kliknij prawym przyciskiem: zmień · przeciągnij na inną ścieżkę instrumentu lub MIDI, aby przenieść · {alt}przeciągnij, aby skopiować"
        }
        "Clip End" => "Koniec klipu",
        "Clip Start" => "Początek klipu",
        "Clip effects gain (dB)" => "Wzmocnienie efektów klipu (dB)",
        "Clip gain, gain lines, fades and markers are transferred. See the import warnings for effects and approximations." => {
            "Wzmocnienie i krzywe wzmocnienia klipów, przejścia oraz znaczniki są przenoszone. Informacje o efektach i przybliżeniach znajdują się w ostrzeżeniach podczas importu."
        }
        "Clipped: click to clear the clip lights" => "Przesterowanie: kliknij, aby wyczyścić wskaźniki przesterowania",
        "Clips" => "Klipy",
        "Clips cannot be set to no color yet; they are unchanged" => "Nie można jeszcze ustawić klipów bez koloru; pozostają bez zmian",
        "Clips retain all available audio before and after each edit." => "Klipy zachowują cały dostępny materiał audio przed i po każdym cięciu.",
        "Close" => "Zamknij",
        "Close Plugin Editor" => "Zamknij edytor wtyczki",
        "Collapsed folder. Clips in view are on hidden preview rows." => {
            "Zwinięty folder. Klipy w widoku znajdują się w ukrytych wierszach podglądu."
        }
        "Collapsed folder. Clips play at these times. {times}" => "Zwinięty folder. Klipy są odtwarzane w tych momentach. {times}",
        "Collapsed folder. No clips in view." => "Zwinięty folder. Brak klipów w widoku.",
        "Collapsed folder. No clips on the active playlists." => "Zwinięty folder. Brak klipów na aktywnych listach ujęć.",
        "Color" => "Kolor",
        "Color {column}, row {row}" => "Kolor {column}, wiersz {row}",
        "Columns beside the track headers: inserts, sends, I/O…" => "Kolumny obok nagłówków ścieżek: inserty, wysyłki, wejścia/wyjścia…",
        "Comments can hold {} characters" => "Komentarze mogą zawierać do {} znaków",
        "Copied 1 clip" => "Skopiowano 1 klip",
        "Copied 1 clip to the main playlist" => "Skopiowano 1 klip na główną listę ujęć",
        "Copied the send to {place}" => "Skopiowano wysyłkę do {place}",
        "Copied {name} to {place}" => "Skopiowano {name} do {place}",
        "Copied {n} clips" => "Skopiowane klipy: {n}",
        "Copied {n} clips to the main playlist" => "Klipy skopiowane na główną listę ujęć: {n}",
        "Copy Range" => "Kopiuj zakres",
        "Copy full sources when saving" => "Kopiuj pełne pliki źródłowe przy zapisywaniu",
        "Could not delete the preset: {e}" => "Nie udało się usunąć presetu: {e}",
        "Could not open the system's MIDI studio setup: {}" => "Nie udało się otworzyć systemowych ustawień studia MIDI: {}",
        "Could not open {path}: {e}" => "Nie udało się otworzyć {path}: {e}",
        "Could not rename the preset: {e}" => "Nie udało się zmienić nazwy presetu: {e}",
        "Could not save the preset: {e}" => "Nie udało się zapisać presetu: {e}",
        "Couldn't load the file: {reason}" => "Nie udało się wczytać pliku: {reason}",
        "Create 1 new" => "Utwórz 1 nową",
        "Create next to current track" => "Utwórz obok bieżącej ścieżki",
        "Crossfade shortened to the audio both clips have past the boundary" => {
            "Skrócono przejście krzyżowe do materiału audio dostępnego poza granicą w obu klipach"
        }
        "Current color" => "Bieżący kolor",
        "Current color {code}" => "Bieżący kolor {code}",
        "Current color: nothing selected" => "Bieżący kolor: niczego nie zaznaczono",
        "Curve" => "Krzywa",
        "Cut Range" => "Wytnij zakres",
        "DESTINATION" => "CEL WYSYŁKI",
        "Default ({default})" => "Domyślne ({default})",
        "Delay (ticks)" => "Opóźnienie (impulsy)",
        "Delay compensation" => "Kompensacja opóźnienia",
        "Delays every second sixteenth" => "Opóźnia co drugą szesnastkę",
        "Delete Group" => "Usuń grupę",
        "Delete Range" => "Usuń zakres",
        "Delete Range and Close Gap" => "Usuń zakres i zamknij przerwę",
        "Delete bus {name}" => "Usuń szynę {name}",
        "Delete marker" => "Usuń znacznik",
        "Delete output {name}" => "Usuń wyjście {name}",
        "Deleted 1 active group" => "Usunięto 1 aktywną grupę",
        "Deleted 1 active group, which this list was not showing" => "Usunięto 1 aktywną grupę, której nie wyświetlano na tej liście",
        "Deleted {name}." => "Usunięto {name}.",
        "Deleted {n} active groups" => "Usunięte aktywne grupy: {n}",
        "Deleted {n} active groups, {unseen} of them not shown in this list" => {
            "Usunięte aktywne grupy: {n}, w tym niewidoczne na tej liście: {unseen}"
        }
        "Density" => "Gęstość",
        "Device default" => "Domyślne ustawienie urządzenia",
        "Device default ({} samples)" => "Domyślne ustawienie urządzenia ({} próbek)",
        "Device dropouts (xruns): not reported by this audio system" => "Przerwy w pracy urządzenia (xruns): ten system audio ich nie zgłasza",
        "Device dropouts (xruns): {}" => "Przerwy w pracy urządzenia (xruns): {}",
        "Disk: {} files played from disk; {} samples read late, {} reads failed" => {
            "Dysk: {} plików odtwarzanych z dysku; {} próbek odczytanych z opóźnieniem, {} nieudanych odczytów"
        }
        "Divergence, {track}" => "Dywergencja, {track}",
        "Done: {action}" => "Zakończono: {action}",
        "Drag across a take to use that part in the main playlist" => "Przeciągnij po ujęciu, aby użyć tego fragmentu na głównej liście ujęć",
        "Drag to set the length. Alt-drag sets pre- and post-roll to the same length." => {
            "Przeciągnij, aby ustawić długość. Alt+przeciąganie ustawia taką samą długość odtwarzania przed i po zakresie."
        }
        "Draw" => "Rysuj",
        "Drop an audio file here" => "Upuść tutaj plik audio",
        "Drop an audio file on this window" => "Upuść plik audio na to okno",
        "Drop an impulse response here" => "Upuść tutaj odpowiedź impulsową",
        "Dual-licensed MIT OR Apache-2.0. Made with Rust and egui." => "Podwójna licencja MIT OR Apache-2.0. Stworzone w Rust i egui.",
        "Duplicate…" => "Powiel…",
        "Duration" => "Czas trwania",
        "Duration %" => "Czas trwania %",
        "Earlier versions" => "Wcześniejsze wersje",
        "Earlier versions open as copies." => "Wcześniejsze wersje otwierają się jako kopie.",
        "Edit Parameters…" => "Edytuj parametry…",
        "Edit…" => "Edytuj…",
        "Effects" => "Efekty",
        "Enabled parameters" => "Włączone parametry",
        "Enabled: {}, open: {}" => "Włączone: {}, otwarte: {}",
        "End" => "Koniec",
        "End Range Here" => "Zakończ zakres tutaj",
        "End tempo (BPM)" => "Tempo końcowe (BPM)",
        "Enter a start and an end in samples, with the end after the start." => {
            "Podaj początek i koniec w próbkach. Koniec musi być później niż początek."
        }
        "Enter on a focused slot, with the same keys, acts as a click" => {
            "Enter na gnieździe z fokusem, wraz z tymi samymi klawiszami, działa jak kliknięcie"
        }
        "Erase" => "Usuń",
        "Every 2nd step" => "Co 2. krok",
        "Every 3rd step" => "Co 3. krok",
        "Every 4th step" => "Co 4. krok",
        "Every step" => "Co krok",
        "Expanded folder. Clips are shown on their tracks." => "Rozwinięty folder. Klipy są widoczne na swoich ścieżkach.",
        "Extend Clip End" => "Wydłuż koniec klipu",
        "Extend Clip Start" => "Wydłuż początek klipu",
        "Factory Default" => "Ustawienia fabryczne",
        "Failed {count}" => "Błędy: {count}",
        "Failed: {reason}" => "Błąd: {reason}",
        "Favorite" => "Ulubione",
        "Favorites" => "Ulubione",
        "Favorites and hidden plugins are kept for this run only." => "Ulubione i ukryte wtyczki zostaną zapamiętane tylko do zamknięcia programu.",
        "Feeding {}" => "Kierowane do {}",
        "Files" => "Pliki",
        "Fill" => "Wypełnij",
        "Fill {row} with a pattern" => "Wypełnij {row} wzorcem",
        "Fills the selection on the selected tracks with a new clip." => "Wypełnia zaznaczony zakres na zaznaczonych ścieżkach nowym klipem.",
        "Find groups" => "Znajdź grupy",
        "Find tracks" => "Znajdź ścieżki",
        "Finish or cancel the bounce before recording" => "Zakończ lub anuluj eksport przed nagrywaniem",
        "Finish or cancel the bounce first" => "Najpierw zakończ lub anuluj eksport",
        "Finish or cancel the freeze first" => "Najpierw zakończ lub anuluj zamrażanie",
        "Finish recording before bouncing" => "Zakończ nagrywanie przed eksportem",
        "First channel" => "Pierwszy kanał",
        "First channel: {name}" => "Pierwszy kanał: {name}",
        "First clip: {}" => "Pierwszy klip: {}",
        "Fit to Window" => "Dopasuj do okna",
        "Fix Overlaps" => "Usuń nakładanie nut",
        "Folder to scan" => "Folder do skanowania",
        "For every {plugin}" => "Dla wszystkich instancji {plugin}",
        "Format off" => "Format wyłączony",
        "Formats, extra folders and the files that couldn't be loaded" => "Formaty, dodatkowe foldery i pliki, których nie udało się wczytać",
        "Found {n} recording(s) in the Media Folders." => "Nagrania znalezione w folderach mediów: {n}.",
        "Freeze cancelled" => "Anulowano zamrażanie",
        "Freezing {name}" => "Zamrażanie: {name}",
        "Frequency response" => "Charakterystyka częstotliwościowa",
        "Fretboard" => "Gryf",
        "From {start} to {end}." => "Od {start} do {end}.",
        "Frozen tracks: {}" => "Zamrożone ścieżki: {}",
        "Full Screen" => "Pełny ekran",
        "Full browser" => "Pełna przeglądarka",
        "Gap (ticks)" => "Odstęp (impulsy)",
        "Go To" => "Przejdź do",
        "Grab bag" => "Losowy wybór",
        "Grid view" => "Widok siatki",
        "Grid: {value}" => "Siatka: {value}",
        "Group by" => "Grupuj według",
        "Group {name} is off" => "Grupa {name} jest wyłączona",
        "Group {name} is on" => "Grupa {name} jest włączona",
        "Groups Menu" => "Menu grup",
        "Hardware" => "Sprzęt",
        "Headphone Mix" => "Miks słuchawkowy",
        "Headphone mix on {output}: 1 track" => "Miks słuchawkowy na {output}: 1 ścieżka",
        "Headphone mix on {output}: {count} tracks" => "Miks słuchawkowy na {output}, ścieżki: {count}",
        "Healed: {healed}. Skipped: {count}." => "Naprawiono: {healed}. Pominięto: {count}.",
        "Hidden" => "Ukryte",
        "Hidden {count}" => "Ukryte: {count}",
        "Hide" => "Ukryj",
        "Hide Tracks in Group" => "Ukryj ścieżki w grupie",
        "Hide {plugin}" => "Ukryj {plugin}",
        "Hits in 16 steps" => "Uderzenia w 16 krokach",
        "Hold Color" => "Zachowaj kolor",
        "Hold {all} while choosing to set all tracks, {selected} the selected ones." => {
            "Przytrzymaj {all} podczas wybierania, aby ustawić wszystkie ścieżki, lub {selected}, aby ustawić zaznaczone."
        }
        "Hold {all} while choosing to set all tracks, {selected} the selected ones.\nAdd {count} to count the inputs up from this track." => {
            "Przytrzymaj {all} podczas wybierania, aby ustawić wszystkie ścieżki, lub {selected}, aby ustawić zaznaczone.\nDodaj {count}, aby przypisywać kolejne wejścia od tej ścieżki."
        }
        "Hold {selected} while choosing a plugin to insert it on the selected tracks, {all} on all tracks" => {
            "Przytrzymaj {selected} podczas wybierania wtyczki, aby dodać ją do zaznaczonych ścieżek, lub {all}, aby dodać ją do wszystkich"
        }
        "Hold {selected} while choosing an effect to insert it on the selected tracks, {all} on all tracks. An instrument goes on this track only, as its instrument" => {
            "Przytrzymaj {selected} podczas wybierania efektu, aby dodać go do zaznaczonych ścieżek, lub {all}, aby dodać go do wszystkich. Instrument trafi tylko na tę ścieżkę, do jej gniazda instrumentu"
        }
        "Horizontal zoom" => "Powiększenie w poziomie",
        "Humanize" => "Humanizuj",
        "Humanize 1 selected note" => "Humanizuj 1 zaznaczoną nutę",
        "Humanize all notes in the clip" => "Humanizuj wszystkie nuty w klipie",
        "Humanize {n} selected notes" => "Humanizuj zaznaczone nuty (liczba: {n})",
        "Humanized 1 note." => "Zhumanizowano 1 nutę.",
        "Humanized {n} notes." => "Zhumanizowane nuty: {n}.",
        "Identify Beat: selection (or up to the cursor) is" => "Wyznacz tempo i metrum: zaznaczenie (lub zakres do kursora) obejmuje",
        "Identify beat bars" => "Wyznacz tempo i metrum: takty",
        "Identify beat beats" => "Wyznacz tempo i metrum: miary",
        "Identify meter denominator" => "Wyznacz tempo i metrum: mianownik metrum",
        "Identify meter numerator" => "Wyznacz tempo i metrum: licznik metrum",
        "Import Audio…" => "Importuj audio…",
        "Import markers ({n})" => "Importuj znaczniki ({n})",
        "In the quick menu, hold {selected} while choosing a plugin to insert it on the selected tracks, {all} on all tracks" => {
            "W szybkim menu przytrzymaj {selected} podczas wybierania wtyczki, aby dodać ją do zaznaczonych ścieżek, lub {all}, aby dodać ją do wszystkich"
        }
        "In the quick menu, hold {selected} while choosing an effect to insert it on the selected tracks, {all} on all tracks. An instrument goes on this track only, as its instrument" => {
            "W szybkim menu przytrzymaj {selected} podczas wybierania efektu, aby dodać go do zaznaczonych ścieżek, lub {all}, aby dodać go do wszystkich. Instrument trafi tylko na tę ścieżkę, do jej gniazda instrumentu"
        }
        "In {}" => "Wej. {}",
        "In {}-{}" => "Wej. {}–{}",
        "Includes alternate takes and muted clips. Refresh after editing." => "Uwzględnia alternatywne ujęcia i wyciszone klipy. Odśwież po edycji.",
        "Input" => "Wejście",
        "Input Quantize" => "Kwantyzacja wejścia",
        "Input Quantize settings" => "Ustawienia kwantyzacji wejścia",
        "Input device" => "Urządzenie wejściowe",
        "Insert" => "Wstaw",
        "Insert Space" => "Wstaw odstęp",
        "Insert bypass: {} bypassed, {} active" => "Pominięcie insertów: {} pominięte, {} aktywne",
        "Insert on {track}" => "Wstaw na {track}",
        "Insert {slot} is no longer empty: a pick goes on the selected track" => {
            "Insert {slot} nie jest już pusty: wybrana wtyczka trafi na zaznaczoną ścieżkę"
        }
        "Insert {slot} is no longer empty: pick another slot" => "Insert {slot} nie jest już pusty: wybierz inne gniazdo",
        "Insert {} for {}" => "Insert {} dla {}",
        "Inserted {plugin} on 1 track" => "Dodano {plugin} do 1 ścieżki",
        "Inserted {plugin} on {n} tracks" => "Dodano {plugin} do ścieżek (liczba: {n})",
        "Instrument for {}" => "Instrument dla {}",
        "Inverted mute on 1 clip" => "Odwrócono stan wyciszenia 1 klipu",
        "Inverted mute on {count} clips" => "Klipy z odwróconym wyciszeniem: {count}",
        "It is waiting to be placed: reconnect the folder, then quit SoundCraft and open it again to recover the take." => {
            "Ujęcie czeka na umieszczenie: połącz ponownie folder, zamknij SoundCraft i uruchom go ponownie, aby odzyskać ujęcie."
        }
        "Its session file was saved after this autosave and may hold newer work. Recovering opens this older copy as a new session: save it under another name to keep both." => {
            "Plik sesji zapisano po tym automatycznym zapisie i może zawierać nowsze zmiany. Odzyskanie otworzy starszą kopię jako nową sesję: zapisz ją pod inną nazwą, aby zachować obie."
        }
        "Join Notes" => "Połącz nuty",
        "Join us on Discord" => "Dołącz do nas na Discordzie",
        "Keep the chosen color marked while the selection changes" => "Pozostaw wybrany kolor zaznaczony podczas zmiany zaznaczenia",
        "Keep this window" => "Zachowaj to okno",
        "Key" => "Tonacja",
        "Keyboard: {note}" => "Klawiatura: {note}",
        "Keyboard: {note}; written: {notes}" => "Klawiatura: {note}; zapisano: {notes}",
        "LFE low-pass" => "Filtr dolnoprzepustowy LFE",
        "Last received: nothing yet" => "Ostatnio odebrano: jeszcze brak",
        "Last received: {}" => "Ostatnio odebrano: {}",
        "Late callbacks (dropouts): {} · worst {}" => "Spóźnione wywołania zwrotne (przerwy): {} · najgorszy czas: {}",
        "Latency" => "Opóźnienie",
        "Latest usable version {n}" => "Najnowsza wersja możliwa do odzyskania: {n}",
        "Left out: {tracks}" => "Pominięto: {tracks}",
        "Length" => "Długość",
        "Length %" => "Długość %",
        "Length (ticks)" => "Długość (impulsy)",
        "Length ratio" => "Współczynnik długości",
        "Level" => "Poziom",
        "Link {name}" => "Połącz {name}",
        "Linked Media ({n} offline)" => "Połączone media (niedostępne: {n})",
        "List view" => "Widok listy",
        "Listening to “{name}”: the default audio input did not open." => "Odsłuch „{name}”: nie udało się otworzyć domyślnego wejścia audio.",
        "Listening to “{name}”: “{chosen}” is not connected." => "Odsłuch „{name}”: „{chosen}” nie jest podłączone.",
        "Load Impulse Response…" => "Wczytaj odpowiedź impulsową…",
        "Load Sample…" => "Wczytaj próbkę…",
        "Load and edit sounds in the plugin's own editor." => "Wczytuj i edytuj dźwięki we własnym edytorze wtyczki.",
        "Loaded preset {name}" => "Wczytano preset {name}",
        "Loaded preset {name}, also on linked tracks: {n}" => "Wczytano preset {name}, również na powiązanych ścieżkach (liczba: {n})",
        "Locate source files in:" => "Znajdź pliki źródłowe w:",
        "Loop record cancelled: every take of the pass was discarded" => "Anulowano nagrywanie w pętli: odrzucono wszystkie ujęcia z tego przebiegu",
        "Loop take discarded: recording stopped before the loop start" => {
            "Odrzucono ujęcie w pętli: nagrywanie zatrzymało się przed początkiem pętli"
        }
        "Loop take discarded: recording stopped before the middle of the first pass" => {
            "Odrzucono ujęcie w pętli: nagrywanie zatrzymało się przed połową pierwszego przebiegu"
        }
        "Loop take not placed" => "Nie umieszczono ujęcia w pętli",
        "Loop take not placed: its recorded file could not be read" => "Nie umieszczono ujęcia w pętli: nie udało się odczytać jego nagranego pliku",
        "Loop-recorded {} take(s)" => "Ujęcia nagrane w pętli: {}",
        "Loop-recorded {} take(s) and {} MIDI clip(s)" => "Ujęcia nagrane w pętli: {} i klipy MIDI: {}",
        "Loudness" => "Głośność odczuwalna",
        "Low-passes what surround panners send to the LFE" => "Filtruje dolnoprzepustowo sygnał kierowany do LFE przez panoramowanie przestrzenne",
        "MIDI EDITOR" => "EDYTOR MIDI",
        "MIDI Editor: {clip}" => "Edytor MIDI: {clip}",
        "MIDI Editor: {clip}, also showing: {names}" => "Edytor MIDI: {clip}, widoczne również: {names}",
        "MIDI Editor: {clip}, no other tracks shown" => "Edytor MIDI: {clip}, bez innych widocznych ścieżek",
        "MIDI Keyboard keys" => "Klawisze klawiatury MIDI",
        "MIDI Keyboard window" => "Okno klawiatury MIDI",
        "MIDI Studio is not available on this system yet: SoundCraft lists MIDI devices by the names the system gives them." => {
            "Studio MIDI nie jest jeszcze dostępne w tym systemie: SoundCraft wyświetla urządzenia MIDI pod nazwami nadanymi przez system."
        }
        "MIDI input" => "Wejście MIDI",
        "MIDI inputs" => "Wejścia MIDI",
        "MIDI output" => "Wyjście MIDI",
        "MIDI output: {output}" => "Wyjście MIDI: {output}",
        "MXF recordings are not copied. They play from where they are, and are found in the Media Folders by their file package." => {
            "Nagrania MXF nie są kopiowane. Są odtwarzane z obecnej lokalizacji i wyszukiwane w folderach mediów według pakietu pliku."
        }
        "Main output: {}" => "Wyjście główne: {}",
        "Make Active" => "Uaktywnij",
        "Make an output path for the headphones first, in Setup > I/O" => {
            "Najpierw utwórz ścieżkę wyjściową słuchawek w Ustawienia > Wejścia/wyjścia"
        }
        "Makers" => "Producenci",
        "Markers: {n}" => "Znaczniki: {n}",
        "Matching groups: {n}" => "Pasujące grupy: {n}",
        "Matching tracks: {n}" => "Pasujące ścieżki: {n}",
        "Memory for files played from disk" => "Pamięć dla plików odtwarzanych z dysku",
        "Memory: SoundCraft {}; session audio in memory {:.1} MB; disk read-ahead {:.1} MB" => {
            "Pamięć: SoundCraft {}; audio sesji w pamięci {:.1} MB; odczyt wyprzedzający z dysku {:.1} MB"
        }
        "Merged into stereo without the plug-ins. Not kept: {settings}" => "Scalono do stereo bez wtyczek. Nie zachowano: {settings}",
        "Merged into stereo. Not kept: {settings}" => "Scalono do stereo. Nie zachowano: {settings}",
        "Meter denominator" => "Mianownik metrum",
        "Meter numerator" => "Licznik metrum",
        "Mix blocks follow the device callback at the session sample rate, up to 512 samples. Larger callbacks are handled in multiple blocks." => {
            "Bloki miksowania są przetwarzane zgodnie z wywołaniami zwrotnymi urządzenia, z częstotliwością próbkowania sesji, do 512 próbek. Większe wywołania są obsługiwane w kilku blokach."
        }
        "Modify Group…" => "Zmień grupę…",
        "More outputs" => "Więcej wyjść",
        "Move right by" => "Przesuń w prawo o",
        "Move to" => "Przenieś do",
        "Move to Folder" => "Przenieś do folderu",
        "Move to Insertion Point" => "Przenieś do punktu wstawiania",
        "Moved 1 clip" => "Przeniesiono 1 klip",
        "Moved the send to {place}" => "Przeniesiono wysyłkę do {place}",
        "Moved {name} to {place}" => "Przeniesiono {name} do {place}",
        "Moved {n} clips" => "Przeniesione klipy: {n}",
        "Moves recorded takes by this many samples: positive places them later, negative earlier." => {
            "Przesuwa nagrane ujęcia o wskazaną liczbę próbek: wartość dodatnia umieszcza je później, ujemna — wcześniej."
        }
        "Multichannel" => "Wielokanałowe",
        "MusicXML saved to {path}" => "Zapisano MusicXML w {path}",
        "NEW" => "NOWE",
        "Name for {key}" => "Nazwa dla {key}",
        "Name {key}…" => "Nadaj nazwę klawiszowi {key}…",
        "New" => "Nowe",
        "New Bus" => "Nowa szyna",
        "New Configuration…" => "Nowa konfiguracja…",
        "New Group…" => "Nowa grupa…",
        "New Group… ({})" => "Nowa grupa… ({})",
        "New Output" => "Nowe wyjście",
        "New Tracks…" => "Nowe ścieżki…",
        "New Tracks… ({})" => "Nowe ścieżki… ({})",
        "New Track…" => "Nowa ścieżka…",
        "New Variation" => "Nowy wariant",
        "New name" => "Nowa nazwa",
        "New tracks and editable clips. The compatibility and media report says which clip levels are transferred. Automation other than level envelopes on edits, parametric fades, video, plugins and routing are not. Existing playlists are not replaced." => {
            "Nowe ścieżki i edytowalne klipy. Raport zgodności i mediów wskazuje, które poziomy klipów są przenoszone. Pozostała automatyka (poza obwiedniami poziomu w miejscach edycji), przejścia parametryczne, wideo, wtyczki i routing nie są przenoszone. Istniejące listy ujęć nie są zastępowane."
        }
        "New {count}" => "Nowe: {count}",
        "Next steps" => "Następne kroki",
        "No Aux Input or Routing Folder track on a bus or no input that can take this track without a loop" => {
            "Na szynie nie ma ścieżki z wejściem pomocniczym ani folderu routingu lub brak wejścia, które może przyjąć tę ścieżkę bez pętli sygnałowej"
        }
        "No MIDI input device found" => "Nie znaleziono urządzenia wejściowego MIDI",
        "No MIDI input device found. Plug one in: it shows up here by itself." => {
            "Nie znaleziono urządzenia wejściowego MIDI. Podłącz je, a pojawi się tutaj automatycznie."
        }
        "No MIDI output" => "Brak wyjścia MIDI",
        "No MIDI output port found" => "Nie znaleziono portu wyjściowego MIDI",
        "No Video track — File › Import › Video…" => "Brak ścieżki wideo — Plik › Importuj › Wideo…",
        "No amp file: the track passes unchanged" => "Brak pliku wzmacniacza: sygnał ścieżki przechodzi bez zmian",
        "No audio engine, so MIDI devices are not opened." => "Brak silnika audio, więc urządzenia MIDI nie są otwierane.",
        "No audio output: the note is not heard" => "Brak wyjścia audio: nuty nie słychać",
        "No background tasks are running." => "Brak zadań w tle.",
        "No clip there: the main playlist stays as it is" => "Nie ma tam klipu: główna lista ujęć pozostaje bez zmian",
        "No contributor data was built into this copy." => "W tej kompilacji nie uwzględniono danych współtwórców.",
        "No engine" => "Brak silnika audio",
        "No file chooser here: load a preset with the mix.load_plugin_preset command" => {
            "Brak okna wyboru pliku: wczytaj preset poleceniem mix.load_plugin_preset"
        }
        "No file chooser here: load a response with the mix.impulse_load command" => {
            "Brak okna wyboru pliku: wczytaj odpowiedź poleceniem mix.impulse_load"
        }
        "No groups match" => "Brak pasujących grup",
        "No impulse response: the track passes unchanged" => "Brak odpowiedzi impulsowej: sygnał ścieżki przechodzi bez zmian",
        "No markers in view." => "W widoku nie ma znaczników.",
        "No markers on this track." => "Brak znaczników na tej ścieżce.",
        "No model credits were built into this copy." => "W tej kompilacji nie uwzględniono informacji o modelach.",
        "No object tracks. Object routing isn't available yet." => "Brak ścieżek obiektowych. Routing obiektów nie jest jeszcze dostępny.",
        "No parameters." => "Brak parametrów.",
        "No plugins match." => "Brak pasujących wtyczek.",
        "No slot picked: inserts on {track}'s first free slot" => "Nie wybrano gniazda: wstawianie do pierwszego wolnego gniazda na {track}",
        "No slot picked: select a track, or click an empty insert slot" => "Nie wybrano gniazda: zaznacz ścieżkę lub kliknij puste gniazdo insertu",
        "No sound on {outputs}. See Setup › Playback Engine." => "Brak dźwięku na {outputs}. Sprawdź Ustawienia › Silnik odtwarzania.",
        "No sound: no audio output is open." => "Brak dźwięku: żadne wyjście audio nie jest otwarte.",
        "No sound: the audio output “{name}” is not running." => "Brak dźwięku: wyjście audio „{name}” nie działa.",
        "No track has an unused playlist." => "Żadna ścieżka nie ma nieużywanej listy ujęć.",
        "No track is record-enabled: click the R button on the track to record." => {
            "Brak ścieżek z włączonym nagrywaniem: kliknij przycisk R na ścieżce, aby nagrywać."
        }
        "No track matches." => "Brak pasującej ścieżki.",
        "No tracks match" => "Brak pasujących ścieżek",
        "Non-destructive, applied at playback to the selected MIDI tracks." => "Niedestrukcyjnie, podczas odtwarzania zaznaczonych ścieżek MIDI.",
        "None yet" => "Jeszcze brak",
        "Not a value for this parameter" => "To nie jest prawidłowa wartość tego parametru",
        "Not connected: {folder}" => "Niepodłączony folder: {folder}",
        "Not seeing your plugin? Scan for new ones." => "Nie widzisz swojej wtyczki? Poszukaj nowych wtyczek.",
        "Notation view of the MIDI clip; edit notes in the MIDI Editor or Event List." => {
            "Widok zapisu nutowego klipu MIDI; edytuj nuty w edytorze MIDI lub na liście zdarzeń."
        }
        "Note Properties" => "Właściwości nut",
        "Note velocity" => "Dynamika nuty",
        "Notes deleted: {n}" => "Usunięte nuty: {n}",
        "Notes moved: {n}. {note}" => "Przesunięte nuty: {n}. {note}",
        "Notes selected: {n}" => "Zaznaczone nuty: {n}",
        "Notes, {editor}" => "Nuty, {editor}",
        "Nothing is selected: changes every tempo of the session." => "Niczego nie zaznaczono: zmienia wszystkie wartości tempa w sesji.",
        "Nothing to record on yet: add a track with Track › New…, then click its R button." => {
            "Nie ma jeszcze ścieżki do nagrywania: dodaj ją przez Ścieżka › Nowa…, a następnie kliknij jej przycisk R."
        }
        "Nothing to show with this search and these switches." => "Brak wyników dla tego wyszukiwania i ustawień przełączników.",
        "Off" => "Wyłączone",
        "Offset in samples: {track}" => "Przesunięcie w próbkach: {track}",
        "On {}" => "Na {}",
        "Only a mono track's send has a left/right pan: a wider track's channels keep their places." => {
            "Tylko wysyłka ścieżki mono ma panoramę lewo/prawo. Kanały ścieżki wielokanałowej zachowują swoje położenie."
        }
        "Only the standard folders" => "Tylko standardowe foldery",
        "Open Plugin Editor" => "Otwórz edytor wtyczki",
        "Open version {n} · {age}" => "Otwórz wersję {n} · {age}",
        "Open {name}" => "Otwórz {name}",
        "Opened {name}" => "Otwarto {name}",
        "Opened {name} ({missing} missing media)" => "Otwarto {name} (brakujące media: {missing})",
        "Opening" => "Otwieranie",
        "Opening the session was cancelled" => "Anulowano otwieranie sesji",
        "Opening {name}" => "Otwieranie {name}",
        "Operation" => "Operacja",
        "Out 1-2" => "Wyj. 1–2",
        "Output" => "Wyjście",
        "Output device" => "Urządzenie wyjściowe",
        "Output path name: {name}" => "Nazwa ścieżki wyjściowej: {name}",
        "Output {n}" => "Wyjście {n}",
        "Output: {output}" => "Wyjście: {output}",
        "Outputs" => "Wyjścia",
        "Outputs {a}–{b}" => "Wyjścia {a}–{b}",
        "Pan" => "Panorama",
        "Panel layout could not be restored: {error}" => "Nie udało się przywrócić układu paneli: {error}",
        "Panel move was not applied: {error}" => "Nie zastosowano przeniesienia panelu: {error}",
        "Panel windows could not be arranged: {error}" => "Nie udało się rozmieścić okien paneli: {error}",
        "Parent folder" => "Folder nadrzędny",
        "Paste Here" => "Wklej tutaj",
        "Path" => "Ścieżka",
        "Peak dB" => "Wartość szczytowa (dB)",
        "Piano keys, {key}: press a key, or use Up, Down and Enter, to hear it" => {
            "Klawiatura fortepianowa, {key}: naciśnij klawisz lub użyj strzałek w górę i w dół oraz klawisza Enter, aby usłyszeć dźwięk"
        }
        "Pitch" => "Wysokość dźwięku",
        "Place on New Track" => "Umieść na nowej ścieżce",
        "Place on Selected Track" => "Umieść na zaznaczonej ścieżce",
        "Play and record from this device" => "Graj i nagrywaj z tego urządzenia",
        "Playback Engine" => "Silnik odtwarzania",
        "Playhead at bar {bar}, beat {beat} of the clip" => "Głowica odtwarzania: takt {bar}, miara {beat} klipu",
        "Playing" => "Odtwarzanie",
        "Plugin Browser…" => "Przeglądarka wtyczek…",
        "Plugin Manager…" => "Menedżer wtyczek…",
        "Plugin settings are kept for this run only." => "Ustawienia wtyczek zostaną zapamiętane tylko do zamknięcia programu.",
        "Post-fader" => "Za tłumikiem",
        "Post-roll" => "Odtwarzanie po zakresie",
        "Pre-fader" => "Przed tłumikiem",
        "Pre-roll" => "Odtwarzanie przed zakresem",
        "Prefer {folder}" => "Preferuj {folder}",
        "Presets" => "Presety",
        "Presets for instruments aren't supported yet." => "Presety instrumentów nie są jeszcze obsługiwane.",
        "Presets v" => "Presety v",
        "Preview rows not shown ({count}): {names}." => "Niewidoczne wiersze podglądu ({count}): {names}.",
        "Previewing {name}" => "Odsłuch: {name}",
        "Previous steps" => "Poprzednie kroki",
        "Processes the selected clips and replaces them with rendered audio." => {
            "Przetwarza zaznaczone klipy i zastępuje je wyrenderowanym materiałem audio."
        }
        "Publishing {name}" => "Zapisywanie pliku: {name}",
        "Put MIDI notes on the grid as they are recorded" => "Wyrównuj nuty MIDI do siatki podczas nagrywania",
        "Quantize MIDI as it is recorded" => "Kwantyzuj MIDI podczas nagrywania",
        "Ramp Down" => "Stopniowo zmniejszaj",
        "Ramp Up" => "Stopniowo zwiększaj",
        "Randomize" => "Losuj",
        "Randomize every row" => "Losuj wszystkie wiersze",
        "Randomize {row}" => "Losuj {row}",
        "Read every plugin file again" => "Ponownie odczytaj każdy plik wtyczki",
        "Read only plugin files that are new or changed" => "Odczytaj tylko nowe lub zmienione pliki wtyczek",
        "Reading the session" => "Odczytywanie sesji",
        "Recall" => "Przywołaj",
        "Recent" => "Ostatnie",
        "Reconnect audio device" => "Połącz ponownie urządzenie audio",
        "Reconnect the folder, then quit SoundCraft and open it again to recover that take before recording another." => {
            "Połącz ponownie folder, następnie zamknij SoundCraft i uruchom go ponownie, aby odzyskać to ujęcie przed nagraniem następnego."
        }
        "Record Safe" => "Ochrona przed nagrywaniem",
        "Record into {folder}" => "Nagrywaj do {folder}",
        "Record offset" => "Przesunięcie nagrania",
        "Record on a New Track" => "Nagrywaj na nowej ścieżce",
        "Record take cancelled: nothing was kept" => "Anulowano nagrywanie ujęcia: niczego nie zachowano",
        "Recording at 24-bit uses {per_min:.1} MB per mono track-minute" => "Nagrywanie 24-bitowe zajmuje {per_min:.1} MB na minutę ścieżki mono",
        "Recover" => "Odzyskaj",
        "Recover Unsaved Work" => "Odzyskaj niezapisane zmiany",
        "Recovery will open a copy to protect the original." => "Odzyskiwanie otworzy kopię, aby chronić oryginał.",
        "Redo {l}" => "Ponów {l}",
        "Refresh Report" => "Odśwież raport",
        "Refresh devices" => "Odśwież urządzenia",
        "Release Velocity" => "Dynamika zwolnienia",
        "Relink Audio…" => "Połącz ponownie pliki audio…",
        "Remove from Folder" => "Usuń z folderu",
        "Remove send" => "Usuń wysyłkę",
        "Remove {folder}" => "Usuń {folder}",
        "Remove {outputs}: {device}" => "Usuń {outputs}: {device}",
        "Remove {path}" => "Usuń {path}",
        "Rename" => "Zmień nazwę",
        "Rename bus…" => "Zmień nazwę szyny…",
        "Renders and AudioSuite processes run to completion before returning." => {
            "Renderowanie i przetwarzanie AudioSuite kończą się przed powrotem do interfejsu."
        }
        "Reopen the audio devices with these settings" => "Ponownie otwórz urządzenia audio z tymi ustawieniami",
        "Replace Insert {} for {}" => "Zastąp insert {} dla {}",
        "Report a problem" => "Zgłoś problem",
        "Rescan all" => "Skanuj wszystko ponownie",
        "Reset All" => "Wyzeruj wszystko",
        "Response Folder…" => "Folder odpowiedzi impulsowych…",
        "Restore the default output paths of the current device" => "Przywróć domyślne ścieżki wyjściowe bieżącego urządzenia",
        "Reverse the order" => "Odwróć kolejność",
        "Revert" => "Przywróć",
        "Same as Preferences ({skin})" => "Tak jak w preferencjach ({skin})",
        "Sample rate" => "Częstotliwość próbkowania",
        "Save" => "Zapisz",
        "Save current" => "Zapisz bieżące ustawienia",
        "Saved with missing audio. Recovery files are still in {folder}." => {
            "Zapisano mimo brakującego audio. Pliki odzyskiwania nadal znajdują się w {folder}."
        }
        "Saved with missing audio. Recovery may appear again. Check {folder}." => {
            "Zapisano mimo brakującego audio. Odzyskiwanie może pojawić się ponownie. Sprawdź {folder}."
        }
        "Scan CLAP" => "Skanuj wtyczki CLAP",
        "Scan VST3" => "Skanuj wtyczki VST3",
        "Scan finished: {count} new or changed plugins found, {failed} files couldn't be loaded" => {
            "Skanowanie zakończone: nowe lub zmienione wtyczki — {count}, niewczytane pliki — {failed}"
        }
        "Scan finished: {count} plugins, {failed} files couldn't be loaded" => {
            "Skanowanie zakończone: wtyczki — {count}, niewczytane pliki — {failed}"
        }
        "Scan for new" => "Skanuj nowe",
        "Scan for new plugins" => "Skanuj w poszukiwaniu nowych wtyczek",
        "Scanned" => "Przeskanowano",
        "Scanning isn't available while automation is limited to its own folders." => {
            "Skanowanie jest niedostępne, gdy automatyzacja ma dostęp wyłącznie do własnych folderów."
        }
        "Scanning plugins…" => "Skanowanie wtyczek…",
        "Scroll Into View" => "Przewiń do widoku",
        "Scroll the timeline" => "Przewiń oś czasu",
        "Search commands…" => "Szukaj poleceń…",
        "Search installed plugins" => "Szukaj zainstalowanych wtyczek",
        "Search name, maker or category" => "Szukaj według nazwy, producenta lub kategorii",
        "Search outputs and buses…" => "Szukaj wyjść i szyn…",
        "Search plugins and presets" => "Szukaj wtyczek i presetów",
        "Search plugins…" => "Szukaj wtyczek…",
        "Select" => "Zaznacz",
        "Select Notes in Range" => "Zaznacz nuty w zakresie",
        "Select Tracks in Group" => "Zaznacz ścieżki w grupie",
        "Select a MIDI clip (or a MIDI track) to edit its notes." => "Zaznacz klip MIDI (lub ścieżkę MIDI), aby edytować jego nuty.",
        "Select a MIDI clip or MIDI track." => "Zaznacz klip MIDI lub ścieżkę MIDI.",
        "Select a MIDI clip." => "Zaznacz klip MIDI.",
        "Select a plugin to see its details and presets." => "Wybierz wtyczkę, aby wyświetlić jej szczegóły i presety.",
        "Select a track first" => "Najpierw wybierz ścieżkę",
        "Select an audio clip." => "Zaznacz klip audio.",
        "Selected {name}" => "Zaznaczono {name}",
        "Semitones" => "Półtony",
        "Send level" => "Poziom wysyłki",
        "Send {letter}" => "Wysyłka {letter}",
        "Send {letter}: {bus}" => "Wysyłka {letter}: {bus}",
        "Send {which}" => "Wysyłka {which}",
        "Send {which} level for {track}" => "Poziom wysyłki {which} dla {track}",
        "Send {which} to {name}: {db} dB\nClick for the send fader · drag vertically to adjust · {fine_drag} or Shift-drag for fine control · Alt-click for 0 dB · {mute_key}-click to mute · right-click for options" => {
            "Wysyłka {which} do {name}: {db} dB\nKliknij, aby otworzyć tłumik wysyłki · przeciągnij pionowo, aby zmienić poziom · {fine_drag} lub Shift+przeciąganie: precyzyjna regulacja · Alt+kliknięcie: 0 dB · {mute_key}+kliknięcie: wyciszenie · kliknij prawym przyciskiem, aby otworzyć opcje"
        }
        "Send {which} · Choose destination" => "Wysyłka {which} · Wybierz cel",
        "Send {} for {}" => "Wysyłka {} dla {}",
        "Send {} · {}" => "Wysyłka {} · {}",
        "Sensitivity" => "Czułość",
        "Separate clips at detected beats" => "Podziel klipy w miejscach wykrytych uderzeń rytmu",
        "Session comments" => "Komentarze sesji",
        "Session file: {p}" => "Plik sesji: {p}",
        "Session key: {key}" => "Tonacja sesji: {key}",
        "Session media: {} files, {:.1} MB in memory (32-bit float)" => "Media sesji: {} plików, {:.1} MB w pamięci (32-bit zmiennoprzecinkowo)",
        "Session rate" => "Częstotliwość próbkowania sesji",
        "Set Tempo" => "Ustaw tempo",
        "Set the input of 1 track" => "Ustawiono wejście 1 ścieżki",
        "Set the input of {n} tracks" => "Ustawiono wejście ścieżek (liczba: {n})",
        "Set the output of 1 track" => "Ustawiono wyjście 1 ścieżki",
        "Set the output of {n} tracks" => "Ustawiono wyjście ścieżek (liczba: {n})",
        "Set the session tempo from the beats" => "Ustaw tempo sesji na podstawie wykrytego rytmu",
        "Set velocity, timing or duration above 0." => "Ustaw dynamikę, przesunięcie czasowe lub czas trwania na wartość większą od 0.",
        "Show" => "Pokaż",
        "Show All Tracks" => "Pokaż wszystkie ścieżki",
        "Show Notes in MIDI Editor: {name}" => "Pokaż nuty w edytorze MIDI: {name}",
        "Show Only Tracks in Group" => "Pokaż tylko ścieżki w grupie",
        "Show frame time in the status bar" => "Pokazuj czas klatki na pasku stanu",
        "Show what arrives from this device" => "Pokaż dane odbierane z tego urządzenia",
        "Show {name}" => "Pokaż {name}",
        "Skin: {skin}" => "Skórka: {skin}",
        "Skipped {file}" => "Pominięto {file}",
        "Skipped {file}, and {n} more" => "Pominięto {file} oraz inne (liczba: {n})",
        "Solo Safe" => "Ochrona przed wyciszeniem solo",
        "Some crossfades were not created: neither clip has audio past the boundary" => {
            "Nie utworzono niektórych przejść krzyżowych: żaden z klipów nie ma materiału audio poza granicą"
        }
        "Sort" => "Sortuj",
        "SoundCraft Closed Unexpectedly" => "SoundCraft nieoczekiwanie zakończył działanie",
        "SoundCraft closed unexpectedly while closing the window of “{plugin}” ({format})." => {
            "SoundCraft nieoczekiwanie zakończył działanie podczas zamykania okna „{plugin}” ({format})."
        }
        "SoundCraft closed unexpectedly while loading “{plugin}” ({format})." => {
            "SoundCraft nieoczekiwanie zakończył działanie podczas wczytywania „{plugin}” ({format})."
        }
        "SoundCraft closed unexpectedly while opening the window of “{plugin}” ({format})." => {
            "SoundCraft nieoczekiwanie zakończył działanie podczas otwierania okna „{plugin}” ({format})."
        }
        "SoundCraft closed unexpectedly while reading the settings of “{plugin}” ({format})." => {
            "SoundCraft nieoczekiwanie zakończył działanie podczas odczytywania ustawień „{plugin}” ({format})."
        }
        "SoundCraft closed unexpectedly while restoring the settings of “{plugin}” ({format})." => {
            "SoundCraft nieoczekiwanie zakończył działanie podczas przywracania ustawień „{plugin}” ({format})."
        }
        "SoundCraft closed unexpectedly while starting “{plugin}” ({format})." => {
            "SoundCraft nieoczekiwanie zakończył działanie podczas uruchamiania „{plugin}” ({format})."
        }
        "Split Here" => "Podziel tutaj",
        "Split into mono tracks without its plug-in, which stays on the original track" => {
            "Podzielono na ścieżki mono bez wtyczki, która pozostała na oryginalnej ścieżce"
        }
        "Split into mono tracks without the {n} plug-ins, which stay on the original track" => {
            "Podzielono na ścieżki mono bez wtyczek (liczba: {n}), które pozostały na oryginalnej ścieżce"
        }
        "Split on Grid" => "Podziel według siatki",
        "Spot to where it was recorded" => "Umieść w miejscu nagrania",
        "Spread evenly" => "Rozłóż równomiernie",
        "Start" => "Początek",
        "Start (ticks)" => "Początek (impulsy)",
        "Start Range Here" => "Rozpocznij zakres tutaj",
        "Start tempo (BPM)" => "Tempo początkowe (BPM)",
        "Step Sequencer" => "Sekwencer krokowy",
        "Steps" => "Kroki",
        "Steps {from}–{to} of {steps}" => "Kroki {from}–{to} z {steps}",
        "Stop Waiting for the Plugin" => "Zakończ oczekiwanie na wtyczkę",
        "Strength %" => "Siła %",
        "Suffix" => "Przyrostek",
        "Surround pan back to front, {track}" => "Panoramowanie przestrzenne od tyłu do przodu, {track}",
        "Surround pan left to right, {track}" => "Panoramowanie przestrzenne od lewej do prawej, {track}",
        "Surround pan: drag the puck · double-click: front centre · Alt-drag: divergence" => {
            "Panoramowanie przestrzenne: przeciągnij znacznik · podwójne kliknięcie: przód, środek · Alt+przeciąganie: dywergencja"
        }
        "Table" => "Tabela",
        "Test" => "Testuj",
        "The Erase tool does nothing on the neck: choose Select or Draw to write a fret" => {
            "Gumka nie działa na gryfie: wybierz Zaznacz lub Rysuj, aby wstawić nutę na progu"
        }
        "The MIDI file's tempo and meter replaced the session's." => "Tempo i metrum pliku MIDI zastąpiły ustawienia sesji.",
        "The audio driver stopped reporting output timing. Compensated MIDI outputs use the last measured lead ({ms} ms)." => {
            "Sterownik audio przestał zgłaszać czas wyjścia. Wyjścia MIDI z kompensacją korzystają z ostatniego zmierzonego wyprzedzenia ({ms} ms)."
        }
        "The audio file of {name} on {track} is missing, so this was rendered without it." => {
            "Brakuje pliku audio {name} na {track}, więc render wykonano bez niego."
        }
        "The device allows {}–{} samples; it runs at its default buffer, {} samples." => {
            "Urządzenie obsługuje bufor od {} do {} próbek; działa z domyślnym buforem o rozmiarze {} próbek."
        }
        "The device allows {}–{} samples; it runs at its default buffer." => {
            "Urządzenie obsługuje bufor od {} do {} próbek; działa z domyślnym buforem."
        }
        "The device did not take {} samples; it runs at its default buffer, {} samples." => {
            "Urządzenie nie przyjęło bufora o rozmiarze {} próbek; działa z domyślnym buforem o rozmiarze {} próbek."
        }
        "The device did not take {} samples; it runs at its default buffer." => {
            "Urządzenie nie przyjęło bufora o rozmiarze {} próbek; działa z domyślnym buforem."
        }
        "The device runs at {} samples, not {}." => "Urządzenie działa z buforem o rozmiarze {}, a nie {} próbek.",
        "The device runs only at {} samples." => "Urządzenie działa tylko z buforem o rozmiarze {} próbek.",
        "The device was opened with {} samples, not {}." => "Urządzenie otwarto z buforem o rozmiarze {}, a nie {} próbek.",
        "The drop was cancelled: the clips changed while you dragged them." => "Anulowano upuszczenie: klipy zmieniły się podczas przeciągania.",
        "The end cannot be beyond {max} samples." => "Koniec nie może przekraczać {max} próbek.",
        "The keys of {command} are fixed: one shortcut cannot say which of its choices to run." => {
            "Klawisze polecenia {command} są stałe: jeden skrót nie może określić, którą z jego opcji uruchomić."
        }
        "The memory limit applies until SoundCraft closes. It could not be saved." => {
            "Limit pamięci obowiązuje tylko do zamknięcia SoundCraft. Nie udało się go zapisać."
        }
        "The notes changed during the drag; nothing was erased" => "Nuty zmieniły się podczas przeciągania; niczego nie usunięto",
        "The plugin may be the cause. If it happens again, check for an update to the plugin." => {
            "Przyczyną może być wtyczka. Jeśli sytuacja się powtórzy, sprawdź, czy jest dostępna jej aktualizacja."
        }
        "The scan stopped early: {count} new or changed plugins found, {failed} files couldn't be loaded" => {
            "Skanowanie zakończono przedwcześnie: nowe lub zmienione wtyczki — {count}, niewczytane pliki — {failed}"
        }
        "The scan stopped early: {count} plugins, {failed} files couldn't be loaded" => {
            "Skanowanie zakończono przedwcześnie: wtyczki — {count}, niewczytane pliki — {failed}"
        }
        "The selected clips take the color in the Edit window too" => "Zaznaczone klipy również otrzymają ten kolor w oknie edycji",
        "The start cannot be negative." => "Początek nie może być ujemny.",
        "The time taken away had tempo, meter, key or automation changes in it, and they went with it. Undo brings them back." => {
            "Usunięty zakres czasu zawierał zmiany tempa, metrum, tonacji lub automatyki, które również zostały usunięte. Polecenie Cofnij je przywróci."
        }
        "The track has no instrument to play the note" => "Ścieżka nie ma instrumentu, który mógłby odtworzyć nutę",
        "The track is inactive, so the note is not heard" => "Ścieżka jest nieaktywna, więc nuty nie słychać",
        "This folder can't be read: {reason}" => "Nie można odczytać tego folderu: {reason}",
        "This plugin has no editor of its own, or it is not loaded" => "Wtyczka nie ma własnego edytora lub nie została wczytana",
        "This plugin's own presets aren't read yet." => "Odczyt własnych presetów tej wtyczki nie jest jeszcze obsługiwany.",
        "This session has no MIDI or instrument tracks." => "W sesji nie ma ścieżek MIDI ani ścieżek instrumentów.",
        "This session is empty" => "Ta sesja jest pusta",
        "This view is kept for this run only." => "Ten widok zostanie zapamiętany tylko do zamknięcia programu.",
        "Time (seconds)" => "Czas (sekundy)",
        "Time Range" => "Zakres czasu",
        "Time Scale" => "Skala czasu",
        "Time scroll" => "Przewijanie osi czasu",
        "Timecode burn-in" => "Kod czasowy naniesiony na obraz",
        "Timing" => "Rytm",
        "Too many notes at once: the note is not heard" => "Zbyt wiele nut jednocześnie: nuty nie słychać",
        "Track Height" => "Wysokość ścieżki",
        "Track height" => "Wysokość ścieżki",
        "Track height for {name}" => "Wysokość ścieżki {name}",
        "Track name or number" => "Nazwa lub numer ścieżki",
        "Track options" => "Opcje ścieżki",
        "Track tint in the Edit window" => "Odcień ścieżki w oknie edycji",
        "Tracks: {}" => "Ścieżki: {}",
        "Transpose" => "Transpozycja",
        "Trim Clip to Range" => "Przytnij klip do zakresu",
        "Trimmed 1 clip" => "Przycięto 1 klip",
        "Trimmed {n} clips" => "Przycięte klipy: {n}",
        "Try another random pattern with the same amounts" => "Wypróbuj inny losowy wzorzec z tymi samymi wartościami",
        "Trying {name} before its first use" => "Sprawdzanie {name} przed pierwszym użyciem",
        "Type {name}" => "Wpisz {name}",
        "UI frame time: {:.1} ms" => "Czas klatki interfejsu: {:.1} ms",
        "Unavailable" => "Niedostępne",
        "Undo steps: {}" => "Kroki cofania: {}",
        "Undo {l}" => "Cofnij {l}",
        "Unfrozen, because what they play changed: {}" => "Odmrożono, ponieważ zmienił się odtwarzany materiał: {}",
        "Unfrozen, because {} may have changed in its own window or while you played it: {}" => {
            "Odmrożono, ponieważ {} mogła się zmienić we własnym oknie lub podczas gry: {}"
        }
        "Unknown vendor" => "Nieznany producent",
        "Unspecified" => "Nieokreślone",
        "Updated by ArtCraft Launcher." => "Aktualizowane przez ArtCraft Launcher.",
        "Use" => "Użyj",
        "Used by another track" => "Używane przez inną ścieżkę",
        "Uses the edit selection." => "Dotyczy zaznaczonego zakresu edycji.",
        "Velocity" => "Dynamika",
        "Velocity +" => "Dynamika +",
        "Velocity, {row}" => "Dynamika, {row}",
        "Version {}" => "Wersja {}",
        "Vertical zoom" => "Powiększenie w pionie",
        "Video Track Offline" => "Ścieżka wideo niedostępna",
        "Video tracks cannot be consolidated." => "Ścieżek wideo nie można konsolidować.",
        "Views" => "Widoki",
        "Wait for the bounce to finish publishing" => "Poczekaj na zakończenie zapisywania eksportu",
        "Window configuration could not be restored: {error}" => "Nie udało się przywrócić konfiguracji okna: {error}",
        "Without a name, the clips keep their names." => "Bez podania nazwy klipy zachowają dotychczasowe nazwy.",
        "Without helper processes, a scan freezes the window until every plugin has loaded" => {
            "Bez procesów pomocniczych skanowanie blokuje okno do czasu wczytania wszystkich wtyczek"
        }
        "Workspace" => "Obszar roboczy",
        "Write automation for the selected tracks:" => "Zapisz automatykę dla zaznaczonych ścieżek:",
        "Write to Notes" => "Zapisz w nutach",
        "Writing the finished file" => "Zapisywanie gotowego pliku",
        "Wrote {fret}" => "Zapisano: {fret}",
        "Z (height), {track}" => "Z (wysokość), {track}",
        "`{item}` isn't available yet: {why}" => "`{item}` nie jest jeszcze dostępne: {why}",
        "a recorded file could not be read, so a take is missing or ends early" => {
            "nie udało się odczytać nagranego pliku, dlatego brakuje ujęcia lub kończy się ono przedwcześnie"
        }
        "a take could not be written to disk and is kept in memory until the session is saved" => {
            "nie udało się zapisać ujęcia na dysku; pozostaje w pamięci do zapisania sesji"
        }
        "aftertouch {} on note {}, channel {}" => "aftertouch {} na nucie {}, kanał {}",
        "aftertouch {}, channel {}" => "aftertouch {}, kanał {}",
        "bar(s)" => "takty",
        "beat(s) at" => "miary w metrum",
        "connected" => "podłączono",
        "controller {} = {}, channel {}" => "kontroler {} = {}, kanał {}",
        "could not be opened" => "nie udało się otworzyć",
        "could not delete {files}" => "nie udało się usunąć {files}",
        "default buffer" => "domyślny bufor",
        "device not answering yet (silent clock)" => "urządzenie jeszcze nie odpowiada (cichy zegar)",
        "drag to move · {alt}drag to copy" => "przeciągnij, aby przenieść · {alt}przeciągnij, aby skopiować",
        "end bpm " => "końcowe BPM ",
        "front" => "przód",
        "less than a minute ago" => "mniej niż minutę temu",
        "media offline" => "media niedostępne",
        "message {}" => "komunikat {}",
        "new bus..." => "nowa szyna...",
        "new mono bus" => "nowa szyna mono",
        "new stereo bus" => "nowa szyna stereo",
        "new track..." => "nowa ścieżka...",
        "no device (silent clock)" => "brak urządzenia (cichy zegar)",
        "no factory default for this plugin" => "brak domyślnych ustawień fabrycznych tej wtyczki",
        "no input" => "brak wejścia",
        "no insert" => "brak insertu",
        "no output" => "brak wyjścia",
        "no presets folder" => "brak folderu presetów",
        "not measured" => "brak pomiaru",
        "not open" => "nieotwarte",
        "not reported" => "brak danych",
        "note {} off, channel {}" => "nuta {} wyłączona, kanał {}",
        "note {} on, velocity {}, channel {}" => "nuta {} włączona, dynamika {}, kanał {}",
        "off" => "wył.",
        "opened on first record or monitor" => "otwierane przy pierwszym nagraniu lub odsłuchu",
        "output {} · input {}" => "wyjście {} · wejście {}",
        "peak {}" => "szczyt {}",
        "pitch bend {}, channel {}" => "zmiana wysokości dźwięku {}, kanał {}",
        "program {}, channel {}" => "program {}, kanał {}",
        "recently" => "niedawno",
        "samples" => "próbki",
        "saving a hosted plugin's settings as a preset isn't supported yet" => {
            "zapisywanie ustawień wtyczki zewnętrznej jako presetu nie jest jeszcze obsługiwane"
        }
        "start bpm " => "początkowe BPM ",
        "stop recording before changing the audio device" => "zatrzymaj nagrywanie przed zmianą urządzenia audio",
        "the autosave could not be updated, so the take may come back after a crash" => {
            "nie udało się zaktualizować automatycznego zapisu, dlatego ujęcie może powrócić po awarii"
        }
        "the plugin isn't on the track" => "wtyczki nie ma na ścieżce",
        "the preset has no settings" => "preset nie zawiera ustawień",
        "type a name for it first" => "najpierw podaj nazwę",
        "user presets need the desktop app" => "presety użytkownika wymagają aplikacji desktopowej",
        "{:.1} ms ({} samples)" => "{:.1} ms (próbki: {})",
        "{command} isn't available yet: {why}" => "{command} nie jest jeszcze dostępne: {why}",
        "{command} needs a value that a shortcut cannot give it." => "{command} wymaga wartości, której skrót nie może przekazać.",
        "{command} opens a window: give the keys to `{window}`, which opens it." => {
            "{command} otwiera okno: przypisz skrót do `{window}`, które je otwiera."
        }
        "{count} audio files are missing, so this was rendered without them: {names}." => {
            "Brakujące pliki audio (liczba: {count}) nie zostały uwzględnione w renderze: {names}."
        }
        "{count} channels" => "Kanały: {count}",
        "{count} match" => "Wyniki: {count}",
        "{count} plugins could not be loaded, so the result is without them: {names}." => {
            "Nie udało się wczytać wtyczek (liczba: {count}), dlatego wynik ich nie zawiera: {names}."
        }
        "{count} plugins put out invalid audio, so the rest was rendered without them: {names}." => {
            "Wtyczki (liczba: {count}) wygenerowały nieprawidłowy sygnał audio, więc resztę wyrenderowano bez nich: {names}."
        }
        "{dest}, Send {which} level for {track}" => "{dest}, poziom wysyłki {which} dla {track}",
        "{done} for this session only" => "{done} tylko w tej sesji",
        "{done} for this session only: {reason}" => "{done} tylko w tej sesji: {reason}",
        "{done} of {all} audio files" => "Pliki audio: {done} z {all}",
        "{folder}, remove" => "{folder}, usuń",
        "{format} folder…" => "Folder formatu {format}…",
        "{format} switched {state}" => "Format {format}: {state}",
        "{fret} · writes at {bar}|{beat}|{tick} · arrows: move · Enter: write" => {
            "{fret} · zapis w {bar}|{beat}|{tick} · strzałki: przesuń · Enter: zapisz"
        }
        "{fret}, written" => "{fret}, zapisano",
        "{fret}, written near the insertion point" => "{fret}, zapisano w pobliżu punktu wstawiania",
        "{from} renamed to {to}" => "Zmieniono nazwę {from} na {to}",
        "{grid}, Input Quantize settings" => "{grid}, ustawienia kwantyzacji wejścia",
        "{group}, {n} plugins" => "{group}, wtyczki (liczba: {n})",
        "{head}: {first} to {last}" => "{head}: od {first} do {last}",
        "{head}; only hardware inputs count up" => "{head}; automatyczne przypisywanie kolejnych wejść dotyczy tylko wejść sprzętowych",
        "{head}; {n} skipped: {why}" => "{head}; pominięto {n}: {why}",
        "{keys} cannot be a shortcut here." => "{keys} nie może być tutaj skrótem.",
        "{key}+wheel: zoom · Alt+wheel: row height" => "{key}+kółko: powiększenie · Alt+kółko: wysokość wiersza",
        "{label}, {count} plugins" => "{label}, wtyczki (liczba: {count})",
        "{label}: show the clips on tracks in the Clip List" => "{label}: pokaż klipy znajdujące się na ścieżkach na liście klipów",
        "{label}: show whole audio files in the Clip List" => "{label}: pokaż całe pliki audio na liście klipów",
        "{left} / {right} / Home / End: go to a note, Shift: select more · {all}: select all · arrows: move · Delete: remove" => {
            "{left} / {right} / Home / End: przejdź do nuty, Shift: zaznacz więcej · {all}: zaznacz wszystko · strzałki: przesuń · Delete: usuń"
        }
        "{letter}, Send {which} for {track}" => "{letter}, wysyłka {which} dla {track}",
        "{names} and {count} more" => "{names} oraz pozostałe (liczba: {count})",
        "{name} (not connected)" => "{name} (niepodłączone)",
        "{name} (subset)" => "{name} (podzbiór)",
        "{name} (unavailable)" => "{name} (niedostępne)",
        "{name} at {at}." => "{name} w {at}.",
        "{name} clip light" => "{name}: wskaźnik przesterowania",
        "{name} clip preview" => "Podgląd klipu {name}",
        "{name} loaded into the sampler" => "Wczytano {name} do samplera",
        "{name} markers" => "Znaczniki: {name}",
        "{name} on {track}" => "{name} na {track}",
        "{name} on {track} could not be loaded, so the result is without it." => {
            "Nie udało się wczytać {name} na {track}, więc wynik nie zawiera tej wtyczki."
        }
        "{name} on {track} put out invalid audio, so the rest was rendered without it." => {
            "{name} na {track} wygenerowała nieprawidłowy sygnał audio, więc resztę wyrenderowano bez tej wtyczki."
        }
        "{name} output volume" => "{name}: głośność wyjścia",
        "{name} send level" => "{name}: poziom wysyłki",
        "{name} starts at {start}." => "{name} rozpoczyna się w {start}.",
        "{name} · Send {letter}" => "{name} · wysyłka {letter}",
        "{name}, favorite" => "{name}, ulubione",
        "{name}, hidden" => "{name}, ukryte",
        "{name}: offline" => "{name}: niedostępne",
        "{name}: playback read failed" => "{name}: nie udało się odczytać danych do odtwarzania",
        "{note} · string {string} ({open}), fret {fret}" => "{note} · struna {string} ({open}), próg {fret}",
        "{note}, starts at {bar}|{beat}|{tick}, length {beats}|{ticks}, velocity {velocity}" => {
            "{note}, początek {bar}|{beat}|{tick}, długość {beats}|{ticks}, dynamika {velocity}"
        }
        "{n} (in use)" => "{n} (w użyciu)",
        "{n} MB in use" => "{n} MB w użyciu",
        "{n} automation lanes left out: their parameters can't be automated on those plugins" => {
            "Pominięte pasy automatyki (liczba: {n}) mają parametry, których nie można automatyzować w tych wtyczkach"
        }
        "{n} ch" => "Kanały: {n}",
        "{n} copied track markers were skipped: their tracks are gone" => {
            "Pominięte skopiowane znaczniki ścieżek (liczba: {n}) należały do nieistniejących ścieżek"
        }
        "{n} notes are past the clip's end and won't play until the clip is extended." => {
            "Nuty poza końcem klipu (liczba: {n}) nie zostaną odtworzone, dopóki klip nie zostanie wydłużony."
        }
        "{n} plugin automation lanes skipped: the session holds no current value for them" => {
            "Pominięte pasy automatyki wtyczek: {n}; sesja nie zawiera ich bieżących wartości"
        }
        "{n} ticks" => "Impulsy: {n}",
        "{n} track(s) using this path are nested in too many folders to be shown." => {
            "Ścieżki korzystające z tej ścieżki sygnałowej, których nie można pokazać ze względu na zbyt głębokie zagnieżdżenie folderów: {n}."
        }
        "{n} tracks in Record Safe were not record-enabled" => "Nie włączono nagrywania na chronionych ścieżkach (liczba: {n})",
        "{n} tracks skipped: they have no Send {which}" => "Pominięte ścieżki (liczba: {n}) nie mają wysyłki {which}",
        "{output} isn't available right now" => "{output} jest obecnie niedostępne",
        "{path}\nnot found" => "{path}\nnie znaleziono",
        "{path} added. Scan for new reads its plugins." => "Dodano {path}. Skanowanie nowych wtyczek odczyta znajdujące się tam pliki.",
        "{path} removed" => "Usunięto {path}",
        "{path}: its name isn't valid Unicode" => "{path}: nazwa nie jest poprawnym tekstem Unicode",
        "{place} is now a kept window" => "{place} jest teraz zachowanym oknem",
        "{playlist}, alternate playlist of {track}" => "{playlist}, alternatywna lista ujęć ścieżki {track}",
        "{plugin} hidden" => "Ukryto {plugin}",
        "{plugin} in insert {slot} on {track} couldn't be loaded again: {e}" => {
            "Nie udało się ponownie wczytać {plugin} w insercie {slot} na {track}: {e}"
        }
        "{plugin} in insert {slot} on {track} wasn't running: loading it again from its saved settings" => {
            "{plugin} w insercie {slot} na {track} nie był uruchomiony: ponowne wczytywanie zapisanych ustawień"
        }
        "{plugin} inserted on {track}" => "Dodano {plugin} do {track}",
        "{plugin} inserted on {track} with {preset}" => "Dodano {plugin} do {track} z presetem {preset}",
        "{plugin} inserted on {track}, but {preset} couldn't be loaded: {e}" => {
            "Dodano {plugin} do {track}, ale nie udało się wczytać presetu {preset}: {e}"
        }
        "{plugin} inserted on {track}, replacing {old}" => "Dodano {plugin} do {track}, zastępując {old}",
        "{plugin} is a favorite" => "{plugin} należy do ulubionych",
        "{plugin} is already in insert {slot} on {track}: its settings are kept" => {
            "{plugin} już jest w insercie {slot} na {track}; zachowano jego ustawienia"
        }
        "{plugin} is already the instrument on {track}: its settings are kept" => {
            "{plugin} już jest instrumentem na {track}; zachowano jego ustawienia"
        }
        "{plugin} is an effect: drop it on an insert slot" => "{plugin} to efekt: upuść go w gnieździe insertu",
        "{plugin} is an instrument: drop it on an instrument track's instrument slot" => {
            "{plugin} to instrument: upuść go w gnieździe instrumentu ścieżki instrumentu"
        }
        "{plugin} is no longer a favorite" => "{plugin} nie należy już do ulubionych",
        "{plugin} not inserted: insert {slot} is no longer empty" => "Nie dodano {plugin}: insert {slot} nie jest już pusty",
        "{plugin} not inserted: {e}" => "Nie dodano {plugin}: {e}",
        "{plugin} not inserted: {why}" => "Nie dodano {plugin}: {why}",
        "{plugin} preset" => "Preset {plugin}",
        "{plugin} preset {preset}, {details}" => "{plugin}, preset {preset}, {details}",
        "{plugin} shown" => "Pokazano {plugin}",
        "{plugin}, the instrument on {track}, couldn't be loaded again: {e}" => {
            "Nie udało się ponownie wczytać {plugin}, instrumentu na {track}: {e}"
        }
        "{plugin}, the instrument on {track}, wasn't running: loading it again from its saved settings" => {
            "{plugin}, instrument na {track}, nie był uruchomiony: ponowne wczytywanie zapisanych ustawień"
        }
        "{plugin}, {details}, favorite" => "{plugin}, {details}, ulubione",
        "{preset} already exists" => "{preset} już istnieje",
        "{preset} deleted" => "Usunięto {preset}",
        "{row}, step {step}" => "{row}, krok {step}",
        "{row}, step {step} velocity" => "{row}, dynamika kroku {step}",
        "{section} now shown in the Edit window" => "{section} jest teraz widoczne w oknie edycji",
        "{section} now shown in the Mix and Edit windows" => "{section} jest teraz widoczne w oknach miksera i edycji",
        "{section} now shown in the Mix window" => "{section} jest teraz widoczne w oknie miksera",
        "{shown} of {all} strips" => "Pasy miksera: {shown} z {all}",
        "{shown} of {total} plugins" => "Wtyczki: {shown} z {total}",
        "{tracks} new tracks • {sources} audio sources" => "Nowe ścieżki: {tracks} • źródła audio: {sources}",
        "{track} · Send {letter}" => "{track} · wysyłka {letter}",
        "{track}, slot {slot}" => "{track}, gniazdo {slot}",
        "{value}, dotted" => "{value}, z kropką",
        "{value}, triplet" => "{value}, triola",
        "{verdict} · {cents} cents · {hz:.1} Hz" => "{verdict} · {cents} centów · {hz:.1} Hz",
        "{} (message {} of all devices)" => "{} (komunikat {} ze wszystkich urządzeń)",
        "{} @ {} Hz" => "{} przy {} Hz",
        "{} MIDI event(s) arrived faster than they could be played and were dropped; held notes of that device were released." => {
            "Zdarzenia MIDI (liczba: {}) napłynęły szybciej, niż można je było odtworzyć, i zostały odrzucone; nuty przytrzymane na tym urządzeniu zostały zwolnione."
        }
        "{} audio clips checked · {} issues" => "Sprawdzone klipy audio: {} · problemy: {}",
        "{} contributors · {} commits" => "Współtwórcy: {} · commity: {}",
        "{} for {}" => "{} dla {}",
        "{} object track(s)" => "Ścieżki obiektowe: {}",
        "{} opened: name your MIDI devices in its MIDI Studio window (Window > Show MIDI Studio). SoundCraft lists MIDI ports by the names the system reports." => {
            "Otwarto {}: nazwij urządzenia MIDI w jego oknie Studio MIDI (Okno > Pokaż Studio MIDI). SoundCraft wyświetla porty MIDI pod nazwami zgłaszanymi przez system."
        }
        "{} output pan {} value" => "{} panorama wyjścia, wartość {}",
        "{} samples" => "Próbki: {}",
        "{} selected tracks · numbered in session order" => "Zaznaczone ścieżki: {} · numerowane w kolejności sesji",
        "{} · {} Hz · {} ch" => "{} · {} Hz · kanały: {}",
        "{} · {} Hz · {} ch · {}" => "{} · {} Hz · kanały: {} · {}",
        "{}, active" => "{}, aktywne",
        "{}, bypassed" => "{}, pominięte",
        "{}, inactive" => "{}, nieaktywne",
        "{}, stop spilling" => "{}, zakończ rozwijanie",
        "{}: click to open or close · Shift-click to keep an extra window · right-click to change" => {
            "{}: kliknij, aby otworzyć lub zamknąć · Shift+kliknięcie, aby zachować dodatkowe okno · kliknij prawym przyciskiem, aby zmienić"
        }
        "· Insert {slot}" => "· insert {slot}",
        "· {plugin} preset: {preset}" => "· {plugin}, preset: {preset}",
        "“{name}” has {what} from an earlier run, autosaved {age}." => {
            "„{name}” zawiera {what} z poprzedniego uruchomienia, zapisane automatycznie {age}."
        }
        "“{name}” is not running. Use Reconnect audio device." => "„{name}” nie działa. Użyj polecenia Połącz ponownie urządzenie audio.",
        "“{text}” is not a length in {format}" => "„{text}” nie jest długością w formacie {format}",
        "⌃⌘-click: make inactive or active" => "⌃⌘+kliknięcie: dezaktywuj lub aktywuj",
        "★ Favorites" => "★ Ulubione",
        "🔍 Find clips" => "🔍 Znajdź klipy",
        // Follow-up for renamed display labels; AI-assisted wording, reviewed by the native Polish-speaking contributor on 2027-01-02.
        "Activate Analog Saturation" => "Włącz saturację analogową",
        "Analog Saturation" => "Saturacja analogowa",
        "MusicXML" => "MusicXML",
        "MusicXML..." => "MusicXML...",
        "No ARA plug-ins" => "Brak wtyczek ARA",
        "Punch Recording" => "Dogrywanie",
        "Rendered (High Quality)" => "Renderowane (wysoka jakość)",
        "Shared Projects" => "Udostępnione projekty",
        "Tempo Sync" => "Synchronizacja tempa",
        _ => return None,
    })
}

/// Engine errors are outside this first catalog's scope and remain in English.
pub(super) const ERROR_TEMPLATES: &[(&str, &str)] = &[];
