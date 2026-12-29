# RVE — База знаний

RVE — игровой движок на Rust с рабочим оконным путём на winit и Vulkan-рендерером на ash.

## Архитектура

- [[Architecture|Архитектура]] — устройство workspace, зависимости, поток кадра и ограничения
- [[Glossary|Словарь терминов]] — ресурсы, префабы и смена сцены

## Компоненты

| Заметка | Назначение |
|---|---|
| [[Engine/EngineCore]] | Время игрового цикла, профилирование и мировые координаты по секторам |
| [[Engine/EngineProject]] | Форматы bootstrap, настроек проекта игры и списка тяжёлых префабов |
| [[Engine/SplashScreens]] | Сплешскрины перед стартовой сценой: `[splash]`, временная шкала, воспроизведение, player, редактор и сборка |
| [[Engine/EngineWindow]] | Окно и цикл событий |
| [[Engine/EnginePlatform]] | Выбор и реализация платформенной интеграции Windows/macOS |
| [[Engine/EngineRender]] | Vulkan renderer и вывод кадра |
| [[Engine/EngineGui]] | Игровой UI: формат `.rveui`, layout, интерактивные виджеты и draw list |
| [[Engine/EngineMaterials]] | Форматы .rvemat/.rveshader, shader properties и renderer material contract |
| [[Engine/EngineFiles]] | Канонические пути и позиционное чтение файлов |
| [[Engine/EnginePak]] | Формат RVEPAK, builder manifest, CLI, межархивный каталог и кеш сжатых блоков |
| [[Engine/EngineResources]] | Фоновое чтение loose и packed бинарных ресурсов |
| [[Engine/EngineTree]] | Деревья .rvetree, геометрия, UV и процедурные текстуры |
| [[Engine/EngineAssets]] | Пути ресурсов, загрузка моделей FBX, glTF и .rvetree, текстур PNG и Radiance HDR environments |
| [[Engine/EnginePhysics]] | Геометрия, столкновения, тела-чанки тирейна, solver и fixed-step physics world |
| [[Engine/EngineNav]] | Навигационная сетка: запекание, формат `.rvenav`, запросы пути и сбор входа из сцены (`engine-nav-scene`) |
| [[Engine/EngineTerrainGen]] | Генератор тирейна: настройки, шум, эрозия, карта высот, участок `.rvegeo`, дороги и правила |
| [[Engine/EngineGeoImport]] | Импорт реальной местности: высоты GeoTIFF, объекты OSM, проекции, участок `.rvegeo` |
| [[Engine/EngineTerrain]] | CPU-модель тирейна, manifest v2 и чанки v1, палитры слоёв, области и выборка поверхности |
| [[Engine/EngineScene]] | Формат сцен `.rvescene`, runtime-граф `World`, префабы и физические, аудио- и акустические компоненты |
| [[Engine/EngineSceneRender]] | CPU-мост компонентов сцены и тирейна к renderer descriptors и upload buffers |
| [[Engine/EnginePostProcess]] | Формат `.postprocess` и LUT `.cube`, разрешение с legacy `[color]`, порядок проходов экспозиции, bloom, GTAO и composite |
| [[Engine/EngineScreenShaders]] | Пользовательские GLSL-шейдеры камеры: стадии `before_post`/`after_post`, prelude, проверка IR, гостевой API, Lua и редактор |
| [[Engine/EngineScript]] | Lua host и ABI-загрузка Rust-скриптов, lifecycle, spawn/destroy и отмена Lua |
| [[Engine/EngineAudio]] | Звук: WAV/Ogg, микшер на `cpal`, режим вывода через Steam Audio, акустическая симуляция и запекание |
| [[Engine/EngineInput]] | Геймпады: SDL3-бэкенд, перевод событий, слоты 1–4, фокусный гейт снимка и вибрация |
| [[Engine/EngineLocomotion]] | Общая локомоция игрока и NPC, поза, IK и замена модели |
| [[Engine/EngineAnimation]] | Скелетная анимация: позы, клипы, blend tree, motion matching, one-shot с переходом, палитры skinning и мост аниматоров |
| [[Engine/EngineNetwork]] | Сеть: UDP-протокол с шифрованием и рукопожатием, sans-IO Server/Client, репликация объектов, снимки и мост к миру |
| [[Engine/EngineConsole]] | Ограниченный буфер лога, кольцо последних строк для отчётов о падении, упорядоченный каталог команд с поиском по ссылкам и общий egui developer console |
| [[Engine/RveSdk]] | C ABI и гостевой API для игровых Rust-скриптов в `cdylib` |
| [[Engine/EngineRuntime]] | Runtime игры: layout проекта, потоки сцены, скриптов и рендера, быстрые и тяжёлые префабы, сетевой режим и выделенный сервер `rve-server`, отчёты о падении (текстовые и minidump через `rve-crash-monitor`), завершение и коды выхода |
| [[Engine/RvePlayIpc]] | Протокол Play в отдельном процессе: строки stdin/stdout с маркером, сообщения `hello`/`status`/`log`/`exit` и `start`/`stop`, версия протокола |
| [[Engine/RveBuild]] | Сборка релиза проекта в player, сервер и монитор падений `rve-crash-monitor` и набор RVEPAK |
| [[Engine/Sandbox]] | Пример приложения и CLI для проверки движка |
| [[Engine/RveEditor]] | Графический редактор сцен на egui: панели, правки с undo, вьюпорт и Play |
| [[Engine/EngineMcp]] | Локальный MCP-сервер редактора: Streamable HTTP на `127.0.0.1`, сессии, права и очередь вызовов |
| [[Engine/EngineDocs]] | Публичная документация `engine-docs/` для SDK: поставка в `docs/` и соответствие компонентов страницам |

Заглушка `engine-neural` без потребителей описана в [[Architecture]]; отдельной заметки для него нет.

## Обновление памяти

Заметки отражают текущее устройство проекта. При изменении контрактов, зависимостей, потоков или ограничений проверяй сведения по исходникам. Имена заметок и папок доменов — английские; changelog и дневники задач не ведутся.
