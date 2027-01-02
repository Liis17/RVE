# RveBuild

`tools/rve-build/src/project.rs` проверяет генерацию [[Engine/EngineTree]] и загрузку текстур. В архив входят исходный .rvetree и его PNG, преобразование в готовую модель применяется только к FBX и glTF.

`tools/rve-build` собирает игровой релиз из каталога проекта или запускает его в
dev-режиме. Инструмент является внешним crate workspace и зависит от
`engine-project`, `engine-scene`, `engine-scene-render`, `engine-terrain`, `engine-nav`, `engine-nav-scene`, `engine-physics`, `engine-assets`, `engine-audio` (без `device`), `engine-render`, `engine-resources`,
`engine-pak`, `engine-files`, `engine-gui`, `engine-script`, `blake3` и `rve-sdk`. Форматы настроек проекта описаны в [[Engine/EngineProject]].
Подробности runtime layout проекта и релиза находятся в
[[Engine/EngineRuntime]], формат сцены — в [[Engine/EngineScene]], а формат архива и
реестр — в [[Engine/EnginePak]].

Карты слоёв получают таблицу по пути манифеста в /rve/lit/terrain/v1/. Карточки травы используют роль Base по PNG. Оба вида записей входят в общие лимиты Lit. Cooker устраняет повторы по рецепту перед кодированием даже в Check и Explain. Server-only пропускает подготовку этих карт.

## Конвейер

Автоматическая публикация Windows x64 и macOS Apple Silicon SDK — матрица job
`release` и общий job `publish` в `.github/workflows/ci.yml` после успешного `CI`
при push или ручном запуске из `mommy`. Отбор
`.github/scripts/select_sdk_release.py` по графу зависимостей Cargo из
`affected_packages.py` решает, нужна ли сборка: выпуск нужен при изменении
`rve-editor`, `rve-build`, `rve-player`, `rve-sdk` или их зависимостей, общих
настроек сборки, файлов CI и скриптов выпуска, а также пользовательской документации `engine-docs/`.
Остальная документация, примеры и независимые инструменты пропускаются. Windows SDK собирается MSVC с bundled GNU toolchain;
macOS SDK — с host stable toolchain и Vulkan runtime из Homebrew.
`package_sdk_release.py` создаёт `rve-windows.zip` с корнем `sdk-verified/`
или `rve-macos.zip` с корнем `RVE Editor.app/`. После копирования библиотеки Steamworks в SDK
упаковщик готовит временную копию macOS SDK. В ней `rve-sdk.toml`, `rve-sdk/`
и `toolchain/` перенесены в `Contents/Resources`, поскольку `codesign` ожидает
в `Contents/MacOS` вложенный код. Относительные симлинки сохраняют прежние
пути для редактора и сборщика. Упаковщик подписывает вспомогательные программы
и `libsteam_api.dylib`, затем весь бандл, включая `Info.plist` и ресурсы.
Подпись ad hoc обеспечивает проверку целостности. Для распространения с обычной
проверкой Gatekeeper нужны Developer ID и нотариализация Apple, которых в CI нет.

До упаковки и после распаковки через `ditto` обязательна проверка
`codesign --verify --deep --strict`. Из распакованного приложения запускается
`rve-editor` с неизвестным аргументом. Ожидаются код 2 и аргумент в stderr
до создания окна. Эта проверка не оценивает политику Gatekeeper.
Скрипт распаковывает архив во временный каталог и проверяет `scripts`, Release и Debug (включая сервер) на шаблоне New Project при PATH только с системными каталогами платформы. После переноса пакетов проверяются запуск самих бинарников, путь к bootstrap и признак dev-console; `--run-player` дополнительно проверяет два кадра на машине с Vulkan и графической сессией.
После успеха обеих платформ `publish` скачивает проверенные архивы и публикует
оба в одном обычном GitHub Release `sdk-<полный SHA>` с отметкой latest;
заголовок указывает версию редактора и короткий SHA, а описание содержит
изменения после предыдущего SDK-тега в истории ветки и версии внутренних пакетов
из Cargo-манифестов выпущенного коммита. Повторный запуск обновляет те же assets
и описание этого релиза. При падении одной платформы
публикация не выполняется. По умолчанию для проверок не нужен рабочий GPU.

`rve-build build <project-dir> --output <dir> [--debug] [--vulkan-sdk <dir>] [--with-server | --server-only] [--compression none|lz4|zstd]` читает
`project.rveproject` и `bootstrap.rves`, открывает `<project>/Assets` через
`ResourceSystem` в `SourceMode::Loose`, затем проверяет каждую включённую сцену с
помощью `SceneDocument`. Выключенные сцены не открываются. В сборку попадают файлы
включённых сцен, их `[[assets]]`, внешние PNG-зависимости моделей через
`Assets::model_dependencies`, заданный `BootstrapConfig.app_icon` и таблицы строк `[localization].tables` проекта; каждая таблица должна быть обычным файлом Assets и разбираться `StringTable::parse` ([[Engine/EngineGui#Локализация]]), иначе ошибка проекта с кодом 2. Каждый объявленный
asset `.camerasettings` проверяется как UTF-8/TOML с диапазонами настроек до сборки; asset `.postprocess` проверяется тем же парсером `PostProcessSettings`, а его LUT `color_grading.lut` становится зависимостью того же владельца и архива и проверяется `CubeLut::parse`; `.rvephysmat` проверяется так же и пакуется вместе со сценой, которая на него ссылается. Asset `.glsl` проверяется `compile_screen_shader` для обеих стадий тем же кодом, что и renderer; ошибка отклоняет сборку с путём файла и номером строки ([[Engine/EngineScreenShaders]]).
`ProjectSettings::parse` также проверяет, что явный `start_scene` входит во включённый список; builder сохраняет это поле в release `project.toml`, а сцены упаковывает по всему включённому списку.
Иконка должна иметь расширение `.png` и успешно декодироваться.
Неиспользуемые файлы каталога Assets не копируются.

Для каждого виртуального пути `.rveterrain` сборщик создаёт одно покрытие. До чтения `.rvetchunk` для сборок с сервером выбирается режим подгрузки по всей сцене. Для большой графической сцены обязательно региональное представление. Чанки, PNG albedo/normal/height и растительность входят в граф каждого владельца, включая тяжёлые префабы. `explain` показывает цепочки сцена → манифест → чанк/PNG и пути выбранных производных. Подготовка и проверка снимка описаны в [[#Дальние данные тирейна]].

Пути `texture`, `model` и `materials` типов растительности `.rveterrain` входят в граф зависимостей манифеста: PNG проверяется декодером, модель (`.fbx`, `.gltf`, `.glb` или `.rvetree`) и `.rvemat` — общим рекурсивным обработчиком, включая транзитивные зависимости. Отсутствующие и повреждённые ресурсы отклоняются с кодом 2 и контекстом манифеста и типа. Ресурсы получают владельца и архив манифеста.

Акустические материалы `.rveacoustic` входят в граф зависимостей сцен и раскрытых префабов. Для сцены с `acoustic_probes` builder добавляет её `<scene>.rveacoustics` как неявную зависимость до назначения архивов; `explain` показывает ребро от сцены к sidecar и рёбра от `acoustic_shape.material` к материалам. Если в сцене есть зонды, `check` и `build` требуют настроенную библиотеку Steam Audio 4.8.1 и проверяют её SHA-256; `check` не запекает. При `build` отсутствующий или устаревший sidecar запекается через общий API `engine-audio`; библиотека берётся из `[audio]` проекта для платформы машины сборки. `.rve/acoustics-cache/<2 hex>/<64 hex>.rveacoustics` хранит результат по хешу снимка входов, поэтому неизменённая сцена повторно не запекается. Готовый файл и кеш проверяются потоково; повреждённый файл и файл старой версии запекаются заново. Отсутствующая или неверная библиотека при наличии зондов — ошибка проекта с кодом 2. Формы без зондов и библиотеки игнорируются с предупреждением. Библиотека включается в player release по общему layout: `Engine/phonon.dll` на Windows и `Contents/Resources/Engine/libphonon.dylib` в macOS app. `--server-only` собирает только сервер и пропускает акустические материалы, sidecar, bake и библиотеку.

Для сцены с `[navigation]` сборщик добавляет неявный `<scene>.rvenav` и ребро «навигационная сетка» в `explain`. До завершения подготовки тирейна очередь навигации хранит только номера включённых сцен. Затем сборщик раскрывает их по одной, сверяя байты сцены и каждого вложенного префаба с первым чтением до вычисления хеша. Граф зависимостей, материалы и скрипты собираются один раз. Входной хеш учитывает геометрию коллайдеров поставляемых моделей и хеши высот в глобальном порядке `ChunkCoord`. Сначала `tools/rve-build/src/navigation.rs` потоково проверяет соседний файл через `verify_nav_revision`, затем `<project>/.rve/nav-cache/<2 hex>/<64 hex>.rvenav` по хешу входов. При попадании запекание и повторное чтение высот не нужны. При промахе только `build`, включая `--server-only`, запекает через [[Engine/EngineNav|engine-nav-scene]], проверяет результат и атомарно публикует запись. После успешной упаковки кеш ограничивается 1 ГиБ. Одна запись крупнее этого бюджета удаляется, поэтому без актуального файла у сцены следующая сборка снова запечёт сетку. `check` и `explain` проверяют входы и вычисляют назначения без записи кешей или производных файлов.

Перед упаковкой `build` преобразует каждый включённый FBX и glTF в [[Glossary#Готовая модель|готовую модель]] и помещает её в архив под прежним виртуальным путём; назначение архива и внешние PNG-зависимости остаются прежними. Для преобразования файл модели вместе с буферами и JPEG glTF читается один раз (`ModelSource`), и этот снимок одновременно хешируется и преобразуется. Буферы и JPEG в архив не попадают: их данные хранит готовая модель. Предел 256 МиБ применяется к готовому артефакту при кодировании и декодировании; размер исходного FBX в `Assets::new` этим лимитом не ограничен.

Дисковый кеш готовых моделей лежит в `<project>/.rve/model-cache/<2 hex>/<64 hex>.rvemodel`. Ключ BLAKE3 включает схему кеша, версию формата и revision конвертера (`engine-assets`, закреплённые `meshopt`, `ufbx`, `gltf`, `zune-jpeg` и `bevy_mikktspace`), виртуальный путь, байты модели, путь и байты настроек LOD при наличии, пути и байты её внешних буферов и JPEG. Внешние PNG в ключ не входят: готовая модель хранит только ссылки на них. Запись содержит схему, ключ, длину и BLAKE3 результата; перед использованием её проверяет декодер. Повреждённая или чужая запись отклоняется, модель конвертируется заново, а запись заменяется атомарно. Ошибка чтения или записи кеша печатает предупреждение и продолжает сборку. После успешной упаковки удаляются временные файлы кеша старше часа, затем старейшие записи удаляются, если общий размер превышает 1 ГиБ.

`prepare_project_for_build` выбирает режим сборки: конвертирует FBX и glTF, пишет кеш и оставляет проверенные байты во временном каталоге до упаковки. `prepare_project_for_check` и `prepare_project_traced` для `check` и `explain` читают кеш без записи; при промахе модель преобразуется в памяти. Зависимости готовой модели извлекаются из этого же снимка через `Assets::model_dependencies_from_bytes`. `prepare_project` для `run` и `scripts` оставляет обычный путь `Assets::model_dependencies`: он проверяет зависимости моделей, не конвертируя модели и не создавая кеш. Подробности загрузчика — в [[Engine/EngineAssets]].

`--compression` задаёт кодек по умолчанию для архивов релиза (`none`, `lz4` или `zstd`). Для `.rvenav` действуют обычные параметры, включая сжатие и чтение диапазонами. Видео не сжимается ([[#Текстуры Lit в релизе]]). Исключения для тирейна описаны в [[#Дальние данные тирейна]]. Уровень zstd и
размер чанка берутся из `BuildCompression::default()` engine-pak, поэтому без флага сборка
идёт zstd, как и раньше. Повтор флага, отсутствие значения или неизвестный кодек — ошибка CLI
с кодом 2. `build_archive_set_checked` получает настройки сжатия, а `stat` возвращает кодек физического владельца данных.

Environment `.hdr` включается в архив как обычный объявленный asset из раскрытой
сцены. Это также покрывает HDR, добавленный вложенным prefab; builder не декодирует
HDR при назначении архива, проверка содержимого выполняется asset loader/runtime.

Каждая включённая сцена раскрывается `engine_scene::expand`
([[Engine/EngineScene#Префабы]]); префабы читаются через тот же `ResourceHandle`.
Источник зависимостей — `[[assets]]` раскрытого документа, куда входят ресурсы
префабов. Файлы `.rveprefab`, включая вложенные, считаются ресурсами сцены и получают
архив по тем же правилам: используемые одной сценой — `scene-<stem>`, несколькими —
`shared`. Отсутствующий или невалидный префаб — ошибка проекта с кодом 2.
Lite-, heavy-скрипты и их параметры также берутся из раскрытого документа.

`CharacterModels` в `tools/rve-build/src/project.rs` исключает из упаковки неиспользуемые модели и клипы с `auto_character = true`. Для каждой сцены и тяжёлого префаба учитываются меши, LOD, клипы аниматоров и параметры скриптов, включая массивы и значения по умолчанию. Учитываются и исходные шаблоны для spawn до переопределений. Ручное объявление или явный `archive` у ресурса оставляет файл в сборке. Исходные объявления сохраняются для валидации документов. Если значение по умолчанию из собранной библиотеки Rust возвращает исключённый ресурс, повторная подготовка сохраняет проверки пределов тирейна для `--with-server` и `--server-only`.

`.rveprefab` из `[[assets]]` сцены, которых нет среди её экземпляров, раскрываются через
`PrefabTemplate::load` тем же `ResourceHandle`. Ресурсы шаблона, включая вложенные
префабы, lite- и heavy-скрипты попадают в сборку сцены по тем же правилам архивов, а
`params` lite-скриптов шаблона проверяются. Ограничения spawn-префаба (camera,
directional_light, environment) сборщик для них не проверяет: такой префаб допустим как
экземпляр. `max_instances` остаётся в файле сцены как есть; значение проверяет парсер
сцены. Префабы проекта, которых нет ни в `[[assets]]` сцены, ни в списке тяжёлых префабов,
не упаковываются.

Тяжёлые префабы из `<project>/prefabs.rveprefabs` ([[Engine/EngineProject#prefabs.rveprefabs]])
раскрываются через `PrefabTemplate::load`, их lite- и heavy-скрипты и `params` проверяются
так же, как у сцены. В отличие от экземпляров сцены префаб обязан проходить
`PrefabTemplate::check_spawnable`: иначе сборка завершается ошибкой проекта с кодом 2.
Файл префаба и его включённые в сборку ресурсы, включая вложенные префабы и текстуры моделей, получают
явный `archive` записи списка, если он задан; он приоритетнее правил сцены. Без него
ресурс, который используют сцены, следует их правилам, остальные попадают в `shared`.
Если общий ресурс получает разные архивы от разных записей списка, он уходит в `shared`.
Явный архив записи `[[assets]]` сцены — решение автора: любой конфликт с ним, в том числе с
записью списка для того же ассета, — ошибка проекта. Отсутствующий файл списка означает
пустой список.

Для каждого lite-скрипта включённой сцены сборщик получает схему `properties` через
`engine_script::lite_properties` и проверяет `params` объекта через
`ParamSchema::resolve` (см. [[Engine/EngineScript]]). Ошибка схемы или параметра —
ошибка проекта с кодом 2: сцена, id объекта и путь скрипта указываются в сообщении.
Object/component refs проверяются на существующую цель и требуемый компонент; asset refs
должны присутствовать в `[[assets]]` сцены или префаба.
Выполнение верхнего Lua chunk для чтения схемы ограничено пятью секундами. По истечении
срока chunk прерывается и сборка завершается ошибкой проекта.
После сборки cdylib так же проверяются `params` heavy-скриптов по
`ScriptLibrary::schema`, вместе с проверкой имён; object/component refs должны разрешаться в
объекты с требуемым компонентом, а asset refs — в пути из `[[assets]]`.

`build_project_archives` сериализует `ProjectSettings::to_toml`, `PrefabCatalogFile::to_toml`
и `ArchiveSetRegistry::to_toml` во временный каталог, передаёт generated files вместе
с проверенными исходными файлами как `BuildFileInput` в `build_archive_set_checked`. Архивы
собираются во временном sibling-каталоге output, затем публикуются атомарно без
замены существующего каталога. Кеш сжатых блоков `build` хранится в каталоге сборки
проекта `<project>/.rve/pak-cache` (`pak_cache_dir`); повторная сборка без изменений не
вызывает кодер, изменённый ресурс пересжимается, а смена `--compression` даёт другие ключи
([[Engine/EnginePak]]). После успешной упаковки кеш ограничивается `DEFAULT_BLOCK_CACHE_MAX_BYTES`.
Кеш — только ускорение: недоступный каталог или ошибка ограничения размера печатают
предупреждение на stderr, и сборка продолжается. `base.rvepak` содержит сцены, иконку,
`/rve/project.toml`, `/rve/assets.toml` и `/rve/prefabs.toml`. Список тяжёлых префабов
пишется всегда, даже пустым (`prefabs = []`), поэтому runtime читает один формат. Путь
`/rve/prefabs.toml` зарезервирован: `Assets` не может его содержать. Runtime получает bootstrap из
`Engine/bootstrap.rves`, а наборы архивов из `Assets/` корня релиза (см.
[[Engine/EngineRuntime]]).

На Windows корень релиза — сам output: executable, `Engine/` и `Assets/` лежат рядом. Выделенный сервер `rve-server` попадает в релиз только с `--with-server`: клиенты могут подключаться к одному общему серверу, поэтому раздавать его файл каждому игроку не нужно. Без флага сервер не ищется и не собирается. С флагом он кладётся рядом с `Engine/`, на macOS — рядом с `.app`, а не внутрь бандла; это сборка без окна и без dev-console (`--no-default-features`).
На macOS output содержит `<player>.app`: executable в `Contents/MacOS`, `Engine/` и
`Assets/` в `Contents/Resources`, `Contents/Info.plist` генерирует
`platform::info_plist` (`CFBundleIdentifier` = `rve.game.<id>` с заменой `_` на `-`,
версия из `ProjectSettings.version`). Бандл нужен, чтобы запуск из Finder не открывал
Terminal. Бандл не подписывается, `.icns` из AppIcon не создаётся. Монитор падений
`rve-crash-monitor` кладётся в `Contents/MacOS` рядом с игроком; на Windows он лежит рядом с
`rve-player.exe`. Если монитора нет (SDK собран до его появления), релиз собирается без minidump и
с предупреждением на stderr, не ошибкой. Порядок и причины — [[Engine/EngineRuntime]], раздел «Отчёты о падении».

Если Windows-проект задаёт `runtime.fsr_library`, builder проверяет, что loader DLL и
соседний `amd_fidelityfx_upscaler_vk.dll` находятся внутри каталога проекта, и
копирует их в `Engine/` рядом с player. FSR SDK DLL пользователь поставляет сам;
репозиторий их не содержит. Отсутствующая или выходящая за проект DLL — ошибка
входного проекта с кодом 2.

Если Windows-проект задаёт `runtime.dlss_library`, builder проверяет, что
`nvngx_dlss.dll` находится внутри проекта, собирает checkout player с feature `rve-player/dlss`
и копирует runtime DLL в `Engine/`. Для player build требуется `RVE_DLSS_SDK` с
официальным Windows x64 SDK и `nvsdk_ngx_s.lib`; NGX binaries репозиторий не содержит.
Dev-player использует библиотеку из проекта. При сборке SDK команда включает DLSS,
только если `RVE_DLSS_SDK` задан, и записывает `dlss_enabled` в `rve-sdk.toml`;
`run`/`build` с проектом, требующим DLSS, отклоняют SDK player без этой feature.

## Проверка без сборки

`rve-build check <project-dir>` выполняет тот же разбор проекта, что и `build`
(`prepare_project_for_check`): включённые FBX и glTF преобразуются либо проверяются как готовые модели через кеш в режиме чтения; WAV/Ogg проверяются кодировщиком RVEAUDIO с read-only-кешем. Внешние зависимости получают из результата `Assets::model_dependencies_from_bytes`. Затем проверяются назначения и реестр архивов (`validate_project_archives`):
зарезервированные пути `/rve/project.toml`, `/rve/assets.toml` и `/rve/prefabs.toml`,
имя исполняемого файла. Проверяются сцены, префабы и их ресурсы, lite-скрипты с их схемой
и `params`, ссылки объектов и ресурсов, а также наличие `heavy_scripts` при heavy-ссылках.
Команда не вызывает Cargo, не собирает архивы и не пишет файлы. При успехе печатает число
включённых сцен, ресурсов и архивов, код 0. Первая ошибка выводится как `rve-build: <сообщение>`:
код 2 — ошибка проекта, код 1 — операционная. Отсутствующий ресурс называет виртуальный путь.

Не проверяются:
- имена и `params` heavy-скриптов — для них нужна собранная cdylib; их проверяют `build`,
  `run` и `scripts`;
- Windows-только DLL FSR/DLSS и размер ICO-иконки — их проверяет `build`;
- наличие player и Vulkan SDK — их проверяют `build` и `run`.

## Точные позиции

Сборка, `check` и `explain` пишут в stderr по одной строке `предупреждение: …` на сцену или префаб для spawn, где есть `position_parts` или мировая позиция `f32` расходится с точной больше чем на 0,1 мм. Коды выхода и stdout не меняются, файлы попадают в архив без изменений. `run` и `scripts` не предупреждают: при `run` это делает player. Правила — [[Engine/EngineScene]], «Точные позиции».

## Объяснение назначения

`rve-build explain <project-dir> <virtual-path>` выполняет тот же разбор проекта, что и
`build`, с трассировкой (`prepare_project_traced`) и печатает архив ресурса, причину выбора
архива и по одной кратчайшей цепочке ссылок от каждого корня, из которого ресурс достижим.
Корни: включённые сцены, записи `prefabs.rveprefabs`, AppIcon из `bootstrap.rves`, Lua-мигратор
сохранений `[save] migration` (цепочка `project.rveproject → <путь> ([save] migration)`) и таблицы строк `[localization]` (`project.rveproject → /путь ([localization] язык)`). Путь
разбирается как виртуальный, с ведущим `/` или без; ошибка разбора — код 2 на этапе CLI.
Ресурс, которого нет в сборке, — ошибка проекта с кодом 2. Команда не пишет файлы и не меняет кеши готовых моделей и звука.

Ссылки трёх видов: объявлен в `[[assets]]` документа, экземпляр префаба и зависимость
ресурса (текстура FBX, текстура glTF, shader или текстура материала, текстура шейдера по умолчанию, LUT
цветокоррекции, картинка или шрифт UI). Обход идёт только по рёбрам того контекста
раскрытия, в котором документ раскрыт. Поэтому файл сцены, объявленный в `[[assets]]`
другой сцены, и префаб, который тяжёлый префаб объявил, но не раскрыл, остаются листьями
для этого корня.

Причина повторяет ветку назначения, а не вычисляется отдельно. Файл включённой сцены,
AppIcon, мигратор сохранений и таблица строк — `base`. Мигратор не достижим из сцен, поэтому `prepare_project`
читает его отдельно: отсутствующий или не-UTF-8 файл — ошибка проекта с кодом 2. Явный архив указывает, где он задан: `[[assets]]` сцены, `[[assets]]`
префаба (сцена переопределяет префаб) или запись `prefabs.rveprefabs`. Разные явные архивы
тяжёлых префабов дают `shared` со списком назначений без повторов и с источником каждого.
Ресурс, используемый одной сценой, — `scene-<stem>`; используемый несколькими сценами или
ни одной — `shared`.

## Материалы и Surface shaders

tools/rve-build/src/project.rs валидирует каждый используемый .rvemat, затем рекурсивно включает его .rveshader и текстуры из properties в ресурсный набор сцены. Эти dependencies получают archive owner по тем же правилам, что и остальные использованные файлы. .rveshader разбирается и проверяется как формат engine-scene; GLSL body Surface shader в builder не компилируется (компилируются только экранные шейдеры `.glsl`). Ошибки TOML, schema material или отсутствующие dependencies — ошибка проекта с кодом 2. Ошибка GLSL появляется в editor/runtime и использует magenta Lit fallback; формат и ограничение compile-time см. [[Engine/EngineMaterials]].

## Звуковые события

`rve-build` разбирает каждый объявленный `.rvesound` и рекурсивно включает WAV/Ogg-клипы графа и необязательный путь `mix` из `SoundEvent::dependencies()`. `audio_zone.loop` и `audio_zone.rules[].event` должны быть объявлены в `[[assets]]`; обычная обработка этих assets включает loop-клипы и графы событий в release, вместе с их зависимостями. `explain` показывает рёбра от `audio_source` и зоны, включая применённые overrides экземпляров и раскрытые объекты тяжёлых префабов, к событию или клипу, затем — от события к клипу или `.rvemix` snapshot.

В distribution-сборке включённые `.wav` и `.ogg` по возможности конвертируются через `engine-audio::prepared` в RVEAUDIO, но остаются в архиве по исходному виртуальному пути. Формат RVEAUDIO ограничивает источник 256 МиБ и клип 64 млн сэмплов; превышающие предел WAV/Ogg упаковываются без преобразования. Для чтения таких длинных клипов задайте `stream = true`: player распознаёт RVEAUDIO по magic, а исходные WAV/Ogg открывает потоковым декодером по расширению. Источники больше 256 МиБ проверяются через metadata до чтения содержимого.

Подготовка использует `.rve/audio-cache/<2 hex>/<64 hex>.rveaudio`: BLAKE3-ключ включает схему и версию кодировщика, версии `engine-audio`, `lewton` и `ogg`, виртуальный путь и байты исходника. Совпавшая запись проходит проверку заголовка и индекса; повреждённая запись отклоняется и создаётся заново. В режиме `check` кеш читается без создания и исправления записей. После успешной упаковки временные файлы кеша старше часа удаляются, а самые старые записи удаляются при превышении 1 ГиБ. Для Ogg сборка отклоняет цепочечные/несколько логических потоков и число каналов, отличное от mono/stereo. Ошибка TOML, неподдерживаемый клип или отсутствующая зависимость дают код 2; ошибка зависимости содержит путь события и проблемного ресурса. Содержимое `.rvemix` сборщик не валидирует.

## Steam Input

При публикации SDK `.github/scripts/package_sdk_release.py` получает с crates.io пакет steamworks-sys версии из `engine/engine-input/steamworks-sys.version` (общей с вкладкой Libraries редактора), сверяет SHA-256 и включает только библиотеку текущей платформы рядом с редактором и player. Локальная команда `rve-build sdk` сама её не скачивает. При экспорте проекта с `[steam]` нужна библиотека рядом с шаблоном player. Сборщик копирует её рядом с игрой в Debug и Release. Для server-only и проектов без этой секции она не требуется. Файл `steam_appid.txt` не поставляется. Условия запуска описаны в [[Engine/EngineInput]].

## Пресеты геймпада

`.rvepadpreset` пакуется как обычный объявленный ресурс: запись в `[[assets]]` сцены или префаба кладёт его в архив владельца. Содержимое пресета сборщик не разбирает; формат и проверка — в [[Engine/EngineInput]]. Пресет, который скрипт запускает по строковому пути без объявления, в архив не попадает.

## Назначение архивов

- Явный `[[assets]].archive` сохраняется и имеет приоритет для этого ресурса.
- Файл без явного назначения, используемый одной сценой, получает `scene-<stem>`;
  общий для нескольких сцен — `shared`.
- Внешняя текстура FBX без явного назначения следует множеству сцен, использующих
  её модели.
- Файлы сцен, AppIcon, таблицы строк, файлы активных сплешскринов ([[Engine/SplashScreens#Сборка]]) и generated project/registry/prefab-list TOML находятся в `base`.
- Явный `archive` записи `prefabs.rveprefabs` относится к файлу тяжёлого префаба и его
  зависимостям и приоритетнее правил сцены. Конфликт с другим явным назначением того же
  ассета — ошибка проекта.
- Разные явные назначения одного ресурса, имена архивов с различием только
  регистра, недопустимое имя `scene-<stem>` и назначение AppIcon, таблицы строк или сплешскрина вне `base` приводят
  к ошибке проекта.
- В `build_archive_set` порядок — `base`, затем `shared` при наличии, затем другие
  архивы по имени. Это задаёт владельца межархивной dedup-ссылки.

## Player и Rust-скрипты

`rve-build` не генерирует отдельный player crate. Режим определяется наличием
`rve-sdk.toml` рядом с исполняемым файлом `rve-build`.

Без маркера используется checkout-режим. В профиле Release (по умолчанию) distribution flavor собирает пакеты
`rve-player` и `rve-crash-monitor` одним вызовом `cargo build --release --locked -p rve-player -p rve-crash-monitor
--no-default-features --features rve-player/crash-dumps,rve-crash-monitor/server` и задаёт `CARGO_TARGET_DIR=<checkout>/build/player`; dev flavor
собирает default features (включая `crash-dumps`) вместе с монитором в `build/player-dev`. Для Windows-проекта с
`runtime.dlss_library` в тот же список features добавляется `rve-player/dlss`, а `RVE_DLSS_SDK` должен
указывать на SDK root с `nvsdk_ngx_s.lib`. Путь к исполняемому файлу берётся из
Cargo `compiler-artifact`; вывод сообщает `rebuilt` или `up to date` по полю `fresh`
этого артефакта.

В Release выделенный checkout-сервер `rve-server` собирается командой `cargo build --release --locked -p rve-server -p rve-crash-monitor --no-default-features --features rve-server/crash-dumps,rve-crash-monitor/server` в `build/server`, без dev-console, DLSS, FBX и glTF. SDK-сборка сервера дополнительно включает `rve-server/fbx` и `rve-server/gltf`, чтобы `rve-server --project` в SDK мог читать исходные модели. В SDK сервер копируется как соседний executable `rve-server` (`rve-server.exe` на Windows), монитор — рядом с ним.

С маркером используется SDK-режим: `rve-sdk.toml` разбирается как TOML и содержит
`engine_version`, `abi_version`, `target`, `dlss_enabled`, `prebuilt_model_version` и
`prepared_audio_version`. `dlss_enabled` по
умолчанию false для старых SDK и отражает DLSS feature prebuilt player. Маркер
распространяемого SDK должен
указывать текущий `RVE_SCRIPT_ABI_VERSION`; player принимает heavy-script ABI версии
`RVE_SCRIPT_ABI_MIN_VERSION..=RVE_SCRIPT_ABI_VERSION`, чтобы загружать v3-модули с
таблицей скриптов предыдущей версии. `target` должен совпадать с парой `ARCH-OS`, например
`x86_64-windows` или `aarch64-macos`. Команды `run` и `build` выбирают соответственно
соседний `rve-player-dev[.exe]` и `rve-player[.exe]` (Release) или `rve-player-debug[.exe]` (Debug). При отсутствии Debug-шаблона обновлённый сборщик явно отклоняет Debug: Release и Play не подменяют запрошенный профиль. Отсутствующий player,
ошибка TOML, несовпадение ABI, платформы, версии готовой модели или RVEAUDIO завершают команду операционной ошибкой. `sdk` записывает текущие версии форматов; SDK player без поля версии или с другой версией нельзя использовать для `build`. Сообщение называет версию формата, которую читает SDK player, и версию, требуемую `rve-build`. `run` не проверяет версии готовых ресурсов, потому что dev-player читает FBX и исходные WAV/Ogg.
SDK-режим не обращается к `CARGO_MANIFEST_DIR` и исходникам checkout.

`rve-build sdk --output <dir> (--rust-toolchain <dir> | --no-rust-toolchain)
[--vulkan-sdk <dir>]` создаёт пакет только из checkout. Готовый пакет работает без
исходников репозитория: marker выбирает соседние `rve-build`, player и гостевой API.
Для автономной сборки Rust-скриптов укажи `--rust-toolchain <dir>`; каталог должен
содержать `bin/cargo` и `bin/rustc` (на Windows `.exe`) и целиком копируется в
`toolchain/`. `--no-rust-toolchain` предназначен для CI и пакетов без autobuild.

Команда собирает editor, builder, монитор падений, Play-плеер, а также отдельные Release и Debug шаблоны дистрибутива для Player и Server. Play-плеер SDK остаётся оптимизированным и не заменяет Debug-дистрибутив. Пути executable берутся из Cargo JSON. Кэши изолированы в `build/sdk-player`
и `build/sdk-tools`. На Windows каждому Cargo build передаётся явный target вместе
с `-C target-feature=+crt-static`, поэтому флаг не затрагивает host proc macros.
SDK содержит восемь executable (builder, editor, `rve-player`, `rve-player-dev`, `rve-player-debug`, `rve-server`, `rve-server-debug` и `rve-crash-monitor`), marker, гостевой `rve-sdk/Cargo.toml` и `src/**`, а также копию `engine-docs/` в `docs/` ([[Engine/EngineDocs]]).
На macOS они находятся в `RVE Editor.app/Contents/MacOS`, Vulkan loader/MoltenVK
и ICD — в `Contents/Resources/Engine`, документация — в `Contents/Resources/docs`, вне вложенного кода для `codesign`. `package_sdk_release.py` не упаковывает SDK без `docs/README.md`. Публикация атомарная без замены output.

Для Windows автономного guest build подходит rustup toolchain
`stable-x86_64-pc-windows-gnu --profile minimal`; её sysroot получают через
`rustup run stable-x86_64-pc-windows-gnu rustc --print sysroot`. В полный bundle
попадают `rust-lld.exe`, self-contained CRT/import libraries и runtime DLL
`libgcc_s_seh-1.dll`/`libwinpthread-1.dll`. Когда bundled sysroot содержит GNU target,
`script_cargo_command` передаёт Cargo encoded rustflags с `linker-flavor=gnu-lld`,
`link-self-contained=yes` и `crt-static`, используя этот linker по абсолютному пути.
Стабильный rustc пока принимает flavor `gnu-lld` только с `-Z unstable-options`,
поэтому builder задаёт `RUSTC_BOOTSTRAP=1` для этого дочернего Cargo. Это позволяет
собирать гостевой cdylib без установленного MinGW/GCC; код связывается с C ABI и
загружается из MSVC editor/builder. На macOS для сборки SDK и guest scripts нужны
Apple Command Line Tools; `rve-build scripts` запускает `xcode-select --install`,
если CLT отсутствуют.

Если `project.rveproject` содержит `heavy_scripts`, каталог обязан содержать
`Cargo.toml` с lib-target `crate-type = ["cdylib"]`. Сборщик читает Cargo metadata,
затем выполняет `cargo build --lib --manifest-path ... --message-format=json` без
`--locked` и с `CARGO_TARGET_DIR=<project>/.rve/target`; для Release добавляется
`--release`, а `build --debug` и `run` используют профиль Cargo dev. Библиотека выбирается из
`compiler-artifact` по package id из metadata, имени target, kind `cdylib` и
расширению текущей платформы. Cargo.lock скриптов остаётся в зоне проекта.

`rve-build scripts <project-dir>` собирает debug cdylib с теми же проверками ABI,
имён и параметров и выводит абсолютный путь последней строкой stdout. Без
`heavy_scripts` выводит пустую строку и завершается успешно. Перед Cargo гостевой
API из SDK либо checkout синхронизируется в `<project>/.rve/sdk/rve-sdk`;
совпадающие файлы сохраняют mtime, удалённые исходники убираются.

При наличии SDK `toolchain/` и metadata, и build запускают его Cargo с явным
`RUSTC`, отдельным `CARGO_HOME=<project>/.rve/cargo-home` и toolchain/bin в начале
PATH. Наследуемые Rust flags, rustup toolchain и compiler wrappers убираются; для
bundled Windows GNU sysroot builder устанавливает только необходимые encoded linker
flags. Без toolchain действует прежний CARGO/PATH. На macOS отсутствие CLT вызывает
`xcode-select --install` и операционную ошибку с просьбой повторить сборку после
установки.

Собранную библиотеку сборщик загружает через `ScriptLibrary` и проверяет, что она
регистрирует каждое имя heavy-скрипта из включённых сцен. Ссылка сцены на heavy без
`heavy_scripts`, отсутствие cdylib или незарегистрированное имя — ошибка проекта с
кодом 2. ABI и модель гостевого crate описаны в [[Engine/RveSdk]].

Команда `run` собирает скрипты в debug-профиле, берёт dev `rve-player` с включённой
developer console из checkout `build/player-dev` или `rve-player-dev[.exe]` из SDK и
запускает его как `--project <absolute-project-dir> [--scripts
<library>]`, затем передаёт пользовательские аргументы. Если скриптов нет, `--scripts`
не добавляется. На Windows player остаётся GUI executable без терминального окна;
dev-вариант показывает developer console внутри окна. Cargo-команда
`cargo run -p rve-player` использует default feature и включает её. Монитор падений в этой раскладке не собирается: нужна отдельная `cargo build -p rve-crash-monitor`, иначе игра пишет предупреждение `[crash]` и работает без дампов.

Без флагов профиля команда `build` собирает release cdylib и checkout distribution-player без developer
console либо использует соседний distribution player из SDK, затем копирует
исполняемый файл в релиз и библиотеку в `Engine/` под фиксированным именем
`game_scripts.dll` (Windows) или `libgame_scripts.dylib` (macOS). Windows executable,
`Engine/` и `Assets/` размещаются рядом; на macOS executable входит в
`<name>.app/Contents/MacOS`, а `Engine/` и `Assets/` находятся в
`Contents/Resources`.

Профиль `build --debug` использует ту же раскладку дистрибутива, архивы и валидацию.
Игрок запускается у тестера без редактора, Rust, параметра `--project` или связи с редактором.
Игра, её heavy-скрипты и запрошенный сервер собираются с профилем Cargo dev; только
игрок получает существующую feature `rve-player/dev-console` (консоль на физической клавише Backquote).
В SDK им соответствуют отдельные шаблоны `rve-player-debug` и `rve-server-debug`.
Имя игры и упакованного сервера не меняются. Для обеих платформ экспорт нативный:
Windows создаёт Windows-пакет, macOS создаёт macOS-пакет.
При `RVE_BUILD_PROGRESS=1` сборщик сообщает редактору границы этапов в stderr
строками `RVE_BUILD_STAGE:<этап>` (`prepare`, `scripts` при наличии heavy-скриптов,
`runtime`, `assets`, `package`). Это текущая работа, а не оценка времени и не результат:
успешный выход процесса означает, что публикация каталога завершена.

На Windows AppIcon преобразуется в ICO с PNG payload; каждая сторона не больше 256
пикселей. Иконка применяется к копии executable через `BeginUpdateResourceW`,
`UpdateResourceW` и `EndUpdateResourceW`: отдельные изображения записываются как
`RT_ICON`, затем группа `RT_GROUP_ICON`. Сборщик проверяет, что группа ссылается на
существующие ресурсы с ожидаемыми байтами. Player в checkout не модифицируется.

Все пути, передаваемые Cargo или player, очищаются от Windows verbatim-префикса.
Каталог `heavy_scripts` должен оставаться внутри проекта и после разрешения symlink.
Имя executable после очистки запрещено делать равным `Engine` или `Assets` без учёта
регистра; также отклоняются зарезервированные имена устройств Windows `CON`, `PRN`,
`AUX`, `NUL`, `COM1`–`COM9` и `LPT1`–`LPT9`. Ошибки проекта возвращают код 2.

При заданном `--vulkan-sdk` поиск macOS Vulkan loader, MoltenVK и ICD-манифеста
ограничен этим каталогом. Без параметра источники проверяются в `VULKAN_SDK`, затем
Homebrew. Перед публикацией staging-каталога сборщик независимо читает
`/rve/assets.toml` из `base.rvepak`, открывает весь `Assets/` через `ArchiveCatalog`
и сверяет каталог с `ArchiveSetRegistry`; ошибка проверки считается операционной
(код 1), временный staging удаляется.

На macOS в `Contents/Resources/Engine/` копируются `libvulkan.1.dylib`,
`libMoltenVK.dylib` и `MoltenVK_icd.json` с относительным `ICD.library_path`.
Если передан `--vulkan-sdk`, используется только этот каталог; допустимы его корневой
layout и подкаталог `macOS`. Без явного пути источники проверяются в порядке
`VULKAN_SDK`, `/opt/homebrew`, `/usr/local`. Для Homebrew-сборок дополнительно
проверяется `etc/vulkan/icd.d`, куда текущая формула связывает ICD-манифест. Symlink
loader копируется как содержимое его целевого файла. На Windows этот шаг пропускается.
Перед распространением macOS сборки необходимо учитывать лицензии Vulkan loader и
MoltenVK (Apache-2.0).

## Пример и ограничения

`examples/demo-game/` содержит включённые сцены `physics`, `main`, `second`, `terrain` и `joints`, общую FBX-модель с внешней
текстурой, явный архив `props`, Lua lite script и отдельный `HeavyScripts` crate,
который зависит от `rve-sdk`, собирается как `cdylib` и экспортирует Rust-скрипт
`Bobber`. Draft-сцена отключена, а лишний файл проверяет исключение неиспользуемых
ресурсов. Сцена `physics` объявляет быстрые префабы пули и следа (`bullet.rveprefab`,
`bullet_hole.rveprefab` с `max_instances = 100`): они попадают в архив `scene-physics`.
`prefabs.rveprefabs` добавляет тяжёлую `tower.rveprefab`, которую не использует ни одна
сцена, поэтому она лежит в `shared`. F6 (`SceneCycle`) переключает `physics` и `second`; корневой `scene-tour-guide` с `keep_on_load` переносит Lua и Rust ScriptRef демонстрацию между ними, а `second` раскрывает экземпляр `satellite.rveprefab`. CI собирает проект без графического запуска; фактический Vulkan runtime
требует совместимое устройство.

`examples/sword-effects/` — отдельный проект без `heavy_scripts` с одной сценой `main`: следы,
меш-частицы и трещина-декаль из быстрого префаба. Шкалу задаёт `scripts/scenario.lua`, модели и текстуры
создаёт `generate_assets.py` побайтно одинаково. Тесты `sword_effects_demo_*` в `editor/src/play.rs`
проигрывают файлы примера без GPU с шагом 1/30, 1/60 и 1/144.

Исходники: `tools/rve-build/src/main.rs`, `cli.rs`, `error.rs`, `project.rs`, `models.rs`, `audio.rs`,
`archives.rs`, `check.rs`, `explain.rs`, `trace.rs`, `player.rs`, `sdk.rs`, `ico.rs`,
`platform.rs`, `temporary.rs`.

В SDK-режиме на macOS Build Player берёт Vulkan из bundled `Contents/Resources/Engine`;
явный `--vulkan-sdk` сохраняет приоритет. Windows SDK принимает только toolchain
с GNU `rust-lld.exe` и self-contained libraries. Для встроенного GNU linker используются
`RUSTC_BOOTSTRAP=1` и gated `gnu-lld`; при обновлении Rust нужна повторная smoke-проверка,
в том числе зависимостей с proc-macro и build.rs. Сторонние native зависимости могут
требовать дополнительных инструментов.

## UI assets

`.rveui`-документы и указанные ими PNG/TTF/OTF assets являются обычными объявленными ресурсами проекта: release pak собирает их из manifest-списков assets/scenes так же, как остальные ресурсы. Игровой UI формат описан в [[Engine/EngineGui]].

## Текстуры Lit в релизе

`tools/rve-build/src/lit.rs` собирает встроенные слоты Lit из сцен, префабов, rvemat и финальных рецептов готовой модели. AutoLOD использует те же слоты. Владелец исходника получает таблицу и KTX2 с дедупликацией внутри архива. Ключ .rve/texture-cache включает пиксели, размеры, роль, версию mip, KTX2 и настройки кодека. Только Build публикует записи. До добавления записи проверяется предел таблицы 65 536 слотов на исходный файл. Check и build проверяют каждую сцену вместе с быстрыми шаблонами и каждый тяжёлый префаб отдельно. В области подготовки допускаются 65 536 записей таблиц и 512 МиБ блоков с дедупликацией по хешу между архивами.

PNG проектора попадает в архив через `[[assets]]` сцены или префаба и роль Lit не получает. Если тот же файл нужен материалу Lit, в архиве лежат исходный PNG и сжатая карта: плеер читает для проектора исходник.

Видео проектора тоже попадает в архив через `[[assets]]`, `explain` показывает его сцену или префаб. Файлы `.mp4`, `.m4v` и `.mov`, в том числе сплешскрины, пишутся с `Codec::None` при любом `--compression`: они уже сжаты. Плеер читает их диапазонами по 4 МБ. Кодек при сборке не проверяется.

## Дальние данные тирейна

В `tools/rve-build/src/project/terrain.rs` формат [[Engine/EngineTerrain#Дальние данные тирейна|дальних данных]] выбирается по всем раскрытым сценам до чтения чанков. Обычно графическая сборка и прямая подготовка выпускают только регионы RVTF v2 для занятого покрытия. Один вызов `TerrainCoverage::build_region` обрабатывает регион 16×16 с каймой до 18×18, получает по одному полному чанку, проверяет палитру, веса, растительность, рёбра и углы. Пустое покрытие не создаёт регионов. `check`, `explain` и `--server-only` проверяют покрытие через `validate_region` без кодирования страниц. Серверу дальние данные не нужны, за исключением явной зависимости.

Для манифестов до 1024 чанков, если точный путь `<stem>.chunks/far.rvetfar` указан как ресурс или хотя бы одна сцена не проходит предварительную проверку v2 в [[Engine/EngineRender|renderer]], весь путь получает только заново построенный RVTF v1 через `TerrainFarBuilder`. Свыше 1024 чанков эти условия прерывают сборку с диагностикой пути и причины, переход к v1 исключён. Файлы редактора не используются. Для v2 учитываются уникальные пути сцены, в том числе пустые, все экземпляры, включая неактивные, бюджеты страниц, карт, растительности и конечность дальности. Перед графической сборкой проверяются локальные координаты в пределах ±32767 и диапазон высот, для v1 также кванты с каймой и основание дальних данных. Окончательные проверки устройства остаются в renderer. Для `--with-server` и `--server-only` пороги полной загрузки из [[Engine/EngineRuntime#Тирейн сцены]] определяют требования ко всем путям сцены. Если хотя бы одна сцена с этим путём требует подгрузки, каждый чанк ограничен 2 МиБ. В `--server-only` пути только с полной загрузкой сохраняют прежние размеры файлов.

`tools/rve-build/src/project/snapshot.rs` фиксирует длину и BLAKE3 исходных байтов независимо от хешей содержимого и высот. Повторное чтение каймы и чтение для навигации сверяются с первым. Для PNG карт слоёв и поля `texture` растительности фиксируются исходные байты, по которым читается заголовок или декодируются пиксели. Снимок хранит только длину и хеш. Повторные чтения для Lit, иконки и сплешскрина проверяют ту же ревизию. Перед публикацией [[Engine/EnginePak|архивов]] проверяются разрешённые записи `BuildReport.assets`, включая алиасы и внешних владельцев, для сцен, префабов, манифестов, чанков, PNG тирейна, готовых моделей, дальних данных и навигации. Исходники преобразованных моделей и их внешние буферы проверяются отдельно. Наличие `.save-journal` проверяется и перед публикацией релиза. Подмена, невалидный или отсутствующий вход дают код 2, операционная ошибка ввода-вывода даёт код 1.

Временные файлы производных находятся в уникальных каталогах проекта до упаковки и освобождаются также при ошибке. У `.rvetchunk` и `.rvetfar` уже есть внутреннее сжатие, поэтому используется `Codec::None`. Регионы v2 получают блок 32 КиБ. При дедупликации требования сохраняются у физического владельца независимо от порядка архивов, в том числе для явно перечисленного `.rvetchunk` без манифеста. Для чанков манифеста графическая сборка и серверная подгрузка проверяют [[Engine/EngineTerrain#Файл чанка v1|предел подгрузки]] через `stat` до запроса диапазона, повторное чтение для навигации ограничено длиной из снимка.

### Контроль размера и чтений

Из `build/` команда `cargo test --locked -p rve-build --bin rve-build -- project::terrain::tests::packed:: --include-ignored --nocapture --test-threads=1` собирает временные проекты, пакует архивы и считает логические диапазоны и реальные вызовы `ReadAt` после открытия [[Engine/EnginePak|RVEPAK]]. Это граница чтения архива. Файловый кеш и операции накопителя не измеряются. Один контроль на macOS arm64, оптимизированный профиль test, полный регион 2 035 254 байта, нерегулярные высоты во внутренних вершинах L0.

| Запрос | Логически, байт | Блок 32 КиБ, байт / вызовы | Блок 256 КиБ, байт / вызовы |
|---|---:|---:|---:|
| Заголовок и индекс | 30 784 | 32 768 / 1 | 262 144 / 4 |
| Первые восемь кадров L0 | 62 646 | 98 304 / 3 | 262 144 / 4 |
| 20 байт через границу 32 КиБ | 20 | 65 536 / 2 | 262 144 / 4 |
| Последний байт | 1 | 3 638 / 1 | 200 246 / 4 |

У одностраничного региона размером 525 байт обе схемы читают весь файл для префикса в 184 байта. При отключённой предзагрузке сжатой `.rvenav` заголовок и индекс запросили 1 332 байта и прочитали 7 250 за два вызова, маршрут длиной 1 км запросил 124 736 и прочитал 26 435 за четыре. Изменение размера блока региона не меняет блоки навигации.

Замеры для 1 024 чанков относятся к коду `3eb249a5`, до проверки размера RVTC через `stat` и сверки ревизий PNG. При 1 024 чанках с такими нерегулярными высотами (9 647 104 байта исходных чанков) полная подготовка плотного проекта заняла 2,446 с, упаковка 0,158 с. Для шага 17 чанков между соседями получено 2,361 и 0,265 с. Сумма размеров архивов составила 17 979 566 и 18 212 449 байт. Индексы всех регионов потребовали 131 072 байта за 4 вызова и 8 207 564 байта за 1 024 вызова соответственно. Малые разрозненные регионы увеличивают число чтений и долю данных, прочитанных вместе с индексом.

### Повторная подготовка и упаковка с навигацией

Из `build/` запусти `cargo test --locked -p rve-build --bin rve-build -- repeated_navigation_build_with_project_caches --ignored --nocapture --test-threads=1`. В `tools/rve-build/src/project/terrain/tests/packed.rs` один временный проект содержит четыре плоских чанка в ряд с шагом сеток тирейна и навигации 1 м. Это та же сцена, в которой проверяется маршрут длиной 1 км. Первые два прохода используют неизменные входы. Перед третьим готовый файл помещается рядом со сценой при сохранённых кешах.

| Входы на macOS arm64, профиль test с оптимизацией | Подготовка, мс | Упаковка, мс | Попадания / промахи `BlockCache` |
|---|---:|---:|---:|
| Пустые кеши проекта, запекание | 154,40 | 8,25 | 0 / 16 |
| Повтор с `.rve/nav-cache` и `.rve/pak-cache` | 12,70 | 5,66 | 16 / 0 |
| Актуальный `Assets/scenes/main.rvenav` | 12,74 | 5,60 | 16 / 0 |

В каждом проходе отдельно измерены `prepare_project_for_build` и `build_project_archives` со штатным сжатием в новый каталог. Открытие кеша блоков, контрольное чтение архивов, поиск маршрута и сборка приложения в эти интервалы не входят. Все три архива сцены содержали побайтово одинаковую навигационную сетку размером 1 336 004 байта. При повторе тест проверяет сохранность заданной метки времени записи кеша, а при наличии файла у сцены — выбор его канонического пути. Показан один прогон на коде `45cc740f` с повторным раскрытием сцены и проверкой ревизий PNG, без сброса файлового кеша ОС. Время не служит критерием прохождения теста.

### Внутренняя проверка масштаба

`cargo test --locked --release -p engine-nav-scene --test long_route -- terrain_windows::dense_and_sparse_windows --ignored --nocapture --test-threads=1` из `build/` проверяет CPU-кодек на плоских данных без изменения публичного предела. Тест создаёт исходные байты RVTC по запросу, проверяет повторные чтения, строит все регионы, записывает архив с манифестом, чанками и регионами, заново читает все индексы. Шаг 1 означает плотное покрытие, 17 — один чанк на занятый регион. Размеры указаны в байтах. Метаданные покрытия и таблицы ревизий приведены отдельно от пика выделений Rust за один вызов построения региона, включающего результат и новые записи таблицы. Это измерения аллокатора без RSS, стеков, нативного кода zstd и GPU.

| Чанки / шаг | Покрытие / ревизии | Входов с каймой / максимум за регион | Пик региона | Подготовка / упаковка, мс | Архив / индекс RVEPAK | Префиксы, байт в запросах / ReadAt |
|---|---:|---:|---:|---:|---:|---:|
| 1024 / 1 | 16665 / 152032 | 1156 / 289 | 19643370 | 1721 / 5 | 618721 / 165923 | 123136 / 131072 |
| 1024 / 17 | 16665 / 155616 | 1024 / 1 | 1606572 | 1624 / 12 | 840192 / 334107 | 188416 / 372475 |
| 4096 / 1 | 65817 / 576256 | 4900 / 324 | 20238162 | 6938 / 21 | 2479128 / 665659 | 492544 / 524288 |
| 4096 / 17 | 65817 / 619392 | 4096 / 1 | 1606572 | 6377 / 54 | 3397816 / 1339803 | 753664 / 1522739 |
| 16384 / 1 | 262425 / 2488448 | 20164 / 324 | 20252786 | 28229 / 85 | 9926063 / 2667035 | 1970176 / 2097152 |
| 16384 / 17 | 262425 / 2481536 | 16384 / 1 | 1607564 | 25394 / 219 | 13672897 / 5369243 | 3014656 / 6157372 |

Для [[Engine/EngineNav|навигации]] при сетке тирейна и навигации 1 м проецируется всё покрытие. Запекание прерывается после первых 2 МиБ вывода, данные отбрасываются. В этом окне при 16 384 чанках для плотного и разреженного покрытия до первого чтения высот занято дополнительно 5 637 720 и 9 307 896 байт с учётом потоков и проекций. Прирост пика сверх этого значения составил 83 343 334 и 43 100 398 байт соответственно. Число чтений и время меняются с расписанием рабочих потоков. Время и размер полной навигационной сетки из окна не экстраполируются.
