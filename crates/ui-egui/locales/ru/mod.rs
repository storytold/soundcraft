// Russian translation © 2026 SuperSfera LLC, MIT OR Apache-2.0
// Russian translation © 2026 SuperSfera LLC, MIT OR Apache-2.0
/// Returns the Russian translation for a source-language UI string.
pub(super) fn translate(source: &str) -> Option<&'static str> {
    Some(match source {
        "+ Marker" => "+ Маркер",
        "+ Selection" => "+ Выделение",
        "+" => "+",
        "/" => "/",
        "0 dB" => "0 dB",
        "CLAP" => "CLAP",
        "VST3" => "VST3",
        "bpm" => "BPM",
        "·" => "·",
        "−" => "−",
        "−∞" => "−∞",
        "⬆" => "⬆",
        "<factory default>" => "<заводское значение>",
        "About SoundCraft" => "О программе SoundCraft",
        "Add" => "Добавить",
        "Add a row below" => "Добавить строку ниже",
        "Adds ±1 LSB triangular dither when writing 16- or 24-bit files. Leave it off when the master chain already dithers." => {
            "Добавляет треугольный дизеринг ±1 LSB при записи файлов 16 или 24 бит. Оставьте выключенным, если дизеринг уже есть в мастер-цепи."
        }
        "All" => "Все",
        "All audio clips checked" => "Все аудиоклипы проверены",
        "All audio clips have loaded media within source bounds." => "У всех аудиоклипов загружены медиафайлы в пределах исходных границ.",
        "An open-source digital audio workstation from the ArtCraft team." => {
            "Цифровая звуковая рабочая станция с открытым исходным кодом от команды ArtCraft."
        }
        "Analyses the edit selection on the selected tracks." => "Анализирует выделение в окне редактирования на выбранных дорожках.",
        "Analyze" => "Анализировать",
        "Appearance" => "Оформление",
        "Applies across the edit selection (constant: at the insertion point; scale: factor = end / start; stretch: factor = start / end)." => {
            "Применяется ко всему выделению в окне редактирования (константа: в точке вставки; масштаб: коэффициент = конец / начало; растяжение: коэффициент = начало / конец)."
        }
        "Applies to the selected MIDI clips (or those under the selection)." => {
            "Применяется к выбранным MIDI-клипам (или к тем, что под выделением)."
        }
        "Apply" => "Применить",
        "Apply to selected tracks (Shift: selected clips)" => "Применить к выбранным дорожкам (Shift: выбранные клипы)",
        "Audio system" => "Система аудио",
        "Audio Track" => "Аудиодорожка",
        "Audio Units" => "Audio Units",
        "Auto Rename…" => "Переименовать автоматически…",
        "Auto-update configuration" => "Автоматически обновлять конфигурацию",
        "bar(s)" => "такт(ы)",
        "Bars per system" => "Тактов в системе",
        "Beat Analysis" => "Анализ долей",
        "Beat Detective" => "Детектор долей",
        "BED" => "Bed",
        "Big Counter" => "Большой счётчик",
        "Bit Depth" => "Разрядность",
        "Bounces the edit selection, or the whole session when nothing is selected." => {
            "Сводит выделение в окне редактирования или всю сессию, если ничего не выделено."
        }
        "Browse…" => "Обзор…",
        "Buffer size" => "Размер буфера",
        "Built-in" => "Встроенные",
        "Busses" => "Шины",
        "Bypass" => "Обход",
        "Cancel" => "Отмена",
        "Check for Updates" => "Проверить обновления",
        "Check for Updates…" => "Проверить обновления…",
        "Company" => "Компания",
        "Commits" => "Коммиты",
        "Lines +/−" => "Строки +/−",
        "% of all commits" => "% всех коммитов",
        "Checks loaded media only, not files on disk, signal levels, plugins or routing." => {
            "Проверяет только загруженные медиафайлы, а не файлы на диске, уровни сигнала, плагины или маршрутизацию."
        }
        "Clear" => "Очистить",
        "Clear Recent" => "Очистить список недавних",
        "Clear…" => "Очистить…",
        "Click" => "Щелчок",
        "Click a take (or the selection) to promote it to the main playlist" => {
            "Нажмите дубль (или выделение), чтобы сделать его основным плейлистом"
        }
        "Click keys to step-enter notes into the selected MIDI clip at the insertion point." => {
            "Нажимайте клавиши, чтобы пошагово вводить ноты в выбранный MIDI-клип в точке вставки."
        }
        "Click: open instrument · right-click: change" => "Щелчок: открыть инструмент · правая кнопка: сменить",
        "Clip effects gain (dB)" => "Усиление эффектов клипа (дБ)",
        "Clip end pad ms" => "Отступ в конце клипа, мс",
        "Clip start pad ms" => "Отступ в начале клипа, мс",
        "Close Plugin Editor" => "Закрыть редактор плагина",
        "Columns beside the track headers: inserts, sends, I/O…" => "Столбцы рядом с заголовками дорожек: вставки, посылы, входы/выходы…",
        "Composer" => "Композитор",
        "Create" => "Создать",
        "Curve" => "Кривая",
        "Delay (ticks)" => "Задержка (тики)",
        "Delay compensation" => "Компенсация задержки",
        "Delete" => "Удалить",
        "Delete Group" => "Удалить группу",
        "Delete Unused..." => "Удалить неиспользуемое...",
        "DESTINATION" => "НАЗНАЧЕНИЕ",
        "Discard" => "Отбросить",
        "Dither (TPDF)" => "Дизеринг (TPDF)",
        "Don't Save" => "Не сохранять",
        "Double-click to import audio/MIDI at the insertion point or open a session." => {
            "Дважды щёлкните, чтобы импортировать аудио/MIDI в точку вставки или открыть сессию."
        }
        "Drag to change the tempo (Shift: fine steps), or click to type it" => {
            "Перетащите, чтобы изменить темп (Shift: мелкий шаг), или щёлкните, чтобы ввести значение"
        }
        "Drop an audio file here" => "Перетащите сюда аудиофайл",
        "Drop an audio file on this window" => "Перетащите аудиофайл в это окно",
        "Dual-licensed MIT OR Apache-2.0. Made with Rust and egui." => "Двойная лицензия MIT OR Apache-2.0. Сделано на Rust и egui.",
        "Duplicate..." => "Дублировать...",
        "Duration" => "Длительность",
        "Duration %" => "Длительность %",
        "Edit group" => "Группа редактирования",
        "Edit Parameters…" => "Параметры правки…",
        "Elastic Audio" => "Эластичное аудио",
        "Enabled parameters" => "Включённые параметры",
        "End" => "Конец",
        "Extract" => "Извлечь",
        "File" => "Файл",
        "Format" => "Формат",
        "Grab bag" => "Разное",
        "Grid" => "Сетка",
        "Identify Beat: selection is" => "Определить долю: выделение —",
        "in" => "в",
        "Includes alternate takes and muted clips. Refresh after editing." => {
            "Включая альтернативные дубли и заглушённые клипы. Обновите после правок."
        }
        "Input" => "Вход",
        "Input device" => "Устройство входа",
        "Instrument" => "Инструмент",
        "Interface scale" => "Масштаб интерфейса",
        "Language" => "Язык",
        "Never" => "Никогда",
        "Only During Playback" => "Только при воспроизведении",
        "Always" => "Всегда",
        "Reduce visual effects" => "Уменьшить визуальные эффекты",
        "Legato" => "Легато",
        "Length ratio" => "Коэффициент длины",
        "Level" => "Уровень",
        "Load and edit sounds in the plugin's own editor." => "Загружайте и редактируйте звуки в собственном редакторе плагина.",
        "Load Sample…" => "Загрузить сэмпл…",
        "Loop Length" => "Длина цикла",
        "Loop Until End of Session or Next Clip" => "Цикл до конца сессии или следующего клипа",
        "Main output" => "Основной выход",
        "MIDI Operations" => "MIDI-операции",
        "MIDI Real-Time Properties" => "MIDI-свойства в реальном времени",
        "Min strip duration ms" => "Мин. длительность фрагмента, мс",
        "Minimal" => "Минимальный",
        "Mix group" => "Группа микширования",
        "Mix in Separate Window" => "Микшер в отдельном окне",
        "Modify Group…" => "Изменить группу…",
        "Move to Folder" => "Переместить в папку",
        "Name" => "Имя",
        "Name:" => "Имя:",
        "new" => "новый",
        "New Bus" => "Новая шина",
        "new bus..." => "новая шина...",
        "New Configuration…" => "Новая конфигурация…",
        "New Group…" => "Новая группа…",
        "New..." => "Создать...",
        "No background tasks are running." => "Фоновые задачи не выполняются.",
        "No contributor data was built into this copy." => "В эту сборку не включены данные об участниках.",
        "no insert" => "нет вставки",
        "No model credits were built into this copy." => "В эту сборку не включены сведения о моделях.",
        "No object tracks. Use the Object view in the Mix window to route tracks as objects." => {
            "Нет объектных дорожек. В виде «Объект» окна микшера назначьте дорожки как объекты."
        }
        "No parameters." => "Нет параметров.",
        "No Recent Sessions" => "Нет недавних сессий",
        "Non-destructive, applied at playback to the selected MIDI tracks." => {
            "Неразрушающая обработка: применяется при воспроизведении к выбранным MIDI-дорожкам."
        }
        "Normalize to -0.1 dBFS" => "Нормализовать до -0.1 dBFS",
        "Notation view of the MIDI clip; edit notes in the MIDI Editor or Event List." => {
            "Нотация MIDI-клипа; редактируйте ноты в MIDI-редакторе или списке событий."
        }
        "Number of Loops" => "Число циклов",
        "Open Plugin Editor" => "Открыть редактор плагина",
        "Open Recent" => "Открыть недавние",
        "Operation" => "Операция",
        "Original Time Stamp" => "Исходная метка времени",
        "Output" => "Выход",
        "Output device" => "Устройство выхода",
        "Output window" => "Окно вывода",
        "OK" => "ОК",
        "Outputs" => "Выходы",
        "Pan" => "Панорама",
        "Parent folder" => "Родительская папка",
        "Paste" => "Вставить",
        "Peak dB" => "Пик, дБ",
        "Place on New Track" => "Разместить на новой дорожке",
        "Place on Selected Track" => "Разместить на выбранной дорожке",
        "Play (Space)" => "Воспроизвести (Пробел)",
        "Playlists" => "Плейлисты",
        "Post-roll" => "Постролл",
        "Pre-fader" => "До фейдера",
        "Pre-roll" => "Преролл",
        "Presets v" => "Пресеты v",
        "Processes selected clips offline" => "Офлайн-обработка выбранных клипов",
        "Quantize" => "Квантизация",
        "Quantize to the grid" => "Квантизировать по сетке",
        "Quit" => "Выйти",
        "Recall" => "Вызвать",
        "Reconnect audio device" => "Подключить аудиоустройство заново",
        "Record (F12 or Cmd+Space)" => "Запись (F12 или Cmd+Пробел)",
        "Recover" => "Восстановить",
        "Recover Unsaved Work" => "Восстановить несохранённую работу",
        "Reduce motion" => "Уменьшить анимацию",
        "Refresh devices" => "Обновить список устройств",
        "Refresh Report" => "Обновить отчёт",
        "Remove from Folder" => "Убрать из папки",
        "Remove send" => "Удалить посыл",
        "Remove this row" => "Удалить эту строку",
        "Rename bus…" => "Переименовать шину…",
        "Rename..." => "Переименовать...",
        "Rename…" => "Переименовать…",
        "Render" => "Просчитать",
        "Renderer" => "Рендерер",
        "Replace" => "Заменить",
        "Renders and AudioSuite processes run to completion before returning." => {
            "Рендеринг и процессы AudioSuite выполняются до конца, затем возвращается управление."
        }
        "Reopen the audio devices with these settings" => "Заново открыть аудиоустройства с этими настройками",
        "Reset" => "Сбросить",
        "Reverse the order" => "Обратный порядок",
        "Revert" => "Вернуть",
        "Route as an immersive object or to the bed" => "Назначить как иммерсивный объект или в слой Bed",
        "Sample rate" => "Частота дискретизации",
        "Sample Rate" => "Частота дискретизации",
        "Save" => "Сохранить",
        "Scan CLAP" => "Сканировать CLAP",
        "Scan VST3" => "Сканировать VST3",
        "Score Editor" => "Редактор партитуры",
        "Scroll Into View" => "Прокрутить в область просмотра",
        "Search" => "Поиск",
        "Search commands…" => "Искать команды…",
        "Select a MIDI clip or MIDI track." => "Выберите MIDI-клип или MIDI-дорожку.",
        "Select a MIDI clip." => "Выберите MIDI-клип.",
        "Select an audio clip." => "Выберите аудиоклип.",
        "Select an instrument track" => "Выберите инструментальную дорожку",
        "Select Tracks in Group" => "Выбрать дорожки группы",
        "Semitones" => "Полутоны",
        "Sensitivity" => "Чувствительность",
        "Separate" => "Разделить",
        "Separate clips at detected beats" => "Разделить клипы по найденным долям",
        "Session Audio Health" => "Состояние аудио сессии",
        "Session comments" => "Комментарии к сессии",
        "Session Info" => "Сведения о сессии",
        "Session rate" => "Частота сессии",
        "Set Tempo" => "Задать темп",
        "Set the session tempo from the beats" => "Задать темп сессии по долям",
        "Show" => "Показать",
        "Show Edit and Mix at once, e.g. one per monitor" => "Показать окна правки и микшера одновременно, например на разных мониторах",
        "Show grid lines" => "Показать линии сетки",
        "Show in the Mix window" => "Показать в окне микшера",
        "Show track names" => "Показать имена дорожек",
        "Smart Tool (F6+F7 / F7+F8)" => "Умный инструмент (F6+F7 / F7+F8)",
        "Sort" => "Сортировка",
        "SoundCraft" => "SoundCraft",
        "Spot to where it was recorded" => "Привязать к месту записи",
        "Start" => "Начало",
        "Start from the demo session" => "Начать с демонстрационной сессии",
        "Stop (Space)" => "Остановить (Пробел)",
        "Stop recording first" => "Сначала остановите запись",
        "Strength %" => "Сила %",
        "Suffix" => "Суффикс",
        "Swing %" => "Свинг %",
        "Table" => "Таблица",
        "Tempo Operations" => "Операции с темпом",
        "Text for naming the clips that editing makes from the selected clips:" => "Текст для имён клипов, которые правка создаёт из выбранных:",
        "The mix runs in 512-sample blocks; the buffer size sets the device's own latency." => {
            "Микс обрабатывается блоками по 512 сэмплов; размер буфера задаёт задержку самого устройства."
        }
        "Theme" => "Тема",
        "Thin All" => "Проредить всё",
        "This plugin has no editor of its own, or it is not loaded" => "У этого плагина нет собственного редактора или он не загружен",
        "Threshold dB" => "Порог, дБ",
        "Time Operations" => "Операции со временем",
        "Time Scale" => "Масштаб времени",
        "Timecode burn-in" => "Таймкод на изображении",
        "Timecode Rate" => "Частота таймкода",
        "Title" => "Заголовок",
        "Track Color" => "Цвет дорожки",
        "Track Height" => "Высота дорожки",
        "Track options" => "Параметры дорожки",
        "Track tint in the Edit window" => "Оттенок дорожек в окне редактирования",
        "Tracks" => "Дорожки",
        "Transport" => "Транспорт",
        "Transpose" => "Транспонировать",
        "Unknown label" => "Неизвестная подпись",
        "Update check is not supported in the web browser." => "Проверка обновлений в браузере не поддерживается.",
        "Use" => "Использовать",
        "User presets need the desktop app." => "Пользовательские пресеты доступны только в приложении для компьютера.",
        "Uses the edit selection." => "Использует выделение в окне редактирования.",
        "Vel +10" => "Велосити +10",
        "Vel −10" => "Велосити −10",
        "Velocity +" => "Велосити +",
        "Video" => "Видео",
        "Video Universe" => "Видеоокно",
        "Voice: dyn plays the track, off makes it inactive" => "Голос: dyn воспроизводит дорожку, off отключает её",
        "Workspace" => "Рабочая среда",
        "Write automation for the selected tracks:" => "Записать автоматизацию выбранных дорожек:",
        "Write to Current" => "Записать в текущую",
        "Write to Notes" => "Записать в ноты",
        "front" => "фронт",
        "Sub" => "Sub",
        "Nudge" => "Сдвиг",
        "32-bit float audio was written as 24-bit" => "Аудио 32 бита с плавающей точкой записано как 24 бита",
        "Audio above full scale was clipped to fit integer samples" => "Аудио выше полной шкалы обрезано, чтобы уместиться в целочисленные сэмплы",
        "“{folder}” keeps its own permissions, which let fewer people in than the AAF does" => {
            "«{folder}» сохраняет свои права доступа: они открывают папку меньшему числу людей, чем файл AAF"
        }
        "“{folder}” already held files; they were kept, and this export's audio was written beside them" => {
            "В папке «{folder}» уже были файлы; они сохранены, а аудио этого экспорта записано рядом с ними"
        }
        "Solo was left out: these tracks are silent here and heard in the AAF" => "Соло не перенесено: эти дорожки здесь не звучат, а в AAF слышны",
        "Meter display" => "Индикатор",
        "Graph" => "График",
        "Plugin Meter or Graph" => "Индикатор или график плагина",
        "Separate left 1 locked clip whole: unlock it first to cut it." => {
            "1 заблокированный клип не разделён: чтобы его разрезать, сначала разблокируйте его."
        }
        "Separate left {count} locked clips whole: unlock them first to cut them." => {
            "Не разделено заблокированных клипов: {count}. Чтобы их разрезать, сначала разблокируйте их."
        }
        "Clips that are not audio were left out" => "Клипы без аудио не перенесены",
        "Muted clips were left out" => "Заглушённые клипы не перенесены",
        "Clips whose audio is offline were left out" => "Клипы с недоступным аудио не перенесены",
        "Clips with no audio inside their file were left out" => "Клипы, для которых в файле нет аудио, не перенесены",
        "Clip effects that are switched off were left out" => "Выключенные эффекты клипов не перенесены",
        "Clip effects were not applied" => "Эффекты клипов не применены",
        "Clip groups were taken apart" => "Группы клипов разобраны",
        "Clip loops became separate clips" => "Циклы клипов превращены в отдельные клипы",
        "Sync points were left out" => "Точки синхронизации не перенесены",
        "Clip locks were left out" => "Блокировки клипов не перенесены",
        "Clip colours and ratings were left out" => "Цвета и оценки клипов не перенесены",
        "Only the active playlist was exported" => "Экспортирован только активный плейлист",
        "Stereo and surround tracks became one mono track per channel; pan .L left and .R right" => {
            "Стерео- и объёмные дорожки превращены в моно, по одной на канал; сместите панораму .L влево, а .R вправо"
        }
        "Volume and trim were left out" => "Громкость и подстройка уровня не перенесены",
        "Pan was left out" => "Панорама не перенесена",
        "Inverted phase was left out" => "Инверсия полярности не перенесена",
        "VCA links and VCA levels were left out" => "Связи с VCA и уровни VCA не перенесены",
        "Output routing was left out" => "Маршрутизация выходов не перенесена",
        "AAF written, but its directory could not be synced. A power failure could lose the export ({error})." => {
            "Файл AAF записан, но его папку не удалось синхронизировать с диском. При сбое питания экспорт может пропасть ({error})."
        }
        "Original recording time stamps were rounded to the nearest timecode frame in the AAF" => {
            "Исходные метки времени записи округлены в AAF до ближайшего кадра тайм-кода"
        }
        "Fades cut by the file's end or the timeline start were shortened and now reach silence" => {
            "Фейды, обрезанные концом файла или началом шкалы времени, укорочены и теперь доходят до тишины"
        }
        "Fades longer than their clip were shortened" => "Фейды длиннее своего клипа укорочены",
        "Fade curves AAF cannot describe became plain dissolves" => "Кривые фейдов, которые AAF не может описать, стали обычными наплывами",
        "Time-stretched clips were rendered into new audio, exactly the clip's length (no handles) and without the original time stamp" => {
            "Клипы с растяжением по времени сведены в новое аудио точно по длине клипа (без запаса по краям) и без исходной метки времени"
        }
        "Clip names can come back as their recording's name when the audio is in separate files" => {
            "Если аудио лежит в отдельных файлах, вместо имён клипов могут вернуться имена их записей"
        }
        "Fade curves are kept for ArtCraft apps; other apps may play their own default curve" => {
            "Кривые фейдов сохранены для приложений ArtCraft; другие приложения могут воспроизводить свою кривую по умолчанию"
        }
        "Muted tracks were exported unmuted" => "Заглушённые дорожки экспортированы незаглушёнными",
        "Overlapping clips were spread over extra tracks" => "Перекрывающиеся клипы разнесены по дополнительным дорожкам",
        "Track markers were moved to the timeline" => "Маркеры дорожек перенесены на шкалу времени",
        "Markers before the timeline start were moved to the start" => "Маркеры до начала шкалы времени перенесены в её начало",
        "Markers were rounded to the nearest timecode frame" => "Маркеры округлены до ближайшего кадра тайм-кода",
        "Plugins were left out" => "Плагины не перенесены",
        "Sends were left out" => "Посылы не перенесены",
        "Automation was left out" => "Автоматизация не перенесена",
        "Track comments were left out" => "Комментарии дорожек не перенесены",
        "Track groups were left out" => "Группы дорожек не перенесены",
        "Recordings that are on no track were left out" => "Записи, которых нет ни на одной дорожке, не перенесены",
        "Memory locations without a position were left out" => "Ячейки памяти без позиции не перенесены",
        "Marker colours were left out" => "Цвета маркеров не перенесены",
        "Track markers of tracks not exported were left out" => "Маркеры неэкспортированных дорожек не перенесены",
        "Inactive tracks were left out" => "Неактивные дорожки не перенесены",
        "MIDI, instrument and video tracks were left out" => "Дорожки MIDI, инструментов и видео не перенесены",
        "Aux, master and VCA tracks were left out" => "Дорожки Aux, мастера и VCA не перенесены",
        "Folder tracks were left out" => "Дорожки-папки не перенесены",
        "The tempo map and key signatures were left out; clips and markers keep their places in time" => {
            "Карта темпа и тональности не перенесены; клипы и маркеры остаются на своих местах по времени"
        }
        "The session comments were left out" => "Комментарии сессии не перенесены",
        "The timeline starts before timecode 00:00:00:00; the AAF starts at 00:00:00:00" => {
            "Шкала времени начинается раньше тайм-кода 00:00:00:00; AAF начинается с 00:00:00:00"
        }
        "The session start was rounded to the nearest timecode frame, which moves every clip by less than half a frame against picture" => {
            "Начало сессии округлено до ближайшего кадра тайм-кода, поэтому каждый клип смещён относительно изображения меньше чем на полкадра"
        }
        "Count Off" => "Отсчёт",
        "Meter" => "Размер",
        "Tempo" => "Темп",
        "MIDI in: all" => "MIDI-вход: все",
        "MIDI EDITOR" => "MIDI-РЕДАКТОР",
        "Velocity" => "Велосити",
        "movie missing from session" => "в сессии нет видео",
        "Video Track Offline" => "Видеодорожка недоступна",
        "media offline" => "медиафайл недоступен",
        "No Video track — File › Import › Video…" => "Нет видеодорожки — Файл › Импорт › Видео…",
        "<ALL>" => "<ВСЕ>",
        " (alternate playlist)" => " (альтернативный плейлист)",
        "Active audio end time is unknown (invalid session sample rate)" => {
            "Конец активного аудио неизвестен (неверная частота дискретизации сессии)"
        }
        "No engine" => "Нет аудиоподсистемы",
        "default buffer" => "буфер по умолчанию",
        "Bus name: {name}" => "Имя шины: {name}",
        "Model" => "Модель",
        "Version" => "Версия",
        "🔍 Find clips" => "🔍 Найти клипы",
        "Not available yet." => "Пока недоступно.",
        "no instrument" => "нет инструмента",
        "Search inputs…" => "Искать входы…",
        "Search outputs…" => "Искать выходы…",
        "Zoom preset (click to recall, Cmd-click to store)" => "Пресет масштаба (щелчок — вызвать, Cmd-щелчок — сохранить)",
        "Commands Keyboard Focus (single-key editing)" => "Фокус клавиатуры на командах (правка одной клавишей)",
        "16-bit" => "16 бит",
        "24-bit" => "24 бит",
        "32-bit float" => "32 бит (float)",
        "clip" => "клип",
        "file" => "файл",
        " ticks" => " тиков",
        "1 clip" => "1 клип",
        "960 ticks = one quarter note" => "960 тиков = одна четвертная нота",
        "AAF with embedded audio" => "AAF со встроенным аудио",
        "AI Agents" => "ИИ-агенты",
        "Add random variation to velocity, timing and duration" => "Добавить случайные отклонения велосити, тайминга и длительности",
        "Analyses the captured range on the selected tracks." => "Анализирует захваченный диапазон на выбранных дорожках.",
        "Analyze at most {minutes} minutes at a time." => "За один раз можно анализировать не более {minutes} мин.",
        "Another memory location already has this number." => "Этот номер уже занят другой ячейкой памяти.",
        "Audio input: {what}. {then}" => "Аудиовход: {what}. {then}",
        "Audio load: not measured ({why})" => "Нагрузка на звуковой движок: не измерена ({why})",
        "Audio load: {} of {:.1} ms" => "Нагрузка на звуковой движок: {} из {:.1} мс",
        "Audio output: {cause}. {then}" => "Аудиовыход: {cause}. {then}",
        "Bounced {} (peak {:.1} dBFS, {:.1} LUFS, true peak {:.1} dBTP)" => "Сведено: {} (пик {:.1} dBFS, {:.1} LUFS, истинный пик {:.1} dBTP)",
        "Browse… isn't available on this page yet: type the folder's path." => "«Обзор…» на этой странице пока недоступен: введите путь к папке.",
        "Cannot import: {}" => "Не удалось импортировать: {}",
        "Capture Selection" => "Захватить выделение",
        "Captured analysis range from {start} to {end} samples." => "Захвачен диапазон анализа: от {start} до {end} сэмплов.",
        "Choose the app's light or dark appearance, or follow the system setting." => {
            "Выберите светлое или тёмное оформление приложения или следуйте настройке системы."
        }
        "Choose the starting level for new sends in the Mix window." => "Выберите начальный уровень для новых посылов в окне микшера.",
        "Clear Room Tone" => "Очистить тон помещения",
        "Click on the beat to set the tempo" => "Щёлкайте в долю, чтобы задать темп",
        "Clips retain all available audio before and after each edit." => "Клипы сохраняют всё доступное аудио до и после каждой склейки.",
        "Collapsed folder. Clips play at these times. {times}" => "Свёрнутая папка. Клипы звучат в эти моменты. {times}",
        "Collapsed folder. No clips in view." => "Свёрнутая папка. В видимой области клипов нет.",
        "Collapsed folder. No clips on the active playlists." => "Свёрнутая папка. В активных плейлистах клипов нет.",
        "Copy full sources when saving" => "Копировать исходные файлы целиком при сохранении",
        "Could not open the system's MIDI studio setup: {}" => "Не удалось открыть системную настройку MIDI-студии: {}",
        "Create 1 new" => "Создать 1 новую",
        "Create next to current track" => "Создать рядом с текущей дорожкой",
        "Czech" => "Чешский",
        "Device default ({} samples)" => "По умолчанию для устройства (сэмплов: {})",
        "Disk: {} files played from disk; {} samples read late, {} reads failed" => {
            "Диск: файлов, воспроизводимых с диска: {}; сэмплов прочитано с опозданием: {}, сбоев чтения: {}"
        }
        "Enabled: {}, open: {}" => "Включено: {}, открыто: {}",
        "Enter a start and an end in samples, with the end after the start." => "Введите начало и конец в сэмплах, конец должен быть позже начала.",
        "Expanded folder. Clips are shown on their tracks." => "Развёрнутая папка. Клипы показаны на своих дорожках.",
        "File path" => "Путь к файлу",
        "Fill Gaps with Room Tone" => "Заполнить пробелы тоном помещения",
        "Finnish" => "Финский",
        "Fit to Grid" => "Подогнать к сетке",
        "Folder path" => "Путь к папке",
        "From {start} to {end}." => "С {start} по {end}.",
        "Groups resumed" => "Группы возобновлены",
        "Groups suspended" => "Группы приостановлены",
        "Hide SoundCraft" => "Скрыть SoundCraft",
        "Humanize" => "Очеловечить",
        "Humanize 1 selected note" => "Очеловечить 1 выбранную ноту",
        "Humanize all notes in the clip" => "Очеловечить все ноты клипа",
        "Humanize {n} selected notes" => "Очеловечить выбранные ноты ({n})",
        "Humanized 1 note." => "Очеловечена 1 нота.",
        "Humanized {n} notes." => "Очеловечено нот: {n}.",
        "Humanize…" => "Очеловечить…",
        "INST" => "ИНСТР",
        "Identify beat beats" => "Определить долю: доли",
        "Identify meter denominator" => "Определить долю: знаменатель размера",
        "Identify meter numerator" => "Определить долю: числитель размера",
        "Last received: nothing yet" => "Последнее получено: пока ничего",
        "Last received: {}" => "Последнее получено: {}",
        "Late callbacks (dropouts): {} · worst {}" => "Поздние вызовы (выпадения): {} · худший {}",
        "Let AI agents use this window" => "Разрешить ИИ-агентам пользоваться этим окном",
        "MIDI Studio is not available on this system yet: SoundCraft lists MIDI devices by the names the system gives them." => {
            "MIDI-студия в этой системе пока недоступна: SoundCraft показывает устройства MIDI под именами, которые даёт им система."
        }
        "MIDI devices are not supported on this system yet" => "Устройства MIDI в этой системе пока не поддерживаются",
        "MIDI input {name} is connected again." => "MIDI-вход {name} снова подключён.",
        "MIDI input {name} was disconnected. Notes held on it were released." => "MIDI-вход {name} отключён. Удерживаемые на нём ноты отпущены.",
        "MIDI inputs" => "MIDI-входы",
        "MIDI inputs {names} are connected again." => "MIDI-входы {names} снова подключены.",
        "MIDI inputs {names} were disconnected. Notes held on them were released." => {
            "MIDI-входы {names} отключены. Удерживаемые на них ноты отпущены."
        }
        "Make Active" => "Сделать активной",
        "Make the track active to use its instrument" => "Сделайте дорожку активной, чтобы использовать её инструмент",
        "Marker" => "Маркер",
        "Memory: SoundCraft {}; session audio in memory {:.1} MB; disk read-ahead {:.1} MB" => {
            "Память: SoundCraft {}; аудио сессии в памяти {:.1} МБ; упреждающее чтение с диска {:.1} МБ"
        }
        "Mix blocks follow the device callback at the session sample rate, up to 512 samples. Larger callbacks are handled in multiple blocks." => {
            "Блоки микса следуют за вызовами устройства на частоте дискретизации сессии, до 512 сэмплов. Более крупные вызовы обрабатываются несколькими блоками."
        }
        "Multichannel" => "Многоканальный",
        "New Track" => "Новая дорожка",
        "New Variation" => "Новый вариант",
        "No audio engine, so MIDI devices are not opened." => "Звукового движка нет, поэтому устройства MIDI не открываются.",
        "No color" => "Без цвета",
        "Notes" => "Ноты",
        "Original color" => "Исходный цвет",
        "Play and record from this device" => "Воспроизводить и записывать с этого устройства",
        "Playback stopped: {cause}. {then}" => "Воспроизведение остановлено: {cause}. {then}",
        "Quit SoundCraft" => "Завершить SoundCraft",
        "Recording from “{name}”: the default audio input did not open." => "Запись с «{name}»: аудиовход по умолчанию не открылся.",
        "Recording stopped: {cause}. The take is kept up to there. {then}" => "Запись остановлена: {cause}. Дубль сохранён до этого места. {then}",
        "Recording stopped: {what}. The take is kept up to there. {then}" => "Запись остановлена: {what}. Дубль сохранён до этого места. {then}",
        "Recovered “{name}”, but {n} audio file(s) are missing or cut off. Save it to keep the changes." => {
            "Проект «{name}» восстановлен, но аудиофайлы отсутствуют или обрезаны (их число: {n}). Сохраните его, чтобы не потерять изменения."
        }
        "Reduce optional animation and decoration during playback or all the time." => {
            "Уменьшить необязательную анимацию и украшения во время воспроизведения или всегда."
        }
        "Remove deletes the loop iterations and keeps the source clip. Flatten keeps each loop iteration as its own clip." => {
            "«Удалить» убирает повторы цикла и оставляет исходный клип. «Разложить» сохраняет каждый повтор цикла как отдельный клип."
        }
        "Report a problem" => "Сообщить о проблеме",
        "Room Tone" => "Тон помещения",
        "Send {which} to {name}: {db} dB\nClick for the send fader · drag vertically to adjust · {fine_drag} or Shift-drag for fine control · Alt-click for 0 dB · {mute_key}-click to mute · right-click for options" => {
            "Посыл {which} на {name}: {db} dB\nЩелчок: фейдер посыла · перетаскивание по вертикали: регулировка · {fine_drag} или Shift+перетаскивание: точная настройка · Alt+щелчок: 0 dB · {mute_key}+щелчок: заглушить · правый щелчок: параметры"
        }
        "Set Room Tone" => "Задать тон помещения",
        "Set how many recent edits can be undone." => "Задайте, сколько последних правок можно отменить.",
        "Set velocity, timing or duration above 0." => "Задайте велосити, тайминг или длительность больше 0.",
        "Settings..." => "Настройки...",
        "Show unavailable settings" => "Показывать недоступные настройки",
        "Show what arrives from this device" => "Показывать, что поступает с этого устройства",
        "Simplified Chinese" => "Китайский (упрощённый)",
        "SoundCraft reopened it." => "SoundCraft открыл его заново.",
        "SoundCraft reopens it in a moment." => "SoundCraft сейчас откроет его заново.",
        "SoundCraft reopens it when it is back." => "SoundCraft откроет его заново, когда оно вернётся.",
        "Suspend All Groups" => "Приостановить все группы",
        "SysEx messages were dropped during the take (too large, broken, or not finished when recording stopped): it is incomplete" => {
            "Во время дубля были отброшены сообщения SysEx (слишком большие, повреждённые или не завершённые к остановке записи): дубль неполный"
        }
        "Tap" => "Тап",
        "Tap Tempo" => "Темп касанием",
        "Teal" => "Бирюзовый",
        "The audio settings were changed outside this window; your unapplied changes were replaced." => {
            "Настройки аудио изменены вне этого окна; ваши непринятые изменения заменены."
        }
        "The device allows {}–{} samples; it runs at its default buffer, {} samples." => {
            "Устройство допускает от {} до {} сэмплов; оно работает с буфером по умолчанию, сэмплов: {}."
        }
        "The device allows {}–{} samples; it runs at its default buffer." => {
            "Устройство допускает от {} до {} сэмплов; оно работает с буфером по умолчанию."
        }
        "The device did not take {} samples; it runs at its default buffer, {} samples." => {
            "Устройство не приняло значение {} сэмплов; оно работает с буфером по умолчанию, сэмплов: {}."
        }
        "The device did not take {} samples; it runs at its default buffer." => {
            "Устройство не приняло значение {} сэмплов; оно работает с буфером по умолчанию."
        }
        "The device runs at {} samples, not {}." => "Размер буфера устройства: {} сэмплов, а не {}.",
        "The device runs only at {} samples." => "Устройство работает только с буфером {} сэмплов.",
        "The end cannot be beyond {max} samples." => "Конец не может быть дальше {max} сэмплов.",
        "The end is before the start." => "Конец раньше начала.",
        "The end is not a position." => "Конец не является позицией.",
        "The start cannot be negative." => "Начало не может быть отрицательным.",
        "The start is not a position." => "Начало не является позицией.",
        "These settings are saved as you change them; Cancel doesn't undo them." => {
            "Эти настройки сохраняются по мере изменения; «Отмена» их не откатывает."
        }
        "Timing" => "Тайминг",
        "Track height" => "Высота дорожки",
        "Track height for {name}" => "Высота дорожки: {name}",
        "Try another random pattern with the same amounts" => "Попробовать другой случайный рисунок с теми же значениями",
        "Type: AAF • external PCM WAV" => "Тип: AAF • внешний PCM WAV",
        "Unloop" => "Убрать цикл",
        "Unspecified" => "Не указано",
        "Updated by ArtCraft Launcher." => "Обновляется через ArtCraft Launcher.",
        "Volume" => "Громкость",
        "aftertouch {} on note {}, channel {}" => "афтертач {} на ноте {}, канал {}",
        "aftertouch {}, channel {}" => "афтертач {}, канал {}",
        "asked to be reopened" => "просит открыть заново",
        "beat(s) at" => "долей в размере",
        "connected" => "подключено",
        "controller {} = {}, channel {}" => "контроллер {} = {}, канал {}",
        "could not be opened" => "не удалось открыть",
        "humanize" => "очеловечивание",
        "is available again" => "снова в доступе",
        "message {}" => "сообщение {}",
        "new mono bus" => "новая моношина",
        "new stereo bus" => "новая стереошина",
        "new track..." => "новая дорожка...",
        "no" => "нет",
        "no audio device" => "нет аудиоустройства",
        "no playback engine running" => "система воспроизведения не запущена",
        "not measured in the browser" => "в браузере не измеряется",
        "not reported" => "не сообщается",
        "note {} off, channel {}" => "нота {} выключена, канал {}",
        "note {} on, velocity {}, channel {}" => "нота {} включена, велосити {}, канал {}",
        "peak {}" => "пик {}",
        "pitch bend {}, channel {}" => "питч-бенд {}, канал {}",
        "program {}, channel {}" => "программа {}, канал {}",
        "select an active VCA master" => "выберите активный мастер VCA",
        "stopped providing audio at its configured rate" => "не выдаёт аудио с заданной частотой",
        "the system's MIDI service failed" => "сбой системной службы MIDI",
        "waiting for the first device callback" => "ожидание первого вызова от устройства",
        "yes" => "да",
        "{:.0} MB" => "{:.0} МБ",
        "{name} clip preview" => "Предпросмотр клипа {name}",
        "{n} clip(s) were not looped: {reason}" => "Клипов, не зацикленных: {n}. Причина: {reason}",
        "{n} clips" => "клипы ({n})",
        "{n} day ago" => "{n} день назад",
        "{n} days ago" => "Дней назад: {n}",
        "{n} hour ago" => "{n} час назад",
        "{n} hours ago" => "Часов назад: {n}",
        "{n} minute ago" => "{n} минуту назад",
        "{n} minutes ago" => "Минут назад: {n}",
        "{tracks} new tracks • {sources} audio sources" => "Новых дорожек: {tracks} • аудиоисточников: {sources}",
        "{} (message {} of all devices)" => "{} (сообщение {} из всех устройств)",
        "{} folder: {}" => "Папка {}: {}",
        "{} opened: name your MIDI devices in its MIDI Studio window (Window > Show MIDI Studio). SoundCraft lists MIDI ports by the names the system reports." => {
            "Открыто: {}. Дайте имена своим устройствам MIDI в окне MIDI-студии этой программы (Окно > Показать MIDI-студию). SoundCraft перечисляет порты MIDI под именами, которые сообщает система."
        }
        "{} track name" => "Имя дорожки {}",
        "AAF Import Report" => "Отчёт об импорте AAF",
        "AAF file" => "Файл AAF",
        "AAF import stopped. Nothing was added." => "Импорт AAF остановлен. Ничего не добавлено.",
        "AAF imported as new editable tracks. Save the session to collect copied media." => {
            "AAF импортирован как новые редактируемые дорожки. Сохраните сессию, чтобы собрать скопированные медиафайлы."
        }
        "AAF imported, with {n} recording(s) offline." => "AAF импортирован, недоступных записей: {n}.",
        "An empty destination adopts the source rate and timecode. Files at another rate are converted." => {
            "Пустая сессия назначения принимает частоту и таймкод источника. Файлы с другой частотой преобразуются."
        }
        "Analyze AAF" => "Анализировать AAF",
        "Another session was opened, so nothing was imported." => "Открыта другая сессия, поэтому ничего не импортировано.",
        "Choose an AAF and analyze it to preview the montage." => "Выберите файл AAF и проанализируйте его, чтобы просмотреть монтаж.",
        "Choose media folder…" => "Выбрать папку с медиафайлами…",
        "Choose one…" => "Выберите…",
        "Clip gain, gain lines, fades and markers are transferred. See the import warnings for effects and approximations." => {
            "Усиление клипов, линии усиления, фейды и маркеры переносятся. Об эффектах и приближениях смотрите в предупреждениях импорта."
        }
        "Clips remain editable. Use Save Session to collect copied media." => {
            "Клипы остаются редактируемыми. Чтобы собрать скопированные медиафайлы, выполните «Сохранить сессию»."
        }
        "Compatibility and media report ({} notices)" => "Отчёт о совместимости и медиафайлах (замечаний: {})",
        "Composition" => "Композиция",
        "Copy complete report" => "Копировать полный отчёт",
        "Destination" => "Назначение",
        "Destination: {} Hz • {} fps" => "Назначение: {} Гц • {} кадр/с",
        "Frame rate: {} fps" => "Частота кадров: {} кадр/с",
        "Go to first imported clip" => "Перейти к первому импортированному клипу",
        "Import / Source" => "Импорт / источник",
        "Import Session Data — AAF" => "Импорт данных сессии: AAF",
        "Import markers ({n})" => "Импортировать маркеры ({n})",
        "Initial import scope" => "Что импортируется",
        "Locate source WAV files in:" => "Искать исходные файлы WAV в папке:",
        "Locate source files in:" => "Искать исходные файлы в папке:",
        "MXF recordings are not copied. They play from where they are, and are found in the Media Folders by their file package." => {
            "Записи MXF не копируются. Они воспроизводятся со своего места, а в папках медиафайлов их находят по файловому пакету."
        }
        "Maintain absolute timecode" => "Сохранять абсолютный таймкод",
        "Markers: {n}" => "Маркеров: {n}",
        "Media Options" => "Параметры медиафайлов",
        "Name: {}" => "Имя: {}",
        "New tracks and editable clips. The compatibility and media report says which clip levels are transferred. Automation other than level envelopes on edits, parametric fades, video, plugins and routing are not. Existing playlists are not replaced." => {
            "Новые дорожки и редактируемые клипы. Какие уровни клипов переносятся, указано в отчёте о совместимости и медиафайлах. Автоматизация, кроме огибающих уровня на клипах, параметрические фейды, видео, плагины и маршрутизация не переносятся. Существующие плейлисты не заменяются."
        }
        "Offset (samples)" => "Смещение (сэмплы)",
        "Preparing media and new tracks…" => "Подготовка медиафайлов и новых дорожек…",
        "Reading source properties and locating media…" => "Чтение свойств источника и поиск медиафайлов…",
        "Relative to session start" => "Относительно начала сессии",
        "Sample rate: {} Hz" => "Частота дискретизации: {} Гц",
        "Save the session before moving or removing original files." => "Сохраните сессию, прежде чем перемещать или удалять исходные файлы.",
        "Session data imported" => "Данные сессии импортированы",
        "Source Properties" => "Свойства источника",
        "Source files: {}" => "Исходных файлов: {}",
        "Start: {}" => "Начало: {}",
        "Stop transport before importing." => "Остановите транспорт перед импортом.",
        "Timecode Mapping" => "Привязка таймкода",
        "{name} output level" => "{name}: уровень выхода",
        "{name} output mute" => "{name}: заглушить выход",
        "{name} output solo" => "{name}: солировать выход",
        "{name} output volume" => "{name}: громкость выхода",
        "{name} · Output" => "{name} · Выход",
        "{} output pan {} (drag; double-click centres)" => "{}: панорама выхода {} (перетаскивание; двойной щелчок: центр)",
        "{} output pan {} value" => "{}: значение панорамы выхода {}",
        "{} tracks selected" => "Выбрано дорожек: {}",
        "A copied to the other slot" => "A скопирован в другой слот",
        "A to B, copy to the other slot" => "A в B, копировать в другой слот",
        "Add a" => "Добавить:",
        "All 24 bands are in use" => "Заняты все 24 полосы",
        "Auto, auto gain" => "Auto, автоусиление",
        "B copied to the other slot" => "B скопирован в другой слот",
        "B to A, copy to the other slot" => "B в A, копировать в другой слот",
        "Band" => "Полоса",
        "Byp, bypass" => "Обход, обойти эффект",
        "Close the band card" => "Закрыть карточку полосы",
        "Cut it" => "Срезать",
        "DYNAMICS" => "ДИНАМИКА",
        "Dyn" => "Дин.",
        "Dyn, dynamic" => "Дин., динамический режим",
        "Frequency response" => "Частотная характеристика",
        "Remove the band" => "Удалить полосу",
        "Slope" => "Крутизна",
        "Sweep" => "Свип",
        "add a band" => "добавить полосу",
        "band on" => "полоса включена",
        "gain range" => "диапазон усиления",
        "switch between A and B" => "переключение между A и B",
        "Ø, polarity invert" => "Ø, инверсия полярности",
        "Accent" => "Акцент",
        "Accent-colored text" => "Текст акцентного цвета",
        "Add Key Change" => "Добавить смену тональности",
        "Add Marker" => "Добавить маркер",
        "Add Media Folder…" => "Добавить медиапапку…",
        "Add Meter Change" => "Добавить смену размера",
        "Add Tempo Change" => "Добавить смену темпа",
        "Add to Favorites" => "Добавить в избранное",
        "Adjust Clip Gain..." => "Настроить усиление клипа...",
        "Agent Settings" => "Настройки агентов",
        "All Except" => "Все, кроме",
        "All Groups" => "Все группы",
        "Also sets Interface scale to 100 % and Reduce visual effects to Never." => {
            "Также задаёт масштаб интерфейса 100% и отключает уменьшение визуальных эффектов («Никогда»)."
        }
        "Also shows Insert slots in sections of five." => "Также показывает слоты вставок секциями по пять.",
        "Alt-click and Alt-Shift-click: same as a plain click, mix groups still apply" => {
            "Alt-щелчок и Alt-Shift-щелчок: как обычный щелчок, группы микширования продолжают действовать"
        }
        "Alt-click: all tracks · Alt-Shift-click: selected tracks · Video tracks are not switched on" => {
            "Alt-щелчок: все дорожки · Alt-Shift-щелчок: выбранные дорожки · Видеодорожки не включаются"
        }
        "Ask Plugin for Its Settings Again" => "Заново запросить настройки у плагина",
        "Audio Load" => "Нагрузка на аудиосистему",
        "Batch Rename Tracks" => "Пакетное переименование дорожек",
        "Best (Slowest)" => "Наилучшее (медленнее всего)",
        "Better" => "Выше",
        "Both modes use full recordings, even for short edits; time-stretched clips use only their edited part. Per channel, allow about 46 min at 48 kHz, 23 min at 96 kHz or 11 min at 192 kHz." => {
            "В обоих режимах используются записи целиком, даже для коротких фрагментов; у клипов с растяжением по времени берётся только используемая часть. На канал помещается около 46 мин при 48 кГц, 23 мин при 96 кГц или 11 мин при 192 кГц."
        }
        "Buttons" => "Кнопки",
        "Buttons under the pointer" => "Кнопки под указателем",
        "Byp" => "Обход",
        "Cancel Import" => "Отменить импорт",
        "Cancel Opening Session" => "Отменить открытие сессии",
        "Cannot trim the end" => "Конец подрезать нельзя",
        "Cannot trim the start" => "Начало подрезать нельзя",
        "Capture Thumbnail" => "Снять миниатюру",
        "Check marks" => "Галочки",
        "Choose Look" => "Выбрать оформление",
        "Choose how the windows of built-in plugins with a Skin menu look, unless that menu picks another." => {
            "Выберите, как выглядят окна встроенных плагинов с меню обложек, если в этом меню не выбрана другая."
        }
        "Clear All Freezes" => "Снять все заморозки",
        "Clears the Dark look's colors. Light keeps its own colors." => "Очищает цвета тёмного оформления. Светлое сохраняет свои цвета.",
        "Clears the Light look's colors. Dark keeps its own colors." => "Очищает цвета светлого оформления. Тёмное сохраняет свои цвета.",
        "Click to add a clip gain breakpoint" => "Щёлкните, чтобы добавить точку усиления клипа",
        "Click to add an automation point" => "Щёлкните, чтобы добавить точку автоматизации",
        "Clip List Keyboard Focus (type a name to select its clip)" => "Клавиатурный фокус списка клипов (наберите имя, чтобы выделить клип)",
        "Clips cannot be set to no color yet" => "Клипам пока нельзя убрать цвет",
        "Clips in Clip List" => "Клипы в списке клипов",
        "Clips in Tracks" => "Клипы на дорожках",
        "Close Plugin Window" => "Закрыть окно плагина",
        "Cmd-click: Record Safe, so the track can't be record-enabled" => {
            "Cmd-щелчок: защита от записи, чтобы дорожку нельзя было поставить на запись"
        }
        "Compressor" => "Компрессор",
        "Control Change" => "Контроллеры (CC)",
        "Copy to" => "Копировать в",
        "Count" => "Отсчёт",
        "Ctrl-click: Record Safe, so the track can't be record-enabled" => {
            "Ctrl-щелчок: защита от записи, чтобы дорожку нельзя было поставить на запись"
        }
        "Current Feet+Frames Position" => "Текущая позиция в футах и кадрах",
        "Current Timecode Position" => "Текущая позиция по таймкоду",
        "Cursor" => "Курсор",
        "Custom Colors" => "Свои цвета",
        "Dark outline" => "Тёмный контур",
        "Delay Compensation for External MIDI Notes" => "Компенсация задержки внешних MIDI-нот",
        "Delay MIDI and instrument tracks' external MIDI output by the audio output latency and the mixer's plug-in delay, so it sounds with the audio." => {
            "Задерживать внешний MIDI-выход MIDI- и инструментальных дорожек на задержку аудиовыхода и плагинов микшера, чтобы он звучал вместе с аудио."
        }
        "Delay picture by" => "Задержать изображение на",
        "Delete all recovery versions" => "Удалить все версии восстановления",
        "Desktop" => "Рабочий стол",
        "Dim text" => "Приглушённый текст",
        "Downloads" => "Загрузки",
        "Drives" => "Диски",
        "Edit Groups" => "Группы редактирования",
        "Edit window" => "Окно редактирования",
        "Editing the Dark look. Light keeps its own colors." => "Изменяется тёмное оформление. Светлое сохраняет свои цвета.",
        "Editing the Light look. Dark keeps its own colors." => "Изменяется светлое оформление. Тёмное сохраняет свои цвета.",
        "Enable Media Catalog" => "Включить медиакаталог",
        "Error text" => "Текст ошибки",
        "Every section reset" => "Все разделы сброшены",
        "Export Look" => "Экспортировать оформление",
        "Extra folders" => "Дополнительные папки",
        "Factory" => "Заводские",
        "Faint text" => "Бледный текст",
        "Find Mix Strips" => "Найти канальные линейки",
        "Find strips" => "Найти линейки",
        "Finish or cancel the bounce before recording" => "Перед записью завершите или отмените сведение",
        "Fit Clip in MIDI Editor" => "Вписать клип в MIDI-редактор",
        "Focus outline" => "Рамка фокуса",
        "Formats" => "Форматы",
        "From beginning" => "С начала",
        "From end" => "С конца",
        "Give the memory location the default marker color" => "Дать ячейке памяти цвет маркера по умолчанию",
        "Give the selected tracks the color a new track in their place would get (Shift: the selected clips follow their track)" => {
            "Дать выбранным дорожкам цвет, который получила бы новая дорожка на их месте (Shift: выбранные клипы берут цвет своей дорожки)"
        }
        "Grid lines" => "Линии сетки",
        "Groups Keyboard Focus (type a group's letter to turn it on or off)" => {
            "Клавиатурный фокус групп (нажмите букву группы, чтобы включить или выключить её)"
        }
        "Groups have no automatic color to go back to." => "У групп нет автоматического цвета, к которому можно вернуться.",
        "Hardware" => "Оборудование",
        "High Cut" => "Обрезка верха",
        "High mid" => "Верхняя середина",
        "Hold Palette Color" => "Удержать цвет палитры",
        "How audio imported or recorded at another sample rate is converted to the session's: higher keeps more of the top of the band and lets less alias through, and takes longer." => {
            "Как аудио, импортированное или записанное с другой частотой дискретизации, преобразуется к частоте сессии: чем выше качество, тем больше сохраняется верх полосы и тем меньше наложения спектров, но преобразование идёт дольше."
        }
        "Import Look" => "Импортировать оформление",
        "Import Session Data (AAF)" => "Импорт данных сессии (AAF)",
        "In Record Safe: Cmd-click the Record button to allow recording" => {
            "Дорожка защищена от записи: Cmd-щелчок по кнопке записи разрешает запись"
        }
        "In Record Safe: Ctrl-click the Record button to allow recording" => {
            "Дорожка защищена от записи: Ctrl-щелчок по кнопке записи разрешает запись"
        }
        "In level" => "Уровень на входе",
        "In one scrolling list" => "Одним прокручиваемым списком",
        "In sections of five" => "Секциями по пять",
        "Increment" => "Шаг",
        "Info text" => "Информационный текст",
        "Input Quantize" => "Квантизация на входе",
        "Input fields" => "Поля ввода",
        "Insert Slots Layout" => "Расположение слотов вставки",
        "Insert the plugin on the track first: Save current keeps its settings there." => {
            "Сначала вставьте плагин на дорожку: «Сохранить текущие» сохраняет его настройки оттуда."
        }
        "Insert {} bypass" => "Вставка {}: обход",
        "Insert {} controls" => "Вставка {}: управление",
        "Insertion point" => "Точка вставки",
        "Integrated" => "Интегральная",
        "Interface Scale" => "Масштаб интерфейса",
        "Invert Clip Mute" => "Инвертировать заглушение клипов",
        "Invert Pitches" => "Инвертировать высоту нот",
        "Keep Plugin Window" => "Оставить окно плагина открытым",
        "Key Signature Ruler" => "Линейка тональности",
        "Look exported" => "Оформление экспортировано",
        "Look imported" => "Оформление импортировано",
        "Loop Record also copies each take but the last to a new playlist of its track." => {
            "При циклической записи каждый дубль, кроме последнего, копируется ещё и в новый плейлист своей дорожки."
        }
        "Loudness" => "Громкость по LUFS",
        "Low (Fastest)" => "Низкое (быстрее всего)",
        "Low mid" => "Нижняя середина",
        "MIDI Editor Shorter Rows" => "MIDI-редактор: строки ниже",
        "MIDI Editor Taller Rows" => "MIDI-редактор: строки выше",
        "MIDI Editor Zoom In" => "Увеличить в MIDI-редакторе",
        "MIDI Editor Zoom Out" => "Уменьшить в MIDI-редакторе",
        "MIDI Keyboard Note" => "Нота MIDI-клавиатуры",
        "Major" => "Мажор",
        "Make the group black" => "Сделать группу чёрной",
        "Make the selected tracks black (not available for clips yet)" => "Сделать выбранные дорожки чёрными (для клипов пока недоступно)",
        "Maker" => "Производитель",
        "Max momentary" => "Макс. моментная",
        "Media Catalog" => "Медиакаталог",
        "Media Folders" => "Медиапапки",
        "Merge into Stereo" => "Объединить в стерео",
        "Metal" => "Металл",
        "Mid" => "Середина",
        "Milliseconds" => "Миллисекунды",
        "Minor" => "Минор",
        "Mix Groups" => "Группы микширования",
        "Mixer settings, plugins and automation are not exported. OMF export is not available yet." => {
            "Настройки микшера, плагины и автоматизация не экспортируются. Экспорт в OMF пока недоступен."
        }
        "Monitor Input on Record-Enabled Tracks" => "Мониторинг входа на дорожках, поставленных на запись",
        "Mono Aftertouch" => "Монофонический афтертач",
        "Move to" => "Переместить в",
        "Move to Track Above" => "Переместить на дорожку выше",
        "Move to Track Below" => "Переместить на дорожку ниже",
        "Music" => "Музыка",
        "Next Response" => "Следующий отклик",
        "No clips are selected" => "Клипы не выбраны",
        "No file chooser here: export the look with the ui.theme.export command" => {
            "Здесь нет выбора файлов: экспортируйте оформление командой ui.theme.export"
        }
        "No file chooser here: import a look with the ui.theme.import command" => {
            "Здесь нет выбора файлов: импортируйте оформление командой ui.theme.import"
        }
        "No groups" => "Нет групп",
        "No memory locations" => "Нет ячеек памяти",
        "No plugins match." => "Подходящих плагинов нет.",
        "Nothing inserted lately." => "Недавно ничего не вставлялось.",
        "Only" => "Только",
        "Out" => "Выход",
        "Out level" => "Уровень на выходе",
        "Pan: click for sliders, Alt-click to reset" => "Панорама: щелчок открывает ползунки, Alt-щелчок сбрасывает",
        "Pitch Bend" => "Питч-бенд",
        "Places" => "Места",
        "Play every MIDI and instrument track this many samples later (earlier when negative), on top of its own MIDI Track Offset." => {
            "Воспроизводить все MIDI- и инструментальные дорожки на столько сэмплов позже (при отрицательном значении раньше), сверх собственного смещения MIDI-дорожки."
        }
        "Plugin Browser" => "Браузер плагинов",
        "Plugin Manager" => "Диспетчер плагинов",
        "Plugin Skin" => "Обложка плагина",
        "Poly Aftertouch" => "Полифонический афтертач",
        "Post-roll flag" => "Флажок постролла",
        "Pre-roll flag" => "Флажок преролла",
        "Presets for instruments aren't supported yet: the engine applies presets to inserts only." => {
            "Пресеты для инструментов пока не поддерживаются: движок применяет пресеты только к вставкам."
        }
        "Pressed buttons" => "Нажатые кнопки",
        "Previous Response" => "Предыдущий отклик",
        "Program Change" => "Смена программы",
        "Raised panels" => "Приподнятые панели",
        "Read Loudness" => "Считать громкость по LUFS",
        "Record Safe off" => "Защита от записи выключена",
        "Record Safe on" => "Защита от записи включена",
        "Record Safe: Cmd-click to allow recording on this track" => "Защита от записи: Cmd-щелчок разрешает запись на эту дорожку",
        "Record Safe: Ctrl-click to allow recording on this track" => "Защита от записи: Ctrl-щелчок разрешает запись на эту дорожку",
        "Relink Audio" => "Пересвязать аудио",
        "Remove from Favorites" => "Убрать из избранного",
        "Replace with" => "Заменить на",
        "Reset Custom Colors" => "Сбросить свои цвета",
        "Reset Loudness" => "Сбросить измерение громкости",
        "Restore Previously Shown Tracks" => "Вернуть ранее показанные дорожки",
        "Retrospective Record: nothing of what was played on a MIDI input during the last playback was kept; some of what was played was lost" => {
            "Ретроспективная запись: из сыгранного на MIDI-входе во время последнего воспроизведения ничего не сохранилось; часть сыгранного потеряна"
        }
        "Retrospective Record: nothing was played on a MIDI input during the last playback" => {
            "Ретроспективная запись: во время последнего воспроизведения на MIDI-входе ничего не играли"
        }
        "Reverse Notes" => "Расположить ноты в обратном порядке",
        "Saving a hosted plugin's settings as a preset isn't supported yet: its own state wouldn't be kept." => {
            "Сохранение настроек стороннего плагина в пресет пока не поддерживается: его собственное состояние не сохранилось бы."
        }
        "Scan" => "Сканировать",
        "Scanning for CLAP and VST3 plugins isn't available in this version of SoundCraft." => {
            "Поиск плагинов CLAP и VST3 в этой версии SoundCraft недоступен."
        }
        "Select tracks using this path" => "Выделить дорожки, использующие этот путь",
        "Selected rows" => "Выбранные строки",
        "Send pan (drag; double-click centres)" => "Панорама посыла (перетаскивание; двойной щелчок ставит по центру)",
        "Send {} level" => "Посыл {}: уровень",
        "Send {} mute" => "Посыл {}: заглушение",
        "Send {} pan" => "Посыл {}: панорама",
        "Separator" => "Разделитель",
        "Set Custom Color" => "Задать свой цвет",
        "Set Keyboard Shortcut" => "Назначить сочетание клавиш",
        "Set MIDI Editor View" => "Задать вид MIDI-редактора",
        "Show Clips in Clip List" => "Показывать клипы в списке клипов",
        "Show Files in Clip List" => "Показывать файлы в списке клипов",
        "Show Plugin Window" => "Показать окно плагина",
        "Show only tracks using this path" => "Показать только дорожки, использующие этот путь",
        "Show tracks using this path" => "Показать дорожки, использующие этот путь",
        "Skipped: this file is kept online. Preview or import it to download it." => {
            "Пропущено: этот файл хранится в сети. Чтобы загрузить его, прослушайте или импортируйте."
        }
        "SoundCraft Closed Unexpectedly" => "SoundCraft неожиданно завершил работу",
        "SoundCraft Nightly is updated by ArtCraft Launcher; this build has no update check" => {
            "SoundCraft Nightly обновляется через ArtCraft Launcher; в этой сборке нет проверки обновлений"
        }
        "SoundCraft stopped responding when it last asked this plugin for its settings, so it doesn't ask any more. Changes made in the plugin's own editor may not be saved." => {
            "SoundCraft перестал отвечать, когда в прошлый раз запрашивал настройки у этого плагина, поэтому больше их не запрашивает. Изменения, сделанные в собственном редакторе плагина, могут не сохраниться."
        }
        "Spill in Mix" => "Развернуть в микшере",
        "Step Sequencer" => "Пошаговый секвенсор",
        "Stock" => "Штатная",
        "Stop finding strips" => "Прекратить поиск линеек",
        "Success text" => "Текст успеха",
        "System Exclusive" => "Системные эксклюзивные (SysEx)",
        "System Realtime" => "Системные реального времени",
        "Take the clips' own color away, so they follow their track" => "Убрать собственный цвет клипов, чтобы они брали цвет дорожки",
        "Tempo Ruler" => "Линейка темпа",
        "Text on selected rows" => "Текст на выбранных строках",
        "Text on the accent" => "Текст на акцентном фоне",
        "The Clip List hides clips" => "Список клипов скрывает клипы",
        "The Clip List hides files" => "Список клипов скрывает файлы",
        "The Clip List shows clips" => "Список клипов показывает клипы",
        "The Clip List shows files" => "Список клипов показывает файлы",
        "The audio output stopped. Use Reconnect audio device in Setup › Playback Engine." => {
            "Аудиовыход остановился. Выполните «Подключить аудиоустройство заново» в Настройка › Система воспроизведения."
        }
        "The end is later than a session can reach." => "Конец находится дальше, чем может достигать сессия.",
        "The note about a take that was being recorded can't be read, so that take isn't placed. Its audio may be in {folder}. SoundCraft offers “{name}” again at every start until you discard it." => {
            "Не удалось прочитать сведения о записывавшемся дубле, поэтому он не размещён. Его аудио может быть в папке {folder}. SoundCraft будет предлагать «{name}» при каждом запуске, пока вы не откажетесь от восстановления."
        }
        "The position in a second format. Click to choose another, or to show where the pointer is" => {
            "Позиция во втором формате. Щёлкните, чтобы выбрать другой формат или показывать положение указателя"
        }
        "The selected tracks have no clips" => "На выбранных дорожках нет клипов",
        "The session was saved, but a plugin's newest settings couldn't be read. Save tries again, Don't Save goes on without them." => {
            "Сессия сохранена, но не удалось считать последние настройки плагина. «Сохранить» повторит попытку, «Не сохранять» продолжит без них."
        }
        "The start is later than a session can reach." => "Начало находится дальше, чем может достигать сессия.",
        "This is the first impulse response in the folder" => "Это первый импульсный отклик в папке",
        "This is the last impulse response in the folder" => "Это последний импульсный отклик в папке",
        "This step starts before the clip, so its note starts with the clip" => {
            "Этот шаг начинается раньше клипа, поэтому его нота начинается вместе с клипом"
        }
        "Thresh" => "Порог",
        "Title bars" => "Заголовки окон",
        "Track Bounce unavailable" => "Сведение дорожки недоступно",
        "Track lanes" => "Полосы дорожек",
        "Transport controls" => "Управление транспортом",
        "Transport options" => "Параметры транспорта",
        "Trim the end in either direction" => "Подрезать конец в любую сторону",
        "Trim the end to the left only" => "Подрезать конец только влево",
        "Trim the end to the right only" => "Подрезать конец только вправо",
        "Trim the start in either direction" => "Подрезать начало в любую сторону",
        "Trim the start to the left only" => "Подрезать начало только влево",
        "Trim the start to the right only" => "Подрезать начало только вправо",
        "True peak" => "Истинный пик",
        "Tuner" => "Тюнер",
        "Tuner Input, Reference and Reading" => "Вход, эталон и показания тюнера",
        "Use Sound" => "Использовать звук",
        "Vel" => "Велос.",
        "Video Full Screen" => "Видео на весь экран",
        "Video Sync Offset" => "Смещение синхронизации видео",
        "Video in Separate Window" => "Видео в отдельном окне",
        "Volume: click for a fader, Alt-click for 0 dB" => "Громкость: щелчок открывает фейдер, Alt-щелчок ставит 0 dB",
        "Wait for the bounce to finish publishing" => "Дождитесь, пока сохранится готовый файл сведения",
        "Warning text" => "Текст предупреждения",
        "Waveform zoom out (Cmd+Alt+[)" => "Уменьшить масштаб формы волны (Cmd+Alt+[)",
        "Where the pointer is over the tracks. Click to show a second counter here" => {
            "Положение указателя над дорожками. Щёлкните, чтобы показать здесь второй счётчик"
        }
        "Window background" => "Фон окна",
        "Your presets" => "Ваши пресеты",
        "Zoom MIDI Editor" => "Масштабировать MIDI-редактор",
        " The tracks inside the folder stay in the session." => " Дорожки внутри папки останутся в сессии.",
        " These plugins lose the audio they play: {plugins}." => " Эти плагины потеряют аудио, которое воспроизводят: {plugins}.",
        " This plugin loses the audio it plays: {plugin}." => " Этот плагин потеряет аудио, которое воспроизводит: {plugin}.",
        " s tail" => " с (хвост)",
        " samples" => " сэмпл.",
        " · {place} of {of}" => " · {place} из {of}",
        "0 dB comes out at {level} dB, before makeup and mix" => "0 дБ на входе даёт {level} дБ на выходе, до компенсации и микса",
        "1 automation lane left out: its parameter can't be automated on that plugin" => {
            "1 полоса автоматизации пропущена: её параметр нельзя автоматизировать на этом плагине"
        }
        "1 clip was not stretched: its audio file is missing" => "1 клип не растянут: его аудиофайл отсутствует",
        "1 copied track marker was skipped: its track is gone" => "1 скопированный маркер дорожки пропущен: его дорожки больше нет",
        "1 file" => "1 файл",
        "1 note is past the clip's end and won't play until the clip is extended." => {
            "За концом клипа есть 1 нота: она не прозвучит, пока клип не продлён."
        }
        "1 plugin automation lane skipped: the session holds no current value for it" => {
            "1 полоса автоматизации плагина пропущена: в сессии нет для неё текущего значения"
        }
        "1 track in Record Safe was not record-enabled" => "1 дорожка с защитой от записи не поставлена на запись",
        "1 track skipped: it has no Send {which}" => "1 дорожка пропущена: на ней нет посыла {which}",
        "1. Replace" => "1. Замена",
        "2. Trim" => "2. Обрезка",
        "3. Add" => "3. Добавление",
        "4. Numbering" => "4. Нумерация",
        "A MIDI track put in record waits for the audio engine to finish the previous record pass: it records from then on" => {
            "MIDI-дорожка, поставленная на запись, ждёт, пока аудиоподсистема завершит предыдущий проход записи: запись на неё начнётся после этого"
        }
        "A Track Bounce is already running." => "Сведение дорожек уже выполняется.",
        "A bounce is writing that file: import it when the bounce has finished" => {
            "В этот файл идёт сведение: импортируйте его, когда сведение завершится"
        }
        "A file with this name already exists." => "Файл с таким именем уже существует.",
        "A kept window stays open; the reusable one shows the next insert you click" => {
            "Оставленное окно не закрывается; в общем окне показывается следующая вставка, по которой вы щёлкнете"
        }
        "A larger ratio is longer and slower: 2 takes twice as long, 0.5 half as long." => {
            "Чем больше коэффициент, тем длиннее и медленнее: 2 занимает вдвое больше времени, 0.5 вдвое меньше."
        }
        "A negative offset plays the track earlier, a positive one later." => {
            "Отрицательное смещение воспроизводит дорожку раньше, положительное позже."
        }
        "A take in the session's folder couldn't be read, and stays on disk: save your work, reconnect the drive it is on and restart SoundCraft, then recover “{name}” again to place it." => {
            "Дубль в папке сессии не удалось прочитать, он остаётся на диске: сохраните работу, заново подключите диск, на котором он лежит, и перезапустите SoundCraft, затем восстановите «{name}» ещё раз, чтобы разместить его."
        }
        "A take recorded into a Media Folder stays on disk while the Media Catalog is off: save your work, turn the Media Catalog back on and restart SoundCraft, then recover “{name}” again to place it." => {
            "Дубль, записанный в медиапапку, остаётся на диске, пока медиакаталог выключен: сохраните работу, снова включите медиакаталог и перезапустите SoundCraft, затем восстановите «{name}» ещё раз, чтобы разместить его."
        }
        "A take recorded into a Media Folder that isn't connected stays on disk: save your work, reconnect that folder and restart SoundCraft, then recover “{name}” again to place it." => {
            "Дубль, записанный в неподключённую медиапапку, остаётся на диске: сохраните работу, заново подключите эту папку и перезапустите SoundCraft, затем восстановите «{name}» ещё раз, чтобы разместить его."
        }
        "A take recorded into a folder that is no longer in the Media Folders list stays on disk: save your work, add that folder back to the Media Folders list in Settings, then recover “{name}” again to place it." => {
            "Дубль, записанный в папку, которой больше нет в списке «Медиапапки», остаётся на диске: сохраните работу, верните эту папку в список «Медиапапки» в настройках, затем восстановите «{name}» ещё раз, чтобы разместить его."
        }
        "AFL and PFL need an AFL/PFL path. Open I/O Setup to choose one?" => {
            "Для AFL и PFL нужен путь AFL/PFL. Открыть окно «Настройка входов/выходов», чтобы выбрать его?"
        }
        "AFL/PFL Path" => "Путь AFL/PFL",
        "AIFF" => "AIFF",
        "Actions" => "Действия",
        "Add General MIDI Drum Names" => "Добавить имена ударных General MIDI",
        "Add a track, bring in audio or record to begin." => "Чтобы начать, добавьте дорожку, импортируйте аудио или сделайте запись.",
        "Add an output device…" => "Добавить устройство вывода…",
        "Add folder…" => "Добавить папку…",
        "Add for {format}" => "Добавить для {format}",
        "All effects" => "Все эффекты",
        "All instruments" => "Все инструменты",
        "All plugins" => "Все плагины",
        "Also showing: {names}" => "Также показаны: {names}",
        "An agent tried to change a keyboard shortcut. Only you can change them." => {
            "Агент попытался изменить сочетание клавиш. Менять их можете только вы."
        }
        "An agent tried to close Keyboard Shortcuts over your changes. Only you can accept or cancel them." => {
            "Агент попытался закрыть окно «Сочетания клавиш» с вашими изменениями. Принять или отменить их можете только вы."
        }
        "An import is using that file: wait for it to finish, or cancel it" => {
            "Этот файл занят импортом: дождитесь окончания импорта или отмените его"
        }
        "An insert can't go in the instrument slot: drop it on an insert slot" => {
            "Вставку нельзя поместить в слот инструмента: перетащите её в слот вставки"
        }
        "An instrument goes only in another instrument or MIDI track's instrument slot" => {
            "Инструмент можно перенести только в слот инструмента другой инструментальной или MIDI-дорожки"
        }
        "Another SoundCraft is using “{name}” right now." => "Сейчас «{name}» использует другой экземпляр SoundCraft.",
        "Another preset already uses this file name" => "Это имя файла уже использует другой пресет",
        "Another session is being opened: wait for it or cancel it first" => {
            "Открывается другая сессия: дождитесь окончания или сначала отмените открытие"
        }
        "Applies to the next recording. Restore Performance brings back what you played." => {
            "Действует со следующей записи. Команда «Восстановить исполнение» вернёт то, что вы сыграли."
        }
        "Apply to" => "Применить к",
        "Arrow keys move, Enter turns a step on or off, plus and minus change its velocity." => {
            "Стрелки перемещают курсор, Enter включает или выключает шаг, плюс и минус меняют его велосити."
        }
        "Ask Again" => "Спросить снова",
        "Attribute preset" => "Пресет атрибутов",
        "Attributes" => "Атрибуты",
        "Audio file" => "Аудиофайл",
        "Audio input “{name}”: {inputs} deliver only silence. Check the cable or the interface." => {
            "Аудиовход «{name}»: {inputs} передают только тишину. Проверьте кабель или интерфейс."
        }
        "Audio input “{name}”: {inputs} delivers only silence. Check the cable or the interface." => {
            "Аудиовход «{name}»: {inputs} передаёт только тишину. Проверьте кабель или интерфейс."
        }
        "Audio output: the device has not answered yet. There is no sound until it does." => {
            "Аудиовыход: устройство ещё не ответило. Пока оно не ответит, звука не будет."
        }
        "Audio output: “{name}” has answered and is in use." => "Аудиовыход: устройство «{name}» ответило и используется.",
        "Audio relinked" => "Аудио пересвязано",
        "Audio sources that will stay linked outside the copy: {}." => "Аудиоисточники, которые останутся ссылками вне копии: {}.",
        "Auto Play" => "Автовоспроизведение",
        "Batch Rename Tracks…" => "Пакетное переименование дорожек…",
        "Beginning" => "В начале",
        "Blank session" => "Пустая сессия",
        "Bounce Mix and long edits show their progress. Other renders finish before the window answers again." => {
            "«Свести микс» и долгие правки показывают ход выполнения. Остальные просчёты завершаются, прежде чем окно снова начнёт отвечать."
        }
        "Bounce is available." => "Сведение доступно.",
        "Bounced {} track(s)" => "Сведено дорожек: {}",
        "Bouncing tracks" => "Сведение дорожек",
        "Brought {n} recording(s) online." => "Снова доступных записей: {n}.",
        "Bus name" => "Имя шины",
        "Busses: {names}" => "Шины: {names}",
        "CLAP and VST3 are switched off. Switch one on in the Plugin Manager to scan." => {
            "CLAP и VST3 выключены. Чтобы сканировать, включите один из них в окне «Диспетчер плагинов»."
        }
        "Can't be read: {reason}" => "Не удаётся прочитать: {reason}",
        "Cancel Track Bounce" => "Отменить сведение дорожек",
        "Cancel measurement" => "Отменить измерение",
        "Canceling…" => "Отмена…",
        "Cancelled: the command was waiting for a plugin" => "Отменено: команда ждала плагин",
        "Cannot cancel the take while Destructive Record is on" => "Нельзя отменить дубль, пока включена деструктивная запись",
        "Cannot play: “{name}” is not running. Use Reconnect audio device in Setup › Playback Engine." => {
            "Воспроизведение невозможно: устройство «{name}» не работает. Выполните «Подключить аудиоустройство заново» в Настройка › Система воспроизведения."
        }
        "Cannot record: a take is already being recorded. Stop it first." => "Запись невозможна: дубль уже записывается. Сначала остановите его.",
        "Cannot record: no record-enabled track can take audio or MIDI (an inactive track or a Basic Folder records nothing)" => {
            "Запись невозможна: ни одна дорожка, поставленная на запись, не может принимать аудио или MIDI (неактивная дорожка или обычная папка ничего не записывает)"
        }
        "Cannot record: the audio output device has not answered yet." => "Запись невозможна: устройство аудиовыхода ещё не ответило.",
        "Cannot record: “{name}” is not running. Use Reconnect audio device in Setup › Playback Engine." => {
            "Запись невозможна: устройство «{name}» не работает. Выполните «Подключить аудиоустройство заново» в Настройка › Система воспроизведения."
        }
        "Category" => "Категория",
        "Check that the microphone isn't muted and that SoundCraft may use it (System Settings › Privacy & Security › Microphone)." => {
            "Убедитесь, что микрофон не выключен и что SoundCraft разрешено его использовать (Системные настройки › Конфиденциальность и безопасность › Микрофон)."
        }
        "Choose a command's shortcut and press the new keys. Esc leaves it as it is." => {
            "Выберите сочетание нужной команды и нажмите новые клавиши. Esc оставляет всё как есть."
        }
        "Choose a folder of impulse responses first" => "Сначала выберите папку с импульсными откликами",
        "Choose an audio file to listen to it before importing it." => "Выберите аудиофайл, чтобы прослушать его перед импортом.",
        "Choose the unused playlists to delete. The playlist each track plays stays." => {
            "Выберите неиспользуемые плейлисты для удаления. Текущий плейлист каждой дорожки останется."
        }
        "Clear All Key Names" => "Очистить все имена клавиш",
        "Clear Impulse Response" => "Убрать импульсный отклик",
        "Clear Name of {key}" => "Очистить имя {key}",
        "Clear existing name" => "Очистить текущее имя",
        "Click and hold keys to play the record-enabled or monitored instruments; while stopped, a click also step-enters the note into the selected MIDI clip at the insertion point." => {
            "Нажимайте и удерживайте клавиши, чтобы играть на инструментах, поставленных на запись или мониторинг; при остановленном транспорте щелчок также пошагово вводит ноту в выбранный MIDI-клип в точке вставки."
        }
        "Click to change or remove the send · drag to move it · {alt}drag to copy it" => {
            "Щёлкните, чтобы изменить или удалить посыл · перетащите, чтобы переместить · {alt}перетаскивание копирует"
        }
        "Click to choose a plugin. Right-click for the quick menu. {many}" => "Щёлкните, чтобы выбрать плагин. Правая кнопка: быстрое меню. {many}",
        "Click to play the file from there without importing it" => "Щёлкните, чтобы воспроизвести файл с этого места без импорта",
        "Click to replace the plugin" => "Щёлкните, чтобы заменить плагин",
        "Click to select, double-click to insert with this preset" => "Щелчок выбирает, двойной щелчок вставляет с этим пресетом",
        "Click: open instrument · right-click: change · drag to another instrument or MIDI track to move it · {alt}drag to copy it" => {
            "Щелчок: открыть инструмент · правая кнопка: сменить · перетащите на другую инструментальную или MIDI-дорожку, чтобы переместить · {alt}перетаскивание копирует"
        }
        "Clip End" => "Конец клипа",
        "Clip Start" => "Начало клипа",
        "Clipped: click to clear the clip lights" => "Был клиппинг: щёлкните, чтобы сбросить индикаторы клиппинга",
        "Clips cannot be set to no color yet; they are unchanged" => "Клипам пока нельзя убрать цвет; они не изменены",
        "Close" => "Закрыть",
        "Collapsed folder. Clips in view are on hidden preview rows." => {
            "Свёрнутая папка. Клипы в видимой области находятся в скрытых строках предпросмотра."
        }
        "Color" => "Цвет",
        "Color {column}, row {row}" => "Цвет: столбец {column}, строка {row}",
        "Comments can hold {} characters" => "Максимальная длина комментария в символах: {}",
        "Committing {tracks} gives you silent tracks, because their instruments are off." => {
            "При фиксации дорожек {tracks} получатся дорожки без звука, потому что их инструменты выключены."
        }
        "Committing “{track}” gives you a silent track, because its instrument is off." => {
            "При фиксации дорожки «{track}» получится дорожка без звука, потому что её инструмент выключен."
        }
        "Confirm cable and channels" => "Подтвердите кабель и каналы",
        "Connect the chosen line output to the line input with a cable. Disconnect speakers and headphones. Turn off direct monitoring and phantom power." => {
            "Соедините кабелем выбранный линейный выход с линейным входом. Отключите колонки и наушники. Выключите прямой мониторинг и фантомное питание."
        }
        "Control-click to toggle Loop Playback when stopped" => "Control-щелчок при остановке включает или выключает «Циклическое воспроизведение»",
        "Copied 1 clip" => "Скопирован 1 клип",
        "Copied 1 clip to the main playlist" => "1 клип скопирован в основной плейлист",
        "Copied the send to {place}" => "Посыл скопирован, место: {place}",
        "Copied {name} to {place}" => "Скопировано: {name}, место: {place}",
        "Copied {n} clips" => "Скопировано клипов: {n}",
        "Copied {n} clips to the main playlist" => "Скопировано клипов в основной плейлист: {n}",
        "Copy Range" => "Копировать диапазон",
        "Copy them somewhere safe: the system may clear this temporary folder." => {
            "Скопируйте их в надёжное место: система может очистить эту временную папку."
        }
        "Could not delete the preset: {e}" => "Не удалось удалить пресет: {e}",
        "Could not load the preset" => "Не удалось загрузить пресет",
        "Could not preserve the unplaced recording. The session was not changed." => "Не удалось сохранить неразмещённую запись. Сессия не изменена.",
        "Could not rename the preset: {e}" => "Не удалось переименовать пресет: {e}",
        "Could not save the preset: {e}" => "Не удалось сохранить пресет: {e}",
        "Couldn't keep the open session's unsaved changes, so nothing was recovered. Save the open session, then recover again." => {
            "Не удалось сохранить несохранённые изменения открытой сессии, поэтому ничего не восстановлено. Сохраните открытую сессию и повторите восстановление."
        }
        "Couldn't load the file: {reason}" => "Не удалось загрузить файл: {reason}",
        "Couldn't read the settings of a plugin on {}, so nothing was frozen. Try again." => {
            "Не удалось считать настройки плагина на дорожке {}, поэтому ничего не заморожено. Повторите попытку."
        }
        "Count Off Length" => "Длина отсчёта",
        "Counts Unicode scalars, including spaces." => "Считаются символы Юникода, включая пробелы.",
        "Crossfade shortened to the audio both clips have past the boundary" => {
            "Перекрёстное затухание укорочено до аудио, которое есть у обоих клипов за границей"
        }
        "Current color" => "Текущий цвет",
        "Current color {code}" => "Текущий цвет {code}",
        "Current color: nothing selected" => "Текущий цвет: ничего не выбрано",
        "Current name" => "Текущее имя",
        "Custom" => "Свой вариант",
        "Custom is the last set of colors of your own." => "«Свой вариант» хранит последний набор ваших цветов.",
        "Cut Range" => "Вырезать диапазон",
        "Default (same as output)" => "По умолчанию (как выход)",
        "Delays every second sixteenth" => "Задерживает каждую вторую шестнадцатую",
        "Delete Active Groups" => "Удалить активные группы",
        "Delete Range" => "Удалить диапазон",
        "Delete Range and Close Gap" => "Удалить диапазон и закрыть промежуток",
        "Delete bus {name}" => "Удалить шину {name}",
        "Delete output {name}" => "Удалить выход {name}",
        "Delete the track \"{name}\"?" => "Удалить дорожку «{name}»?",
        "Delete {n} tracks ({names})?" => "Удалить дорожки ({n}): {names}?",
        "Deleted 1 active group" => "Удалена 1 активная группа",
        "Deleted 1 active group, which this list was not showing" => "Удалена 1 активная группа, которая не была показана в этом списке",
        "Deleted {name}." => "Удалено: {name}.",
        "Deleted {n} active groups" => "Удалено активных групп: {n}",
        "Deleted {n} active groups, {unseen} of them not shown in this list" => {
            "Удалено активных групп: {n}, из них не показано в этом списке: {unseen}"
        }
        "Demo session" => "Демонстрационная сессия",
        "Density" => "Плотность",
        "Device dropouts (xruns): not reported by this audio system" => "Выпадения звука на устройстве (xruns): эта аудиосистема о них не сообщает",
        "Device dropouts (xruns): {}" => "Выпадения звука на устройстве (xruns): {}",
        "Discard reading" => "Отбросить показание",
        "Divergence, {track}" => "Дивергенция, {track}",
        "Done: {action}" => "Готово: {action}",
        "Drag across a take to use that part in the main playlist" => "Проведите по дублю, чтобы использовать эту часть в основном плейлисте",
        "Drag to set the length. Alt-drag sets pre- and post-roll to the same length." => {
            "Перетащите, чтобы задать длину. Alt+перетаскивание задаёт одинаковую длину преролла и постролла."
        }
        "Draw" => "Рисование",
        "Drop an impulse response here" => "Перетащите сюда импульсный отклик",
        "Duplicated to {pattern}" => "Создана копия: {pattern}",
        "Duplicated to {pattern}. This replaced automation that was there; Undo brings it back." => {
            "Создана копия: {pattern}. Она заменила имевшуюся там автоматизацию; команда «Отменить» вернёт её."
        }
        "Duplicate…" => "Дублировать…",
        "Earlier versions" => "Более ранние версии",
        "Earlier versions open as copies." => "Более ранние версии открываются как копии.",
        "Edit locked" => "Правка заблокирована",
        "Edit toolbar" => "Панель инструментов окна редактирования",
        "Editing {pattern}" => "Редактируется {pattern}",
        "Edit…" => "Изменить…",
        "Effects" => "Эффекты",
        "End Range Here" => "Закончить диапазон здесь",
        "Enter on a focused slot, with the same keys, acts as a click" => "Enter на слоте в фокусе с теми же клавишами действует как щелчок",
        "Enter: add a note" => "Enter: добавить ноту",
        "Erase" => "Стирание",
        "Erase does nothing on the neck: choose Select or Draw to write a fret" => {
            "«Стирание» на грифе не действует: выберите «Выбор» или «Рисование», чтобы записать лад"
        }
        "Even with a perfect signal match, late audio delivery can shift all three readings together." => {
            "Даже при идеальном совпадении сигнала позднее поступление звука может сместить все три показания вместе."
        }
        "Every 2nd step" => "Каждый 2-й шаг",
        "Every 3rd step" => "Каждый 3-й шаг",
        "Every 4th step" => "Каждый 4-й шаг",
        "Every MIDI and instrument track plays this many samples later (earlier when negative), on top of its own MIDI Track Offset. Saved with the session; live MIDI input is not delayed." => {
            "Все MIDI- и инструментальные дорожки воспроизводятся на столько сэмплов позже (при отрицательном значении раньше), сверх собственного смещения MIDI-дорожки. Сохраняется вместе с сессией; живой MIDI-вход не задерживается."
        }
        "Every hit" => "Каждый удар",
        "Every step" => "Каждый шаг",
        "Every strip is shown" => "Показаны все линейки",
        "Exported {} clip(s) to {}. Cut off at full scale: {}. Choose 32f-bit to keep the level." => {
            "Экспортировано клипов: {}. Папка: {}. Обрезано на полной шкале: {}. Чтобы сохранить уровень, выберите 32f-bit."
        }
        "Exported {} track(s), {} clip(s) and {} marker(s)." => "Экспортировано дорожек: {}, клипов: {}, маркеров: {}.",
        "Extend Clip End" => "Продлить конец клипа",
        "Extend Clip Start" => "Продлить начало клипа",
        "FLAC" => "FLAC",
        "Failed {count}" => "С ошибкой: {count}",
        "Failed: {reason}" => "Ошибка: {reason}",
        "Favorite" => "Избранное",
        "Favorite folder" => "Избранная папка",
        "Favorites" => "Избранное",
        "Favorites and hidden plugins are kept for this run only." => "Избранное и скрытые плагины сохраняются только до закрытия программы.",
        "Feeding {}" => "Идут в {}",
        "Files" => "Файлы",
        "Fill" => "Заполнить",
        "Fill {row} with a pattern" => "Заполнить строку {row} по шаблону",
        "Find groups" => "Найти группы",
        "Find identified recordings in folders on this computer when they aren't where a session saved them." => {
            "Искать опознанные записи в папках на этом компьютере, если их нет там, где их сохранила сессия."
        }
        "Find tracks" => "Найти дорожки",
        "Finish or cancel the freeze first" => "Сначала завершите или отмените заморозку",
        "Finish or cancel {name} first" => "Сначала завершите или отмените операцию «{name}»",
        "Finish recording before bouncing" => "Перед сведением завершите запись",
        "Finishing the recording…" => "Завершение записи…",
        "First channel" => "Первый канал",
        "First channel: {name}" => "Первый канал: {name}",
        "Fit" => "Вписать",
        "Fix Overlaps" => "Исправить наложения",
        "Flat" => "Ниже",
        "Flatten" => "Разложить",
        "Folder to scan" => "Папка для сканирования",
        "Follow Session Key" => "Следовать тональности сессии",
        "Follow track selection" => "Следовать выбору дорожки",
        "For an interface that Windows shows as one device for each pair of outputs. These outputs play a moment after the main ones: right for headphones, not for sending to outboard gear and back." => {
            "Для интерфейса, который Windows показывает как отдельное устройство на каждую пару выходов. Эти выходы звучат чуть позже основных: это подходит для наушников, но не для посыла на внешние приборы и возврата с них."
        }
        "For every {plugin}" => "Для всех экземпляров {plugin}",
        "Format off" => "Формат выключен",
        "Formats, extra folders and the files that couldn't be loaded" => "Форматы, дополнительные папки и файлы, которые не удалось загрузить",
        "Found {n} recording(s) in the Media Folders." => "Найдено записей в медиапапках: {n}.",
        "Freeze cancelled" => "Заморозка отменена",
        "Freezing {name}" => "Заморозка дорожки {name}",
        "Fretboard" => "Гриф",
        "Frozen tracks: {}" => "Замороженных дорожек: {}",
        "Full Screen" => "На весь экран",
        "Full browser" => "Полный браузер",
        "GR" => "GR",
        "GR, gain reduction" => "GR, снижение усиления",
        "Gain reduction" => "Снижение усиления",
        "Gap (ticks)" => "Промежуток (тики)",
        "Go To" => "Перейти",
        "Go back to SoundCraft's color" => "Вернуть цвет SoundCraft",
        "Grid view" => "Вид сеткой",
        "Grid: {value}" => "Сетка: {value}",
        "Group attributes" => "Атрибуты группы",
        "Group by" => "Группировка",
        "Group {name} is off" => "Группа {name} выключена",
        "Group {name} is on" => "Группа {name} включена",
        "Groups Menu" => "Меню групп",
        "Headphone Mix" => "Микс для наушников",
        "Headphone mix on {output}: 1 track" => "Микс для наушников на выходе {output}: 1 дорожка",
        "Headphone mix on {output}: {count} tracks" => "Микс для наушников на выходе {output}: дорожек: {count}",
        "Healed: {healed}. Skipped: {count}." => "Склеено: {healed}. Пропущено: {count}.",
        "Hidden" => "Скрытые",
        "Hidden {count}" => "Скрытые: {count}",
        "Hide Tracks in Group" => "Скрыть дорожки группы",
        "Hide {plugin}" => "Скрыть {plugin}",
        "Hits in 16 steps" => "Ударов на 16 шагов",
        "Hold Color" => "Удержать цвет",
        "Hold {all} while choosing to set all tracks, {selected} the selected ones." => {
            "При выборе удерживайте {all}, чтобы задать всем дорожкам, {selected}, чтобы задать выбранным."
        }
        "Hold {all} while choosing to set all tracks, {selected} the selected ones.\nAdd {count} to count the inputs up from this track." => {
            "При выборе удерживайте {all}, чтобы задать всем дорожкам, {selected}, чтобы задать выбранным.\nДобавьте {count}, чтобы назначать входы по порядку, начиная с этой дорожки."
        }
        "Hold {selected} while choosing a plugin to insert it on the selected tracks, {all} on all tracks" => {
            "При выборе плагина удерживайте {selected} для вставки на выбранные дорожки, {all} для вставки на все"
        }
        "Hold {selected} while choosing an effect to insert it on the selected tracks, {all} on all tracks. An instrument goes on this track only, as its instrument" => {
            "При выборе эффекта удерживайте {selected} для вставки на выбранные дорожки, {all} для вставки на все. Инструмент ставится только на эту дорожку, в качестве её инструмента"
        }
        "Horizontal zoom" => "Масштаб по горизонтали",
        "How far Quantize delays every second grid line" => "Насколько квантизация задерживает каждую вторую линию сетки",
        "How long to count off before recording" => "Сколько длится отсчёт перед записью",
        "How much of the way to the grid Quantize moves a note" => "Какую часть пути до сетки нота проходит при квантизации",
        "I have checked that this is the original audio" => "Подтверждаю, что это исходное аудио",
        "INSERTS {}-{}" => "ВСТАВКИ {}-{}",
        "Identify Beat: selection (or up to the cursor) is" => "Определить долю: в выделении (или до курсора)",
        "If the preset was made in another session, this may be a different sound. Cancel leaves it empty." => {
            "Если пресет создан в другой сессии, это может быть другой звук. При отмене пресет останется без звука."
        }
        "Import Audio…" => "Импорт аудио…",
        "Import cancelled" => "Импорт отменён",
        "In folder {}" => "В папке {}",
        "In folder {}, inside {}" => "В папке {}, внутри {}",
        "In the quick menu, hold {selected} while choosing a plugin to insert it on the selected tracks, {all} on all tracks" => {
            "В быстром меню при выборе плагина удерживайте {selected} для вставки на выбранные дорожки, {all} для вставки на все"
        }
        "In the quick menu, hold {selected} while choosing an effect to insert it on the selected tracks, {all} on all tracks. An instrument goes on this track only, as its instrument" => {
            "В быстром меню при выборе эффекта удерживайте {selected} для вставки на выбранные дорожки, {all} для вставки на все. Инструмент ставится только на эту дорожку, в качестве её инструмента"
        }
        "In tune" => "Настроено",
        "In {}-{}" => "Вход {}-{}",
        "Insert" => "Вставить",
        "Insert Space" => "Вставить пустое место",
        "Insert bypass: {} bypassed, {} active" => "Обход вставок: обойдено {}, активно {}",
        "Insert on {track}" => "Вставить на дорожку {track}",
        "Insert slots" => "Слоты вставок",
        "Insert {letter}" => "Вставка {letter}",
        "Insert {letter}: {plugin}" => "Вставка {letter}: {plugin}",
        "Insert {slot} is no longer empty: a pick goes on the selected track" => {
            "Вставка {slot} уже занята: выбранный плагин пойдёт на выбранную дорожку"
        }
        "Insert {slot} is no longer empty: pick another slot" => "Вставка {slot} уже занята: выберите другой слот",
        "Inserted {plugin} on 1 track" => "Плагин {plugin} вставлен на 1 дорожку",
        "Inserted {plugin} on {n} tracks" => "Плагин {plugin} вставлен, дорожек: {n}",
        "Inside the AAF file" => "Внутри файла AAF",
        "Inverted mute on 1 clip" => "Заглушение инвертировано у 1 клипа",
        "Inverted mute on {count} clips" => "Заглушение инвертировано, клипов: {count}",
        "Its place in the session couldn't be autosaved: fix that before you quit SoundCraft, or the take can't be recovered." => {
            "Не удалось автосохранить его место в сессии: исправьте это до выхода из SoundCraft, иначе дубль нельзя будет восстановить."
        }
        "Its session file may have changed since, so save this recovery as a new session." => {
            "Файл его сессии мог с тех пор измениться, поэтому сохраните это восстановление как новую сессию."
        }
        "Its session file was saved after this autosave and may hold newer work. Recovering opens this older copy as a new session: save it under another name to keep both." => {
            "Файл его сессии сохранён позже этого автосохранения и может содержать более новые изменения. Восстановление откроет эту более старую копию как новую сессию: сохраните её под другим именем, чтобы остались обе версии."
        }
        "Join Notes" => "Объединить ноты",
        "Keep It Off" => "Оставить выключенным",
        "Keep the chosen color marked while the selection changes" => "Сохранять отметку на выбранном цвете при смене выделения",
        "Keep the selected file available. Matching missing references will share this link." => {
            "Выбранный файл должен оставаться доступным. Совпадающие отсутствующие ссылки будут вести на него же."
        }
        "Keep this window" => "Оставить это окно открытым",
        "Keeps the hit nearest each line of this note value, by the session's tempo" => {
            "Оставляет удар, ближайший к каждой линии сетки с этой длительностью, по темпу сессии"
        }
        "Keeps the low end from working the compressor" => "Не даёт низким частотам вызывать срабатывание компрессора",
        "Keyboard: {note}" => "Клавиатура: {note}",
        "Keyboard: {note}; written: {notes}" => "Клавиатура: {note}; записано: {notes}",
        "LFE low-pass" => "Фильтр нижних частот LFE",
        "Latency" => "Задержка",
        "Latest usable version {n}" => "Последняя пригодная версия: {n}",
        "Left out: {tracks}" => "Пропущено: {tracks}",
        "Length %" => "Длина %",
        "Length (ticks)" => "Длина (тики)",
        "Length: {value}" => "Длина: {value}",
        "Level of the clip under the pointer" => "Уровень клипа под указателем",
        "Link" => "Связать",
        "Link to the file instead of copying it" => "Ссылаться на файл, а не копировать его",
        "Link {name}" => "Связать {name}",
        "Linked Media" => "Связанные медиафайлы",
        "Linked Media ({n} offline)" => "Связанные медиафайлы (недоступно: {n})",
        "Linked {name}" => "Связано: {name}",
        "List view" => "Вид списком",
        "Listen to the chosen file without importing it" => "Прослушать выбранный файл без импорта",
        "Listening to “{name}”: the default audio input did not open." => "Сигнал берётся с «{name}»: аудиовход по умолчанию не открылся.",
        "Listening to “{name}”: “{chosen}” is not connected." => "Сигнал берётся с «{name}»: устройство «{chosen}» не подключено.",
        "Load Impulse Response…" => "Загрузить импульсный отклик…",
        "Load It Anyway" => "Всё равно загрузить",
        "Loaded preset {name}" => "Загружен пресет {name}",
        "Loaded preset {name}, also on linked tracks: {n}" => "Загружен пресет {name}, а также на связанные дорожки: {n}",
        "Loading plugins: {done} of {total}" => "Загрузка плагинов: {done} из {total}",
        "Loading plugins: {done} of {total} | {status}" => "Загрузка плагинов: {done} из {total} | {status}",
        "Look" => "Оформление",
        "Look: {}" => "Оформление: {}",
        "Loop" => "Цикл",
        "Loop record cancelled: every take of the pass was discarded" => "Циклическая запись отменена: все дубли прохода отброшены",
        "Loop take discarded: recording stopped before the loop start" => "Дубль цикла отброшен: запись остановлена до начала цикла",
        "Loop take discarded: recording stopped before the middle of the first pass" => {
            "Дубль цикла отброшен: запись остановлена до середины первого прохода"
        }
        "Loop take not placed" => "Дубль цикла не размещён",
        "Loop take not placed: its recorded file could not be read" => "Дубль цикла не размещён: не удалось прочитать его записанный файл",
        "Loop-recorded {} take(s) and {} MIDI clip(s)" => "Записано в цикле дублей: {}, MIDI-клипов: {}",
        "Loopback profile selected for this computer. Record offset is unchanged." => {
            "Для этого компьютера выбран профиль петли. «Смещение записи» не изменено."
        }
        "Low contrast with {}: {} to 1, needs {} to 1" => "Низкий контраст с цветом «{}»: {} к 1, нужно {} к 1",
        "Low cut" => "Обрезка низа",
        "Low-passes what surround panners send to the LFE" => "Срезает верхние частоты в сигнале, который панорамы окружения посылают в LFE",
        "MIDI Editor: {clip}" => "MIDI-редактор: {clip}",
        "MIDI Editor: {clip}, also showing: {names}" => "MIDI-редактор: {clip}, также показаны: {names}",
        "MIDI Editor: {clip}, no other tracks shown" => "MIDI-редактор: {clip}, другие дорожки не показаны",
        "MIDI Input Filter changed. Reopen it to edit the current settings." => {
            "Фильтр MIDI-входа изменён. Откройте его снова, чтобы изменить текущие настройки."
        }
        "MIDI Keyboard keys" => "Клавиши MIDI-клавиатуры",
        "MIDI Keyboard window" => "Окно MIDI-клавиатуры",
        "MIDI input for {}" => "MIDI-вход для {}",
        "MIDI output" => "MIDI-выход",
        "MIDI output for {}" => "MIDI-выход для {}",
        "MIDI output: {output}" => "MIDI-выход: {output}",
        "Macro Button" => "Кнопка макроса",
        "Macro buttons can't be given anything to run yet" => "Кнопкам макросов пока нельзя назначить никакое действие",
        "Make an output path for the headphones first, in Setup > I/O" => "Сначала создайте выходной путь для наушников в Настройка > Входы/выходы",
        "Make new recordings in this folder instead of the session's. While it isn't connected, Record says so and doesn't start." => {
            "Делать новые записи в этой папке вместо папки сессии. Пока она не подключена, команда «Запись» сообщает об этом и запись не начинается."
        }
        "Make this the main time scale" => "Сделать основной шкалой времени",
        "Makers" => "Производители",
        "Matching groups: {n}" => "Подходящих групп: {n}",
        "Matching tracks: {n}" => "Подходящих дорожек: {n}",
        "Measure loopback latency" => "Измерить задержку петли",
        "Measures a cable round trip. Saving a profile keeps it on this computer and leaves Record offset unchanged." => {
            "Измеряет задержку прохода сигнала по кабелю туда и обратно. Сохранение профиля оставляет его на этом компьютере и не меняет «Смещение записи»."
        }
        "Measuring three returns…" => "Измерение трёх возвратов…",
        "Memory for files played from disk" => "Память для файлов, воспроизводимых с диска",
        "Merged into stereo without the plug-ins, which stay on the mono tracks" => "Объединено в стерео без плагинов: они остаются на монодорожках",
        "Merged into stereo without the plug-ins. Not kept: {settings}" => "Объединено в стерео без плагинов. Не сохранено: {settings}",
        "Merged into stereo. Not kept: {settings}" => "Объединено в стерео. Не сохранено: {settings}",
        "More outputs" => "Дополнительные выходы",
        "Move right by" => "Сдвинуть вправо на",
        "Move to Insertion Point" => "Переместить в точку вставки",
        "Moved 1 clip" => "Перемещён 1 клип",
        "Moved the send to {place}" => "Посыл перемещён, место: {place}",
        "Moved {name} to {place}" => "Перемещено: {name}, место: {place}",
        "Moved {n} clips" => "Перемещено клипов: {n}",
        "Moves recorded takes by this many samples: positive places them later, negative earlier." => {
            "Сдвигает записанные дубли на это число сэмплов: положительное значение ставит их позже, отрицательное раньше."
        }
        "Moves the notes toward the grid" => "Сдвигает ноты к сетке",
        "MusicXML saved to {path}" => "MusicXML сохранён в {path}",
        "NEW" => "НОВЫЙ",
        "Name for {key}" => "Имя для {key}",
        "Name preview" => "Предпросмотр имён",
        "Name {key}…" => "Назвать {key}…",
        "Names must be unique and contain 1–64 Unicode scalars. Apply creates one Undo step." => {
            "Имена должны быть уникальными и содержать от 1 до 64 символов Юникода. «Применить» создаёт один шаг отмены."
        }
        "New" => "Новый",
        "New Group… ({})" => "Новая группа… ({})",
        "New Output" => "Новый выход",
        "New Track…" => "Новая дорожка…",
        "New name" => "Новое имя",
        "New pattern: {pattern}" => "Новый паттерн: {pattern}",
        "New {count}" => "Новые: {count}",
        "Next page" => "Следующая страница",
        "Next steps" => "Следующие шаги",
        "No Aux Input or Routing Folder track on a bus or no input that can take this track without a loop" => {
            "Нет дорожки входа Aux или папки маршрутизации со входом с шины или без входа, которая может принять эту дорожку без петли"
        }
        "No MIDI input device found. Plug one in: it shows up here by itself." => {
            "MIDI-устройства ввода не найдены. Подключите устройство: оно появится здесь само."
        }
        "No MIDI output" => "Нет MIDI-выхода",
        "No MIDI output port found" => "Порт MIDI-выхода не найден",
        "No amp file: the track passes unchanged" => "Нет файла усилителя: сигнал дорожки проходит без изменений",
        "No audio input" => "Нет аудиовхода",
        "No audio output: the note is not heard" => "Нет аудиовыхода: нота не слышна",
        "No clip there: the main playlist stays as it is" => "Там нет клипа: основной плейлист остаётся без изменений",
        "No file chooser here: load a preset with the mix.load_plugin_preset command" => {
            "Здесь нет выбора файлов: загрузите пресет командой mix.load_plugin_preset"
        }
        "No file chooser here: load a response with the mix.impulse_load command" => {
            "Здесь нет окна выбора файлов: загрузите отклик командой mix.impulse_load"
        }
        "No file here has that in its name." => "Здесь нет файлов с этим текстом в имени.",
        "No groups match" => "Нет подходящих групп",
        "No impulse response: the track passes unchanged" => "Нет импульсного отклика: сигнал дорожки проходит без изменений",
        "No markers in view." => "В видимой области нет маркеров.",
        "No markers on this track." => "На этой дорожке нет маркеров.",
        "No object tracks. Object routing isn't available yet." => "Нет объектных дорожек. Объектная маршрутизация пока недоступна.",
        "No room for another note before the clip's end" => "До конца клипа нет места для ещё одной ноты",
        "No slot picked: inserts on {track}'s first free slot" => "Слот не выбран: вставка пойдёт в первый свободный слот дорожки {track}",
        "No slot picked: select a track, or click an empty insert slot" => "Слот не выбран: выберите дорожку или щёлкните пустой слот вставки",
        "No sound on {outputs}. See Setup › Playback Engine." => "Нет звука: {outputs}. См. Настройка › Система воспроизведения.",
        "No sound: no audio output is open." => "Нет звука: аудиовыход не открыт.",
        "No sound: the audio output “{name}” is not running." => "Нет звука: аудиовыход «{name}» не работает.",
        "No template: a blank session at the sample rate chosen." => "Без шаблона: пустая сессия с выбранной частотой дискретизации.",
        "No track has an unused playlist." => "Ни на одной дорожке нет неиспользуемых плейлистов.",
        "No track matches." => "Подходящих дорожек нет.",
        "No tracks are selected." => "Дорожки не выбраны.",
        "No tracks match" => "Нет подходящих дорожек",
        "No tracks, at the sample rate chosen below" => "Без дорожек, с частотой дискретизации, выбранной ниже",
        "None (blank session)" => "Нет (пустая сессия)",
        "None yet" => "Пока нет",
        "Not a value for this parameter" => "Недопустимое значение для этого параметра",
        "Not applied: {}" => "Не применено: {}",
        "Not carried over, or only approximately:" => "Не перенесено или перенесено лишь приблизительно:",
        "Not connected: {folder}" => "Не подключено: {folder}",
        "Not rendered, because a plugin picked before it didn't go in: {why}" => {
            "Просчёт не выполнен, потому что выбранный перед этим плагин не был добавлен: {why}"
        }
        "Not rendered: the tracks it was for were deleted meanwhile" => {
            "Просчёт не выполнен: дорожки, для которых он предназначался, тем временем удалены"
        }
        "Not seeing your plugin? Scan for new ones." => "Не видите свой плагин? Просканируйте новые.",
        "Note Properties" => "Свойства ноты",
        "Note added: {note}" => "Добавлена нота: {note}",
        "Note color" => "Цвет нот",
        "Note color: {value}" => "Цвет нот: {value}",
        "Notes deleted: {n}" => "Удалено нот: {n}",
        "Notes moved: {n}. {note}" => "Перемещено нот: {n}. {note}",
        "Notes selected: {n}" => "Выбрано нот: {n}",
        "Notes, {editor}" => "Ноты, {editor}",
        "Nothing could be placed in the session" => "В сессии ничего не удалось разместить",
        "Nothing is selected: changes every tempo of the session." => "Ничего не выделено: меняются все темпы сессии.",
        "Nothing to show with this search and these switches." => "При таком поиске и таких переключателях показывать нечего.",
        "Nothing was changed: {plugin} may have newer settings, and they would be lost. Choose Ask Again in its window first." => {
            "Ничего не изменено: у плагина {plugin} могут быть более новые настройки, и они бы потерялись. Сначала выберите «Спросить снова» в его окне."
        }
        "Offset in samples: {track}" => "Смещение в сэмплах: {track}",
        "On {}" => "Под управлением {}",
        "Only a mono track's send has a left/right pan: a wider track's channels keep their places." => {
            "Панорама влево-вправо есть только у посыла монодорожки: каналы более широкой дорожки остаются на своих местах."
        }
        "Only the standard folders" => "Только стандартные папки",
        "Open version {n} · {age}" => "Открыть версию {n} · {age}",
        "Open {name}" => "Открыть {name}",
        "Opening" => "Открывается",
        "Opening the session was cancelled" => "Открытие сессии отменено",
        "Opening {name}" => "Открывается {name}",
        "Output level by input level" => "Уровень на выходе в зависимости от уровня на входе",
        "Output path name: {name}" => "Имя пути выхода: {name}",
        "Output {n}" => "Выход {n}",
        "Output {} on {} ({}) → input {} on {} ({}) · {} Hz" => "Выход {} на {} ({}) → вход {} на {} ({}) · {} Гц",
        "Output {} to input {} · {} samples ({:.2} ms) · spread {} samples · weakest signal match {:.0}%" => {
            "Выход {} на вход {} · сэмплов: {} ({:.2} мс) · разброс в сэмплах: {} · худшее совпадение сигнала {:.0}%"
        }
        "Output: {output}" => "Выход: {output}",
        "Outputs {a}–{b}" => "Выходы {a}-{b}",
        "Part of a name, or several with commas between. Esc shows every strip." => {
            "Часть имени или несколько частей через запятую. Esc показывает все линейки."
        }
        "Paste Here" => "Вставить сюда",
        "Pattern name" => "Имя паттерна",
        "Patterns on {track}" => "Паттерны на дорожке {track}",
        "Peak: {level}" => "Пик: {level}",
        "Pencil: add · drag: move/select · drag an end: resize · arrows: move · Delete: remove" => {
            "Карандаш: добавить · перетаскивание: переместить/выбрать · за край: изменить длину · стрелки: переместить · Delete: удалить"
        }
        "Piano keys, {key}: press a key, or use Up, Down and Enter, to hear it" => {
            "Клавиши фортепиано, {key}: нажмите клавишу или используйте Up, Down и Enter, чтобы услышать её"
        }
        "Piano roll" => "Пианоролл",
        "Plain row" => "Обычная строка",
        "Planned output files" => "Планируемые выходные файлы",
        "Play a file as soon as it is chosen" => "Воспроизводить файл сразу после выбора",
        "Play from this folder when several hold the same recording." => "Воспроизводить из этой папки, если одна и та же запись есть в нескольких.",
        "Play one note" => "Сыграйте одну ноту",
        "Playhead at bar {bar}, beat {beat} of the clip" => "Курсор воспроизведения: такт {bar}, доля {beat} клипа",
        "Playing" => "Воспроизводится",
        "Plugin Browser…" => "Браузер плагинов…",
        "Plugin Manager…" => "Диспетчер плагинов…",
        "Plugin settings are kept for this run only." => "Настройки плагинов сохраняются только до закрытия программы.",
        "Post-fader" => "После фейдера",
        "Prefer" => "Предпочитать",
        "Prefer {folder}" => "Предпочитать {folder}",
        "Presets" => "Пресеты",
        "Presets for instruments aren't supported yet." => "Пресеты для инструментов пока не поддерживаются.",
        "Press ★ to keep a folder here." => "Нажмите ★, чтобы сохранить папку здесь.",
        "Preview" => "Прослушать",
        "Preview Batch Track Rename" => "Предпросмотр пакетного переименования дорожек",
        "Preview Track Bounce" => "Предпросмотр сведения дорожек",
        "Preview ended" => "Прослушивание завершено",
        "Preview failed: {error}" => "Ошибка прослушивания: {error}",
        "Preview of {}" => "Предпросмотр: {}",
        "Preview position" => "Позиция прослушивания",
        "Preview rows not shown ({count}): {names}." => "Не показаны строки предпросмотра ({count}): {names}.",
        "Preview stopped" => "Прослушивание остановлено",
        "Previewing {name}" => "Прослушивание {name}",
        "Previous page" => "Предыдущая страница",
        "Previous steps" => "Предыдущие шаги",
        "Proposed name" => "Новое имя",
        "Publishing {name}" => "Сохранение готового файла {name}",
        "Put MIDI notes on the grid as they are recorded" => "Ставить MIDI-ноты по сетке во время записи",
        "Quantize MIDI as it is recorded" => "Квантизировать MIDI во время записи",
        "Quantize left 1 note in place: its grid line is outside the clip." => {
            "Квантизация оставила на месте 1 ноту: её линия сетки находится за пределами клипа."
        }
        "Quantize left {n} notes in place: their grid lines are outside the clip." => {
            "Квантизация оставила на месте нот: {n}. Их линии сетки находятся за пределами клипа."
        }
        "Raised panel" => "Приподнятая панель",
        "Ramp Down" => "Спад",
        "Ramp Up" => "Нарастание",
        "Randomize" => "Рандомизировать",
        "Randomize every row" => "Рандомизировать все строки",
        "Randomize {row}" => "Рандомизировать строку {row}",
        "Read every plugin file again" => "Заново прочитать все файлы плагинов",
        "Read only plugin files that are new or changed" => "Читать только новые или изменённые файлы плагинов",
        "Reading the folder…" => "Чтение папки…",
        "Reading the session" => "Чтение сессии",
        "Reading the templates folder…" => "Чтение папки шаблонов…",
        "Ready to bounce {} track(s)" => "Готово к сведению дорожек: {}",
        "Recent" => "Недавние",
        "Record Safe" => "Защита от записи",
        "Record into {folder}" => "Записывать в {folder}",
        "Record offset" => "Смещение записи",
        "Record on a New Track" => "Записать на новую дорожку",
        "Record take cancelled: nothing was kept" => "Запись дубля отменена: ничего не сохранено",
        "Recording from “{name}”: “{chosen}” is not connected." => "Запись с «{name}»: устройство «{chosen}» не подключено.",
        "Recording stopped: {cause}." => "Запись остановлена: {cause}.",
        "Recording stopped: {cause}. Nothing was recorded yet. {then}" => "Запись остановлена: {cause}. Ничего ещё не записано. {then}",
        "Recording stopped: {what}. Nothing was recorded yet. {then}" => "Запись остановлена: {what}. Ничего ещё не записано. {then}",
        "Recording: {what} {then}" => "Запись: {what} {then}",
        "Recovered as a copy. Use Save As to keep it." => "Восстановлено как копия. Чтобы сохранить её, выберите «Сохранить как».",
        "Recovery will open a copy to protect the original." => "Восстановление откроет копию, чтобы защитить оригинал.",
        "Reference A" => "Эталон ля",
        "Refresh Preview" => "Обновить предпросмотр",
        "Release Velocity" => "Велосити отпускания",
        "Relink Audio…" => "Пересвязать аудио…",
        "Remove {folder}" => "Удалить {folder}",
        "Remove {outputs}: {device}" => "Удалить {outputs}: {device}",
        "Remove {path}" => "Удалить {path}",
        "Rename" => "Переименовать",
        "Renamed to {name}" => "Переименовано в {name}",
        "Render Clip Effects" => "Просчитать эффекты клипа",
        "Render Pan" => "Просчитать панораму",
        "Render Volume" => "Просчитать громкость",
        "Render range: {} to {} samples" => "Диапазон просчёта: от {} до {} сэмплов",
        "Rendered without {plugins}, switched off after a crash." => "Просчитано без плагинов, отключённых после сбоя: {plugins}.",
        "Repeat to the clip's end" => "Повторить до конца клипа",
        "Replace Insert {} for {}" => "Заменить вставку {} для {}",
        "Replace overwrites those changes. Save As keeps both versions." => {
            "«Заменить» перезапишет эти изменения. «Сохранить как» оставит обе версии."
        }
        "Replacing an existing AAF is not available on Windows yet. Choose a new file name." => {
            "Замена существующего AAF в Windows пока недоступна. Выберите новое имя файла."
        }
        "Rescan all" => "Сканировать все заново",
        "Reset All" => "Сбросить всё",
        "Reset all" => "Сбросить всё",
        "Reset section" => "Сбросить раздел",
        "Response Folder…" => "Папка откликов…",
        "Restore missing or invalid audio before copying (missing: {}, invalid: {})." => {
            "Восстановите отсутствующее или некорректное аудио перед копированием (отсутствует: {}, некорректно: {})."
        }
        "Restore the default output paths of the current device" => "Восстановить пути выхода по умолчанию для текущего устройства",
        "Retrospective Record: the tracks' inputs took none of what was played" => {
            "Ретроспективная запись: входы дорожек не приняли ничего из сыгранного"
        }
        "Retrospective Record: the tracks' inputs took none of what was played; some of what was played was lost" => {
            "Ретроспективная запись: входы дорожек не приняли ничего из сыгранного; часть сыгранного потеряна"
        }
        "Retrospective Record: {n} clip(s)" => "Ретроспективная запись: клипов: {n}",
        "Retrospective Record: {n} clip(s); some of what was played was lost" => "Ретроспективная запись: клипов: {n}; часть сыгранного потеряна",
        "Reverse the selected notes (or the whole clip). Polyphonic aftertouch moves with its note. The sustain pedal and other controllers stay where they are." => {
            "Расположить выбранные ноты (или весь клип) в обратном порядке. Полифонический афтертач перемещается вместе со своей нотой. Педаль сустейна и другие контроллеры остаются на местах."
        }
        "Right-click or press Shift+F10 for playback options" => {
            "Щёлкните правой кнопкой или нажмите Shift+F10, чтобы открыть параметры воспроизведения"
        }
        "Right-click or press Shift+F10 for the settings" => "Настройки: щелчок правой кнопкой или Shift+F10",
        "Ruler" => "Линейка",
        "S, Solo: Clear All Solos" => "S, соло: снять все соло",
        "Same as Preferences ({skin})" => "Как в настройках ({skin})",
        "Save current" => "Сохранить текущие",
        "Save local profile" => "Сохранить локальный профиль",
        "Save preset" => "Сохранить пресет",
        "Save the session, then record again." => "Сохраните сессию, затем запишите снова.",
        "Saved with missing audio. Recovery files are still in {folder}." => {
            "Сохранено без части аудио. Файлы восстановления по-прежнему в папке {folder}."
        }
        "Saved with missing audio. Recovery may appear again. Check {folder}." => {
            "Сохранено без части аудио. Восстановление может быть предложено снова. Проверьте папку {folder}."
        }
        "Scale" => "Лад",
        "Scale root" => "Основной тон лада",
        "Scan Media Folders" => "Сканировать медиапапки",
        "Scan finished: {count} new or changed plugins found, {failed} files couldn't be loaded" => {
            "Сканирование завершено. Найдено новых или изменённых плагинов: {count}, не удалось загрузить файлов: {failed}"
        }
        "Scan finished: {count} plugins, {failed} files couldn't be loaded" => {
            "Сканирование завершено. Плагинов: {count}, не удалось загрузить файлов: {failed}"
        }
        "Scan for new" => "Сканировать новые",
        "Scan for new plugins" => "Сканировать новые плагины",
        "Scanned" => "Просканирован",
        "Scanning Media Folders…" => "Сканирование медиапапок…",
        "Scanning isn't available while automation is limited to its own folders." => {
            "Сканирование недоступно, пока автоматизация ограничена своими папками."
        }
        "Scanning plugins…" => "Сканирование плагинов…",
        "Scroll the timeline" => "Прокрутка таймлайна",
        "Scroll the tracks" => "Прокрутка дорожек",
        "Search installed plugins" => "Поиск среди установленных плагинов",
        "Search name, maker or category" => "Поиск по названию, производителю или категории",
        "Search outputs and buses…" => "Искать выходы и шины…",
        "Search plugins and presets" => "Поиск плагинов и пресетов",
        "Search this folder" => "Поиск в этой папке",
        "Select" => "Выбор",
        "Select Notes in Range" => "Выбрать ноты в диапазоне",
        "Select a plugin to see its details and presets." => "Выберите плагин, чтобы увидеть сведения о нём и пресеты.",
        "Select a track first" => "Сначала выберите дорожку",
        "Select notes to change their velocity" => "Выберите ноты, чтобы изменить их велосити",
        "Selected tracks only" => "Только выбранные дорожки",
        "Selected tracks: {}" => "Выбранных дорожек: {}",
        "Selected {name}" => "Выбрано: {name}",
        "Selecting a track keeps this clip here" => "При выборе дорожки здесь остаётся этот клип",
        "Selecting a track shows its clip here" => "При выборе дорожки здесь показывается её клип",
        "Send three test pulses at −30 dBFS" => "Подать три тестовых импульса на уровне −30 dBFS",
        "Send {letter}" => "Посыл {letter}",
        "Send {letter}: {bus}" => "Посыл {letter}: {bus}",
        "Separate WAV files" => "Отдельные файлы WAV",
        "Session changed. Reopen Batch Rename to review the current tracks." => {
            "Сессия изменилась. Откройте «Пакетное переименование дорожек» снова, чтобы проверить текущие дорожки."
        }
        "Session key: none" => "Тональность сессии: нет",
        "Session key: {key}" => "Тональность сессии: {key}",
        "Set the input of 1 track" => "Вход задан для 1 дорожки",
        "Set the input of {n} tracks" => "Вход задан, дорожек: {n}",
        "Set the output of 1 track" => "Выход задан для 1 дорожки",
        "Set the output of {n} tracks" => "Выход задан, дорожек: {n}",
        "Settings" => "Настройки",
        "Shape" => "Форма",
        "Sharp" => "Выше",
        "Shift-click for Half-Speed Playback when stopped" => "Shift-щелчок при остановке включает «Воспроизведение вполскорости»",
        "Show All Tracks" => "Показать все дорожки",
        "Show Note Names" => "Показывать названия нот",
        "Show Notes in MIDI Editor: {name}" => "Показать ноты в MIDI-редакторе: {name}",
        "Show Only Tracks in Group" => "Показать только дорожки группы",
        "Show frame time in the status bar" => "Показывать время кадра в строке состояния",
        "Show only this strip, the tracks that go into it and the master" => "Показать только эту линейку, идущие в неё дорожки и мастер",
        "Show or hide rulers" => "Показать или скрыть линейки",
        "Show the other strips again (Esc)" => "Снова показать остальные линейки (Esc)",
        "Show the picture in its own window, e.g. full screen on a second monitor" => {
            "Показать изображение в отдельном окне, например во весь экран на втором мониторе"
        }
        "Show the whole clip" => "Показать весь клип",
        "Show {name}" => "Показать {name}",
        "Side-chain low cut" => "Обрезка низа в сайдчейне",
        "Skin: {skin}" => "Обложка: {skin}",
        "Skipped {file}" => "Пропущено: {file}",
        "Skipped {file}, and {n} more" => "Пропущено: {file} и ещё {n}",
        "Solo Mode: SIP" => "Режим соло: SIP",
        "Solo Mode: {mode} (to {path})" => "Режим соло: {mode} (на {path})",
        "Solo Mode: {mode} (to {path}), solos cleared" => "Режим соло: {mode} (на {path}), соло сняты",
        "Solo Mode: {mode} ({path} unavailable: solos aren't heard)" => "Режим соло: {mode} (путь {path} недоступен: соло не слышны)",
        "Solo Mode: {mode} ({path} unavailable: solos aren't heard), solos cleared" => {
            "Режим соло: {mode} (путь {path} недоступен: соло не слышны), соло сняты"
        }
        "Some crossfades were not created: neither clip has audio past the boundary" => {
            "Часть перекрёстных затуханий не создана: ни у одного из клипов нет аудио за границей"
        }
        "SoundCraft can stop responding again. Your work is copied for recovery if it does." => {
            "SoundCraft может снова перестать отвечать. На этот случай копия вашей работы сохраняется для восстановления."
        }
        "SoundCraft can't follow another device's time code yet" => "SoundCraft пока не может следовать таймкоду другого устройства",
        "SoundCraft closed unexpectedly while closing the window of “{plugin}” ({format})." => {
            "SoundCraft неожиданно закрылся при закрытии окна плагина «{plugin}» ({format})."
        }
        "SoundCraft closed unexpectedly while loading “{plugin}” ({format})." => {
            "SoundCraft неожиданно закрылся при загрузке плагина «{plugin}» ({format})."
        }
        "SoundCraft closed unexpectedly while opening the window of “{plugin}” ({format})." => {
            "SoundCraft неожиданно закрылся при открытии окна плагина «{plugin}» ({format})."
        }
        "SoundCraft closed unexpectedly while reading the settings of “{plugin}” ({format})." => {
            "SoundCraft неожиданно закрылся при чтении настроек плагина «{plugin}» ({format})."
        }
        "SoundCraft closed unexpectedly while restoring the settings of “{plugin}” ({format})." => {
            "SoundCraft неожиданно закрылся при восстановлении настроек плагина «{plugin}» ({format})."
        }
        "SoundCraft closed unexpectedly while starting “{plugin}” ({format})." => {
            "SoundCraft неожиданно закрылся при запуске плагина «{plugin}» ({format})."
        }
        "SoundCraft closed unexpectedly while “{plugin}” ({format}) was working in the background." => {
            "SoundCraft неожиданно закрылся, пока плагин «{plugin}» ({format}) работал в фоне."
        }
        "SoundCraft reopened the device. The input opens again when you record or monitor." => {
            "SoundCraft заново открыл устройство. Вход снова откроется при записи или мониторинге."
        }
        "SoundCraft won't ask that plugin again until you choose Ask Again in its window." => {
            "SoundCraft не будет снова опрашивать этот плагин, пока вы не выберете «Спросить снова» в его окне."
        }
        "Split Here" => "Разделить здесь",
        "Split into mono tracks without its plug-in, which stays on the original track" => {
            "Разделено на монодорожки без плагина: он остаётся на исходной дорожке"
        }
        "Split into mono tracks without the {n} plug-ins, which stay on the original track" => {
            "Разделено на монодорожки без плагинов (их {n}): они остаются на исходной дорожке"
        }
        "Split on Grid" => "Разделить по сетке",
        "Spread evenly" => "Распределить равномерно",
        "Start Range Here" => "Начать диапазон здесь",
        "Start from" => "Основа",
        "Start the file over at its end" => "Начинать файл заново, когда он закончится",
        "Steps" => "Шаги",
        "Steps in the row" => "Шагов в строке",
        "Steps the row plays before it starts over" => "Сколько шагов строка проигрывает до начала заново",
        "Steps {from}–{to} of {steps}" => "Шаги {from}-{to} из {steps}",
        "Stop Preview" => "Остановить прослушивание",
        "Stop Waiting for the Plugin" => "Прекратить ожидание плагина",
        "Stop playback to listen to a file." => "Остановите воспроизведение, чтобы прослушать файл.",
        "Stop repeating; the notes stay" => "Отключить повтор; ноты останутся",
        "Stopped before the punch-in point: nothing was recorded" => "Остановлено до точки входа панча: ничего не записано",
        "Strength" => "Сила",
        "Stretch ratio" => "Коэффициент растяжения",
        "Subdivision" => "Деление",
        "Surround pan back to front, {track}" => "Панорама окружения сзади вперёд, {track}",
        "Surround pan left to right, {track}" => "Панорама окружения слева направо, {track}",
        "Swing" => "Свинг",
        "System Exclusive (SysEx)" => "System Exclusive (SysEx)",
        "Taken back before it was done: the plugin is still being tried" => "Отменено до завершения: плагин всё ещё проверяется",
        "Template" => "Шаблон",
        "Templates you save with File › Save As Template are listed here." => {
            "Здесь перечислены шаблоны, сохранённые через «Файл › Сохранить как шаблон»."
        }
        "Test" => "Проверить",
        "Text" => "Текст",
        "The Erase tool does nothing on the neck: choose Select or Draw to write a fret" => {
            "Инструмент «Стирание» на грифе не действует: выберите «Выбор» или «Рисование», чтобы записать лад"
        }
        "The MIDI file's tempo and meter replaced the session's." => "Темп и размер из MIDI-файла заменили темп и размер сессии.",
        "The audio device skipped during this take: what comes after the skip may be out of time." => {
            "Во время записи этого дубля аудиоустройство допустило пропуск: всё, что идёт после него, может быть смещено по времени."
        }
        "The audio driver stopped reporting output timing. Compensated MIDI outputs use the last measured lead ({ms} ms)." => {
            "Аудиодрайвер перестал сообщать время вывода. Для компенсированных MIDI-выходов используется последнее измеренное опережение ({ms} мс)."
        }
        "The audio engine did not answer when the playback stopped: the last MIDI notes played may be missing" => {
            "Аудиоподсистема не ответила при остановке воспроизведения: последние сыгранные MIDI-ноты могли не сохраниться"
        }
        "The audio file of {name} on {track} is missing, so this was rendered without it." => {
            "Аудиофайл плагина {name} на дорожке {track} отсутствует, поэтому просчёт выполнен без него."
        }
        "The audio input did not open: use Reconnect audio device in Setup › Playback Engine to try it again." => {
            "Аудиовход не открылся: чтобы попробовать снова, выполните «Подключить аудиоустройство заново» в Настройка › Система воспроизведения."
        }
        "The automation of {plugins} stays as it is: switched off after a crash." => {
            "Автоматизация плагинов, отключённых после сбоя, не изменена: {plugins}."
        }
        "The demo session, at its own sample rate of {hz} Hz." => "Демонстрационная сессия с собственной частотой дискретизации {hz} Гц.",
        "The demo song, at its own sample rate" => "Демонстрационная песня с собственной частотой дискретизации",
        "The device was opened with {} samples, not {}." => "Устройство открыто с другим размером буфера (в сэмплах): {}, а не {}.",
        "The devices changed. Discard this reading and measure again." => "Устройства изменились. Отбросьте это показание и измерьте снова.",
        "The drop was cancelled: the clips changed while you dragged them." => "Перетаскивание отменено: клипы изменились, пока вы их тащили.",
        "The interface may be running at another rate or clock: check its rate and clock source, or choose another rate in Setup › Playback Engine." => {
            "Возможно, у интерфейса другая частота или другой источник синхронизации: проверьте их или выберите другую частоту в Настройка › Система воспроизведения."
        }
        "The interface may be running at another rate: set it to {rate}, or choose {to} in Setup › Playback Engine." => {
            "Возможно, интерфейс работает на другой частоте: установите на нём {rate} или выберите {to} в Настройка › Система воспроизведения."
        }
        "The keys of {command} are fixed: one shortcut cannot say which of its choices to run." => {
            "Клавиши команды «{command}» фиксированы: одно сочетание не может указать, какой из вариантов запускать."
        }
        "The latest settings of these plugins could not be read, so they are as last saved: {plugins}." => {
            "Не удалось считать последние настройки этих плагинов, поэтому они остались такими, как при последнем сохранении: {plugins}."
        }
        "The list scrolls when a track has more plugins than fit. Its size follows the insert sections shown in the View menu: ten rows in the Mix window for two sections or more, and a column for each in the Edit window." => {
            "Список прокручивается, если на дорожке больше плагинов, чем помещается. Его размер зависит от секций вставок, показанных через меню «Вид»: десять строк в окне микшера при двух и более секциях и по столбцу на каждую в окне редактирования."
        }
        "The memory limit applies until SoundCraft closes. It could not be saved." => {
            "Ограничение памяти действует до закрытия SoundCraft. Сохранить его не удалось."
        }
        "The new recording isn't saved yet. If you don't save, it will be lost." => {
            "Новая запись ещё не сохранена. Если не сохранить, она будет потеряна."
        }
        "The notes changed during the drag; nothing was erased" => "Ноты изменились во время перетаскивания; ничего не стёрто",
        "The plugin is in: {place}" => "Плагин находится здесь: {place}",
        "The question changed since Clear was chosen; read it again. Nothing was removed." => {
            "Вопрос изменился после выбора «Очистить»; прочитайте его ещё раз. Ничего не удалено."
        }
        "The record offset ({offset} samples) moved {count} take(s) outside the range being recorded: nothing was placed from them, and their files were kept: {files}" => {
            "Из-за смещения записи (в сэмплах: {offset}) дубли оказались вне записываемого диапазона (их {count}): из них ничего не размещено, а их файлы сохранены: {files}"
        }
        "The scan stopped early: {count} new or changed plugins found, {failed} files couldn't be loaded" => {
            "Сканирование остановлено досрочно. Найдено новых или изменённых плагинов: {count}, не удалось загрузить файлов: {failed}"
        }
        "The scan stopped early: {count} plugins, {failed} files couldn't be loaded" => {
            "Сканирование остановлено досрочно. Плагинов: {count}, не удалось загрузить файлов: {failed}"
        }
        "The search of the Media Folders stopped." => "Поиск по медиапапкам прервался.",
        "The selected clips have different ratios. They keep them unless you enter one." => {
            "У выбранных клипов разные коэффициенты. Они сохранятся, если не ввести новый."
        }
        "The selected clips take the color in the Edit window too" => "Выбранные клипы получают этот цвет и в окне редактирования",
        "The selected path is not valid Unicode." => "Выбранный путь не является допустимой строкой Юникода.",
        "The selected track changed: choose the instrument again" => "Выбранная дорожка сменилась: выберите инструмент заново",
        "The session changed while {name} ran, so nothing was done. Run it again." => {
            "Пока выполнялась операция «{name}», сессия изменилась, поэтому ничего не сделано. Запустите её ещё раз."
        }
        "The session plays the file from where it is. Moving or changing the file changes the session." => {
            "Сессия воспроизводит файл из его текущего расположения. Перемещение или изменение файла отразится на сессии."
        }
        "The session plays without {count} plugins that aren't installed or didn't load ({plugins})." => {
            "Сессия воспроизводится без плагинов, которые не установлены или не загрузились (их {count}: {plugins})."
        }
        "The session was saved and is still open." => "Сессия сохранена и всё ещё открыта.",
        "The session's folder" => "Папка сессии",
        "The session's grid is not a note value; the editor snaps to 1/16 notes" => {
            "Шаг сетки сессии не соответствует длительности ноты; редактор привязывает к нотам 1/16"
        }
        "The slot changed while the plugin was tried: choose the plugin again" => "Слот изменился, пока проверялся плагин: выберите плагин снова",
        "The template's tracks, routing and settings, with no clips, at the template's sample rate." => {
            "Дорожки, маршрутизация и настройки шаблона без клипов, с частотой дискретизации шаблона."
        }
        "The time taken away had tempo, meter, key or automation changes in it, and they went with it. Undo brings them back." => {
            "В удалённом отрезке были изменения темпа, размера, тональности или автоматизации, и они удалены вместе с ним. Отмена вернёт их."
        }
        "The track has no instrument to play the note" => "На дорожке нет инструмента, чтобы сыграть ноту",
        "The track is inactive, so the note is not heard" => "Дорожка неактивна, поэтому нота не слышна",
        "The tracks changed since Commit was chosen; nothing was committed." => {
            "Дорожки изменились после выбора «Зафиксировать»; ничего не зафиксировано."
        }
        "The tracks changed since Delete was chosen; nothing was deleted." => "Дорожки изменились после выбора «Удалить»; ничего не удалено.",
        "The unused playlists changed since the list opened; nothing was deleted." => {
            "Неиспользуемые плейлисты изменились с момента открытия списка; ничего не удалено."
        }
        "There is no audio output to play the file on." => "Нет аудиовыхода, на котором можно воспроизвести файл.",
        "There is no autosave folder to keep the unplaced recording in, so it won't be placed in the session. The audio stays where it was recorded." => {
            "Нет папки автосохранения для неразмещённой записи, поэтому она не будет помещена в сессию. Аудио остаётся там, где было записано."
        }
        "This file is kept online. Preview or import it to download it." => {
            "Этот файл хранится в сети. Чтобы загрузить его, прослушайте или импортируйте."
        }
        "This folder can't be read: {reason}" => "Не удаётся прочитать эту папку: {reason}",
        "This folder has no audio, MIDI or session files." => "В этой папке нет аудиофайлов, MIDI-файлов и сессий.",
        "This plugin's own presets aren't read yet." => "Собственные пресеты этого плагина пока не читаются.",
        "This preset is from an older version and doesn't say which sound it played." => {
            "Этот пресет из старой версии, и в нём не указано, какой звук он воспроизводил."
        }
        "This session has no MIDI or instrument tracks." => "В этой сессии нет MIDI-дорожек и инструментальных дорожек.",
        "This session is empty" => "Эта сессия пуста",
        "This track has no input to trim, but its saved trim of {db} dB still sets its level. Click to set it to 0 dB." => {
            "У этой дорожки нет входа для подстройки, но сохранённое значение {db} дБ всё ещё влияет на её уровень. Щёлкните, чтобы установить 0 дБ."
        }
        "This view is kept for this run only." => "Этот вид сохраняется только до закрытия программы.",
        "Thumbnail kept for {plugin}" => "Миниатюра сохранена для {plugin}",
        "Time Range" => "Временной диапазон",
        "Time locked" => "Время заблокировано",
        "Time scroll" => "Прокрутка по времени",
        "Too many notes at once: the note is not heard" => "Слишком много нот одновременно: нота не слышна",
        "Track Bounce in Progress" => "Выполняется сведение дорожек",
        "Track name or number" => "Имя или номер дорожки",
        "Track preset loaded with its sound" => "Пресет дорожки загружен вместе со звуком",
        "Track {}" => "Дорожка {}",
        "Transpose down a semitone" => "Транспонировать на полутон вниз",
        "Transpose down an octave" => "Транспонировать на октаву вниз",
        "Transpose up a semitone" => "Транспонировать на полутон вверх",
        "Transpose up an octave" => "Транспонировать на октаву вверх",
        "Trim Clip to Range" => "Обрезать клип по диапазону",
        "Trimmed 1 clip" => "Подрезан 1 клип",
        "Trimmed {n} clips" => "Подрезано клипов: {n}",
        "Trying a plugin before its first use: the command runs when that's done" => {
            "Плагин проверяется перед первым использованием: команда выполнится после проверки"
        }
        "Trying the plugin before its first use: it goes in when that's done" => {
            "Плагин проверяется перед первым использованием: он будет добавлен после проверки"
        }
        "Trying {name} before its first use" => "Проверка плагина {name} перед первым использованием",
        "Turn the selected notes (or the whole clip) upside down: the highest and lowest pitches swap" => {
            "Перевернуть выбранные ноты (или весь клип): самая высокая и самая низкая высоты меняются местами"
        }
        "Type {name}" => "Ввести: {name}",
        "Unavailable" => "Недоступно",
        "Unfrozen, because what they play changed: {}" => "Разморожено, потому что изменилось то, что они воспроизводят: {}",
        "Unfrozen, because {} may have changed in its own window or while you played it: {}" => {
            "Разморожено, потому что плагин {} мог измениться в своём окне или пока вы его играли: {}"
        }
        "Use “{name}” from this session?" => "Использовать «{name}» из этой сессии?",
        "Used by another track" => "Занят другой дорожкой",
        "VCA" => "VCA",
        "Value" => "Значение",
        "Velocity changed, notes: {n}. {note}" => "Изменена велосити, нот: {n}. {note}",
        "Velocity, {row}" => "Велосити, {row}",
        "Vertical zoom" => "Масштаб по вертикали",
        "Video and external plugin assets are not checked." => "Видео и внешние ресурсы плагинов не проверяются.",
        "Video tracks cannot be consolidated." => "Видеодорожки нельзя объединить.",
        "WAV" => "WAV",
        "Wait for the bounce to finish publishing: nothing was saved and the session stays open" => {
            "Дождитесь сохранения готового файла сведения: ничего не сохранено, сессия остаётся открытой"
        }
        "Waiting for the audio device" => "Ожидание аудиоустройства",
        "What you commit will be without it." => "Зафиксированный результат будет без него.",
        "What you commit will be without them." => "Зафиксированный результат будет без них.",
        "Where AFL and PFL solos are heard" => "Где прослушиваются соло AFL и PFL",
        "Which of these sounds from this session should it use?" => "Какие из этих звуков текущей сессии он должен использовать?",
        "Whole" => "Целая",
        "Without helper processes, a scan freezes the window until every plugin has loaded" => {
            "Без вспомогательных процессов окно при сканировании зависает, пока не загрузятся все плагины"
        }
        "Writing the finished file" => "Запись готового файла",
        "Wrote {fret}" => "Записано: {fret}",
        "Z (height), {track}" => "Z (высота), {track}",
        "`{item}` isn't available yet: {why}" => "Команда `{item}` пока недоступна: {why}",
        "a recorded file could not be read, so a take is missing or ends early" => {
            "не удалось прочитать записанный файл, поэтому дубль отсутствует или обрывается раньше"
        }
        "a take could not be written to disk and is kept in memory until the session is saved" => {
            "не удалось записать дубль на диск, он хранится в памяти до сохранения сессии"
        }
        "arrows: move · Enter: add a note after it · Page Up / Page Down: velocity · Delete: remove · {left} / {right} / Home / End: go to a note, Shift: select more · {all}: select all" => {
            "стрелки: переместить · Enter: добавить ноту после неё · Page Up / Page Down: велосити · Delete: удалить · {left} / {right} / Home / End: перейти к ноте, Shift: выбрать ещё · {all}: выбрать всё"
        }
        "automation mode" => "режим автоматизации",
        "bar {bar}" => "такт {bar}",
        "bars {first}–{last}" => "такты {first}-{last}",
        "click a fret, or use the arrows and Enter, to write it at the insertion point" => {
            "щёлкните по ладу или используйте стрелки и Enter, чтобы записать его в точку вставки"
        }
        "click or drag across notes: erase · Esc: cancel" => "щелчок или перетаскивание по нотам: стереть · Esc: отмена",
        "could not delete {files}" => "не удалось удалить {files}",
        "device not answering yet (silent clock)" => "устройство пока не отвечает (отсчёт без звука)",
        "drag to move · {alt}drag to copy" => "перетаскивание перемещает · {alt}перетаскивание копирует",
        "drag: move/select · drag an end: resize · arrows: move · Delete: remove" => {
            "перетаскивание: переместить/выбрать · за край: изменить длину · стрелки: переместить · Delete: удалить"
        }
        "frames" => "кадры",
        "inactive state" => "неактивное состояние",
        "level" => "уровень",
        "no audio output device" => "нет устройства аудиовыхода",
        "no factory default for this plugin" => "для этого плагина нет заводских значений",
        "no presets folder" => "нет папки пресетов",
        "not measured" => "не измерено",
        "not open" => "не открыт",
        "not used by this type" => "не используется этим типом",
        "on" => "вкл",
        "online" => "в сети",
        "output {} · input {}" => "выход {} · вход {}",
        "polarity" => "полярность",
        "recording a bus needs the desktop app" => "для записи шины нужно приложение для компьютера",
        "reset PREAMP trim" => "сбросить подстройку предусилителя",
        "saving a hosted plugin's settings as a preset isn't supported yet" => {
            "сохранение настроек стороннего плагина в пресет пока не поддерживается"
        }
        "send pan automation" => "автоматизация панорамы посылов",
        "sends" => "посылы",
        "solo" => "соло",
        "the autosave could not be updated, so the take may come back after a crash" => {
            "не удалось обновить автосохранение, поэтому после сбоя дубль может появиться снова"
        }
        "the plugin isn't on the track" => "этого плагина нет на дорожке",
        "the preset has no settings" => "в пресете нет настроек",
        "the replacement input “{name}” has too few channels for the track “{track}”: it needs {needed}" => {
            "у заменяющего входа «{name}» слишком мало каналов для дорожки «{track}»: требуется {needed}"
        }
        "timebase" => "база времени",
        "type a name for it first" => "сначала введите для него название",
        "unreadable" => "не читается",
        "user presets need the desktop app" => "для пользовательских пресетов нужно приложение для компьютера",
        "{:.1} ms ({} samples)" => "{:.1} мс (сэмплов: {})",
        "{command} isn't available yet: {why}" => "Команда «{command}» пока недоступна: {why}",
        "{command} needs a value that a shortcut cannot give it." => "Команде «{command}» нужно значение, которое нельзя передать сочетанием клавиш.",
        "{command} opens a window: give the keys to `{window}`, which opens it." => {
            "Команда «{command}» открывает окно: назначьте клавиши команде `{window}`, которая его открывает."
        }
        "{count} audio files are missing, so this was rendered without them: {names}." => {
            "Отсутствуют аудиофайлы (их {count}), поэтому просчёт выполнен без них: {names}."
        }
        "{count} channels" => "каналов: {count}",
        "{count} match" => "Совпадений: {count}",
        "{count} plugins could not be loaded, so the result is without them: {names}." => {
            "Не удалось загрузить плагины (их {count}), поэтому результат получен без них: {names}."
        }
        "{count} plugins didn't accept their saved settings and play with their defaults ({plugins})." => {
            "Плагины, не принявшие сохранённые настройки (их {count}: {plugins}), работают с настройками по умолчанию."
        }
        "{count} plugins put out invalid audio, so the rest was rendered without them: {names}." => {
            "Плагины выдали некорректное аудио (их {count}), поэтому остальное просчитано без них: {names}."
        }
        "{dest}, Send {which} level for {track}" => "{dest}, уровень посыла {which} для {track}",
        "{done} for this session only" => "{done}, только до закрытия программы",
        "{done} for this session only: {reason}" => "{done}, только до закрытия программы: {reason}",
        "{done} of {all} audio files" => "Аудиофайлов: {done} из {all}",
        "{done}, but the audio is silent: “{name}” delivered only exact zeros at {rate} Hz. Check the interface's rate and clock." => {
            "{done}, но в аудио тишина: с устройства «{name}» поступали только нулевые сэмплы на частоте {rate} Гц. Проверьте частоту и синхронизацию интерфейса."
        }
        "{done}, but {inputs} recorded only silence (every sample exactly zero). Check the cable or the interface." => {
            "{done}, но на {inputs} записана только тишина (все сэмплы в точности равны нулю). Проверьте кабель или интерфейс."
        }
        "{folder}, remove" => "{folder}, удалить",
        "{format} folder…" => "Папка {format}…",
        "{format} switched {state}" => "{format}: {state}",
        "{fret} · writes at {bar}|{beat}|{tick} · arrows: move · Enter: write" => {
            "{fret} · запись в {bar}|{beat}|{tick} · стрелки: переход · Enter: записать"
        }
        "{fret}, written" => "{fret}, записано",
        "{fret}, written near the insertion point" => "{fret}, записано рядом с точкой вставки",
        "{from} renamed to {to}" => "Пресет {from} переименован в {to}",
        "{group}, {n} plugins" => "{group}, плагинов: {n}",
        "{head}: {first} to {last}" => "{head}: от {first} до {last}",
        "{head}; only hardware inputs count up" => "{head}; по порядку назначаются только аппаратные входы",
        "{head}; {n} skipped: {why}" => "{head}; пропущено: {n}, причина: {why}",
        "{keys} cannot be a shortcut here." => "{keys} нельзя здесь использовать как сочетание клавиш.",
        "{key}+wheel: zoom · Alt+wheel: row height" => "{key}+колёсико: масштаб · Alt+колёсико: высота строк",
        "{label}, {count} plugins" => "{label}, плагинов: {count}",
        "{label}: show the clips on tracks in the Clip List" => "{label}: показывать клипы с дорожек в списке клипов",
        "{label}: show whole audio files in the Clip List" => "{label}: показывать целые аудиофайлы в списке клипов",
        "{label}; drag left/right to zoom" => "{label}; перетаскивайте влево или вправо, чтобы изменить масштаб",
        "{label}; drag up/down to zoom, Alt-click to reset" => {
            "{label}; перетаскивайте вверх или вниз, чтобы изменить масштаб, Alt-щелчок сбрасывает"
        }
        "{letter}, Send {which} for {track}" => "{letter}, посыл {which} для {track}",
        "{ms:.2} ms" => "{ms:.2} мс",
        "{names} and {count} more" => "{names} и ещё {count}",
        "{names} and {n} more" => "{names} и ещё {n}",
        "{name} (subset)" => "{name} (фрагмент)",
        "{name} (unavailable)" => "{name} (недоступно)",
        "{name} at {at}." => "{name}, позиция: {at}.",
        "{name} cancelled" => "Отменено: {name}",
        "{name} clip light" => "{name}: индикатор клиппинга",
        "{name} finished" => "Завершено: {name}",
        "{name} is switched off because SoundCraft closed unexpectedly while using it. Restart SoundCraft to load it again." => {
            "Плагин «{name}» отключён, потому что SoundCraft неожиданно закрылся во время работы с ним. Перезапустите SoundCraft, чтобы загрузить его снова."
        }
        "{name} markers" => "Маркеры дорожки {name}",
        "{name} on {track}" => "{name} на дорожке {track}",
        "{name} on {track} could not be loaded, so the result is without it." => {
            "Не удалось загрузить плагин {name} на дорожке {track}, поэтому результат получен без него."
        }
        "{name} on {track} put out invalid audio, so the rest was rendered without it." => {
            "Плагин {name} на дорожке {track} выдал некорректное аудио, поэтому остальное просчитано без него."
        }
        "{name} starts at {start}." => "{name}, начало: {start}.",
        "{name}, bar {bar}" => "{name}, такт {bar}",
        "{name}, bars {first} to {last}" => "{name}, такты с {first} по {last}",
        "{name}, favorite" => "{name}, в избранном",
        "{name}, folder" => "{name}, папка",
        "{name}, folder track" => "{name}, дорожка-папка",
        "{name}, hidden" => "{name}, скрыт",
        "{name}: could not start reading it ({why})" => "{name}: не удалось начать чтение ({why})",
        "{name}: imported without its soundtrack, which could not be used: {why}" => {
            "{name}: импортировано без звуковой дорожки, которую не удалось использовать: {why}"
        }
        "{name}: offline" => "{name}: недоступно",
        "{name}: only the sound was imported. The picture could not be used: {why}" => {
            "{name}: импортирован только звук. Изображение не удалось использовать: {why}"
        }
        "{name}: playback read failed" => "{name}: ошибка чтения при воспроизведении",
        "{name}: the file changed while it was read. Reading it again." => "{name}: файл изменился во время чтения. Выполняется повторное чтение.",
        "{name}: the file kept changing while it was read. Import it again when it is complete." => {
            "{name}: файл продолжал меняться во время чтения. Импортируйте его снова, когда он будет готов полностью."
        }
        "{name}: {bpm} BPM, {meter}, {hz} Hz" => "{name}: {bpm} BPM, {meter}, {hz} Гц",
        "{notes} notes" => "Нот: {notes}",
        "{notes} notes · {selected} selected" => "Нот: {notes} · выбрано: {selected}",
        "{note} · string {string} ({open}), fret {fret}" => "{note} · струна {string} ({open}), лад {fret}",
        "{note}, starts at {bar}|{beat}|{tick}, length {beats}|{ticks}, velocity {velocity}" => {
            "{note}, начало {bar}|{beat}|{tick}, длина {beats}|{ticks}, велосити {velocity}"
        }
        "{n} (in use)" => "{n} (занят)",
        "{n} GB" => "{n} ГБ",
        "{n} MB" => "{n} МБ",
        "{n} MB in use" => "Используется {n} МБ",
        "{n} automation lanes left out: their parameters can't be automated on those plugins" => {
            "Пропущено полос автоматизации: {n}. Их параметры нельзя автоматизировать на этих плагинах"
        }
        "{n} clips were not stretched: their audio files are missing" => "Не растянуто клипов: {n}. Их аудиофайлы отсутствуют",
        "{n} copied track markers were skipped: their tracks are gone" => "Пропущено скопированных маркеров дорожек: {n}. Их дорожек больше нет",
        "{n} files" => "файлы ({n})",
        "{n} more: type to narrow the list" => "Ещё {n}: начните вводить, чтобы сузить список",
        "{n} notes are past the clip's end and won't play until the clip is extended." => {
            "Нот за концом клипа: {n}. Они не прозвучат, пока клип не продлён."
        }
        "{n} plugin automation lanes skipped: the session holds no current value for them" => {
            "Пропущено полос автоматизации плагинов: {n}. В сессии нет для них текущих значений"
        }
        "{n} ticks" => "Тиков: {n}",
        "{n} track(s) using this path are nested in too many folders to be shown." => {
            "Дорожек с этим путём, которые вложены в слишком много папок и не показаны: {n}."
        }
        "{n} tracks in Record Safe were not record-enabled" => "Дорожек с защитой от записи, не поставленных на запись: {n}",
        "{n} tracks skipped: they have no Send {which}" => "Пропущено дорожек: {n}. На них нет посыла {which}",
        "{n} tracks · {meter}" => "дорожек: {n} · {meter}",
        "{output} isn't available right now" => "Выход {output} сейчас недоступен",
        "{path} added. Scan for new reads its plugins." => "Папка {path} добавлена. Кнопка «Сканировать новые» прочитает плагины из неё.",
        "{path} removed" => "Папка {path} удалена",
        "{path}: its name isn't valid Unicode" => "{path}: имя не является допустимым Юникодом",
        "{pattern} is the first pattern" => "{pattern}: это первый паттерн",
        "{pattern} is the last pattern" => "{pattern}: это последний паттерн",
        "{place} is now a kept window" => "{place}: это окно теперь остаётся открытым",
        "{playlist}, alternate playlist of {track}" => "{playlist}, альтернативный плейлист дорожки {track}",
        "{plugins} are switched off because SoundCraft closed unexpectedly while using them." => {
            "Плагины {plugins} отключены, потому что SoundCraft неожиданно закрылся во время работы с ними."
        }
        "{plugin} didn't accept its saved settings and plays with its defaults." => {
            "Плагин {plugin} не принял сохранённые настройки и работает с настройками по умолчанию."
        }
        "{plugin} gave its settings" => "Плагин {plugin} передал свои настройки",
        "{plugin} has no settings to give now" => "У плагина {plugin} сейчас нет настроек для передачи",
        "{plugin} hidden" => "Плагин {plugin} скрыт",
        "{plugin} in insert {slot} on {track} couldn't be loaded again: {e}" => {
            "Не удалось заново загрузить плагин {plugin} во вставке {slot} на дорожке {track}: {e}"
        }
        "{plugin} in insert {slot} on {track} wasn't running: loading it again from its saved settings" => {
            "Плагин {plugin} во вставке {slot} на дорожке {track} не работал: он загружается заново с сохранёнными настройками"
        }
        "{plugin} inserted on {track}" => "Плагин {plugin} вставлен на дорожку {track}",
        "{plugin} inserted on {track} with {preset}" => "Плагин {plugin} вставлен на дорожку {track} с пресетом {preset}",
        "{plugin} inserted on {track}, but {preset} couldn't be loaded: {e}" => {
            "Плагин {plugin} вставлен на дорожку {track}, но не удалось загрузить пресет {preset}: {e}"
        }
        "{plugin} inserted on {track}, replacing {old}" => "Плагин {plugin} вставлен на дорожку {track} вместо {old}",
        "{plugin} is a favorite" => "Плагин {plugin} добавлен в избранное",
        "{plugin} is already in insert {slot} on {track}: its settings are kept" => {
            "Плагин {plugin} уже стоит во вставке {slot} на дорожке {track}: его настройки оставлены без изменений"
        }
        "{plugin} is already the instrument on {track}: its settings are kept" => {
            "Плагин {plugin} уже используется как инструмент на дорожке {track}: его настройки оставлены без изменений"
        }
        "{plugin} is an effect: drop it on an insert slot" => "{plugin} является эффектом: перетащите его в слот вставки",
        "{plugin} is an instrument: drop it on an instrument track's instrument slot" => {
            "{plugin} является инструментом: перетащите его в слот инструмента на инструментальной дорожке"
        }
        "{plugin} is no longer a favorite" => "Плагин {plugin} убран из избранного",
        "{plugin} is switched off because SoundCraft closed unexpectedly while using it." => {
            "Плагин {plugin} отключён, потому что SoundCraft неожиданно закрылся во время работы с ним."
        }
        "{plugin} isn't installed or didn't load, so the session plays without it." => {
            "Плагин {plugin} не установлен или не загрузился, поэтому сессия воспроизводится без него."
        }
        "{plugin} not inserted: insert {slot} is no longer empty" => "Плагин {plugin} не вставлен: вставка {slot} уже занята",
        "{plugin} not inserted: {e}" => "Плагин {plugin} не вставлен: {e}",
        "{plugin} not inserted: {why}" => "Плагин {plugin} не вставлен: {why}",
        "{plugin} on {track}" => "{plugin} на дорожке {track}",
        "{plugin} on {track} stopped answering while SoundCraft read its settings. The newest changes to them may be missing from this copy." => {
            "Плагин {plugin} на дорожке {track} перестал отвечать, пока SoundCraft считывал его настройки. В этой копии могут отсутствовать последние изменения этих настроек."
        }
        "{plugin} on {track} stopped answering while SoundCraft read its settings. The newest changes to them, and to those of other plugins, may be missing from this copy." => {
            "Плагин {plugin} на дорожке {track} перестал отвечать, пока SoundCraft считывал его настройки. В этой копии могут отсутствовать последние изменения его настроек и настроек других плагинов."
        }
        "{plugin} preset" => "Пресет {plugin}",
        "{plugin} preset {preset}, {details}" => "{plugin}, пресет {preset}, {details}",
        "{plugin} shown" => "Плагин {plugin} снова показан",
        "{plugin}, the instrument on {track}, couldn't be loaded again: {e}" => {
            "Не удалось заново загрузить плагин {plugin}, инструмент на дорожке {track}: {e}"
        }
        "{plugin}, the instrument on {track}, wasn't running: loading it again from its saved settings" => {
            "Плагин {plugin}, инструмент на дорожке {track}, не работал: он загружается заново с сохранёнными настройками"
        }
        "{plugin}, {details}, favorite" => "{plugin}, {details}, избранное",
        "{preset} already exists" => "Пресет {preset} уже существует",
        "{preset} deleted" => "Пресет {preset} удалён",
        "{preset}, preset" => "{preset}, пресет",
        "{previous} / {next}: previous / next pattern" => "{previous} / {next}: предыдущий / следующий паттерн",
        "{row}, step {step}" => "{row}, шаг {step}",
        "{row}, step {step} velocity" => "{row}, велосити шага {step}",
        "{section} now shown in the Edit window" => "Раздел «{section}» теперь показан в окне редактирования",
        "{section} now shown in the Mix and Edit windows" => "Раздел «{section}» теперь показан в окнах микшера и редактирования",
        "{section} now shown in the Mix window" => "Раздел «{section}» теперь показан в окне микшера",
        "{shown} of {all} strips" => "Линеек: {shown} из {all}",
        "{shown} of {total} plugins" => "Плагинов: {shown} из {total}",
        "{size} step size" => "Размер шага: {size}",
        "{status} Autosave failed: {e}" => "{status} Ошибка автосохранения: {e}",
        "{track} · Send {letter}" => "{track} · Посыл {letter}",
        "{track}, slot {slot}" => "{track}, слот {slot}",
        "{value}, dotted" => "{value}, с точкой",
        "{value}, triplet" => "{value}, триоль",
        "{verdict} · {cents} cents · {hz:.1} Hz" => "{verdict} · центы: {cents} · {hz:.1} Гц",
        "{} MIDI event(s) arrived faster than they could be played and were dropped; held notes of that device were released." => {
            "MIDI-события приходили быстрее, чем их можно было воспроизвести, и были отброшены (событий: {}); удерживаемые ноты этого устройства отпущены."
        }
        "{} color" => "Цвет: {}",
        "{} folder, closed" => "Папка {}, закрыта",
        "{} folder, open" => "Папка {}, открыта",
        "{} pan {} (drag; double-click centres)" => "{}: панорама {} (перетаскивание; двойной щелчок: центр)",
        "{} reset" => "{}: сброшено",
        "{} selected tracks · numbered in session order" => "Выбрано дорожек: {} · нумерация в порядке сессии",
        "{}, active" => "{}, активен",
        "{}, bypassed" => "{}, в обходе",
        "{}, hex color" => "{}, цвет в hex",
        "{}, inactive" => "{}, неактивен",
        "{}, stop spilling" => "{}, свернуть",
        "{}, switched off after a crash" => "{}, отключён после сбоя",
        "{}: click to open or close · Shift-click to keep an extra window · right-click to change" => {
            "{}: щелчок открывает или закрывает · Shift-щелчок оставляет дополнительное окно · правая кнопка: изменить"
        }
        "· Insert {slot}" => "· Вставка {slot}",
        "· preset: {preset}" => "· пресет: {preset}",
        "· {plugin} preset: {preset}" => "· пресет {plugin}: {preset}",
        "“{name}” delivers only silence at {rate} (every input exactly zero)." => {
            "С устройства «{name}» идёт только тишина на частоте {rate} (все входы в точности равны нулю)."
        }
        "“{name}” is not running. Use Reconnect audio device." => {
            "Устройство «{name}» не работает. Выполните «Подключить аудиоустройство заново»."
        }
        "“{name}” was changed outside this window since you last opened or saved it." => {
            "Файл «{name}» изменён вне этого окна после того, как вы его открыли или сохранили."
        }
        "“{text}” is not a length in {format}" => "«{text}» не является длиной в формате {format}",
        "⌃⌘-click: make inactive or active" => "⌃⌘-щелчок: сделать неактивным или активным",
        "★ Favorites" => "★ Избранное",
        _ => return menu_translate(source),
    })
}

/// Translates the formatted messages, whose templates are chosen at run time.
fn menu_translate(source: &str) -> Option<&'static str> {
    Some(match source {
        "1" => "1",
        "1st Order Ambisonics" => "Ambisonics 1-го порядка",
        "2" => "2",
        "2nd Order Ambisonics" => "Ambisonics 2-го порядка",
        "3" => "3",
        "3rd Order Ambisonics" => "Ambisonics 3-го порядка",
        "4" => "4",
        "4th Order Ambisonics" => "Ambisonics 4-го порядка",
        "5" => "5",
        "5.0" => "5.0",
        "5.0.2" => "5.0.2",
        "5.0.4" => "5.0.4",
        "5.1" => "5.1",
        "5.1.2" => "5.1.2",
        "5.1.4" => "5.1.4",
        "5th Order Ambisonics" => "Ambisonics 5-го порядка",
        "6.0" => "6.0",
        "6.1" => "6.1",
        "6th Order Ambisonics" => "Ambisonics 6-го порядка",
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
        "7th Order Ambisonics" => "Ambisonics 7-го порядка",
        "9.0.4" => "9.0.4",
        "9.0.6" => "9.0.6",
        "9.1.4" => "9.1.4",
        "9.1.6" => "9.1.6",
        "AFL (After Fader Listen)" => "AFL (прослушивание после фейдера)",
        "ARA Note Overlay" => "Наложение нот ARA",
        "ARA Plugins" => "Плагины ARA",
        "Ableton Link" => "Ableton Link",
        "Activate HEAT" => "Включить HEAT",
        "Add Key Change..." => "Добавить смену тональности...",
        "After Playback" => "После воспроизведения",
        "All Automation" => "Вся автоматизация",
        "All MIDI Notes Off" => "Снять все MIDI-ноты",
        "All Marker Rulers" => "Все линейки маркеров",
        "Arrange" => "Упорядочить",
        "At Selection" => "По выделению",
        "At Transients" => "По транзиентам",
        "Audio as MIDI" => "Аудио как MIDI",
        "Audio..." => "Аудио...",
        "AudioSuite" => "AudioSuite",
        "Auto-Spot Clips" => "Автопривязка клипов",
        "Auto-Update Active Configuration" => "Автообновление активной конфигурации",
        "Automation" => "Автоматизация",
        "Automation Follows Edit" => "Автоматизация следует за правкой",
        "BF-76" => "BF-76",
        "Bars|Beats" => "Такты|Доли",
        "Bounce Mix..." => "Свести микс...",
        "Bounce..." => "Свести...",
        "Bring to Front" => "На передний план",
        "Bypass Inserts" => "Обойти вставки",
        "Calibration Mode" => "Режим калибровки",
        "Can't Redo" => "Нечего повторить",
        "Can't Undo" => "Нечего отменить",
        "Capture..." => "Захватить...",
        "Cascade" => "Каскадом",
        "Center Playhead" => "Курсор по центру",
        "Change Duration..." => "Изменить длительность...",
        "Change Edit to Match Timeline" => "Согласовать выделение правки с таймлайном",
        "Change Meter..." => "Изменить размер...",
        "Change Timeline to Match Edit" => "Согласовать таймлайн с выделением правки",
        "Change Track Width" => "Изменить ширину дорожки",
        "Change Velocity..." => "Изменить велосити...",
        "Channel Name" => "Имя канала",
        "Channel Strip" => "Канальная линейка",
        "Chord Symbols" => "Аккордовые символы",
        "Clear All Clip Indicators" => "Сбросить все индикаторы клипов",
        "Clear Special" => "Очистить особое",
        "Clear Trim Automation" => "Очистить автоматизацию подстройки",
        "Click/Countoff..." => "Щелчок/отсчёт...",
        "Clip" => "Клип",
        "Clip Effects" => "Эффекты клипа",
        "Clip Effects Status" => "Состояние эффектов клипа",
        "Clip Gain" => "Усиление клипа",
        "Clip Gain Info" => "Сведения об усилении клипа",
        "Clip Gain Line" => "Линия усиления клипа",
        "Clip Groups..." => "Группы клипов...",
        "Clip List" => "Список клипов",
        "Close All Workspaces" => "Закрыть все рабочие среды",
        "Close Session" => "Закрыть сессию",
        "Close Window" => "Закрыть окно",
        "Coalesce Clip Gain to Volume Automation" => "Объединить усиление клипа с автоматизацией громкости",
        "Coalesce Pan Guide Automation" => "Объединить направляющую автоматизацию панорамы",
        "Coalesce Trim Automation" => "Объединить автоматизацию подстройки",
        "Coalesce VCA Controller Automation" => "Объединить автоматизацию VCA",
        "Coalesce Volume Automation to Clip Gain" => "Объединить автоматизацию громкости с усилением клипа",
        "Collaboration" => "Совместная работа",
        "Color Palette" => "Палитра цветов",
        "Comments" => "Комментарии",
        "comments" => "комментарии",
        "Commit..." => "Зафиксировать...",
        "Composite Playlist" => "Составной плейлист",
        "Configurations" => "Конфигурации",
        "Conform to Tempo" => "Подстроить под темп",
        "Consolidate" => "Объединить",
        "Constant..." => "Константа...",
        "Continuous" => "Непрерывно",
        "Convert Aux to Routing Folder" => "Преобразовать Aux в папку маршрутизации",
        "Convert Clip Gain to Volume Automation" => "Преобразовать усиление клипа в автоматизацию громкости",
        "Convert Volume Automation to Clip Gain" => "Преобразовать автоматизацию громкости в усиление клипа",
        "Copy" => "Копировать",
        "Copy Selection to..." => "Копировать выделение в...",
        "Copy Special" => "Копировать особое",
        "Copy to Send..." => "Копировать на посыл...",
        "Copy/Move Indicators" => "Индикаторы копирования/перемещения",
        "Counters" => "Счётчики",
        "Create Click Track" => "Создать дорожку щелчка",
        "Create..." => "Создать...",
        "Current Feet+Frames Position..." => "Текущая позиция в футах+кадрах...",
        "Current Time" => "Текущее время",
        "Current Timecode Position..." => "Текущая позиция таймкода...",
        "Cut" => "Вырезать",
        "Cut Special" => "Вырезать особое",
        "Cut Time..." => "Вырезать время...",
        "D-Verb" => "D-Verb",
        "DC Offset Removal" => "Удаление смещения DC",
        "Dashboard..." => "Панель сессии...",
        "Default" => "По умолчанию",
        "Delay" => "Задержка",
        "Delay Compensation" => "Компенсация задержки",
        "Designate as Target Playlist" => "Назначить целевым плейлистом",
        "Destructive Record" => "Деструктивная запись",
        "DestructivePunch" => "DestructivePunch",
        "Disk Allocation..." => "Размещение на диске...",
        "Disk Usage" => "Использование диска",
        "Display on All Channels" => "Показать на всех каналах",
        "Double Edit" => "Удвоить выделение",
        "Dropped Video Frame Indicator" => "Индикатор пропущенных кадров видео",
        "Duplicate" => "Дублировать",
        "Duplicate Dolby Atmos Plugin Automation to Pan Automation" => "Скопировать автоматизацию плагина Dolby Atmos в автоматизацию панорамы",
        "Duplicate Pan Automation to Dolby Atmos Plugin Automation" => "Скопировать автоматизацию панорамы в автоматизацию плагина Dolby Atmos",
        "Duplicate and Extend Edit" => "Дублировать и продлить выделение",
        "Duplicate of Main Playlist" => "Копия основного плейлиста",
        "Dyn3 Compressor/Limiter" => "Dyn3 Compressor/Limiter",
        "Dyn3 De-Esser" => "Dyn3 De-Esser",
        "Dyn3 Expander/Gate" => "Dyn3 Expander/Gate",
        "Dynamic" => "Динамическая",
        "Dynamic Transport" => "Динамический транспорт",
        "Dynamics" => "Динамика",
        "EQ" => "EQ",
        "EQ Curve" => "Кривая EQ",
        "EQ3 1-Band" => "EQ3 1-полосный",
        "EQ3 7-Band" => "EQ3 7-полосный",
        "Edit" => "Правка",
        "Edit Lock/Unlock" => "Блокировка/разблокировка правки",
        "Edit Window Scrolling" => "Прокрутка окна редактирования",
        "Edit Window Views" => "Виды окна редактирования",
        "Edit/Tool Mode Keyboard Lock" => "Блокировка клавиш режима правки/инструмента",
        "Elastic Properties" => "Свойства эластичного аудио",
        "Eleven Lite" => "Eleven Lite",
        "End to Fill Selection" => "Конец до заполнения выделения",
        "End to Insertion" => "Конец в точку вставки",
        "Event" => "Событие",
        "Expanded" => "Расширенный",
        "Expanded Sends" => "Расширенные посылы",
        "Export" => "Экспорт",
        "Extend Edit Down" => "Продлить выделение вниз",
        "Extend Edit Down to Members" => "Продлить выделение вниз на участников",
        "Extend Edit Selection To Marker Lane Above" => "Продлить выделение правки на дорожку маркеров выше",
        "Extend Edit Selection To Marker Lane Below" => "Продлить выделение правки на дорожку маркеров ниже",
        "Extend Edit Up" => "Продлить выделение вверх",
        "Extend Edit Up to Members" => "Продлить выделение вверх на участников",
        "External Timecode Offset..." => "Смещение внешнего таймкода...",
        "Extract Chords from Selection" => "Извлечь аккорды из выделения",
        "Extract MIDI to New Track" => "Извлечь MIDI на новую дорожку",
        "Fade to End" => "Затухание к концу",
        "Fade to Start" => "Затухание к началу",
        "Fades" => "Фейды",
        "Feet+Frames" => "Футы+кадры",
        "Find Talent" => "Найти исполнителей",
        "Flatten Performance..." => "Свести исполнение...",
        "Folder Lines" => "Линии папок",
        "Freeze" => "Заморозить",
        "Gain" => "Усиление",
        "Get Info..." => "Сведения...",
        "Glide Pan Only" => "Сгладить только панораму",
        "Glide to All Enabled" => "Сгладить ко всем включённым",
        "Glide to Current" => "Сгладить к текущему",
        "Group" => "Группа",
        "Group..." => "Группа...",
        "HEAT" => "HEAT",
        "Halve Edit" => "Уполовинить выделение",
        "Hardware..." => "Оборудование...",
        "Harmonic" => "Гармонический",
        "Heal Separation" => "Склеить разделение",
        "Hide All Floating Windows" => "Скрыть все плавающие окна",
        "I/O" => "Входы/выходы",
        "I/O..." => "Входы/выходы...",
        "Identify Beat..." => "Определить долю...",
        "Identify Sync Point" => "Определить точку синхронизации",
        "Import" => "Импорт",
        "Input Quantize..." => "Квантизация на входе...",
        "Insert Silence" => "Вставить тишину",
        "Insert Time..." => "Вставить время...",
        "Insertion Follows Playback" => "Точка вставки следует за воспроизведением",
        "Inserts A-E" => "Вставки A–E",
        "Inserts F-J" => "Вставки F–J",
        "Inserts K-O" => "Вставки K-O",
        "Inserts P-T" => "Вставки P-T",
        "Inserts U-Y" => "Вставки U-Y",
        "Instruments" => "Инструменты",
        "Invert" => "Инвертировать",
        "Key Signature" => "Тональность",
        "Key Signature Staff" => "Нотоносец тональности",
        "Keyboard Shortcuts..." => "Сочетания клавиш...",
        "LCR" => "LCR",
        "LCRS" => "LCRS",
        "Latch" => "Фиксация",
        "Layered Editing" => "Многослойная правка",
        "Learn" => "Обучение",
        "Linear..." => "Линейно...",
        "Link Timeline and Edit Selection" => "Связать выделения таймлайна и правки",
        "Link Track and Edit Selection" => "Связать дорожку и выделение правки",
        "Lo-Fi" => "Lo-Fi",
        "Loop Playback" => "Циклическое воспроизведение",
        "Loop Record" => "Циклическая запись",
        "Loop..." => "Цикл...",
        "Low Latency Monitoring" => "Мониторинг с низкой задержкой",
        "Lower Dock" => "Нижняя панель",
        "MIDI" => "MIDI",
        "Audio" => "Аудио",
        "SoundCraft Session" => "Сессия SoundCraft",
        "Loading SoundCraft…" => "Загрузка SoundCraft…",
        "SoundCraft failed to start: {}" => "Не удалось запустить SoundCraft: {}",
        "A browser with WebGPU or WebGL2 is required." => "Требуется браузер с поддержкой WebGPU или WebGL2.",
        "Download failed: {}" => "Ошибка загрузки: {}",
        "MIDI Beat Clock..." => "MIDI Beat Clock...",
        "MIDI Controls" => "MIDI-контролы",
        "MIDI Editor" => "MIDI-редактор",
        "MIDI Editors" => "MIDI-редакторы",
        "MIDI Event List" => "Список MIDI-событий",
        "MIDI Input Devices..." => "Устройства MIDI-входа...",
        "MIDI Input Display" => "Отображение MIDI-входа",
        "MIDI Input Filter..." => "Фильтр MIDI-входа...",
        "MIDI Keyboard" => "MIDI-клавиатура",
        "MIDI Live Mode" => "Живой режим MIDI",
        "MIDI Operations Window" => "Окно MIDI-операций",
        "MIDI Studio..." => "MIDI-студия...",
        "MIDI Thru" => "MIDI Thru",
        "MIDI Track Offsets" => "Смещения MIDI-дорожек",
        "MIDI..." => "MIDI...",
        "Machine Track Arming" => "Постановка дорожек машины на запись",
        "Machine Track Arming Profiles..." => "Профили постановки дорожек машины на запись...",
        "Main Counter" => "Основной счётчик",
        "Make Inactive" => "Сделать неактивной",
        "Marker Controls" => "Управление маркерами",
        "Marker Displays" => "Отображение маркеров",
        "Marker Target Follows First Selected Track" => "Цель маркера следует за первой выбранной дорожкой",
        "Markers" => "Маркеры",
        "Markers 2" => "Маркеры 2",
        "Markers 3" => "Маркеры 3",
        "Markers 4" => "Маркеры 4",
        "Markers 5" => "Маркеры 5",
        "Markers Follow Edit" => "Маркеры следуют за правкой",
        "Maxim" => "Maxim",
        "Melodyne" => "Melodyne",
        "Memory Locations" => "Ячейки памяти",
        "Merge MIDI" => "Объединить MIDI",
        "Merge Markers" => "Объединить маркеры",
        "Messages" => "Сообщения",
        "Metadata Inspector" => "Инспектор метаданных",
        "Meters and Faders" => "Индикаторы и фейдеры",
        "Mic Preamps" => "Микрофонные предусилители",
        "Min:Secs" => "Мин:сек",
        "Mirrored MIDI Editing" => "Зеркальная правка MIDI",
        "Mix" => "Микс",
        "Mix Window Views" => "Виды окна микшера",
        "Mod Delay III" => "Mod Delay III",
        "Modulation" => "Модуляция",
        "Momentary" => "Моментный",
        "Mono" => "Моно",
        "Move Edit Left" => "Сдвинуть выделение влево",
        "Move Edit Right" => "Сдвинуть выделение вправо",
        "Move Edit Selection To Marker Lane Above" => "Переместить выделение правки на дорожку маркеров выше",
        "Move Edit Selection To Marker Lane Below" => "Переместить выделение правки на дорожку маркеров ниже",
        "Move Selection to..." => "Переместить выделение в...",
        "Move Song Start..." => "Переместить начало песни...",
        "Move to New Folder..." => "Переместить в новую папку...",
        "Mute Sends" => "Заглушить посылы",
        "Narrow Mix" => "Узкий микшер",
        "New Configuration..." => "Новая конфигурация...",
        "New Playlist" => "Новый плейлист",
        "New Workspace" => "Новая рабочая среда",
        "Next" => "Далее",
        "No Scrolling" => "Без прокрутки",
        "No Time" => "Без времени",
        "None" => "Нет",
        "Normalize" => "Нормализовать",
        "Object" => "Объект",
        "On Grid" => "По сетке",
        "Open" => "Открыть",
        "Options" => "Параметры",
        "Other" => "Другое",
        "Other Displays" => "Другие отображения",
        "Outlines" => "Контуры",
        "Output Meters" => "Выходные индикаторы",
        "Overlap Shadows" => "Тени наложений",
        "Overlapped Crossfades" => "Перекрывающиеся перекрёстные затухания",
        "Overwrite Indicator" => "Индикатор перезаписи",
        "PFL (Pre Fader Listen)" => "PFL (прослушивание до фейдера)",
        "Page" => "Страница",
        "Pan Automation" => "Автоматизация панорамы",
        "Parabolic..." => "Парабола...",
        "Paste Special" => "Вставить особое",
        "Peak" => "Пик",
        "Peripherals..." => "Периферия...",
        "Pinned Tracks" => "Закреплённые дорожки",
        "Pitch II" => "Pitch II",
        "Pitch Shift" => "Сдвиг высоты",
        "Pitch Shift Legacy" => "Сдвиг высоты (прежний)",
        "Play Edit" => "Воспроизвести выделение правки",
        "Play Timeline" => "Воспроизвести таймлайн",
        "Playback Engine..." => "Система воспроизведения...",
        "Plugin Automation" => "Автоматизация плагина",
        "Power" => "Питание",
        "Pre-Fader Metering" => "Индикация до фейдера",
        "Pre/Post-Roll" => "Преролл/постролл",
        "Preferences..." => "Настройки...",
        "Prepare DPE Tracks" => "Подготовить дорожки DPE",
        "Previous" => "Назад",
        "Print Score..." => "Печать партитуры...",
        "Pro Tools Projects" => "Проекты Pro Tools",
        "Pro Tools Search" => "Поиск Pro Tools",
        "Processing State" => "Состояние обработки",
        "Project..." => "Проект...",
        "Quad" => "Quad",
        "Quantize to Grid" => "Квантизировать по сетке",
        "Quantize..." => "Квантизация...",
        "QuickPunch" => "QuickPunch",
        "Rating" => "Оценка",
        "Real-Time Properties" => "Свойства в реальном времени",
        "Recti-Fi" => "Recti-Fi",
        "Rectified" => "Выпрямлённая",
        "Regroup" => "Сгруппировать снова",
        "Remove Duplicate Notes" => "Удалить повторяющиеся ноты",
        "Remove Edit from Bottom" => "Убрать выделение снизу",
        "Remove Edit from Top" => "Убрать выделение сверху",
        "Remove Pitch Shift" => "Убрать сдвиг высоты",
        "Remove Warp" => "Убрать варп",
        "Renumber Bars..." => "Перенумеровать такты...",
        "Repeat to Fill Selection" => "Повторить до заполнения выделения",
        "Repeat..." => "Повторить...",
        "Restore Last Selection" => "Восстановить последнее выделение",
        "Restore Performance..." => "Восстановить исполнение...",
        "Retrospective Record" => "Ретроспективная запись",
        "Reverb" => "Реверберация",
        "Reverse" => "Реверс",
        "Revert Session to Saved..." => "Вернуть сессию к сохранённой...",
        "Ruler Lane Color" => "Цвет дорожки линейки",
        "Ruler Lines" => "Линии линеек",
        "Rulers" => "Линейки",
        "S-Curve..." => "S-кривая...",
        "SIP (Solo In Place)" => "SIP (соло на месте)",
        "Samples" => "Сэмплы",
        "SansAmp PSA-1" => "SansAmp PSA-1",
        "Save As Template..." => "Сохранить как шаблон...",
        "Save Session" => "Сохранить сессию",
        "Save Session As..." => "Сохранить сессию как...",
        "Save Session Copy In..." => "Сохранить копию сессии в...",
        "Save Track Preset..." => "Сохранить пресет дорожки...",
        "Scale..." => "Масштаб...",
        "Scene And Take" => "Сцена и дубль",
        "Sci-Fi" => "Sci-Fi",
        "Score Setup..." => "Настройка партитуры...",
        "Scroll to Track..." => "Прокрутить к дорожке...",
        "Select All" => "Выделить всё",
        "Select/Split Notes..." => "Выбрать/разделить ноты...",
        "Selected Tracks as New AAF/OMF..." => "Выбранные дорожки как новый AAF/OMF...",
        "Selected Tracks as New Media Composer Compatible Session..." => "Выбранные дорожки как новая сессия, совместимая с Media Composer...",
        "Selected Tracks as New Session..." => "Выбранные дорожки как новая сессия...",
        "Selection" => "Выделение",
        "Send A" => "Посыл A",
        "Send B" => "Посыл B",
        "Send C" => "Посыл C",
        "Send D" => "Посыл D",
        "Send E" => "Посыл E",
        "Send F" => "Посыл F",
        "Send G" => "Посыл G",
        "Send H" => "Посыл H",
        "Send I" => "Посыл I",
        "Send J" => "Посыл J",
        "Send To..." => "Отправить в...",
        "Send to Back" => "На задний план",
        "Sends A-E" => "Посылы A–E",
        "Sends F-J" => "Посылы F–J",
        "Session" => "Сессия",
        "Session Data..." => "Данные сессии...",
        "Session Info as Text..." => "Сведения о сессии как текст...",
        "Session..." => "Сессия...",
        "Set Record Tracks to Input Only" => "Только вход для записываемых дорожек",
        "Setup" => "Настройка",
        "Shift..." => "Сдвинуть...",
        "Show / Hide..." => "Показать / скрыть...",
        "Show Target Playlist" => "Показать целевой плейлист",
        "Sibelius" => "Sibelius",
        "Sibelius..." => "Sibelius...",
        "Sign In" => "Войти",
        "Signal Generator" => "Генератор сигнала",
        "Sketch to Front" => "Эскиз на передний план",
        "Sketch..." => "Эскиз...",
        "Snap to" => "Привязка к",
        "Solo Mode" => "Режим соло",
        "SoundFlow" => "SoundFlow",
        "Soundbase" => "Soundbase",
        "Space Clips…" => "Расставить клипы…",
        "Splice" => "Стыковка",
        "Split into Mono" => "Разделить на моно",
        "Start Collaboration..." => "Начать совместную работу...",
        "Start to Fill Selection" => "Начало до заполнения выделения",
        "Start to Insertion" => "Начало в точку вставки",
        "Step Input..." => "Пошаговый ввод...",
        "Stretch..." => "Растяжение...",
        "Strip Silence" => "Вырезать тишину",
        "Sync Point" => "Точка синхронизации",
        "Synchronization" => "Синхронизация",
        "System Usage" => "Использование системы",
        "TCE Edit to Timeline Selection" => "TCE выделения правки к выделению таймлайна",
        "Tab to Transient" => "К транзиенту",
        "Target Playlist" => "Целевой плейлист",
        "Task Manager" => "Диспетчер задач",
        "Tempo Editor" => "Редактор темпа",
        "Tempo Operations Window" => "Окно операций с темпом",
        "Thin" => "Проредить",
        "Tile" => "Рядом",
        "Tile Horizontal" => "Рядом по горизонтали",
        "Tile Vertical" => "Рядом по вертикали",
        "Time Compression Expansion" => "Сжатие и растяжение времени",
        "Time Lock/Unlock" => "Блокировка/разблокировка времени",
        "Time Operations Window" => "Окно операций со временем",
        "Time Shift" => "Сдвиг времени",
        "Timecode" => "Таймкод",
        "Timecode 2" => "Таймкод 2",
        "To Current Automation Type" => "К текущему типу автоматизации",
        "To File Boundaries" => "К границам файла",
        "To File End" => "К концу файла",
        "To File Start" => "К началу файла",
        "To Fill Selection" => "До заполнения выделения",
        "To Selection" => "К выделению",
        "Toggle Recent Playlist" => "Переключить недавний плейлист",
        "Track" => "Дорожка",
        "Track Lane" => "Полоса дорожки",
        "Track Lane Color" => "Цвет полосы дорожки",
        "Track List" => "Список дорожек",
        "Track Number" => "Номер дорожки",
        "Track Presets" => "Пресеты дорожек",
        "Track Transcription Lane" => "Полоса транскрипции дорожки",
        "TrackPunch" => "TrackPunch",
        "Transcript" => "Транскрипт",
        "Transcription Settings..." => "Настройки транскрипции...",
        "Transparency" => "Прозрачность",
        "Transport Online" => "Транспорт онлайн",
        "Transpose..." => "Транспонировать...",
        "Trim" => "Подрезка",
        "Trim Playlist" => "Подрезка плейлиста",
        "Trim and Downmix" => "Подрезка и даунмикс",
        "Trim to All Enabled" => "Подстройка ко всем включённым",
        "Trim to Current" => "Подстройка к текущему",
        "UI Customization" => "Настройка интерфейса",
        "Undo History" => "История отмен",
        "Ungroup" => "Разгруппировать",
        "Ungroup All" => "Разгруппировать всё",
        "Universe" => "Обзор",
        "Unloop..." => "Убрать цикл...",
        "Update Active Configuration" => "Обновить активную конфигурацию",
        "User Time Stamp" => "Пользовательская метка времени",
        "VENUE Channel Names as Track Names" => "Имена каналов VENUE как имена дорожек",
        "Vari-Fi" => "Vari-Fi",
        "Video Sync Offset..." => "Смещение синхронизации видео...",
        "Video Track Online" => "Видеодорожка онлайн",
        "Video..." => "Видео...",
        "View" => "Вид",
        "Waveforms" => "Формы волны",
        "Window" => "Окно",
        "Window Configuration List" => "Список конфигураций окон",
        "Workspaces" => "Рабочие среды",
        "Write MIDI Real-Time Properties" => "Записать MIDI-свойства в реальном времени",
        "Write to All Enabled" => "Записать во все включённые",
        "X-OR (Cancels Previous Solo)" => "X-OR (снимает предыдущее соло)",
        "About" => "О программе",
        "Contributors" => "Участники",
        "Models" => "Модели",
        "Join us on Discord" => "Присоединяйтесь в Discord",
        "C major" => "До мажор",
        "Channel format" => "Формат канала",
        "Create up to 128 tracks at a time." => "За раз можно создать до 128 дорожек.",
        "Input trim (dB)" => "Входная подстройка (дБ)",
        "Score composer" => "Композитор партитуры",
        "Score title" => "Название партитуры",
        "Send level" => "Уровень посыла",
        "Surround pan: drag the puck · double-click: front centre · Alt-drag: divergence" => {
            "Панорама окружения: перетащите точку · двойной щелчок: центр фронта · Alt-перетаскивание: дивергенция"
        }
        "Tempo (BPM)" => "Темп (BPM)",
        "Ticks" => "Тики",
        "Timebase" => "База времени",
        "Track kind" => "Тип дорожки",
        "Views" => "Виды",
        "Automation mode for {}" => "Режим автоматизации для {}",
        "Track view for {}" => "Вид дорожки для {}",
        "BYPASSED" => "ОБХОД",
        "OBJECT" => "ОБЪЕКТ",
        "Disable" => "Выключить",
        "Enable" => "Включить",
        "Name (A–Z)" => "Имя (А–Я)",
        "Merged PRs" => "Влитые PR",
        "Lines added" => "Добавлено строк",
        "Lines deleted" => "Удалено строк",
        "Line delta" => "Разница строк",
        "Binary assets added" => "Добавленные бинарные ресурсы",
        "Binary assets removed" => "Удалённые бинарные ресурсы",
        "First commit" => "Первый коммит",
        "Last commit" => "Последний коммит",
        "PRs" => "PR",
        "+LOC" => "+LOC",
        "−LOC" => "−LOC",
        "ΔLOC" => "ΔLOC",
        "+Bin" => "+Bin",
        "−Bin" => "−Bin",
        "Username" => "Имя пользователя",
        "Display name" => "Отображаемое имя",
        "Real name" => "Настоящее имя",
        "no input" => "нет входа",
        "no output" => "нет выхода",
        "Out 1-2" => "Вых. 1-2",
        "Bus" => "Шина",
        "Search buses…" => "Искать шины…",
        "In {}" => "Вх. {}",
        "Read" => "Чтение",
        "Write" => "Запись",
        "Touch" => "Касание",
        "Touch/Latch" => "Касание/фиксация",
        "Off" => "Выкл",
        "read" => "чтение",
        "write" => "запись",
        "touch" => "касание",
        "latch" => "фиксация",
        "touch/latch" => "касание/фиксация",
        "off" => "выкл",
        "trim" => "подстройка",
        "Stereo" => "Стерео",
        "Aux Input" => "Вход Aux",
        "Master Fader" => "Мастер-фейдер",
        "MIDI Track" => "MIDI-дорожка",
        "Instrument Track" => "Инструментальная дорожка",
        "VCA Master" => "Мастер VCA",
        "Routing Folder Track" => "Дорожка папки маршрутизации",
        "Video Track" => "Видеодорожка",
        "Zoomer" => "Масштаб",
        "Selector" => "Выделение",
        "Grabber" => "Захват",
        "Scrubber" => "Скраб",
        "Pencil" => "Карандаш",
        "micro" => "микро",
        "mini" => "мини",
        "small" => "маленький",
        "medium" => "средний",
        "large" => "большой",
        "jumbo" => "огромный",
        "extreme" => "максимальный",
        "fit to window" => "вписать в окно",
        "custom" => "свой",
        "Voice for {}" => "Голос для {}",
        "Input for {}" => "Вход для {}",
        "Output for {}" => "Выход для {}",
        "Record enable" => "Готовность к записи",
        "Input monitoring" => "Мониторинг входа",
        "Solo" => "Соло",
        "Mute" => "Заглушить",
        "Record enable for {}" => "Готовность к записи для {}",
        "Input monitoring for {}" => "Мониторинг входа для {}",
        "Solo for {}" => "Соло для {}",
        "Mute for {}" => "Заглушить для {}",
        "auto {}" => "авто {}",
        "constant" => "константа",
        "linear" => "линейно",
        "parabolic" => "парабола",
        "s-curve" => "s-кривая",
        "scale" => "масштаб",
        "stretch" => "растяжение",
        "insert" => "вставка",
        "cut" => "вырезание",
        "change meter" => "смена размера",
        "move song start" => "перемещение начала песни",
        "quantize" => "квантизация",
        "transpose" => "транспонирование",
        "change velocity" => "изменение велосити",
        "flatten performance" => "сведение исполнения",
        "restore performance" => "восстановление исполнения",
        "start bpm " => "начальный bpm ",
        "end bpm " => "конечный bpm ",
        "Identify beat bars" => "Такты определения доли",
        "Start tempo (BPM)" => "Начальный темп (BPM)",
        "End tempo (BPM)" => "Конечный темп (BPM)",
        "Meter numerator" => "Числитель размера",
        "Meter denominator" => "Знаменатель размера",
        "Time (seconds)" => "Время (секунды)",
        "no device (silent clock)" => "нет устройства (отсчёт без звука)",
        "opened on first record or monitor" => "открывается при первой записи или мониторинге",
        " (resampled to the device rate)" => " (пересчитано на частоту устройства)",
        "No sample" => "Нет сэмпла",
        "{}: missing" => "{}: отсутствует",
        "none" => "нет",
        // Formatted messages. Placeholders mirror the English source so the same arguments fill
        // them; `localized_format!` selects the template at run time.
        "Active audio ends at {seconds:.2} seconds" => "Активное аудио заканчивается на {seconds:.2} с",
        "Active plugin instances: {plugins}" => "Активных экземпляров плагинов: {plugins}",
        "Audio: {}" => "Аудио: {}",
        "AudioSuite · {title}" => "AudioSuite · {title}",
        "Bouncing {name}" => "Сведение {name}",
        "Bouncing {} ({:.0}%)" => "Сведение {} ({:.0}%)",
        "Configuration {n}" => "Конфигурация {n}",
        "Default ({default})" => "По умолчанию ({default})",
        "Device default" => "По умолчанию устройства",
        "Importing {name}{more}" => "Импорт {name}{more}",
        "Main output: {}" => "Основной выход: {}",
        "Recording at 24-bit uses {per_min:.1} MB per mono track-minute" => "Запись 24 бит занимает {per_min:.1} МБ на минуту монофонической дорожки",
        "Revert “{name}” to its last saved version?" => "Вернуть «{name}» к последней сохранённой версии?",
        "Close “{name}” without saving?" => "Закрыть «{name}» без сохранения?",
        "Save changes to “{name}” before closing?" => "Сохранить изменения в «{name}» перед закрытием?",
        "Session file: {p}" => "Файл сессии: {p}",
        "Session media: {} files, {:.1} MB in memory (32-bit float)" => "Медиафайлы сессии: {} файлов, {:.1} МБ в памяти (32-bit float)",
        "Tracks: {}" => "Дорожки: {}",
        "UI frame time: {:.1} ms" => "Время кадра интерфейса: {:.1} мс",
        "Undo steps: {}" => "Шагов отмены: {}",
        "Value in {suffix}" => "Значение в {suffix}",
        "Version {}" => "Версия {}",
        "{bars} bars" => "{bars} тактов",
        "{} contributors · {} commits" => "{} участников · {} коммитов",
        "@{}: {} PRs, {} commits, +{} / −{} lines (Δ {}), +{} / −{} binary assets, {} – {}" => {
            "@{}: {} PR, {} коммитов, +{} / −{} строк (Δ {}), +{} / −{} бинарных ресурсов, {} – {}"
        }
        "Instrument for {}" => "Инструмент для {}",
        "Insert {} for {}" => "Вставка {} для {}",
        "Group for {}" => "Группа для {}",
        "In 1-{}" => "Вх. 1-{}",
        "Send {} for {}" => "Посыл {} для {}",
        "Send {} · {}" => "Посыл {} · {}",
        "Send {which} level for {track}" => "Уровень посыла {which} для {track}",
        "(redo) {r}" => "(повтор) {r}",
        "{} / {} / {}{}" => "{} / {} / {}{}",
        "{}  (missing)" => "{}  (отсутствует)",
        "{} for {}" => "{} для {}",
        "{} @ {} Hz" => "{} @ {} Гц",
        "{} samples" => "{} сэмплов",
        "{} · {} Hz · {} ch · {}" => "{} · {} Гц · {} кан. · {}",
        "{} · {} Hz · {} ch" => "{} · {} Гц · {} кан.",
        "{} audio clips checked · {} issues" => "{} аудиоклипов проверено · {} проблем",
        "{} ch" => "{} кан.",
        "{} object track(s)" => "{} объектных дорожек",
        "{} — {} from channel {}" => "{} — {} с канала {}",
        "“{}” already exists. Do you want to replace it?" => "«{}» уже существует. Заменить?",
        "“{name}” has {what} from an earlier run, autosaved {age}." => "В «{name}» есть {what} от прошлого запуска, автосохранение {age}.",
        "{question} Your changes will be lost." => "{question} Изменения будут потеряны.",
        "{path}\nnot found" => "{path}\nне найден",
        "media offline: {why}" => "медиафайл недоступен: {why}",
        "media offline: {e}" => "медиафайл недоступен: {e}",
        "Window configuration could not be restored: {error}" => "Не удалось восстановить конфигурацию окон: {error}",
        "unsaved changes and an unfinished recording" => "несохранённые изменения и незавершённая запись",
        "unsaved changes" => "несохранённые изменения",
        "recently" => "недавно",
        "less than a minute ago" => "меньше минуты назад",
        "minute" => "мин.",
        "hour" => "ч.",
        "day" => "дн.",
        "{n} {unit} ago" => "{n} {unit} назад",
        "{n} {unit}s ago" => "{n} {unit} назад",
        // Command, menu and dialog labels. The menus, the command palette and the Keyboard
        // Shortcuts window all read these, so one entry serves every surface.
        "Add Automation Breakpoint" => "Добавить точку автоматизации",
        "Add MIDI Note" => "Добавить MIDI-ноту",
        "Add Note" => "Добавить ноту",
        "Arrange Panel" => "Панель компоновки",
        "Assign Send" => "Назначить посыл",
        "Assign to VCA" => "Назначить на VCA",
        "Audio Device" => "Аудиоустройство",
        "AudioSuite Process" => "Процесс AudioSuite",
        "Auto Rename..." => "Переименовать автоматически...",
        "Automation Mode" => "Режим автоматизации",
        "Bounce Mix" => "Свести микс",
        "Bounce Mix…" => "Свести микс…",
        "Bounce Stems..." => "Свести стемы...",
        "Bypass Insert" => "Обойти вставку",
        "Cancel Zoom Toggle" => "Отменить переключение масштаба",
        "Clear All Mutes" => "Снять все заглушения",
        "Clear All Solos" => "Снять все соло",
        "Clear Automation" => "Очистить автоматизацию",
        "Clear Clips" => "Очистить клипы",
        "Clear Sampler Sample" => "Очистить сэмпл сэмплера",
        "Clip Color" => "Цвет клипа",
        "Clip Looping" => "Циклирование клипа",
        "Create Group" => "Создать группу",
        "Decrease Track Height" => "Уменьшить высоту дорожки",
        "Delete Memory Location" => "Удалить ячейку памяти",
        "Delete Notes" => "Удалить ноты",
        "Delete Unused Playlists" => "Удалить неиспользуемые плейлисты",
        "Deselect All" => "Снять выделение",
        "Duplicate Playlist" => "Дублировать плейлист",
        "Edit Memory Location" => "Изменить ячейку памяти",
        "Edit Mode" => "Режим правки",
        "Edit Note" => "Изменить ноту",
        "Edit Tool" => "Инструмент правки",
        "Export Clip Groups..." => "Экспорт групп клипов...",
        "Export Clips as Files..." => "Экспорт клипов как файлов...",
        "Fast Forward" => "Перемотка вперёд",
        "Fill Window With Session" => "Заполнить окно сессией",
        "Format Time" => "Формат времени",
        "Go to End" => "Перейти в конец",
        "Go to Next Marker" => "К следующему маркеру",
        "Go to Previous Marker" => "К предыдущему маркеру",
        "Grid Value" => "Шаг сетки",
        "Half-Speed Playback" => "Воспроизведение вполскорости",
        "Hide Track" => "Скрыть дорожку",
        "I/O Setup" => "Настройка входов/выходов",
        "Increase Track Height" => "Увеличить высоту дорожки",
        "Input Monitoring" => "Мониторинг входа",
        "Input Trim" => "Входная подстройка",
        "Insert Plugin" => "Вставить плагин",
        "Inspect Clip" => "Сведения о клипе",
        "Inspect Session" => "Сведения о сессии",
        "Inspect Track" => "Сведения о дорожке",
        "Keyboard Focus" => "Фокус клавиатуры",
        "Keyboard Shortcuts" => "Сочетания клавиш",
        "List CLAP Plugins" => "Список плагинов CLAP",
        "List Commands" => "Список команд",
        "List MIDI Notes" => "Список MIDI-нот",
        "List Plugins" => "Список плагинов",
        "List VST3 Plugins" => "Список плагинов VST3",
        "Load Sampler Sample" => "Загрузить сэмпл сэмплера",
        "Load Track Preset" => "Загрузить пресет дорожки",
        "Locate" => "Перейти",
        "MIDI Editors to Back" => "MIDI-редакторы назад",
        "MIDI Editors to Front" => "MIDI-редакторы вперёд",
        "Main Output Format" => "Формат основного выхода",
        "Mix Window View" => "Вид окна микшера",
        "Modify Group" => "Изменить группу",
        "Move Clips" => "Переместить клипы",
        "Move Insert" => "Переместить вставку",
        "Move Notes" => "Переместить ноты",
        "Move Track" => "Переместить дорожку",
        "Movies" => "Видео",
        "New Configuration" => "Новая конфигурация",
        "New MIDI Clip" => "Новый MIDI-клип",
        "New Memory Location" => "Новая ячейка памяти",
        "New Session" => "Новая сессия",
        "New Tracks" => "Новые дорожки",
        "New Tracks…" => "Новые дорожки…",
        "Nudge Clip Gain Down" => "Сдвинуть усиление клипа вниз",
        "Nudge Clip Gain Up" => "Сдвинуть усиление клипа вверх",
        "Nudge Value" => "Величина сдвига",
        "Object / Bed" => "Объект / Bed",
        "Open Session..." => "Открыть сессию...",
        "Open/Close Folder" => "Открыть/закрыть папку",
        "Parity Report" => "Отчёт о паритете",
        "Paste Clip Effects" => "Вставить эффекты клипа",
        "Paste Clip Gain" => "Вставить усиление клипа",
        "Pause" => "Пауза",
        "Phase Invert" => "Инверсия фазы",
        "Pin Track" => "Закрепить дорожку",
        "Place Audio File" => "Разместить аудиофайл",
        "Play" => "Воспроизвести",
        "Play/Stop" => "Воспроизведение/стоп",
        "Playback Engine" => "Система воспроизведения",
        "Post-Roll Amount" => "Длительность постролла",
        "Pre-Roll Amount" => "Длительность преролла",
        "Promote to Main Playlist" => "Сделать основным плейлистом",
        "Recall Memory Location" => "Вызвать ячейку памяти",
        "Record" => "Запись",
        "Record Enable" => "Готовность к записи",
        "Redo" => "Повторить",
        "Remove Insert" => "Удалить вставку",
        "Remove Send" => "Удалить посыл",
        "Remove Sync Point" => "Удалить точку синхронизации",
        "Remove Tempo Change" => "Удалить смену темпа",
        "Rename Clip" => "Переименовать клип",
        "Rename Marker" => "Переименовать маркер",
        "Rename Selected Clips" => "Переименовать выбранные клипы",
        "Rename Track" => "Переименовать дорожку",
        "Reset Edit Settings" => "Сбросить настройки правки",
        "Reset Panel Layout" => "Сбросить расположение панелей",
        "Return to Zero" => "Вернуться в начало",
        "Revert to Saved" => "Вернуть к сохранённому",
        "Rewind" => "Перемотка назад",
        "Score Setup" => "Настройка партитуры",
        "Scroll Timeline" => "Прокрутить таймлайн",
        "Select Playlist" => "Выбрать плейлист",
        "Send Level" => "Уровень посыла",
        "Session Setup" => "Настройка сессии",
        "Set Clip Effects" => "Задать эффекты клипа",
        "Set Edit Selection" => "Задать выделение правки",
        "Set Instrument" => "Задать инструмент",
        "Set Instrument Parameter" => "Задать параметр инструмента",
        "Set Pan" => "Задать панораму",
        "Set Plugin Parameter" => "Задать параметр плагина",
        "Set Plugin Parameters" => "Задать параметры плагина",
        "Set Send Surround Pan" => "Задать панораму окружения посыла",
        "Set Surround Pan" => "Задать панораму окружения",
        "Set UI State" => "Задать состояние интерфейса",
        "Set Video Start" => "Задать начало видео",
        "Set Volume" => "Задать громкость",
        "Set Zoom" => "Задать масштаб",
        "Show Grid Lines" => "Показать линии сетки",
        "Shuffle Lock" => "Блокировка перестановки",
        "Snap to Grid" => "Привязка к сетке",
        "Solo Safe" => "Защита соло",
        "Spot" => "Привязка к точке",
        "Stop" => "Остановить",
        "Strip Silence Rectangles" => "Прямоугольники вырезания тишины",
        "Sub Counter" => "Дополнительный счётчик",
        "Tab" => "Табуляция",
        "Tempo Change" => "Смена темпа",
        "Tempo Change (BPM)" => "Смена темпа (BPM)",
        "Toggle Group Active" => "Включить/выключить группу",
        "Toggle Mix/Edit" => "Переключить микшер/правку",
        "Track Comments" => "Комментарии дорожки",
        "Track Input" => "Вход дорожки",
        "Track Output" => "Выход дорожки",
        "Track Timebase" => "База времени дорожки",
        "Track View" => "Вид дорожки",
        "Transport Status" => "Состояние транспорта",
        "Trim Clip" => "Подрезка клипа",
        "Undo" => "Отменить",
        "Unsaved Changes" => "Несохранённые изменения",
        "View Flags" => "Флаги вида",
        "Waveform Zoom" => "Масштаб формы волны",
        "Workspaces to Front" => "Рабочие среды на передний план",
        "Write Automation" => "Записать автоматизацию",
        "Write Trim Automation" => "Записать автоматизацию подстройки",
        "Zoom By" => "Масштабировать на",
        "Zoom In" => "Увеличить",
        "Zoom Out" => "Уменьшить",
        "Zoom Preset" => "Пресет масштаба",
        "Zoom Toggle" => "Переключить масштаб",
        "Zoom to Selection" => "Масштаб по выделению",
        "Close folder" => "Закрыть папку",
        "Divergence (0 = point source)" => "Дивергенция (0 = точечный источник)",
        "Elevation (height speakers)" => "Высота (верхние колонки)",
        "Follow Main Time Scale" => "Следовать основной шкале времени",
        "Hide automation" => "Скрыть автоматизацию",
        "Open folder" => "Открыть папку",
        "Send {which}" => "Посыл {which}",
        "Send {which} · Choose destination" => "Посыл {which} · Выберите назначение",
        "Show volume automation" => "Показать автоматизацию громкости",
        "Unfreeze" => "Разморозить",
        "Unknown vendor" => "Неизвестный производитель",
        "samples" => "сэмплы",
        "{v} {unit}" => "{v} {unit}",
        "Loop Rec" => "Цикл. запись",
        "MIDI Merge" => "Слияние MIDI",
        "Pre/Post" => "До/после",
        "0.5 seconds" => "0.5 секунды",
        "Path" => "Путь",
        "1 bar" => "1 такт",
        "1 foot" => "1 фут",
        "1 frame" => "1 кадр",
        "1 ms" => "1 мс",
        "1 sample" => "1 сэмпл",
        "1 second" => "1 секунда",
        "1 subframe" => "1 субкадр",
        "1/16 note" => "1/16 нота",
        "1/2 frame" => "1/2 кадра",
        "1/2 note" => "1/2 нота",
        "1/32 note" => "1/32 нота",
        "1/4 frame" => "1/4 кадра",
        "1/4 note" => "1/4 нота",
        "1/64 note" => "1/64 нота",
        "1/8 note" => "1/8 нота",
        "10 ms" => "10 мс",
        "10 samples" => "10 сэмплов",
        "100 ms" => "100 мс",
        "100 samples" => "100 сэмплов",
        "1000 samples" => "1000 сэмплов",
        "10000 samples" => "10000 сэмплов",
        "2 samples" => "2 сэмпла",
        "29.97 Drop" => "29.97 Drop",
        "5 frames" => "5 кадров",
        "59.94 Drop" => "59.94 Drop",
        "A bounce is already running" => "Сведение уже выполняется",
        "Audio files" => "Аудиофайлы",
        "Audio input: {what} {then}" => "Аудиовход: {what} {then}",
        "Audio output: {cause} {then}" => "Аудиовыход: {cause} {then}",
        "Automation mode" => "Режим автоматизации",
        "Bit depth" => "Разрядность",
        "Bounce cancelled" => "Сведение отменено",
        "CLIPS" => "КЛИПЫ",
        "COMMENTS" => "КОММЕНТАРИИ",
        "Change" => "Изменить",
        "Check the audio device, then use Reconnect audio device in Setup › Playback Engine." => {
            "Проверьте аудиоустройство, затем выполните «Подключить аудиоустройство заново» в Настройка › Система воспроизведения."
        }
        "Check the disk, then record again." => "Проверьте диск и запишите снова.",
        "Chords" => "Аккорды",
        "Clips" => "Клипы",
        "Clips/Markers" => "Клипы/маркеры",
        "Could not save the preset" => "Не удалось сохранить пресет",
        "Delete marker" => "Удалить маркер",
        "Delete note" => "Удалить ноту",
        "Dotted" => "С точкой",
        "Extend" => "Продлить",
        "Fills the selection on the selected tracks with a new clip." => "Заполняет выделение на выбранных дорожках новым клипом.",
        "Finish or cancel the bounce first" => "Сначала завершите или отмените сведение",
        "First" => "Первый",
        "First clip: {}" => "Первый клип: {}",
        "Fit To" => "Вписать в",
        "G major" => "Соль мажор",
        "GRID" => "СЕТКА",
        "GROUPS" => "ГРУППЫ",
        "Hide" => "Скрыть",
        "INSERTS A-E" => "ВСТАВКИ A–E",
        "INSERTS F-J" => "ВСТАВКИ F–J",
        "INSTRUMENT" => "ИНСТРУМЕНТ",
        "Last" => "Последний",
        "Length" => "Длина",
        "Location" => "Расположение",
        "Mute send" => "Заглушить посыл",
        "No Audio Units found" => "Плагины Audio Units не найдены",
        "No CLAP plugins found" => "Плагины CLAP не найдены",
        "No VST3 plugins found" => "Плагины VST3 не найдены",
        "No audio input: {e}" => "Нет аудиовхода: {e}",
        "No matches" => "Совпадений нет",
        "No track is record-enabled: click the R button on the track to record." => {
            "Ни одна дорожка не поставлена на запись: нажмите кнопку R на дорожке."
        }
        "Note" => "Нота",
        "Note velocity" => "Велосити ноты",
        "Nothing to record on yet: add a track with Track › New…, then click its R button." => {
            "Пока некуда записывать: добавьте дорожку через Дорожка › Создать… и нажмите на ней кнопку R."
        }
        "Number" => "Номер",
        "Number of Places" => "Число знаков",
        "On" => "Вкл",
        "PREAMP" => "ПРЕДУСИЛИТЕЛЬ",
        "Playback stopped: {cause} {then}" => "Воспроизведение остановлено: {cause} {then}",
        "Preset name" => "Имя пресета",
        "Processes the selected clips and replaces them with rendered audio." => "Обрабатывает выбранные клипы и заменяет их просчитанным аудио.",
        "REL GRID" => "ОТН. СЕТКА",
        "Reconnect it, then use Reconnect audio device in Setup › Playback Engine." => {
            "Подключите его снова, затем выполните «Подключить аудиоустройство заново» в Настройка › Система воспроизведения."
        }
        "Recording stopped: {cause} The take is kept up to there. {then}" => "Запись остановлена: {cause} Дубль сохранён до этого места. {then}",
        "Recording stopped: {what} The take is kept up to there. {then}" => "Запись остановлена: {what} Дубль сохранён до этого места. {then}",
        "Remove configuration" => "Удалить конфигурацию",
        "Render Clip Gain" => "Просчитать усиление клипа",
        "SENDS A-E" => "ПОСЫЛЫ A–E",
        "SENDS F-J" => "ПОСЫЛЫ F–J",
        "Search instruments…" => "Искать инструменты…",
        "Search plugins…" => "Искать плагины…",
        "Send level fader" => "Фейдер уровня посыла",
        "Slow Down" => "Замедлить",
        "Speed Up" => "Ускорить",
        "Start (ticks)" => "Начало (тики)",
        "Starting Number" => "Начальный номер",
        "Stop recording before recovering other work." => "Перед восстановлением другой работы остановите запись.",
        "TRACKS" => "ДОРОЖКИ",
        "The disk is too slow: this take has lost {lost} ms of input so far." => {
            "Диск слишком медленный: в этом дубле уже потеряно {lost} мс входного сигнала."
        }
        "Timebase: samples" => "База времени: сэмплы",
        "Timebase: ticks" => "База времени: тики",
        "Timecode rate" => "Частота таймкода",
        "Triplet" => "Триоль",
        "Type" => "Тип",
        "Use Reconnect audio device in Setup › Playback Engine, or restart SoundCraft." => {
            "Выполните «Подключить аудиоустройство заново» в Настройка › Система воспроизведения или перезапустите SoundCraft."
        }
        "Use Reconnect audio device in Setup › Playback Engine." => {
            "Выполните «Подключить аудиоустройство заново» в Настройка › Система воспроизведения."
        }
        "Whole note" => "Целая нота",
        "Window Configurations" => "Конфигурации окон",
        "Without a name, the clips keep their names." => "Если имя не задано, клипы сохраняют свои имена.",
        "audio on" => "аудио вкл.",
        "is unavailable" => "недоступно",
        "marker" => "маркер",
        "modified" => "изменено",
        "movie offline" => "видео недоступно",
        "no audio engine" => "нет аудиоподсистемы",
        "no audio input device" => "нет устройства аудиовхода",
        "no audio track is record-enabled" => "ни одна аудидорожка не поставлена на запись",
        "saved" => "сохранено",
        "selection" => "выделение",
        "send level" => "уровень посыла",
        "send mute" => "заглушение посыла",
        "send pan" => "панорама посыла",
        "silent clock" => "отсчёт без звука",
        "stop recording before changing the audio device" => "перед сменой аудиоустройства остановите запись",
        "stopped asking for audio" => "перестал запрашивать аудио",
        "the audio engine hit an internal error (see the log)" => "внутренняя ошибка аудиоподсистемы (см. журнал)",
        "Equal Power" => "Равная мощность",
        "Exponential" => "Экспоненциальная",
        "Linear" => "Линейная",
        "Logarithmic" => "Логарифмическая",
        "S-Curve" => "S-кривая",
        "Smart Tool" => "Умный инструмент",
        "blocks" => "блоки",
        "clip_gain" => "усиление_клипа",
        "notes" => "ноты",
        "regions" => "регионы",
        "waveform" => "форма волны",
        "mute" => "заглушение",
        "pan" => "панорама",
        "volume" => "громкость",
        "Amp Attack" => "Атака усилителя",
        "Amp Decay" => "Спад усилителя",
        "Amp Release" => "Восстановление усилителя",
        "Amp Sustain" => "Сустейн усилителя",
        "Asymmetry" => "Асимметрия",
        "Attack" => "Атака",
        "Auto Pan" => "Автопанорама",
        "Ceiling" => "Потолок",
        "Center" => "Центр",
        "Chorus" => "Хорус",
        "Closed Hat Decay" => "Спад закрытого хэта",
        "Comp" => "Комп",
        "Comp Attack" => "Атака компа",
        "Comp Makeup" => "Компенсация компа",
        "Comp Ratio" => "Степень компа",
        "Comp Release" => "Восстановление компа",
        "Comp Thresh" => "Порог компа",
        "Compressor/Limiter" => "Компрессор/лимитер",
        "Cutoff" => "Срез",
        "Cymbal Decay" => "Спад тарелки",
        "DC Rmv" => "Удал. DC",
        "De-Esser" => "Деэссер",
        "DeEss" => "Деэсс",
        "Decay" => "Спад",
        "Depth" => "Глубина",
        "Diffusion" => "Диффузия",
        "Direct Gain" => "Прямое усиление",
        "Direct Solo" => "Прямое соло",
        "Dither" => "Дизеринг",
        "Drive" => "Драйв",
        "Drum Synth" => "Синтезатор ударных",
        "Drums" => "Ударные",
        "EQ 1-Band" => "EQ 1-полосный",
        "EQ 7-Band" => "EQ 7-полосный",
        "EQ1" => "EQ1",
        "EQ7" => "EQ7",
        "Expander/Gate" => "Экспандер/гейт",
        "Feedback" => "Обратная связь",
        "Filter Attack" => "Атака фильтра",
        "Filter Decay" => "Спад фильтра",
        "Filter Env" => "Огибающая фильтра",
        "Filter Release" => "Восстановление фильтра",
        "Filter Sustain" => "Сустейн фильтра",
        "Fine" => "Точная",
        "Fine Tune" => "Точная настройка",
        "Flanger" => "Фленжер",
        "Freq" => "Част.",
        "FreqShft" => "СдвЧаст",
        "Frequency" => "Частота",
        "Frequency Shifter" => "Сдвиг частоты",
        "Gate" => "Гейт",
        "Gate Range" => "Диапазон гейта",
        "Gate Release" => "Восстановление гейта",
        "Gate Thresh" => "Порог гейта",
        "Glide" => "Скольжение",
        "HF Damping" => "Демпфирование ВЧ",
        "HF Freq" => "ВЧ част.",
        "HF Gain" => "ВЧ усил.",
        "HF Q" => "ВЧ Q",
        "HMF Freq" => "ВЧС част.",
        "HMF Gain" => "ВЧС усил.",
        "HMF Q" => "ВЧС Q",
        "HP Freq" => "ФВЧ част.",
        "HP Q" => "ФВЧ Q",
        "HPF" => "ФВЧ",
        "HPF Freq" => "ФВЧ част.",
        "High Freq" => "Выс. част.",
        "High Gain" => "Выс. усил.",
        "Highest Key" => "Верхняя клавиша",
        "Highest Velocity" => "Верхняя велосити",
        "Hold" => "Удержание",
        "Key Tracking" => "Слежение за клавишей",
        "Kick Decay" => "Спад бочки",
        "Kick Tune" => "Строй бочки",
        "Knee" => "Колено",
        "LF Freq" => "НЧ част.",
        "LF Gain" => "НЧ усил.",
        "LF Q" => "НЧ Q",
        "LMF Freq" => "НЧС част.",
        "LMF Gain" => "НЧС усил.",
        "LMF Q" => "НЧС Q",
        "LP Freq" => "ФНЧ част.",
        "LP Q" => "ФНЧ Q",
        "LPF" => "ФНЧ",
        "LPF Freq" => "ФНЧ част.",
        "Limit" => "Лимит",
        "Link to Tempo" => "Связать с темпом",
        "Listen" => "Слушать",
        "LoFi" => "LoFi",
        "Lookahead" => "Предпросмотр",
        "Loop End" => "Конец цикла",
        "Loop Start" => "Начало цикла",
        "Low Cut" => "Обрезка низа",
        "Low Freq" => "Низ. част.",
        "Low Gain" => "Низ. усил.",
        "Lower Gain" => "Нижнее усиление",
        "Lower Solo" => "Нижнее соло",
        "Lowest Key" => "Нижняя клавиша",
        "Lowest Velocity" => "Нижняя велосити",
        "MF Freq" => "СЧ част.",
        "MF Gain" => "СЧ усил.",
        "MF Q" => "СЧ Q",
        "Makeup" => "Компенсация",
        "Manual" => "Вручную",
        "Manual Trigger" => "Ручной запуск",
        "Max" => "Макс.",
        "Maximizer" => "Максимайзер",
        "Mid Freq" => "Серед. част.",
        "Mid Gain" => "Серед. усил.",
        "Mid Q" => "Серед. Q",
        "Mod Delay" => "Мод. задержка",
        "Mod Depth" => "Глубина модуляции",
        "Mod Rate" => "Частота модуляции",
        "ModDly" => "МодЗад",
        "Noise" => "Шум",
        "Noise Shaping" => "Формирование шума",
        "Open Hat Decay" => "Спад открытого хэта",
        "Osc 2 Detune" => "Расстройка осц. 2",
        "Osc 2 Pitch" => "Высота осц. 2",
        "Osc Mix" => "Микс осцилляторов",
        "Phaser" => "Фейзер",
        "Pitch" => "Высота",
        "Pitch Shifter" => "Сдвиг высоты",
        "Plate" => "Пластина",
        "Plate Reverb" => "Пластинчатая реверберация",
        "Pre-Delay" => "Предзадержка",
        "Q" => "Q",
        "Range" => "Диапазон",
        "Rate" => "Частота",
        "Rate (BPM)" => "Частота (BPM)",
        "Ratio" => "Степень",
        "Rectifier" => "Выпрямитель",
        "Rectify" => "Выпрямление",
        "Release" => "Восстановление",
        "Resonance" => "Резонанс",
        "Ring Modulator" => "Кольцевой модулятор",
        "RingMod" => "КольцМод",
        "Room" => "Комната",
        "Room Reverb" => "Комнатная реверберация",
        "Root Note" => "Основной тон",
        "SC HPF" => "ФВЧ сайдчейна",
        "SC HPF Freq" => "Част. ФВЧ сайдчейна",
        "Sample Start" => "Начало сэмпла",
        "Sampler" => "Сэмплер",
        "Satur" => "Сатур",
        "Saturator" => "Сатуратор",
        "SigGen" => "ГенСигн",
        "Size" => "Размер",
        "Snare Decay" => "Спад рабочего",
        "Snare Snappy" => "Щелчок рабочего",
        "Snare Tune" => "Строй рабочего",
        "Spread" => "Ширина",
        "Strip" => "Линейка",
        "SubHarm" => "СубГарм",
        "SubSynth" => "СубСинт",
        "Subharmonic" => "Субгармоника",
        "Subtractive Synth" => "Субтрактивный синтезатор",
        "Sustain" => "Сустейн",
        "TShift" => "СдвВрем",
        "Threshold" => "Порог",
        "Time" => "Время",
        "Tom Decay" => "Спад тома",
        "Tom Tune" => "Строй тома",
        "Tone" => "Тембр",
        "Upper Gain" => "Верхнее усиление",
        "Upper Solo" => "Верхнее соло",
        "Velocity Sens" => "Чувств. к велосити",
        "Wet Solo" => "Соло обработки",
        "Width" => "Ширина",
        "invert" => "инверсия",
        "{sr} Hz{note}" => "{sr} Гц{note}",
        "Autosave failed: {e}" => "Ошибка автосохранения: {e}",
        "Bounced {} (peak {:.1} dBFS, {:.1} LUFS)" => "Сведено {} (пик {:.1} dBFS, {:.1} LUFS)",
        "Cannot record: {err}" => "Невозможно записать: {err}",
        "Cannot record: no MIDI input device is connected (Setup > Playback Engine lists them)" => {
            "Невозможно записать: не подключено устройство MIDI-входа (список в Настройка > Система воспроизведения)"
        }
        "Nothing was recorded: the record-enabled tracks received no input" => {
            "Ничего не записано: дорожки, поставленные на запись, не получили сигнала"
        }
        "MIDI input was dropped during the take: it is incomplete, and notes held at that point end there" => {
            "Во время дубля потерян MIDI-вход: дубль неполный, удержанные в этот момент ноты обрываются"
        }
        "The audio engine did not answer when the pass ended: the last MIDI notes played may be missing from the take" => {
            "Аудиоподсистема не ответила по окончании прохода: последние сыгранные MIDI-ноты могут отсутствовать в дубле"
        }
        "Cannot record: the audio engine has not finished the previous record pass yet (is the audio device running?)" => {
            "Невозможно записать: аудиоподсистема ещё не завершила предыдущий проход записи (устройство аудио запущено?)"
        }
        "All MIDI" => "Весь MIDI",
        "Channel" => "Канал",
        "MIDI input" => "MIDI-вход",
        "All devices" => "Все устройства",
        "No MIDI input device found" => "Устройство MIDI-входа не найдено",
        "{name} (not connected)" => "{name} (не подключено)",
        "Click to add a MIDI clip to {name} at the insertion point." => "Щёлкните, чтобы добавить MIDI-клип на {name} в точку вставки.",
        "Could not open {path}: {e}" => "Не удалось открыть {path}: {e}",
        "Couldn't recover “{name}”: {e}" => "Не удалось восстановить «{name}»: {e}",
        "Exported {} clip(s) to {}" => "Экспортировано клипов: {} в {}",
        "Imported {name}" => "Импортировано: {name}",
        "Opened {name}" => "Открыто: {name}",
        "Opened {name} ({missing} missing media)" => "Открыто: {name} (отсутствует медиафайлов: {missing})",
        "Redo {l}" => "Повторить {l}",
        "Saved preset {clean}" => "Сохранён пресет {clean}",
        "Undo {l}" => "Отменить {l}",
        "automation filesystem access is not granted: read authority is absent: {shown_path}" => {
            "нет доступа к файловой системе автоматизации: нет права на чтение: {shown_path}"
        }
        "automation filesystem access is not granted: write authority is absent: {shown_path}" => {
            "нет доступа к файловой системе автоматизации: нет права на запись: {shown_path}"
        }
        "automation path rejected: a link that leads nowhere: {}" => "путь автоматизации отклонён: ссылка никуда не ведёт: {}",
        "automation path rejected: cannot resolve {}: {e}" => "путь автоматизации отклонён: не удаётся разрешить {}: {e}",
        "automation path rejected: outside the read root {root}: {shown_path}" => {
            "путь автоматизации отклонён: вне корня чтения {root}: {shown_path}"
        }
        "automation path rejected: outside the read roots {}: {shown_path}" => "путь автоматизации отклонён: вне корней чтения {}: {shown_path}",
        "automation path rejected: outside the write root {root}: {shown_path}" => {
            "путь автоматизации отклонён: вне корня записи {root}: {shown_path}"
        }
        "automation path rejected: outside the write roots {}: {shown_path}" => "путь автоматизации отклонён: вне корней записи {}: {shown_path}",
        "automation path rejected: parent traversal below a folder that doesn't exist: {}" => {
            "путь автоматизации отклонён: переход на уровень выше несуществующей папки: {}"
        }
        "automation path rejected: path is empty" => "путь автоматизации отклонён: путь пуст",
        "automation path rejected: reserved device names are not allowed: {}" => {
            "путь автоматизации отклонён: зарезервированные имена устройств запрещены: {}"
        }
        "internal error (see the log)" => "внутренняя ошибка (см. журнал)",
        "make an edit selection first" => "сначала сделайте выделение в окне редактирования",
        "no automation has been copied" => "автоматизация не скопирована",
        "no clip effects have been copied" => "эффекты клипа не скопированы",
        "no clip gain has been copied" => "усиление клипа не скопировано",
        "no markers on the clipboard" => "в буфере обмена нет маркеров",
        "no previous selection to restore" => "нет предыдущего выделения для восстановления",
        "no selected clip has a sync point" => "ни у одного выбранного клипа нет точки синхронизации",
        "not opened: the path is not valid" => "не открыто: путь недействителен",
        "nothing is selected" => "ничего не выделено",
        "nothing to redo" => "нечего повторить",
        "nothing to undo" => "нечего отменить",
        "score too large: over {} bytes" => "партитура слишком большая: больше {} байт",
        "select a clip in the Clip List" => "выберите клип в списке клипов",
        "select clips or files in the Clip List" => "выберите клипы или файлы в списке клипов",
        "the clipboard is empty" => "буфер обмена пуст",
        "the session has no tracks" => "в сессии нет дорожек",
        "the session has not been saved" => "сессия не сохранена",
        "Loop-recorded {} take(s)" => "Записано в цикле дублей: {}",
        "Recorded {} clip(s)" => "Записано клипов: {}",
        "Recovered “{name}”. Save it to keep the changes." => "Восстановлено «{name}». Сохраните, чтобы оставить изменения.",
        "Recovered “{name}”, but {n} audio file(s) are missing. Save it to keep the changes." => {
            "Восстановлено «{name}», но отсутствует аудиофайлов: {n}. Сохраните, чтобы оставить изменения."
        }
        "SoundCraft hit an internal error (see the log). Your changes were autosaved: save them, then restart SoundCraft." => {
            "Внутренняя ошибка SoundCraft (см. журнал). Изменения автосохранены: сохраните их и перезапустите SoundCraft."
        }
        "SoundCraft hit an internal error (see the log). Restart SoundCraft to be safe." => {
            "Внутренняя ошибка SoundCraft (см. журнал). Перезапустите SoundCraft, чтобы не потерять данные."
        }
        "Panel layout could not be restored: {error}" => "Не удалось восстановить расположение панелей: {error}",
        "Panel move was not applied: {error}" => "Перемещение панели не применено: {error}",
        "Panel windows could not be arranged: {error}" => "Не удалось упорядочить окна панелей: {error}",
        "{name} on {track} put out invalid audio, so it is bypassed until playback stops or starts again." => {
            "{name} на {track} выдал некорректное аудио, поэтому включён обход до остановки или нового запуска воспроизведения."
        }
        "{} pan {}" => "{} панорама {}",
        "Comments for {}" => "Комментарии для {}",
        "{} volume" => "{} громкость",
        "{name} · Send {letter}" => "{name} · Посыл {letter}",
        "{name} send level" => "Уровень посыла {name}",
        "Type to search preferences" => "Введите текст для поиска в настройках",
        "{name} loaded into the sampler" => "{name} загружен в сэмплер",
        "SoundCraft Preferences" => "Настройки SoundCraft",
        "This preference is not available yet." => "Этот параметр пока недоступен.",
        "Additional Empty Bars in the Score Editor" => "Дополнительные пустые такты в редакторе партитуры",
        "Add New Playlists" => "Добавлять новые плейлисты",
        "Adjusting Pinned Area Resizes Tracks" => "Изменение закреплённой области меняет размер дорожек",
        "Advanced Meter Type Settings" => "Дополнительные настройки типа индикатора",
        "Advanced Video Logging" => "Расширенный журнал видео",
        "After Every Pass" => "После каждого прохода",
        "After Write Pass, Switch To" => "После прохода записи переключать на",
        "All Files" => "Все файлы",
        "Allow External Track-Arm Commands in Local Mode" => "Разрешить внешние команды постановки на запись в локальном режиме",
        "Allow External Transport Commands in Local Mode" => "Разрешить внешние команды транспорта в локальном режиме",
        "Allow Latch Prime in Stop" => "Разрешить подготовку фиксации в стопе",
        "Allow Sends to Persist During Low-Latency Monitoring" => "Сохранять посылы при мониторинге с низкой задержкой",
        "All — Summed" => "Все — сумма",
        "Always Fill Channel Strips when Banking" => "Всегда заполнять канальные линейки при переключении банков",
        "Always On" => "Всегда вкл.",
        "Always Show Assignable Knob Highlight" => "Всегда подсвечивать назначаемую ручку",
        "Always Use 32-bit" => "Всегда использовать 32 бит",
        "Anonymous Usage Data" => "Анонимные данные об использовании",
        "ARA" => "ARA",
        "At Bottom" => "Снизу",
        "At Insertion or Selection" => "В точке вставки или выделения",
        "At Timecode Lock" => "При захвате таймкода",
        "Audio During Fast Forward and Rewind" => "Звук при перемотке вперёд и назад",
        "Audio Engine Errors Stop All Linked Systems" => "Ошибки аудиоподсистемы останавливают все связанные системы",
        "Audio Track Record Lock" => "Блокировка записи аудидорожек",
        "Auto Accept Adjust Bounds" => "Автопринятие подстройки границ",
        "Auto-Adjust Pinned Area for Tracks" => "Автоподстройка закреплённой области для дорожек",
        "Auto Backup" => "Автосохранение",
        "Auto Insert Default Plugins from Control Surfaces" => "Автоматически вставлять плагины по умолчанию с контрольных поверхностей",
        "Automatically Copy Files on Import" => "Автоматически копировать файлы при импорте",
        "Automatically Create Click Track in New Sessions" => "Автоматически создавать дорожку щелчка в новых сессиях",
        "Automatically Create Fades" => "Автоматически создавать фейды",
        "Automatically Download New Shared Tracks" => "Автоматически загружать новые общие дорожки",
        "Automatic Analysis on Tick-Based Tracks" => "Автоматический анализ на дорожках с базой в тиках",
        "Automation Glide Time" => "Время сглаживания автоматизации",
        "Automation Match Time" => "Время согласования автоматизации",
        "Auto-Name Memory Locations when Playing" => "Автоимена ячеек памяти при воспроизведении",
        "Auto-Name Separated Clips" => "Автоимена разделённых клипов",
        "Auto-Switch Input Language" => "Автопереключение языка ввода",
        "Back/Forward Amount" => "Величина шага назад/вперёд",
        "Back/Forward Time Scale" => "Шкала времени шага назад/вперёд",
        "Backup Every" => "Резервная копия каждые",
        "Basics" => "Основные",
        "C3" => "C3",
        "C4" => "C4",
        "Calibration Reference Level" => "Опорный уровень калибровки",
        "Category & Manufacturer" => "Категория и производитель",
        "Change Documentation and Settings Location" => "Изменить расположение документации и настроек",
        "Change Project Media Cache Location" => "Изменить расположение кэша медиафайлов проекта",
        "Change Sound Libraries Location" => "Изменить расположение звуковых библиотек",
        "Classic" => "Классическая",
        "Clip Auto Fade In/Out Length" => "Длина автонарастания/затухания клипа",
        "Clip Gain Nudge Value" => "Величина сдвига усиления клипа",
        "Clip Indication" => "Индикация клипов",
        "Clip List Selection Follows Edit Selection" => "Выделение в списке клипов следует за выделением правки",
        "Cloud Storage Services" => "Облачные хранилища",
        "Coalesce when Removing Members from a VCA Group" => "Объединять при удалении участников из группы VCA",
        "Color Break High" => "Верхний порог цвета",
        "Color Break Low" => "Нижний порог цвета",
        "Commit" => "Зафиксировать",
        "Compensate Hardware Inputs" => "Компенсировать аппаратные входы",
        "Compensate Side Chains" => "Компенсировать сайдчейны",
        "Compressor/Limiter Only" => "Только компрессор/лимитер",
        "Console-Style Input Monitoring Indicators" => "Индикаторы мониторинга входа в стиле консоли",
        "Controlled Device Type" => "Тип управляемого устройства",
        "Controllers" => "Контроллеры",
        "Convert Copied Files to Session Format" => "Преобразовывать скопированные файлы в формат сессии",
        "Convert Imported WAV Files to Broadcast Wave" => "Преобразовывать импортируемые WAV в Broadcast Wave",
        "Create New Playlists when Loop Recording" => "Создавать новые плейлисты при циклической записи",
        "Current Session 5.x to 7.x/9.x" => "Текущая сессия 5.x в 7.x/9.x",
        "Current Session 7.x/9.x to 5.x" => "Текущая сессия 7.x/9.x в 5.x",
        "Current Session Fold Down" => "Свёртка текущей сессии",
        "Current Session Includes LFE in Fold Down" => "Текущая сессия включает LFE в свёртку",
        "Current Session Surround to Stereo" => "Текущая сессия: окружение в стерео",
        "Custom Fast Forward/Rewind Speed" => "Своя скорость перемотки вперёд/назад",
        "Custom Shuttle Lock Speed" => "Своя скорость фиксации шаттла",
        "Data Collection and Personalization" => "Сбор данных и персонализация",
        "Default Automatic Naming to English" => "Автоимена по умолчанию на английском",
        "Default Clip Color Coding" => "Цветовая кодировка клипов по умолчанию",
        "Default Crossfade" => "Перекрёстное затухание по умолчанию",
        "Default Dynamics" => "Динамика по умолчанию",
        "Default Dynamics Insert Slot" => "Слот вставки динамики по умолчанию",
        "Default EQ" => "EQ по умолчанию",
        "Default EQ Insert Slot" => "Слот вставки EQ по умолчанию",
        "Default Fade In" => "Нарастание по умолчанию",
        "Default Fade Out" => "Затухание по умолчанию",
        "Default Handle Length" => "Длина хендлов по умолчанию",
        "Default Input Gain" => "Входное усиление по умолчанию",
        "Default Plugin" => "Плагин по умолчанию",
        "Default Settings" => "Настройки по умолчанию",
        "Default Sliced-Loop Fade" => "Фейд нарезанного цикла по умолчанию",
        "Default Track Color Coding" => "Цветовая кодировка дорожек по умолчанию",
        "Degree of Thinning" => "Степень прореживания",
        "Delay after Play Command" => "Задержка после команды воспроизведения",
        "Delay before Locking to Longitudinal Timecode" => "Задержка перед захватом продольного таймкода",
        "Delay before Locking to Serial Timecode" => "Задержка перед захватом последовательного таймкода",
        "Delay Compensation for External Devices" => "Компенсация задержки внешних устройств",
        "Desktop Drag-and-Drop Conforms to Session Tempo" => "Перетаскивание с рабочего стола подстраивается под темп сессии",
        "Destructive Punch File Length" => "Длина файла деструктивного панча",
        "Detailed Tool Tips" => "Подробные подсказки",
        "Digital VU" => "Цифровой VU",
        "Direct to Rear Surrounds" => "Напрямую на тыловые каналы окружения",
        "Disable DSP Mode when Disabling Record and Input" => "Отключать режим DSP при снятии записи и входа",
        "Disabled While Looping" => "Отключено во время цикла",
        "Disable Input Monitoring when Disarming a Stopped Track" => "Отключать мониторинг входа при снятии с записи остановленной дорожки",
        "Display" => "Отображение",
        "Display Events as Modified by Real-Time Properties" => "Показывать события с учётом свойств в реальном времени",
        "Display Waveforms in Low Resolution While Loading" => "Показывать формы волны в низком разрешении во время загрузки",
        "Docked MIDI Editor" => "Закреплённый MIDI-редактор",
        "Do Not Convert Sample Rate on Import" => "Не преобразовывать частоту дискретизации при импорте",
        "Double-Clicking a MIDI Clip Opens" => "Двойной щелчок по MIDI-клипу открывает",
        "Double-Clicking an Audio Clip Opens" => "Двойной щелчок по аудиоклипу открывает",
        "Double-Click Selects Automation Breakpoints" => "Двойной щелчок выделяет точки автоматизации",
        "Downmix to Surrounds" => "Даунмикс в окружение",
        "DSP Management" => "Управление DSP",
        "Dynamic Transport Follows Selection During Playback" => "Динамический транспорт следует за выделением во время воспроизведения",
        "Editing" => "Правка",
        "Edit Insertion Follows Scrub and Shuttle" => "Точка вставки следует за скрабом и шаттлом",
        "Edit Selection Follows Clip List Selection" => "Выделение правки следует за выделением в списке клипов",
        "Edit Window Default Length" => "Длина окна редактирования по умолчанию",
        "Edit Window Follows Banking" => "Окно редактирования следует за банками",
        "Edit Window Follows Selection" => "Окно редактирования следует за выделением",
        "Enable Analog Console Processing in New Sessions" => "Включать обработку аналоговой консоли в новых сессиях",
        "Enable Automation in Record" => "Включать автоматизацию при записи",
        "Enable DSP Mode for Record-Armed or Input-Monitored Tracks" => "Включать режим DSP для дорожек на записи или с мониторингом входа",
        "Enable Elastic Audio on New Tracks" => "Включать эластичное аудио на новых дорожках",
        "Enable GPU Processing" => "Включить обработку на GPU",
        "Enable Session File Auto Backup" => "Включить автосохранение файла сессии",
        "Enable Track Notes Dialog" => "Включить диалог заметок дорожки",
        "English" => "Английский",
        "Portuguese (Brazil)" => "Португальский (Бразилия)",
        "Russian" => "Русский",
        "key:Space" => "клавиша:Пробел",
        "key:Up" => "клавиша:Вверх",
        "key:Down" => "клавиша:Вниз",
        "key:Left" => "клавиша:Влево",
        "key:Right" => "клавиша:Вправо",
        "SHUFFLE" => "ПЕРЕСТАНОВКА",
        "SLIP" => "СКОЛЬЖЕНИЕ",
        "SPOT" => "ПРИВЯЗКА",
        "Shuffle is locked ({cmd}-click to unlock)" => "Перестановка заблокирована ({cmd}-щелчок, чтобы разблокировать)",
        "Shuffle mode ({fkey}); {cmd}-click locks it out" => "Режим перестановки ({fkey}); {cmd}-щелчок блокирует его",
        "Grid mode ({fkey}; again for Relative); Shift-click: Snap to Grid in the other modes" => {
            "Режим сетки ({fkey}; ещё раз — относительная); Shift-щелчок: привязка к сетке в других режимах"
        }
        "Slip mode ({fkey}); Shift-click adds Snap to Grid" => "Режим скольжения ({fkey}); Shift-щелчок включает привязку к сетке",
        "Spot mode ({fkey}); Shift-click adds Snap to Grid" => "Режим привязки ({fkey}); Shift-щелчок включает привязку к сетке",
        "New Tracks… ({})" => "Новые дорожки… ({})",
        "EQ and Dynamics Cycling Starts at Insert" => "Перебор EQ и динамики начинается со вставки",
        "Expander/Gate Only" => "Только экспандер/гейт",
        "Factory Default" => "Заводское значение",
        "Fades Dialog Preview Post-Roll" => "Постролл прослушивания в диалоге фейдов",
        "Fades Dialog Preview Pre-Roll" => "Преролл прослушивания в диалоге фейдов",
        "First Invite Shares All Tracks" => "Первое приглашение открывает доступ ко всем дорожкам",
        "Fit to Window" => "Вписать в окно",
        "Follow Session Settings" => "Следовать настройкам сессии",
        "Function Tool Tips" => "Подсказки функций",
        "Gain Reduction Meter Type" => "Тип индикатора снижения усиления",
        "General Color" => "Общий цвет",
        "Global MIDI Playback Offset" => "Глобальное смещение воспроизведения MIDI",
        "Handle Length" => "Длина хендлов",
        "High" => "Высокий",
        "Highest" => "Наивысший",
        "Horizontal Zoom" => "Горизонтальный масштаб",
        "Ignore Track Arming" => "Игнорировать постановку дорожек на запись",
        "Import Sliced Loops as Clip Groups" => "Импортировать нарезанные циклы как группы клипов",
        "Include Control Changes in Undo Queue" => "Включать изменения контроллеров в очередь отмены",
        "Include Sends in Trim Mode" => "Включать посылы в режим подстройки",
        "Infinite" => "Бесконечно",
        "Integration Time" => "Время интегрирования",
        "Joining a Project Downloads All Shared Tracks" => "Присоединение к проекту загружает все общие дорожки",
        "K-12" => "K-12",
        "K-14" => "K-14",
        "K-20" => "K-20",
        "Keep Most Recent Session Backups" => "Хранить последние резервные копии сессии",
        "Keep Unused Folders on Session Close" => "Сохранять неиспользуемые папки при закрытии сессии",
        "Latch Audio Tracks" => "Фиксация аудидорожек",
        "Latch Fast Forward and Rewind" => "Фиксация перемотки вперёд и назад",
        "Latch Switch Controls in Touch Mode" => "Фиксировать переключатели в режиме касания",
        "Latch Until Next Event" => "Фиксация до следующего события",
        "Levels of Undo" => "Уровней отмены",
        "Linear Extended" => "Линейная расширенная",
        "Linked Systems" => "Связанные системы",
        "Link Object and Audio Recording" => "Связать запись объекта и аудио",
        "Link Record and Play Faders" => "Связать фейдеры записи и воспроизведения",
        "Live Peak" => "Пик в реальном времени",
        "Live RMS" => "RMS в реальном времени",
        "Local Waveform Cache Versions" => "Локальные версии кэша формы волны",
        "Lock File Extension" => "Блокировать расширение файла",
        "Logging" => "Журнал",
        "Machine Chases Memory Location" => "Машина следует за ячейкой памяти",
        "Machine Control" => "Управление машиной",
        "Machine Cues Intelligently" => "Интеллектуальный переход машины",
        "Machine Follows Edit Insertion and Scrub" => "Машина следует за точкой вставки и скрабом",
        "Manually" => "Вручную",
        "Marker Colors" => "Цвета маркеров",
        "Master Meters" => "Мастер-индикаторы",
        "Metering" => "Индикация",
        "Meter Type" => "Тип индикатора",
        "Middle C" => "Нота до первой октавы",
        "MIDI Beat Clock" => "MIDI Beat Clock",
        "MIDI Input Monitoring Follows Selected Track" => "Мониторинг MIDI-входа следует за выбранной дорожкой",
        "MIDI Merge Release Mode" => "Режим отпускания слияния MIDI",
        "MIDI Note 60" => "MIDI-нота 60",
        "MIDI Note Color Shows Velocity" => "Цвет MIDI-ноты показывает велосити",
        "MIDI Notes and Controllers" => "MIDI-ноты и контроллеры",
        "MIDI / Score Editor Display" => "Отображение MIDI / редактора партитуры",
        "MIDI Timecode" => "MIDI-таймкод",
        "Minimum Sync Delay" => "Минимальная задержка синхронизации",
        "Miscellaneous" => "Разное",
        "Mixing" => "Микширование",
        "Mix Window Follows Banking" => "Окно микшера следует за банками",
        "Mix Window Follows Selection" => "Окно микшера следует за выделением",
        "Modern" => "Современная",
        "Mouse Wheel Scrolling Snaps to Track" => "Прокрутка колесом привязывается к дорожке",
        "Mute Record-Armed Tracks While Stopped" => "Заглушать поставленные на запись дорожки в стопе",
        "Name Dialog" => "Диалог имени",
        "New Session 5.x to 7.x/9.x" => "Новая сессия 5.x в 7.x/9.x",
        "New Session 7.x/9.x to 5.x" => "Новая сессия 7.x/9.x в 5.x",
        "New Session Fold Down" => "Свёртка новой сессии",
        "New Session Includes LFE in Fold Down" => "Новая сессия включает LFE в свёртку",
        "New Session Surround to Stereo" => "Новая сессия: окружение в стерео",
        "New Tracks Are Shared" => "Новые дорожки становятся общими",
        "New Tracks Default to Tick Timebase" => "Новые дорожки по умолчанию с базой в тиках",
        "No Change" => "Без изменений",
        "No Files" => "Нет файлов",
        "Noise Burst Peak Protection" => "Защита от пиков шумовых выбросов",
        "Non-Linear Device" => "Нелинейное устройство",
        "Non-Linear Transport Error Suppression" => "Подавление ошибок нелинейного транспорта",
        "Note Display" => "Отображение нот",
        "Number Keys 1–5 Control" => "Клавиши 1–5 управляют",
        "Numeric Keypad" => "Цифровая клавиатура",
        "Offline Processing" => "Офлайн-обработка",
        "On Exiting Trim Mode" => "При выходе из режима подстройки",
        "Online Recording Starts" => "Начало записи онлайн",
        "Open Unresourced DSP Plugins as Native" => "Открывать DSP-плагины без ресурсов как нативные",
        "Organize Plugin Menus By" => "Группировать меню плагинов по",
        "Organize Track I/O Menus By" => "Группировать меню входов/выходов дорожек по",
        "Original Track Height While Pinned" => "Исходная высота дорожки при закреплении",
        "Parallel Task Optimization" => "Оптимизация параллельных задач",
        "Peak / Clip" => "Пик / клиппинг",
        "Peak Hold" => "Удержание пика",
        "Pencil Resolution for Controller Data" => "Разрешение карандаша для данных контроллера",
        "Personalize the Experience" => "Персонализировать работу",
        "Play Start Follows Timeline Selection" => "Начало воспроизведения следует за выделением таймлайна",
        "Play Start Latency" => "Задержка начала воспроизведения",
        "Plugin Controls Default to Auto-Enabled" => "Элементы плагинов по умолчанию включены в автоматизацию",
        "Polyphonic" => "Полифонический",
        "PPM BBC" => "PPM BBC",
        "PPM Digital" => "PPM Digital",
        "PPM DIN" => "PPM DIN",
        "PPM EBU" => "PPM EBU",
        "PPM Nordic" => "PPM Nordic",
        "Preserve Fades when Editing" => "Сохранять фейды при правке",
        "Prevent Others from Overwriting an Open Session" => "Запретить другим перезаписывать открытую сессию",
        "Prevent Tearing" => "Предотвращать разрывы изображения",
        "Priority Compressor/Limiter" => "Приоритет компрессора/лимитера",
        "Priority Expander/Gate" => "Приоритет экспандера/гейта",
        "Processing" => "Обработка",
        "Processor" => "Процессор",
        "Punch In Frame Offset" => "Смещение кадра входа панча",
        "Punch Out Frame Offset" => "Смещение кадра выхода панча",
        "Punch Recording Crossfade Length" => "Длина перекрёстного затухания при панч-записи",
        "Randomize Marker Color Upon Creation" => "Случайный цвет маркера при создании",
        "Recall Memory Location at Original Track" => "Вызывать ячейку памяти на исходной дорожке",
        "Receive Play Selections" => "Принимать выделения воспроизведения",
        "Receive Solos" => "Принимать соло",
        "Record Enable Buttons" => "Кнопки готовности к записи",
        "Reduce Visual Effects" => "Уменьшить визуальные эффекты",
        "Remote Mode" => "Удалённый режим",
        "Remove Range Selection after Opening a MIDI or Score Editor" => "Снимать выделение диапазона после открытия MIDI- или нотного редактора",
        "Remove Range Selection after Zooming In" => "Снимать выделение диапазона после увеличения",
        "Rendered File Bit Depth" => "Разрядность просчитанного файла",
        "Reserve Voices for Preview in Context" => "Резервировать голоса для прослушивания в контексте",
        "Reset Advanced Meter Settings" => "Сбросить дополнительные настройки индикатора",
        "Reset “Don’t Show This Again” Settings" => "Сбросить настройки «Больше не показывать»",
        "Reset Logging" => "Сбросить журнал",
        "RMS" => "RMS",
        "Routing Coefficients" => "Коэффициенты маршрутизации",
        "Sample Peak" => "Пик сэмпла",
        "Sample Rate Conversion Quality" => "Качество преобразования частоты дискретизации",
        "Save Logs" => "Сохранить журналы",
        "Scroll to Track Banks Controllers" => "Прокрутка к дорожке переключает банки контроллеров",
        "Send Fully Overlapped Clips to a Playlist While Editing" => "Отправлять полностью перекрытые клипы в плейлист при правке",
        "Send Fully Overlapped Clips to a Playlist While Recording" => "Отправлять полностью перекрытые клипы в плейлист при записи",
        "Send Pans Default to Follow Main Pan" => "Панорамы посылов по умолчанию следуют за основной",
        "Sends Default to" => "Посылы по умолчанию",
        "Separate Clip Operates on All Related Takes" => "Разделение клипа действует на все связанные дубли",
        "Separate Grid Settings when Zoomed In" => "Отдельные настройки сетки при увеличении",
        "Set Servo Lock at Play" => "Захватывать сервопривод при воспроизведении",
        "Show Dashboard After Closing a Session" => "Показывать панель сессии после закрытия сессии",
        "Show Dashboard Window at Startup" => "Показывать окно панели сессии при запуске",
        "Show Insert Assignment Gain Reduction Meter" => "Показывать индикатор снижения усиления назначения вставки",
        "Show Marker Lane Colors in Timeline Rulers" => "Показывать цвета дорожек маркеров на линейках таймлайна",
        "Show Marker Lane Colors in Tracks" => "Показывать цвета дорожек маркеров на дорожках",
        "Show Send Assignment Level Meter" => "Показывать индикатор уровня назначения посыла",
        "Show Sound Libraries in Workspace Locations" => "Показывать звуковые библиотеки в расположениях рабочей среды",
        "Show Target Playlists after Sending a Clip Selection" => "Показывать целевые плейлисты после отправки выделения клипов",
        "Show Track Gain Reduction Meter" => "Показывать индикатор снижения усиления дорожки",
        "Shuttle" => "Шаттл",
        "Slewing" => "Плавный переход",
        "Small" => "Маленький",
        "Smart Tool Fade Adjustment" => "Настройка фейда умным инструментом",
        "Smooth and Thin Data after Pass" => "Сглаживать и прореживать данные после прохода",
        "Solo Independent of Linked State" => "Соло независимо от состояния связи",
        "Some" => "Некоторые",
        "Standard VCA Logic for Group Attributes" => "Стандартная логика VCA для атрибутов группы",
        "Steep Breakpoint Smoothing Time" => "Время сглаживания крутых точек",
        "Stop at Shuttle Speed Zero" => "Останавливать при нулевой скорости шаттла",
        "Suppress Automation Write-To Warnings" => "Скрывать предупреждения записи автоматизации",
        "Suppress Name Dialog when Creating New Playlists" => "Не показывать диалог имени при создании плейлистов",
        "Tab Respects Breakpoints in Automation Lanes" => "Tab учитывает точки на полосах автоматизации",
        "Tagged Loop Files Only" => "Только файлы циклов с метками",
        "Time Compression / Expansion" => "Сжатие / растяжение времени",
        "Timeline Insertion and Play Start Follow Playback" => "Точка вставки таймлайна и начало воспроизведения следуют за воспроизведением",
        "Time Mode" => "Режим времени",
        "Time Stretch" => "Растяжение времени",
        "Touch Timeout" => "Тайм-аут касания",
        "Track and Master Meter Types" => "Типы индикаторов дорожек и мастера",
        "Track and Master Meter Types Linked" => "Типы индикаторов дорожек и мастера связаны",
        "Track Collaboration" => "Совместная работа над дорожками",
        "Track Meters" => "Индикаторы дорожек",
        "Track Position Numbers Stay with Hidden Tracks" => "Номера позиций остаются у скрытых дорожек",
        "Track Type" => "Тип дорожки",
        "Transmit Play Selections" => "Передавать выделения воспроизведения",
        "Transmit Solos" => "Передавать соло",
        "Transport Record Lock" => "Блокировка записи транспорта",
        "UI Theme" => "Тема интерфейса",
        "Use Absolute Pan Linking" => "Абсолютная связь панорам",
        "Use F11 for Wait for Note" => "F11 — ожидание ноты",
        "Use MIDI to Tap Tempo" => "Задавать темп касанием по MIDI",
        "User Media and Settings Location" => "Расположение пользовательских медиафайлов и настроек",
        "Use Separate Play and Stop Keys" => "Отдельные клавиши воспроизведения и останова",
        "Vertical MIDI Zoom" => "Вертикальный масштаб MIDI",
        "VU" => "VU",
        "Warnings & Dialogs" => "Предупреждения и диалоги",
        "Whole File" => "Весь файл",
        "Zoom Presets" => "Пресеты масштаба",
        "Zoom Toggle Follows Edit Selection" => "Переключение масштаба следует за выделением правки",
        "System" => "Система",
        "Light" => "Светлая",
        "Dark" => "Тёмная",
        "Tracks and Groups" => "Дорожки и группы",
        "MEMORY LOCATIONS" => "ЯЧЕЙКИ ПАМЯТИ",
        "UNDO HISTORY" => "ИСТОРИЯ ОТМЕН",
        "Import Audio" => "Импорт аудио",
        "Import MIDI" => "Импорт MIDI",
        "Open Session" => "Открыть сессию",
        "Save Session As" => "Сохранить сессию как",
        "Repeat" => "Повторить",
        "Quantize strength" => "Сила квантизации",
        "Bounce" => "Свести",
        "Remove" => "Удалить",
        "Zeros" => "Нули",
        "Key" => "Тональность",
        "Speed Ramp" => "Разгон скорости",
        "times" => "раз",
        "Hz" => "Гц",
        "Untitled" => "Без имени",
        "Readout" => "Отсчёт",
        "5 minutes" => "5 минут",
        "25 minutes" => "25 минут",
        "2.00 seconds" => "2.00 секунды",
        "3 Seconds" => "3 секунды",
        "1 — Shortest" => "1 — самый короткий",
        "0 frames" => "0 кадров",
        "30 frames" => "30 кадров",
        "0 samples" => "0 сэмплов",
        "100 dB in 1.00 s" => "100 дБ за 1.00 с",
        "Effect" => "Эффект",
        "Mode" => "Режим",
        "Mod Source" => "Источник модуляции",
        "HPF Slope" => "Крутизна ФВЧ",
        "LPF Slope" => "Крутизна ФНЧ",
        "Punch Recording" => "Панч-запись",
        "Shift (seconds)" => "Сдвиг (секунды)",
        "Store Plugin State" => "Сохранить состояние плагина",
        "Tempo Sync" => "Синхронизация с темпом",
        "Waveform" => "Форма волны",
        "MusicXML" => "MusicXML",
        "MusicXML..." => "MusicXML...",
        "Export — MIDI" => "Экспорт — MIDI",
        "Export — MusicXML" => "Экспорт — MusicXML",
        "Export — Selected Tracks as New Session" => "Экспорт — выбранные дорожки как новая сессия",
        "File — Print Score" => "Файл — печать партитуры",
        "File — Save As Template" => "Файл — сохранить как шаблон",
        "Import — Clip Groups" => "Импорт — группы клипов",
        "Import — Session Data" => "Импорт — данные сессии",
        "Import — Video" => "Импорт — видео",
        "Track — Save Track Preset" => "Дорожка — сохранить пресет дорожки",
        "Fill window with session (Alt+A)" => "Заполнить окно сессией (Alt+A)",
        "Go to End (End)" => "Перейти в конец (End)",
        "Loop Playback (Cmd+Shift+L)" => "Циклическое воспроизведение (Cmd+Shift+L)",
        "Return to Zero (Home)" => "Вернуться в начало (Home)",
        "Waveform zoom in (Cmd+Alt+])" => "Увеличить форму волны (Cmd+Alt+])",
        "Zoom in (Cmd+])" => "Увеличить (Cmd+])",
        "Zoom out (Cmd+[)" => "Уменьшить (Cmd+[)",
        "Zoom Toggle (E)" => "Переключить масштаб (E)",
        "no group" => "нет группы",
        "nogrp" => "нетгр",
        "aux" => "aux",
        "master" => "мастер",
        "audio" => "аудио",
        "midi" => "midi",
        "inst" => "инстр",
        "vca" => "vca",
        "folder" => "папка",
        "video" => "видео",
        "Select a MIDI clip (or a MIDI track) to edit its notes." => "Выберите MIDI-клип (или MIDI-дорожку), чтобы редактировать ноты.",
        "{} · {} Hz · {} · {} · {}" => "{} · {} Гц · {} · {} · {}",
        "1 track" => "1 дорожка",
        "{n} tracks" => "{n} дорожек",
        "{undo}   {ms:.1} ms/frame" => "{undo}   {ms:.1} мс/кадр",
        "{seconds:.2} s" => "{seconds:.2} с",
        "♩ = {bpm:.2}   {n}/{d}" => "♩ = {bpm:.2}   {n}/{d}",
        "{n} ch" => "{n} кан.",
        "{b}-bit" => "{b} бит",
        "Send {which} to {name}: {db} dB\nClick for the send fader · drag vertically to adjust · Shift-drag for fine control · Alt-click for 0 dB · right-click for options" => {
            "Посыл {which} на {name}: {db} дБ\nЩелчок — фейдер посыла · перетащите вертикально для настройки · Shift-перетаскивание — тонкая настройка · Alt-щелчок — 0 дБ · правая кнопка — параметры"
        }
        "1 {what}" => "1 {what}",
        "{n} {what}s" => "{n} {what}(ов)",
        "the clip \"{name}\"" => "клип «{name}»",
        "the file \"{name}\"" => "файл «{name}»",
        "{clips} and {files}" => "{clips} и {files}",
        "Remove {what} from the session?" => "Удалить {what} из сессии?",
        "a clip on the timeline, which is removed too." => "клип на таймлайне, который тоже будет удалён.",
        "{n} clips on the timeline, which are removed too." => "{n} клипов на таймлайне, которые тоже будут удалены.",
        " It is used by {users}" => " Он используется: {users}",
        " They are used by {users}" => " Они используются: {users}",
        " \"{name}\" is used by {users}" => " «{name}» используется: {users}",
        " {n} of the files are used by {users}" => " {n} из файлов используются: {users}",
        " The file stays on disk." => " Файл остаётся на диске.",
        " The files stay on disk." => " Файлы остаются на диске.",
        _ => return error_translation(source),
    })
}

macro_rules! error_templates {
    ($($source:literal => $translation:literal,)*) => {
        fn error_translation(source: &str) -> Option<&'static str> {
            match source {
                $($source => Some($translation),)*
                _ => None,
            }
        }

        /// Engine error messages with `{name}` placeholders standing for the values they embed. The
        /// UI matches a message against these templates and fills the translation with the values.
        pub(super) const ERROR_TEMPLATES: &[(&str, &str)] = &[$(($source, $translation)),*];
    };
}

error_templates! {
    "AAF import needs the desktop app: its media files are read from a local folder" => "Для импорта AAF нужно настольное приложение: медиафайлы читаются из локальной папки",
    "the session reaches past what AAF can place (about 3.3 days): export a shorter range of tracks or move the clips" => "сессия выходит за предел, который AAF может разместить (около 3,3 суток): экспортируйте дорожки с меньшим диапазоном или передвиньте клипы",
    "AAF reader stopped unexpectedly" => "Чтение AAF неожиданно прервалось",
    "{path} is not valid Unicode" => "{path} не является допустимой строкой Юникода",
    "unknown command `{c}`" => "неизвестная команда `{c}`",
    "`{c}` is not available: {why}" => "`{c}` недоступна: {why}",
    "bad parameters for `{c}`: {why}" => "неверные параметры для `{c}`: {why}",
    "unsupported: {why}" => "не поддерживается: {why}",
    "internal error in `{c}`: {why}" => "внутренняя ошибка в `{c}`: {why}",
    "stop recording first" => "сначала остановите запись",
    "journal entry cap" => "достигнут предел записей журнала",
    "MIDI file: more than {n} meter changes" => "MIDI-файл: больше {n} смен размера",
    "MIDI file: more than {n} tempo changes" => "MIDI-файл: больше {n} смен темпа",
    "MIDI file: more than {n} tracks" => "MIDI-файл: больше {n} дорожек",
    "MIDI track {n}: longer than 24 hours" => "MIDI-дорожка {n}: длиннее 24 часов",
    "none of the requested tracks hold MIDI" => "ни на одной из запрошенных дорожек нет MIDI",
    "Clips/Markers is available only for Grid" => "Клипы/маркеры доступны только для сетки",
    "Grid mode always snaps" => "режим сетки всегда привязывает",
    "Shuffle is locked" => "перестановка заблокирована",
    "leave Shuffle mode before locking it" => "выйдите из режима перестановки, прежде чем блокировать его",
    "`at` required" => "требуется `at`",
    "`bars`/`beats` must describe a positive length" => "`bars`/`beats` должны задавать положительную длину",
    "`buffer_size` must be a number in 16..=8192 or null" => "`buffer_size` должен быть числом в диапазоне 16..=8192 или null",
    "`bus` required" => "требуется `bus`",
    "`by` is required" => "требуется `by`",
    "`clip` id required" => "требуется идентификатор `clip`",
    "`clip` required" => "требуется `clip`",
    "`clips` must be an array of ids" => "`clips` должен быть массивом идентификаторов",
    "`color` components must be integers 0..=255" => "компоненты `color` должны быть целыми числами 0..=255",
    "`color` must be [r,g,b] or a palette index" => "`color` должен быть [r,g,b] или индексом палитры",
    "`color` must be [r,g,b] or null" => "`color` должен быть [r,g,b] или null",
    "`db` (number) required" => "требуется `db` (число)",
    "`db` or `delta_db` required" => "требуется `db` или `delta_db`",
    "`db` required" => "требуется `db`",
    "`device` must be a string or null" => "`device` должен быть строкой или null",
    "`dir` required" => "требуется `dir`",
    "`end_bpm` required" => "требуется `end_bpm`",
    "`feet_frames` required (F+FF)" => "требуется `feet_frames` (F+FF)",
    "`folder` is not a folder track" => "`folder` не является дорожкой-папкой",
    "`folder` required" => "требуется `folder`",
    "`format` required" => "требуется `format`",
    "`from` slot" => "слот `from`",
    "`to` slot" => "слот `to`",
    "`index` required" => "требуется `index`",
    "`name` and `suffix` together must be at most {n} characters" => "`name` и `suffix` вместе должны быть не длиннее {n} символов",
    "`name` must not be empty" => "`name` не должен быть пустым",
    "`name` required" => "требуется `name`",
    "`new_name` required" => "требуется `new_name`",
    "`new_tracks: false` needs `track` or a selected audio track" => "`new_tracks: false` требует `track` или выбранную аудидорожку",
    "`number`, `zeros` and `suffix` need a `name`" => "`number`, `zeros` и `suffix` требуют `name`",
    "`pan` (number) required" => "требуется `pan` (число)",
    "`param` required" => "требуется `param`",
    "`params` must be an object" => "`params` должен быть объектом",
    "`params` must be an object of numbers" => "`params` должен быть объектом чисел",
    "`path` or `paths` required" => "требуется `path` или `paths`",
    "`path` required" => "требуется `path`",
    "`playlist` index required" => "требуется индекс `playlist`",
    "`plugin` required" => "требуется `plugin`",
    "`process` required" => "требуется `process`",
    "`rows` must be an array" => "`rows` должен быть массивом",
    "`rows` must contain 1–128 rows" => "`rows` должен содержать 1–128 строк",
    "`slot` must be 0..{n} or a..j" => "`slot` должен быть 0..{n} или a..j",
    "`slot` must be 0..{n} or a..{m}" => "`slot` должен быть 0..{n} или a..{m}",
    "`slot` must be a number or a letter" => "`slot` должен быть числом или буквой",
    "`slot` required" => "требуется `slot`",
    "`source` id required" => "требуется идентификатор `source`",
    "`state` is not valid base64 (or is too large)" => "`state` не является допустимой строкой base64 (или слишком велик)",
    "`state` must be a base64 string or null" => "`state` должен быть строкой base64 или null",
    "`timecode` required (HH:MM:SS:FF)" => "требуется `timecode` (HH:MM:SS:FF)",
    "`to` required" => "требуется `to`",
    "`track` is not a MIDI or instrument track" => "`track` не является MIDI- или инструментальной дорожкой",
    "`track` required" => "требуется `track`",
    "`tracks` must be an array of track ids or names" => "`tracks` должен быть массивом идентификаторов или имён дорожек",
    "`value` must be a number" => "`value` должен быть числом",
    "`value` required" => "требуется `value`",
    "`vca` must be a VCA Master track" => "`vca` должен быть дорожкой мастера VCA",
    "`view` required" => "требуется `view`",
    "`{k}` must be an array of ids" => "`{k}` должен быть массивом идентификаторов",
    "`{k}` required" => "требуется `{k}`",
    "`{k}` must be a number" => "`{k}` должен быть числом",
    "`{k}` must be a whole number from 0 to {max}" => "`{k}` должен быть целым числом от 0 до {max}",
    "`{k}` must be text" => "`{k}` должен быть текстом",
    "`{name}` is a hosted plugin; AudioSuite runs built-in plugins only (engine.plugins)" => "`{name}` — внешний плагин; AudioSuite запускает только встроенные плагины (engine.plugins)",
    "`{path}` has no track named `{n}`" => "в `{path}` нет дорожки с именем `{n}`",
    "`{plugin}` has no parameter `{k}`" => "у `{plugin}` нет параметра `{k}`",
    "`{plugin}` is not an instrument" => "`{plugin}` не является инструментом",
    "`{name}` has more than a day of clips to scan" => "у `{name}` больше суток клипов для сканирования",
    "`{name}` has no parameter `{param}`" => "у `{name}` нет параметра `{param}`",
    "`{name}` has no parameter(s): {list}" => "у `{name}` нет параметра(ов): {list}",
    "`{name}` is not a Video track" => "`{name}` не является видеодорожкой",
    "`{name}` is not a built-in instrument" => "`{name}` не является встроенным инструментом",
    // One clip and several clips are separate messages, so each gets its own Russian form.
    "`{name}` is used by {n} clip on the timeline; pass `with_clips: true` to remove them too" => "`{name}` используется {n} клипом на таймлайне; передайте `with_clips: true`, чтобы удалить его тоже",
    "`{name}` is used by {n} clips on the timeline; pass `with_clips: true` to remove them too" => "`{name}` используется на таймлайне, клипов: {n}; передайте `with_clips: true`, чтобы удалить их тоже",
    "a bus named `{name}` exists" => "шина с именем `{name}` уже существует",
    "a group named `{name}` already exists" => "группа с именем `{name}` уже существует",
    "a group needs at least one track" => "группе нужна хотя бы одна дорожка",
    "a single creation is limited to 128 tracks" => "за один раз можно создать не больше 128 дорожек",
    "a track named `{name}` already exists" => "дорожка с именем `{name}` уже существует",
    "all insert slots are in use" => "все слоты вставок заняты",
    "all send slots are in use" => "все слоты посылов заняты",
    "an output named `{name}` exists" => "выход с именем `{name}` уже существует",
    "analyse at most 20 minutes at a time" => "анализируйте не больше 20 минут за раз",
    "audio files go on audio tracks" => "аудиофайлы размещаются на аудидорожках",
    "audio has no channels for clip `{name}`" => "у аудио нет каналов для клипа `{name}`",
    "audio unavailable for clip `{name}`" => "аудио недоступно для клипа `{name}`",
    "audio path escapes the group folder: {path}" => "путь аудио выходит за папку группы: {path}",
    "automation filesystem access is not granted: read authority is absent: {path}" => "нет доступа к файловой системе автоматизации: нет права на чтение: {path}",
    "automation filesystem access is not granted: write authority is absent: {path}" => "нет доступа к файловой системе автоматизации: нет права на запись: {path}",
    "automation path rejected: a link that leads nowhere: {path}" => "путь автоматизации отклонён: ссылка никуда не ведёт: {path}",
    "automation path rejected: cannot resolve {path}: {why}" => "путь автоматизации отклонён: не удаётся разрешить {path}: {why}",
    "automation path rejected: outside the read root {root}: {path}" => "путь автоматизации отклонён: вне корня чтения {root}: {path}",
    "automation path rejected: outside the read roots {root}: {path}" => "путь автоматизации отклонён: вне корней чтения {root}: {path}",
    "automation path rejected: outside the write root {root}: {path}" => "путь автоматизации отклонён: вне корня записи {root}: {path}",
    "automation path rejected: outside the write roots {root}: {path}" => "путь автоматизации отклонён: вне корней записи {root}: {path}",
    "automation path rejected: parent traversal below a folder that doesn't exist: {path}" => "путь автоматизации отклонён: переход на уровень выше несуществующей папки: {path}",
    "automation path rejected: reserved device names are not allowed: {path}" => "путь автоматизации отклонён: зарезервированные имена устройств запрещены: {path}",
    "bad feet" => "неверные футы",
    "bad frames" => "неверные кадры",
    "bit_depth must be 16, 24 or 32f" => "bit_depth должен быть 16, 24 или 32f",
    "bundle: {why}" => "пакет: {why}",
    "cannot create `{id}`" => "не удаётся создать `{id}`",
    "cannot write `{name}` files (supported: {list})" => "не удаётся записывать файлы `{name}` (поддерживаются: {list})",
    "clip fades cannot also specify tracks or an edit range" => "фейды клипа нельзя задавать вместе с дорожками или диапазоном правки",
    "clip group file has too many clips" => "в файле группы клипов слишком много клипов",
    "clip has no length" => "у клипа нет длины",
    "clip must be an id" => "клип должен быть идентификатором",
    "clip not found" => "клип не найден",
    "curvature must be a finite number from -1 to 1" => "кривизна должна быть конечным числом от -1 до 1",
    "curvature requires a clip and side" => "для кривизны нужны клип и сторона",
    "designate a target playlist first (Track › Designate as Target Playlist)" => "сначала назначьте целевой плейлист (Дорожка › Назначить целевым плейлистом)",
    "each note needs `start` or `start_ticks`" => "каждой ноте нужен `start` или `start_ticks`",
    "each row must be an object without nested rows" => "каждая строка должна быть объектом без вложенных строк",
    "empty send slot" => "пустой слот посыла",
    "empty slot" => "пустой слот",
    "factor must be a positive number" => "коэффициент должен быть положительным числом",
    "feet must be 0.. and frames 0..15" => "футы должны быть 0.., кадры — 0..15",
    "give `factor` (0.05..20) or a new `length`" => "укажите `factor` (0.05..20) или новую `length`",
    "give `start` and `end`" => "укажите `start` и `end`",
    "give `start` and `length` or `end`" => "укажите `start` и `length` или `end`",
    "index out of range" => "индекс вне диапазона",
    "length must be a positive sample count" => "длина должна быть положительным числом сэмплов",
    "make a timeline selection first" => "сначала сделайте выделение на таймлайне",
    "missing media: {list}" => "отсутствуют медиафайлы: {list}",
    "mode must be shuffle|slip|spot|grid|relative_grid" => "режим должен быть shuffle|slip|spot|grid|relative_grid",
    "mode must be strip, extract or separate" => "режим должен быть strip, extract или separate",
    "no MIDI or instrument tracks to notate" => "нет MIDI- или инструментальных дорожек для нотации",
    "no audio file with id {id}" => "нет аудиофайла с идентификатором {id}",
    "no bus `{name}`" => "нет шины `{name}`",
    "no bus named \"{name}\"" => "нет шины с именем «{name}»",
    "no clip with id {id}" => "нет клипа с идентификатором {id}",
    "no clips" => "нет клипов",
    "no clips selected" => "клипы не выбраны",
    "no clips to export" => "нет клипов для экспорта",
    "no markers on the clipboard (copy a range that contains markers)" => "в буфере обмена нет маркеров (скопируйте диапазон, в котором они есть)",
    "no output `{name}`" => "нет выхода `{name}`",
    "no path yet: pass `path` (Save As)" => "путь ещё не задан: передайте `path` (Сохранить как)",
    "no such audio file" => "нет такого аудиофайла",
    "no such clip" => "нет такого клипа",
    "no such clip, or it is edit-locked" => "нет такого клипа, или он заблокирован для правки",
    "no such playlist" => "нет такого плейлиста",
    "no such track" => "нет такой дорожки",
    "no track" => "нет дорожки",
    "not a MIDI clip" => "это не MIDI-клип",
    "not a MIDI or instrument track" => "это не MIDI- и не инструментальная дорожка",
    "not a SoundCraft clip group file" => "это не файл группы клипов SoundCraft",
    "not a clip group file: {why}" => "это не файл группы клипов: {why}",
    "not a regular file" => "это не обычный файл",
    "not a take SoundCraft recorded" => "это не дубль, записанный в SoundCraft",
    "not in a folder SoundCraft records into" => "не в папке, в которую SoundCraft записывает",
    "nothing to clear: pass `clips` or `sources`, or select them in the Clip List" => "нечего очищать: передайте `clips` или `sources` либо выберите их в списке клипов",
    "nothing to import" => "нечего импортировать",
    "nothing to move into that folder" => "нечего перемещать в эту папку",
    "only instrument tracks have a sampler" => "сэмплер есть только у инструментальных дорожек",
    "only instrument tracks have an instrument" => "инструмент есть только у инструментальных дорожек",
    "parameter(s) need a numeric value: {list}" => "параметру(ам) нужно числовое значение: {list}",
    "pass `start` and/or `end`" => "передайте `start` и/или `end`",
    "read {a}; write {b}" => "чтение {a}; запись {b}",
    "record-enable (or pass) the audio tracks to prepare" => "поставьте на запись (или передайте) аудидорожки для подготовки",
    "score too large: over {n} bytes" => "партитура слишком большая: больше {n} байт",
    "select MIDI clips" => "выберите MIDI-клипы",
    "select a MIDI or instrument track" => "выберите MIDI- или инструментальную дорожку",
    "select a VCA master" => "выберите мастер VCA",
    "select a clip" => "выберите клип",
    "select a clip in the Clip List, or pass `clips`" => "выберите клип в списке клипов или передайте `clips`",
    "select a range on the timeline" => "выделите диапазон на таймлайне",
    "select a range to analyse" => "выделите диапазон для анализа",
    "select an audio clip" => "выберите аудиоклип",
    "select an audio track to generate on" => "выберите аудидорожку, на которой генерировать",
    "select audio clips first" => "сначала выберите аудиоклипы",
    "select audio on an audio track" => "выберите аудио на аудидорожке",
    "select one or more aux input tracks" => "выберите одну или несколько дорожек входа Aux",
    "select some audio first" => "сначала выберите аудио",
    "select two or more clips" => "выберите два или больше клипов",
    "selection is empty" => "выделение пусто",
    "shape must be linear|equal power|s-curve|exponential|logarithmic" => "форма должна быть linear|equal power|s-curve|exponential|logarithmic",
    "side must be in or out" => "сторона должна быть in или out",
    "slot out of range" => "слот вне диапазона",
    "source channel unavailable" => "исходный канал недоступен",
    "source_bpm must be 5..1000" => "source_bpm должен быть 5..1000",
    "split would copy too much audio" => "разделение скопировало бы слишком много аудио",
    "stretch ratio {ratio} is outside 0.1..10" => "коэффициент растяжения {ratio} вне диапазона 0.1..10",
    "that playlist is already active" => "этот плейлист уже активен",
    "the Video track has no clips" => "на видеодорожке нет клипов",
    "the clip has no clip effects" => "у клипа нет эффектов клипа",
    "the clip is locked" => "клип заблокирован",
    "the clip is too long to stretch: one render holds at most {secs} s of {channels}-channel audio" => "клип слишком длинный для растяжения: один просчёт вмещает не больше {secs} с {channels}-канального аудио",
    "the clip's audio is not loaded" => "аудио клипа не загружено",
    "the clips can't land there: past the last track, or on a track that can't hold them" => "клипы нельзя разместить там: за последней дорожкой или на дорожке, которая их не принимает",
    "the range contains more than 10,000 grid boundaries" => "в диапазоне больше 10 000 границ сетки",
    "the sampler has no parameter `{k}`" => "у сэмплера нет параметра `{k}`",
    "the sampler is not available" => "сэмплер недоступен",
    "the scan was stopped" => "сканирование остановлено",
    "the selection is empty" => "выделение пусто",
    "the selection is not a looped clip" => "выделение не является зацикленным клипом",
    "the selection is too short" => "выделение слишком короткое",
    "the selection must cover a clip start, end or the boundary between two clips" => "выделение должно покрывать начало или конец клипа либо границу между двумя клипами",
    "the session has no Video track" => "в сессии нет видеодорожки",
    "the target length must be between 1 sample and {secs} s" => "целевая длина должна быть от 1 сэмпла до {secs} с",
    "the target playlist is the main playlist" => "целевой плейлист является основным",
    "the track has no instrument" => "у дорожки нет инструмента",
    "the track has no playlist" => "у дорожки нет плейлиста",
    "the track's instrument is not the sampler" => "инструмент дорожки — не сэмплер",
    "there is no audio to prepare" => "нет аудио для подготовки",
    "too many tempo events: use a coarser resolution" => "слишком много событий темпа: выберите более грубое разрешение",
    "too much audio to generate in one command" => "слишком много аудио для генерации одной командой",
    "unknown `group`" => "неизвестная `group`",
    "unknown action `{name}`" => "неизвестное действие `{name}`",
    "unknown automation param `{name}`" => "неизвестный параметр автоматизации `{name}`",
    "unknown bus `{name}`" => "неизвестная шина `{name}`",
    "unknown field `{k}`: an instrument's parameters go in `params` ({{id: value}}), or one at a time in mix.instrument_param" => "неизвестное поле `{k}`: параметры инструмента задаются в `params` ({{id: value}}) или по одному в mix.instrument_param",
    "unknown focus `{name}`" => "неизвестный фокус `{name}`",
    "unknown fold_down `{name}` (use \"stereo\")" => "неизвестная свёртка `{name}` (используйте \"stereo\")",
    "unknown format" => "неизвестный формат",
    "unknown format `{name}`" => "неизвестный формат `{name}`",
    "unknown grid value or format" => "неизвестное значение или формат сетки",
    "unknown height" => "неизвестная высота",
    "unknown kind `{name}`" => "неизвестный тип `{name}`",
    "unknown memory location (give `number`, `id` or `name`)" => "неизвестная ячейка памяти (укажите `number`, `id` или `name`)",
    "unknown mode" => "неизвестный режим",
    "unknown mode `{name}`" => "неизвестный режим `{name}`",
    "unknown nudge value or format" => "неизвестное значение или формат сдвига",
    "unknown plugin" => "неизвестный плагин",
    "unknown plugin `{name}`" => "неизвестный плагин `{name}`",
    "unknown process `{name}`" => "неизвестный процесс `{name}`",
    "unknown ruler" => "неизвестная линейка",
    "unknown tool" => "неизвестный инструмент",
    "unknown track" => "неизвестная дорожка",
    "unknown view `{name}`" => "неизвестный вид `{name}`",
    "use F+FF, e.g. 12+08" => "используйте F+FF, например 12+08",
    "{name}: file is too large to import" => "{name}: файл слишком большой для импорта",
    "{name}: no audio" => "{name}: нет аудио",
    "{name}: too long for a sample (ten minutes of 192 kHz stereo at most)" => "{name}: слишком длинный для сэмпла (не больше десяти минут стерео 192 кГц)",
    "{path}: not a SoundCraft track preset" => "{path}: это не пресет дорожки SoundCraft",
    "{path}: not a regular file" => "{path}: это не обычный файл",
    "{path}: too large to import" => "{path}: слишком большой для импорта",
    "{name} (video): {why}" => "{name} (видео): {why}",
    "{path} already exists: pass `replace: true` to replace it" => "{path} уже существует: передайте `replace: true`, чтобы заменить его",
    "“{name}” would need {reps} loops to fill that; a clip loops at most {max} times" => "«{name}» потребовалось бы {reps} циклов, чтобы заполнить это; клип зацикливается не больше {max} раз",
}
