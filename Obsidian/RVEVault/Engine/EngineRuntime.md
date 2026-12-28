# EngineRuntime

Parent: [[Index]]

Модель [[Engine/EngineTree]] проходит через Mesh Renderer сцены и префабов. Замена Lit-материала сохраняет поверхность дерева. Mesh-коллайдер исключает листья и не повторяет движение на ветру.

При отсутствии ручной группы `ObjectModel` передаёт пороги из [[EngineAssets]] в [[EngineScene]]. Встроенный уровень меняет только диапазон индексов, сохраняя материалы и палитру уровня 0 без PaletteRemap.

Графическая подготовка читает таблицу тирейна до PNG. При наличии готовых карт оригиналы нужны только для массива нормалей с отрицательным Z и других потребителей исходных пикселей. Карточки получают Base через кеш Lit. Графическая загрузка старых архивов строит массивы из исходных PNG. Headless проверяет уникальные PNG слоёв по одному на сцену, переиспользует уже загруженные текстуры и запоминает размеры. Он не ресэмплирует карты и не применяет бюджет графических массивов. Для физики и скриптов остаётся Ground::Full.

## Назначение и границы

`engine-runtime` связывает настройки проекта, ресурсы, сцену, скрипты, окно и renderer в игровое приложение. Публичный вход — `engine_runtime::run_player() -> ExitCode`; бинарник `engine/rve-player` вызывает его без параметров. Runtime не переносит оконную или Vulkan-логику в `engine-project`, `engine-window` либо `engine-platform`.

Схема `bootstrap.rves` и `project.rveproject`, defaults и их проверка описаны в
[[Engine/EngineProject]]. Здесь зафиксированы только runtime-пути и использование.

## Layout проекта

Все базовые пути вычисляются от каталога текущего исполняемого файла или `--project`, а не от cwd. На Windows `Layout` получает абсолютный путь и удаляет verbatim-префикс через `engine_files::strip_windows_verbatim_prefix`; ограничения Windows-форм описаны в [[Engine/EngineFiles]]. На Unix существующие пути канонизируются; каталог `--project` проверяется до создания `Layout`.

| Режим | Bootstrap | Корень assets | Настройки проекта |
|---|---|---|---|
| Release | `<release_root>/Engine/bootstrap.rves` | `<release_root>/Assets`, `SourceMode::Registry` | `/rve/project.toml` через `ResourceHandle` |
| Dev (`--project <dir>`) | `<project>/bootstrap.rves` | `<project>/Assets`, `SourceMode::Loose` | `<project>/project.rveproject` |

`release_root` (`engine/engine-runtime/src/layout.rs`) — каталог исполняемого файла.
На macOS, если executable находится в `<Name>.app/Contents/MacOS`, это
`Contents/Resources` того же бандла: Finder запускает «голый» исполняемый файл через
Terminal, поэтому `rve-build` публикует macOS-релиз как `.app`.

Distribution player и server собираются без features `engine-runtime/fbx` и `engine-runtime/gltf`, поэтому не содержат импортёров исходных моделей и читают [[Glossary#Готовая модель|готовую модель]] из RVEPAK под её исходным virtual path (`.fbx`, `.gltf`, `.glb`). Dev-player с `--project` собирается с обеими features и читает исходные модели; диспетчеризация `Assets` по magic позволяет сохранить один путь в сцене и архиве.

На Windows `runtime.fsr_library` задаёт путь к FSR loader DLL: dev-player читает его
относительно каталога проекта, release-player ищет файл с тем же именем в `Engine/`.
`rve-build build` помещает туда также соседний `amd_fidelityfx_upscaler_vk.dll`.
Если loader, effect или поддержка Vulkan недоступны, запрос FSR переключается на TAA
и выводит одно предупреждение. На macOS FSR недоступен.

Windows `runtime.dlss_library` указывает на проектную `nvngx_dlss.dll`: dev-player
разрешает путь от проекта, release-player ищет файл по имени в `Engine/`. Для NGX
runtime `RendererConfig::upscalers` также получает один из двух идентификаторов:
GUID-like `dlss_project_id` вместе с `dlss_engine_version` либо выданный NVIDIA
`dlss_application_id`. Если player собран с feature `dlss`, renderer запрашивает
NGX instance/device extensions до их создания и проверяет DLSS support выбранного
физического устройства. При отсутствующей DLL, SDK feature или поддержке Vulkan
запрос `Dlss` переходит на TAA и пишет одно предупреждение. На macOS DLSS недоступен.

Параметр `--scripts <path>` задаёт ABI-библиотеку Rust-скриптов. В release layout,
если параметр не задан, runtime выбирает `Engine/game_scripts.dll` на Windows или
`Engine/libgame_scripts.dylib` на macOS, только если файл существует. В dev-режиме
`--project` автоматического поиска нет: библиотеку передают через `--scripts`.
Параметр разрешён и в release-режиме и перекрывает стандартный путь. Повтор,
отсутствующее значение и значение, начинающееся с `--`, являются ошибкой CLI с
кодом 2. Относительный путь `--scripts` разрешается от текущего рабочего каталога и
приводится к абсолютному; существующие пути нормализуются по правилам платформы.

`--debug-view lit|wireframe|normals|overdraw|lod|cascades` доступен только вместе с
`--project`; неправильный режим и применение к release layout завершаются кодом 2.
Dev-player с developer console циклически меняет поддерживаемые режимы клавишей F8;
режим пропускается, если окно не в фокусе или консоль открыта. Wireframe включается в
цикл только при поддержке `fillModeNonSolid`; F8 не передаёт клавишу скриптам.

Заголовок окна берётся из bootstrap, затем из `ProjectSettings.name`. `AppIcon`
загружается через `Assets::load_texture` до создания окна; ошибка загрузки относится
к коду 2. Начальный размер окна берётся из bootstrap с defaults `WindowConfig`.

Runtime запускает `ProjectSettings.start_scene`, если поле задано; в старых проектах
используется первая включённая запись `[[scenes]]`. Явная стартовая сцена обязана быть
включена и присутствовать в списке сцен.

Список тяжёлых префабов читается тем же способом: dev — `<project>/prefabs.rveprefabs` (нет файла — пустой список), release — `/rve/prefabs.toml` через `ResourceHandle` и обязателен. Ошибка чтения или формата даёт код 2; формат описан в [[Engine/EngineProject]].

## Режим редактора

`rve-player --editor-ipc` запускает игру как Play в отдельном процессе редактора ([[Engine/RveEditor#Play в отдельном процессе]]). Флаг требует `--project`. Вместе с ним допустимы `--save-path <file>` (файл сохранения сессии вместо пользовательского пути) и `--prefab-catalog <file>` (снимок списка тяжёлых префабов вместо `prefabs.rveprefabs` проекта). Повтор флага, пустой путь или отсутствие `--project` — код 2. Протокол описан в [[Engine/RvePlayIpc]].

Порядок. После установки логгера и Vulkan-окружения `EditorIpc` запускает поток `rve-editor-ipc`, который читает stdin, и отправляет `hello`. Затем игрок ждёт `start` и только после него создаёт дочерние процессы (`rve-crash-monitor`), читает проект и запускает потоки. Пароль из `start` используется сетевым слоем вместо `RVE_NET_PASSWORD`; `--password-file` при этом приоритетнее (`password` в `engine/engine-runtime/src/net.rs`). Статус `loading` уходит после `start`, `running` — после успешной инициализации окна и запуска рендера, `stopping` — при начале закрытия.

Журнал. В этом режиме логгер `engine-console` ставится с callback ([[Engine/EngineConsole]]): каждая строка Info/Warn/Error уходит сообщением `log`, а хвост на 200 строк и буфер консоли работают как обычно. Итоговый код процесса игрок сообщает сообщением `exit` перед возвратом.

Остановка. Строка `stop` или EOF stdin (редактор завершился) выставляет флаг остановки и будит окно. Чтение stdin не прекращается после `stop`, поэтому EOF виден и после него. EOF запускает сторожевой поток `rve-editor-watchdog`: через 15 с процесс завершается кодом 1 независимо от окна и этапа (до окна, загрузки, init, cleanup, `modules.shutdown`). Пока скрипты не готовы, `stop` прерывает ожидание: interrupt, затем до `SCRIPTS_READY_GRACE` (2 с) ожидания ответа; без ответа поток отсоединяется без `join`, процесс выходит с кодом 0 без окна. В окне запрос идёт тем же путём, что закрытие окна (`close_requested`) с теми же сроками.

Ограничения. Ожидание загрузки ресурсов до скриптов не прерывается `stop`; сторожевой поток выполняется только пока процесс жив. Редактор завершает дерево процессов по своему таймауту (см. [[Engine/RveEditor#Play в отдельном процессе]]); принудительный kill оставляет каталог `rve-crash-*` во временном каталоге, потому что монитор входит в то же дерево и не успевает удалить IPC-каталог. Не проверено на Windows и требует ручной проверки: синхронное чтение stdin-pipe в потоке `rve-editor-ipc` и вызов `GetFileType` при загрузке DLL.

## Сплешскрины

Оконный player показывает активные сплешскрины первой фазой окна, до запуска потоков рендера и скриптов; подготовка игры идёт в потоке `rve-prepare` во время показа или после него по `preload_scene`. В режиме редактора показ включает только поле `splash` сообщения `start`; `rve-server` его не показывает. Контракт описан в [[Engine/SplashScreens#Player]].

## Потоки и протокол запуска

Первой runtime-операцией после получения пути executable вызывается `unsafe engine_platform::prepare_vulkan_environment(release_root)`. Она выполняется до создания потоков. Затем создаётся `PendingActivation`, которая сохраняет ранний сигнал singleton activation до `WindowProxy`.

После разбора CLI, bootstrap и загрузки настроек runtime пытается захватить
`InstanceLock` по `ProjectSettings.id`, если bootstrap запрещает несколько
экземпляров. Значение ключа и другие поля настроек описаны в [[Engine/EngineProject]].
`AlreadyRunning` запускает `activate_running_instance` с дедлайном 5 секунд:
подтверждение завершает второй процесс с кодом 0; timeout выполняет один повторный
`acquire`, чтобы принять блокировку, если прежний владелец завершился. Если lock
остался занят или повторная попытка завершилась ошибкой, код выхода 4.

Затем выполняется проверка hardware requirements: подходящее устройство Vulkan, RAM и число логических CPU. Ошибка `probe_devices`, отсутствие подходящего устройства или недостаток ресурсов выводятся в stderr и системный диалог; код выхода 3. CPU-загрузка сцены идёт до окна: `SceneDocument` раскрывается через `engine_scene::expand` (префабы читаются через тот же `ResourceHandle`, поэтому dev и release загружают их одинаково; формат — [[Engine/EngineScene#Префабы]]), раскрытый документ строит `World`, каждый уникальный asset `.camerasettings` читается и проверяется один раз и назначается камерам, модели базовой модели и всех LOD levels кэшируются по virtual path (dev разбирает FBX, distribution читает готовый формат), объявленные PNG для замены base-color, текстур уровней и `MaterialOverride` загружаются как ресурсы, а HDR environment читаются через `Assets::load_hdr` в CPU `EnvironmentSource`. `mesh.texture` заменяет только base-color map; заданные поля `mesh.material` меняют соответствующие factors, alpha mode/cutoff и карты; emissive texture загружается sRGB, occlusion — Linear, пропущенные поля сохраняют материал FBX. Lite-файлы читаются как UTF-8 через `ResourceHandle`.

`ModuleHost` начинает владеть потоками при их первом старте. Он запускает `rve-audio` и `rve-physics`, а при сетевых флагах также `rve-network` ([[#Сеть и rve-server]]), затем загрузчик тяжёлых префабов `rve-prefabs` ([[#Тяжёлые префабы]]), загрузчик подготовки сцен `rve-scene-loader` ([[#Конвейер и отменяемые ожидания]]) и именованный поток `rve-scripts`. На этом потоке runtime сначала загружает `ScriptLibrary` (если задан путь), затем создаёт `ScriptHost::load_with_options` с библиотекой и `ScriptLoadOptions`: sticky `ScriptInterruptHandle` и лимит 5 секунд на каждый Lua call, включая top-level chunk. После загрузки поток сообщает `Ready` до создания окна. Ожидание readiness ограничено 30 секундами; при timeout runtime устанавливает interrupt и ждёт ещё 2 секунды. Если ответа всё ещё нет, runtime возвращает код 1 и отсоединяет `rve-scripts` перед `ModuleHost::shutdown`; load error сохраняет код 2, а ошибка запуска потока или паника — код 1. `ScriptLibrary` намеренно не выгружает динамический модуль.

До `on_start` `ScriptHost` читает save TOML из `engine_platform::save_data_path(project.developer, project.name)`: Windows использует `%APPDATA%/<developer>/<app>/save.toml`, macOS — `$HOME/Library/Application Support/<developer>/<app>/save.toml`; пустой developer сохраняет прежний `RVE/<app>`. `rve.save` и Rust `ctx.save()` изменяют общий bounded `ParamValue` store транзакционно; committed snapshots записывает отдельный worker, чтобы обычный кадр не ждал файловую систему. `save.flush()` явно ждёт атомарную запись, а `ScriptHost::destroy` фиксирует финальное состояние до остановки потока. Перед этим файл приводится к `[save] version` проекта мигратором сохранений ([[Engine/EngineScript]]); Lua-мигратор `load_save_schema` читает через ресурсы до старта потоков, ошибка чтения — код 2. Ошибка чтения или повреждённый TOML выдаёт Error `ScriptEvent`, оставляет файл нетронутым и запускает host с in-memory store без writer; `save.flush()` при этом сообщает об отсутствии persistence. Headless runtime использует тот же путь и writer.

После загрузки CPU-моделей, но до запуска модулей и создания окна, `PreparedScene::build_physics` строит `PhysicsSceneDesc` по `ProjectSettings.physics` и геометрии уже загруженных базовых FBX-мешей. Hull/BVH и `StepDriver` строятся один раз; ошибка формы или геометрии возвращается с кодом 2 до окна. Runtime заранее формирует sequence 0 с immutable `QuerySnapshot`, затем запускает `PhysicsServer::run_preinitialized` как `rve-physics` в `ModuleHost`. `ScriptThreadConfig` передаёт клиент и initialization в `rve-scripts`; `ScriptHost` получает snapshot и body bindings до `Ready` и до `on_start`. Stop-handler physics thread отправляет Shutdown, а `ModuleHost` join-ит его в обратном порядке запуска при штатном закрытии и ошибках старта.

Аниматоры: при загрузке GPU-таблицы сцены на главном потоке `upload_scene` создаёт экземпляры skinning по одному на часть меша каждого уровня LOD для объектов с `animator`, у модели уровня 0 которых есть скелет; уровень с переводом палитры (`PaletteRemap`) получает в снимке свою палитру, уровень без совпадающих костей рисуется в bind pose. Таблица хранит модели и клипы для моста (`animation_models`, `animation_clips`). На потоке `rve-scripts` `build_animation` создаёт `AnimationBridge`; `update_scripts_and_animation` после `on_late_update` применяет запросы и продвигает мост один раз. После постановки окончаний на следующий кадр и публикации motion matching хост вызывает маркеры текущего кадра до `platform.after_update` и обработки команд выхода и смены сцены ([[Engine/EngineAnimation]]). Палитры копируются в `FrameSnapshot`, объекты с экземплярами рисуются `DrawCommand.skin`, объекты без `animator` — статически. Предупреждения моста пишутся в журнал с префиксом `[animation]`. Объект, чья палитра моста не совпала с числом костей меша, теряет skinning при старте сцены с предупреждением и рисуется статично. При смене сцены мост обновляет аниматоры удалённых и добавленных объектов через `AnimationBridge::replace_objects`. При завершении render-потока `RenderBackend::release_scene` освобождает экземпляры skinning сцены, затем `Renderer` уничтожает остальные ресурсы. Заспавненные объекты (`spawn` и префабы) аниматор не получают: `prepare_template` и подготовка быстрых префабов не читают его клипы, мост построен только по объектам, загруженным со сценой, а `play_animation` на заспавненном объекте молча пропускается. Об этом один раз на шаблон выводится предупреждение `[animation]` при подготовке префаба с `animator`.

После Ready `engine-window` запускает `WindowConfig` с `RedrawMode::OnDemand`. `WindowHandler::init` на главном потоке создаёт `Renderer`, загружает модели, текстуры, environment maps и immutable GPU materials, запускает `rve-render` и отправляет scripts сообщение `Go` с GPU-таблицей `(MeshId, MaterialId)` по каждому уровню объекта и кэшем environment inputs. Неизменённые FBX materials переиспользуются между объектами; object overrides создают материалы для соответствующих частей. Кэш GPU-текстур учитывает color space и роль (`TextureRole`), поэтому одна CPU-текстура при разных ролях загружается отдельно: как sRGB или linear, а normal map встроенного Lit — с ролью Normal. Mip-цепочки normal map для слота `normal_texture` встроенного Lit строятся в подготовке сцены (`load_scene_interruptible`: на старте на главном потоке, при смене сцены на `rve-scene-loader`) и префабов (`prepare_template`, поток `rve-prefabs`) по кандидатам `NormalChains`: индексы normal-текстур мешей моделей и пути normal-материалов, включая `.rvemat` без шейдера. Render thread загружает их через `create_texture_from_mip_chain`; текстура без цепочки (например, назначенная скриптом через `set_material`) строит её при загрузке. Кандидаты — надмножество выбранного загрузкой: лишняя цепочка стоит памяти, пропущенная — построения на render thread. Blend materials попадают в отдельный HDR pass renderer и сортируются по мировой bounds относительно камеры; skybox пишется между opaque и blend pass; остальные детали pipeline описаны в [[Engine/EngineRender]]. Render thread — единственный владелец renderer после передачи; каждый `FrameSnapshot` несёт активную камеру (`view`, `projection`, position), её проверенные `.camerasettings`, directional light, отображённые point/spot lights, sparse local shadow matrices с индексами исходных источников, необязательный environment (renderer-local id, intensity, owner rotation, skybox) и выбранные draw-команды. Local light цвет умножается на интенсивность в `f64` с насыщением до `f32::MAX` при переполнении; редактор применяет ту же политику. Углы spot переводятся в cosines. При `shadows = true` runtime вычисляет point/spot матрицы через общие функции `engine-scene::light`; near/range и 90° spot boundary policy описаны в [[Engine/EngineScene]]. Невалидная матрица оставляет свет без тени, не выключая само освещение. При смене HDR source или процедурных параметров renderer запекает environment один раз; для не изменившегося источника descriptor/GPU ресурсы не пересоздаются. У процедурного источника cache key квантует направление солнца, чтобы небольшое движение directional light не запускало bake каждый кадр. Camera-relative cascades вычисляются из camera, aspect, `LightState.shadow` и разрешения карты для directional light. `Frame` принимает `FrameCamera`, local lights, `LocalLightShadow` и необязательный `FrameEnvironment`; детали IBL и uniform layout описаны в [[Engine/EngineRender]].

## Конвейер и отменяемые ожидания

После каждого отправленного physics Step `rve-scripts` получает его результат через `PhysicsClient::receive`, который ждёт только при outstanding Step и одновременно выбирает physics reply или control message. Shutdown не отбрасывает уже отправленный Step: поток забирает результат и применяет dynamic poses через `PhysicsSceneSync`, обновляет snapshot и ставит события в `ScriptHost`. Скриптовые сообщения и physics events проходят по существующему порядку начала update. После update runtime объединяет physics commands с изменёнными позами мира и отправляет следующий Step с тем же scaled и ограниченным `dt`; изменения transform static/dynamic тел становятся Teleport, kinematic и character — KinematicTarget. В Background симуляция продолжает получать Step с тем же временем, хотя новые render snapshots не строятся. Перед `build_frame` `PhysicsSceneSync::apply_render_poses` ставит dynamic-телам интерполированные позы, после `make_snapshot` `restore_physics_poses` возвращает позы физики ([[Engine/EnginePhysics#Интерполяция поз]]). Ошибка канала, worker или синхронизации задаёт exit code 1.

Scripts thread выполняет `start`, затем цикл `update(dt)` → `World::build_frame` → `FrameSnapshot`. Снимок включает выбранную активную камеру, её settings и постобработку (см. [[Engine/EnginePostProcess]]), мировую позицию камеры для specular view-вектора и skybox, directional light, все локальные point/spot состояния, матрицы затеняемых источников, необязательный environment state и draw-команды с material IDs объектов. Для каждого видимого объекта снимок хранит модель и диапазон его draw-команд по `ObjectHandle`. Перед каждой попыткой render thread выставляет предыдущую модель из последнего успешно отправленного renderer кадра; текущие модели и активная камера фиксируются только после успешного queue submit. Поэтому повторный render последнего снимка использует текущую модель как предыдущую, а объекты, отсутствующие в отправленном кадре, удаляются из истории. Pause, render error и пропуск до submit не продвигают историю; `OUT_OF_DATE` при present после успешного submit продвигает её. Смена активной камеры сохраняет reset temporal history до первого успешного submit с новой камерой и не повторяет reset в последующих кадрах. Телепортация объекта скриптом отдельно не распознаётся: большая разница матриц может дать большой motion vector на один кадр. LOD выбирается по расстоянию от camera position до мировой позиции объекта или, при `mode = "screen_size"`, по экранному размеру сферы модели уровня 0 (`ObjectModel::sphere`, считается из bounds при подготовке сцены и префабов); порог отсечения группы исключает объект из draw list и его shadow draws. Renderer выполняет culling мешей по bounds отдельно для камеры и каждой directional/local shadow view; сначала отбирает до 1024 локальных источников для camera frustum, затем назначает им до 32 shadow layers по расстоянию камеры (point = 6 слоёв, spot = 1) с исходным индексом как tie-break. Метрики и гистерезис описаны в [[Engine/EngineScene]]. Время приходит из монотонного `Clock`; `dt` отражает фактически прошедшее время. Снимки передаются через `flume::bounded(1)`, а отправитель выбирает между готовностью очереди и control-каналом через `Selector`, поэтому заполненная очередь не блокирует Shutdown. Экранные шейдеры вида берутся из `SceneFrame::screen_shaders` активной камеры: `FrameSnapshot::screen_shaders` содержит только включённые проходы с созданным шейдером. Исходники `.glsl` читает игровой клиент при загрузке сцены (`load_screen_shader_sources`), `rve-server` их не открывает; шейдеры создаются в `upload_scene` и освобождаются с выгрузкой сцены ([[Engine/EngineScreenShaders]]). LUT цветокоррекции камер живут по тому же правилу: игровой клиент читает `.cube` из постобработки камер (`load_color_luts`, ошибка пишется в лог и LUT пропускается), `upload_scene` создаёт их в `GpuSceneTable::color_luts` по каноническому пути, а `FrameSnapshot::color_lut` содержит LUT активной камеры ([[Engine/EnginePostProcess]]).

Смена сцены из скрипта: `enabled_scenes` из `project.scenes` передаются хосту при старте; после `update_frame` запрос `rve.scene.load` берётся через `take_scene_request`. При активной сети он отклоняется сразу; иначе `SceneSwitch::begin` (`engine/engine-runtime/src/scene_switch.rs`) выдаёт поколение, а `ScenePreparer::submit` ставит задание. CPU-подготовка `SceneLoader::prepare` читает сцену тем же `ResourceHandle`, что и старт, раскрывает префабы, загружает модели, текстуры, UI, шейдеры и LUT и пробно строит физику. Она выполняется на потоке `rve-scene-loader`, пока scripts thread продолжает тикать текущую сцену. Задание и результат — по одному заменяемому слоту: новая заявка заменяет ещё не начатое задание и прерывает текущую подготовку (флаг проверяется перед каждой моделью и текстурой, перед UI, внутри `NormalChains` и между этапами). Прерванная подготовка и результат устаревшего поколения отбрасываются без ошибки; рабочий цикл не останавливается, выход — только по остановке потока. Scripts thread забирает готовый результат раз за кадр до `apply`. Ошибка текущего поколения пишется через `report_scene_failure`, мир не меняется, ждущая сцена сохраняется. Паника загрузчика (`catch_unwind` в рабочем цикле) становится ошибкой своего поколения с текстом паники, поток продолжает работу. Успешный результат текущего поколения вытесняет сцену, которая ждёт ответа render thread. Если скрипт повторяет запрос той же сцены каждый кадр, каждый запрос вытесняет предыдущую подготовку и сцена не догружается: это следствие правила «последний запрос побеждает». Screen-шейдеры читаются только с GPU. С GPU заявка `RenderResourceRequest::Scene` уходит на render thread: `VulkanBackend::submit_scene` вызывает `upload_scene` с `SceneParticles::Descriptions`, эмиттеры создаются при коммите по финальным хендлам через `ParticleRequest::Create`. Headless отвечает пустой таблицей сразу. Ответ принимается только для поколения ожидающей сцены: более новая успешно подготовленная сцена делает её устаревшей, и её таблица освобождается сразу; если новая подготовка ещё идёт или упала, ожидающая сцена применяется как раньше. Коммит выполняется перед `apply_world_changes`: быстрые префабы сцены проверяются `ScriptHost::check_scene_prefabs`, столкновение id — `World::check_scene_replacement`; обе проверки идут до регистрации UI и замены, затем `ScriptHost::replace_scene` (замена несохраняемой части), затем `ScriptHost::apply_scene_prefabs` добавляет новые слоты и регистрирует шаблоны: резидентный префаб прежней сцены остаётся со своим шаблоном, отказ проверки не оставляет слотов. Далее перенос ключей таблицы по индексу `scene.objects()[i]` → `added[i]`, быстрые шаблоны (префабы, шаблоны частиц и материалов) дополняются: путь, уже резидентный от прежней сцены, сохраняет свои записи, новые записи того же пути не используются и освобождаются, а остальные таблицы дополняются, `AnimationBridge::replace_objects` и `AudioBridge::scene_replaced`. Звук удалённых источников идёт по `despawned`. До замены живого мира физика подготавливается на копиях `World`, `PhysicsSceneSync` и `SpawnPhysics`: `replace_nonpersistent` планирует финальные хендлы, старые тела снимаются перед `SpawnPhysics::insert_scene_bodies`, а новая сцена использует свой подготовленный кэш форм. Ошибка этого этапа возвращается до `ScriptHost::replace_scene`; после успешной замены подготовленные привязки и пакет тел принимаются без повторной вставки и без `expect`. Повторная обработка `despawned` в `apply_world_changes` уже не находит снятых привязок. `play_on_start` добавленных источников идёт по `scene_replaced` в `apply_world_changes`. Отображение (уровни, материалы, скиннинг) удалённых объектов снимается из таблицы в коммите до расчёта живых ресурсов (`detach_object_render_data`). GPU-ресурсы (меши, материалы, скиннинг, экранные шейдеры и LUT камер), на которые больше не ссылается ни один живой объект или камера мира, уходят на `RenderResourceRequest::ReleaseScene` и уничтожаются после снимка с номером кадра коммита; отказ коммита или устаревший ответ отправляет набор своей загрузки в `ReleaseScene`, где render thread освобождает его после безопасной границы кадра. Экранный шейдер пути, объявленного новой сценой, пересоздаётся, прежний освобождается; путь сохраняемой камеры сохраняется. `MaterialUploadCaches` учитывает только зависимости материалов, на которые ссылаются живые `MaterialId`, и текстуры частиц с владельцами сцены. Успешная, но устаревшая загрузка освобождает уникальные зависимости; общий `MaterialId` исключается из stale-release, пока он есть в текущей GPU-таблице. Ссылки поколения снимаются через `ReleaseScene` после границы снимка; записи сохраняемого объекта и резидентного префаба продолжают удерживать используемые ими зависимости. Кэшированный magenta fallback material сохраняется для повторного использования. Runtime и редактор проверяют candidate UI документы, шрифты и картинки через `UiRegistry::prepare` и принимают их только после успешного `ScriptHost::replace_scene`. Runtime принимает UI префаба после успешного `register_prefab`. Отказ оставляет host и существующие регистрации без изменений; успешная регистрация остаётся аддитивной и идемпотентной, поэтому уже зарегистрированные и persistent-документы не удаляются. Смена сцены при активной сети отклоняется с ошибкой. Текущая сцена меняется только при успешной замене ([[Engine/EngineScript]], [[Engine/EngineScene]]).

Снимок переводится в координаты около глаза выбранной камеры через `SceneFrame::into_view` ([[Engine/EngineScene]], «Точные позиции»), а входы, которые переживают вид, — зонды, частицы, ленты, декали, тирейн, прошлые позы — несут точное место `WorldPoint`. `into_view` работает с копией кадра, а `make_snapshot` читает мир и таблицу ресурсов по неизменяемой ссылке, поэтому точка отсчёта не влияет на обновления сцены, шаги симуляции и загрузки. Переход границы сектора не сбрасывает историю движения и не перезапекает зонды. Слои статических приёмников декалей для зондов собирает `ProbeInputs::collect` до отсечения по дальности, поэтому LOD игровой камеры запекание не запускает. Камера не меняет систему координат физики, точных запросов скриптов и репликации.

Оконный поток передаёт события в `Arc<Mutex<InputAccumulator>>` короткими операциями. Перед каждым `ScriptHost::update` scripts thread забирает `take_frame`: удерживаемые клавиши и кнопки сохраняются, pressed/released и накопленные mouse/wheel delta сбрасываются. `ScriptInput` копируется в host, поэтому все экземпляры и message callbacks одного update видят один снимок. Потеря фокуса и вход в Background освобождают все удерживаемые клавиши и кнопки с `released` edge. Фоновый snapshot не содержит удерживаемого ввода, кроме ещё не выданных `released` от сброса; новые события в Background отбрасываются. До первого `CursorMoved` позиция курсора равна `[0, 0]`; `CursorLeft` не обрабатывается, поэтому последняя позиция сохраняется после выхода из окна, потери фокуса и перехода в Background. Mouse/wheel delta сбрасываются.

Геймпады опрашиваются на scene-потоке: `engine-input` забирает события перед `take_frame`, снимок слотов проходит фокусный гейт `PadGate` внутри `InputAccumulator`, и в `ScriptInput` попадают только принятые пады. Запросы геймпада из скриптов (`pipeline/gamepad.rs`) отдаются после `update`. Пока ввод не принят (потеря фокуса, Background), бэкенд придерживает выходы: вибрация останавливается и отбрасывается, свет и эффекты курков возвращаются к значениям по умолчанию и восстанавливаются из кеша при возврате фокуса. Пресет геймпада читается через ресурсы по виртуальному пути при первом запуске (блокирующее чтение на scene-потоке) и кешируется на время работы; ошибка чтения или разбора пишется в журнал один раз. Бэкенд создаётся с настройками `[input.gamepad]` проекта и при наличии `[steam]` запускает Steam Input (см. [[Engine/EngineInput]]). Выделенный сервер (`headless`, `rve-server`) не открывает устройства: scene-поток получает бэкенд без устройств (`gamepad_devices = false`). Тесты используют бэкенд без устройств.

Render thread выбирает между snapshots и resize/occlusion/shutdown control-каналом. `view_projection` пересчитывается по последнему размеру окна. Нулевой размер или occlusion приостанавливает отрисовку; render отбрасывает уже поставленный снимок, а scripts получают Background и продолжают вызывать `update` с частотой `ProjectSettings.runtime.background_tick_hz` ([[Engine/EngineProject]]), не собирая и не отправляя новые snapshots. При смене в Background накопитель освобождает клавиши/кнопки и выдаёт `released` один раз; фоновые тики получают только эти края, без удерживаемого ввода, но с последней известной позицией курсора и нулевыми дельтами. Клавиша, зажатая во время Background (или до получения фокуса), после возврата не считается удерживаемой, пока её не нажмут снова. Если `Background(true)` пришёл до `Go` (например, при нулевом начальном размере окна), scripts запоминают последнее значение до handshake и начинают сразу в соответствующем режиме. Ожидание следующего фонового тика выполняется через `recv_timeout` и injected clock, без `sleep`. Восстановление окна возвращает scripts в обычный цикл и публикацию snapshots.

`drain_events` выводится runtime: Info в stdout, Error в stderr с префиксом `[script]`. При штатном shutdown scripts thread сначала вызывает `destroy` (`on_destroy`), после чего уничтожает `ScriptHost` и экземпляры на том же потоке; runtime ждёт его завершения до 2 секунд. При timeout `ScriptInterruptHandle` прерывает зависший lite Lua-код; затем runtime ждёт ещё до 2 секунд через stopped-канал. Если scripts всё ещё не остановились (например, ABI-скрипт блокирует поток), runtime отсоединяет handle без `join`, пишет ошибку и возвращает код 1. Interrupted lite callbacks не получают `on_destroy` согласно контракту [[Engine/EngineScript]]. При ошибке или панике renderer interrupt подаётся сразу.

Runtime каждый tick строит общий `ScriptFrameTime` через `ScriptFrameTime::advance`: монотонный unscaled delta ограничен 0.25 секунды, `time.scale` применяется к scaled `dt` и накопленному `sim_time`. Этот один scaled `dt` передаётся скриптам и `step_with_changes`, а также анимации и времени частиц. В Background scripts продолжают tick-аться с `background_tick_hz` и capped clock; возврат в foreground не создаёт catch-up delta. При `scale = 0` frame callbacks идут с нулевым `dt`, duration timers и physics substeps стоят, animation/particles не продвигаются; политика frame-waits и timers описана в [[Engine/EngineScript#Время, фазы и расписания (ABI v20)]].

## Материалы сцены

load_scene и load_prefab_template через engine/engine-runtime/src/scene.rs подготавливают .rvemat, .rveshader и texture dependencies из scene assets. На render thread `upload_scene` создаёт Surface shaders и GPU materials; одинаковые shader paths переиспользуют один ShaderId. Если загрузка прерывается ошибкой, она освобождает только новые mesh/material/skin/screen shader/particle/UI/texture ресурсы, сохраняет ранее разделяемые cache entries и возвращает кеши к исходным значениям. Освобождение выполняется в порядке зависимостей: skin до mesh, material до surface shader и texture. GPU-материалы кэшируются по разрешённым входным данным и пути модели: объекты, LOD и части с одинаковым результатом получают один MaterialId; материалы живут до завершения рендера. Per-part слот выбирается по индексу FBX mesh и тому же индексу LOD mesh. MeshRenderer.texture и legacy MeshRenderer.material применяются после .rvemat только для встроенной Lit schema; custom shader читает объявленные schema properties. Полный формат и precedence — в [[Engine/EngineMaterials]].

Подготавливаются все объявленные в `[[assets]]` `.rvemat` сцены и шаблонов префабов (`prepare_scene_with_loaders_interruptible`, `prepare_template`), а не только слоты: скрипт назначает их через `set_material`.

Mip-цепочки normal map строятся при подготовке только при `build_normal_chains = !headless`: флаг передаётся через `load_scene`, `load_prefab`, `start_prefab_loader` и `SceneLoader`, при `false` цепочки пустые. Сценовые цепочки (`PreparedRenderAssets.normal_chains`) выдаются через `NormalChains::take`: цепочка забирается при создании GPU-текстуры (промах кэша) и больше не хранится, поэтому живут не всю сессию. Повторное создание после выселения из кэша идёт по inline-пути `create_texture_with_role`. Префабы используют тот же `take`; их `PreparedMaterialAssets` освобождаются в `finish`.

Замена материала скриптом (`MaterialSync` в `pipeline/materials.rs`, вызывается из `scripts_thread` в `pipeline/scripts.rs`): `World` отдаёт изменённые объекты (`take_mesh_material_changes`), на каждый объект уходит не больше одной заявки `RenderResourceRequest::Material` с текущими уровнями `GpuSceneTable.by_object`, CPU-описанием модели, переопределениями и путём. `set_material` принимает `.rvemat`, объявленный в ассетах сцены либо в шаблоне prefab этого объекта. Объекты сцены и быстрых prefab используют подготовленные ресурсы сцены. Для тяжёлого prefab `PrefabReady` передаёт CPU-описания уровней, а render thread хранит его `PreparedMaterialAssets` по `PrefabToken`; при разрешении слота проверяются ресурсы prefab и затем общие ресурсы сцены. Эти CPU-ресурсы удаляются при отложенном `Release` точного токена.

Render thread (`VulkanBackend::submit_material`) вызывает `upload_object_levels`; текстуры и шейдеры переиспользуются через `MaterialUploadCaches`. Зависимости созданных материалов учитываются по `MaterialId` и освобождаются после отложенного `ReleaseMaterials`, когда последний snapshot перестал ссылаться на материал; ресурсы сцены закреплены до завершения renderer. Владение и освобождение ресурсов описаны в [[#Тяжёлые префабы]]. Меши остаются прежними. Только успешный ответ `ScriptReply::Material` заменяет уровни объекта; изменение ревизии во время заявки ставит повтор. Частичные GPU-материалы уничтожаются при ошибке upload, а прежние уровни сохраняются. Созданные материалы принадлежат объекту (`MaterialOwnership`): при следующей замене или удалении объекта они освобождаются через `ReleaseMaterials` после snapshot с `last_seq = frame_number`; материалы загрузки сцены не входят в это владение, потому что могут быть общими. Ответ для уже удалённого объекта освобождает новые материалы сразу. Остаточные renderer-ресурсы уничтожаются при завершении renderer. Headless-ответчик отвечает ошибкой.

Ошибка чтения/разбора .rvemat, shader, texture dependency, runtime GLSL compilation или GPU material creation журналируется и заменяет слот magenta Lit error material без panic. Успешная shader generation остаётся живой при неудачной editor hot reload. Headless rve-server не создаёт renderer и не компилирует GLSL; builder валидирует asset structure и dependencies отдельно ([[Engine/RveBuild]]).

## Тирейн сцены

Загрузчик читает манифест и карты слоёв один раз на путь. Незавершённый `.save-journal` или больше 1024 чанков отклоняют сцену. Headless проверяет весь набор через `Terrain::from_parts`. До чтения карт и чанков очередного ресурса он проверяет суммарную оценку по 1 100 000 байт на чанк с пределом 1 ГиБ. Поэтому ресурс даже в пределах 1024 может не поместиться.

В оконном player `engine/engine-runtime/src/terrain_stream.rs` выбирает вариант [[Engine/EngineTerrain#Дальние данные тирейна|дальних данных]] до Ready. Наличие `far.rvetfar` выбирает v1, поскольку редактор и rve-build пишут v1 и рядом могут остаться устаревшие регионы v2. Ветка `terrain_stream/far.rs` сверяет манифест и длины всех файлов. Если v1 отсутствует, `terrain_stream/regional.rs` открывает по одному заголовку и индексу на занятый регион v2, проверяет состав и фиксирует дайджесты. Для loose с навигацией хеши высот временно собираются в глобальном порядке [[Engine/EngineNav|навигационного хеша]]. При неполном или повреждённом кеше до Ready loose пересобирает v1 в памяти с предупреждением, packed возвращает ошибку. Проект не меняется. Внутри ресурса режим и ревизия неизменны.

Пути вычисляются по запросу. У v2 длина исходного файла проверяется только для запрошенного чанка, после чтения сверяется содержимое. Кэш последних 16 индексов дополнен ссылками для текущих полных чанков. Для ближайшего полного чанка камеры каждого активного экземпляра и начальной физики готовятся данные до Ready. В глубину строится цепочка до L4 с занятыми соседними ветвями. Один корень охватывает до 18×18 страниц L0 с каймой. Шаг обхода строит узел или читает до восьми смежных кадров. После Ready ошибка изолирует повреждённую ветвь без повторной пересборки. Читаемый полный чанк остаётся доступен физике независимо от построения L4.

`terrain_stream/plan.rs` ищет ближайшие занятые чанки и корни по двум пространственным деревьям. Камера переводится в координаты каждого экземпляра с точным началом. Дальнее окно учитывает `camera.far`. Радиус полной сетки по умолчанию равен максимуму восьми базовых расстояний LOD и дальности рисуемых типов растительности. `stream_distance` заменяет автоматическое значение с нижней границей по LOD. К расстоянию загрузки добавляется половина стороны чанка, к выгрузке ещё сторона. Наибольший приоритет имеют ближайшие цепочки с полными группами занятых детей, затем дальние корни и уточнение.

Доли v2 вычисляются по числу уникальных путей сцены. Бюджет составляет 512 страниц с резервом на путь до 32, 128 полных чанков плюс два слота замены на ресурс, до 256 координат физических форм, 1536 МиБ GPU, 256 МиБ временных данных renderer и 32 МиБ таблиц патчей на слот кадра. Общий staging ограничен 128 МиБ. Минимум на ресурс проверяет вместимость начальных цепочек, хотя бы 24 слота и максимум 16 экземпляров. Ошибка бюджета явная. Полный охват произвольного разреженного мира не гарантирован.

`terrain_stream/worker.rs` циклически обслуживает пути, держит до семи незавершённых чтений полных чанков и одно синхронное чтение региональных данных. Готовит до двух полных чанков и до 24 страниц в пакете. На render thread передаётся один пакет с полным упорядоченным окном и дельтой. Подтверждение фактического набора, серийные номера и повтор отправки описаны в [[Engine/EngineRender#Иерархия дальних данных]]. Телепорт снимает устаревшие неподтверждённые заявки до отправки. При смене поколения или остановке загрузчик освобождает невостребованный результат, поток прекращает публикации и прерывает ожидание через [[Engine/EngineResources|дескриптор ресурсов]]. Системное чтение может завершиться позже в потоке ввода-вывода.

Для непустого тирейна `upload_scene` создаёт ресурс на путь с фиксированным пулом. Пустой `Terrain` остаётся в CPU-таблице без GPU resource. `GpuSceneTable.terrains` связывает путь с `TerrainId` и `TerrainResourceKey { owner, path }`; ключ входит в `SceneGpuIds`. Rollback частичной загрузки, stale-ответ, отказ commit, смена сцены и shutdown освобождают ресурсы на render thread ровно один раз после последнего снимка, который мог на них ссылаться.

### Измерение региональной подгрузки

`cargo test --locked -p engine-runtime --lib regional_streaming_measurements -- --ignored --nocapture` из `build/` измеряет на macOS arm64 начало и перенос камеры с одним телом из (128, 128) в (5248, 5248) м. Радиус 480 м, сторона чанка 256 м, дальность 1024 м. Плотная сетка квадратная, разреженная занимает каждую вторую координату по обеим осям. Источник в памяти формирует плоские чанки и настоящие кадры RVTF v2. Генерация регионов исключена из времени, открытие индексов и подготовка хеша учтены на старте. Большие покрытия подаются прямо в тест планировщика и подготовки страниц.

| Сетка | Чанки | Этап | Байт чтения | Чтения | Пик данных, МиБ | Метаданные, МиБ | VRAM, МиБ | Подготовка, мс | Итерации | Макс. мс за шаг |
|---|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Плотная | 1024 | Старт | 346383 | 203 | 18.40 | 0.10 | 2.11 | 49.49 | 525 | 5.02 |
| Плотная | 1024 | Перенос | 105540 | 232 | 64.49 | 0.10 | 28.19 | 346.26 | 537 | 16.33 |
| Плотная | 4096 | Старт | 715791 | 227 | 18.40 | 0.41 | 2.11 | 48.29 | 525 | 4.63 |
| Плотная | 4096 | Перенос | 271562 | 276 | 66.34 | 0.41 | 28.19 | 337.60 | 571 | 15.45 |
| Плотная | 16384 | Старт | 2193423 | 323 | 18.40 | 1.63 | 2.11 | 55.01 | 525 | 4.72 |
| Плотная | 16384 | Перенос | 271562 | 276 | 66.34 | 1.63 | 28.19 | 357.64 | 571 | 16.39 |
| Разреженная | 1024 | Старт | 153804 | 55 | 4.73 | 0.10 | 1.90 | 13.44 | 170 | 2.81 |
| Разреженная | 1024 | Перенос | 30885 | 31 | 16.39 | 0.10 | 12.13 | 55.01 | 174 | 5.47 |
| Разреженная | 4096 | Старт | 525516 | 151 | 4.73 | 0.41 | 1.90 | 14.81 | 170 | 2.74 |
| Разреженная | 4096 | Перенос | 30885 | 31 | 16.39 | 0.41 | 12.13 | 53.86 | 174 | 5.32 |
| Разреженная | 16384 | Старт | 2012364 | 535 | 4.73 | 1.63 | 1.90 | 21.34 | 170 | 2.89 |
| Разреженная | 16384 | Перенос | 30885 | 31 | 16.39 | 1.63 | 12.13 | 55.58 | 174 | 5.50 |

Чтения логические, без stat. Пик суммирует полезные данные декодированных чанков, форм, страниц, плиток, последних индексов и готового пакета. Оценка метаданных покрытия и дерева показана отдельно. Не учтены накладные расходы контейнеров и аллокатора, временная сортировка навигационных хешей и дополнительные ссылки на индексы и снимки. VRAM оценивает содержимое активных слотов при принятии всех страниц. Это не замеры RSS, реального GPU или физических чтений архива. За шаг после открытия наблюдалось до четырёх чтений, до 24 страниц и до двух полных чанков в пакете. Время одного прогона зависит от нагрузки машины.

На плотной сетке из 1024 чанков край ограничивает кайму второго региона. При 4096 и 16384 перенос требует одинакового числа итераций и байтов. Для всех шести сеток тест `regional_queries_visit_only_local_nodes_and_bound_a_world_sized_radius` проверяет менее 256 узлов поиска для радиуса 864 м и менее 150 при выборе 32 ближайших чанков с радиусом 10¹² м. Начальный проход метаданных растёт с покрытием.

`make_snapshot` преобразует только активные `SceneFrame.terrains` в `Frame.terrains`. Объекты с общим путём используют один `TerrainId`, но сохраняют собственные точные `origin: WorldPoint` и `casts_shadow`. Обычный кадр и viewport консоли передают список renderer-у; headless runtime не строит GPU-ресурсы.

## Быстрые префабы и spawn

Загрузка сцены (loose, архив, headless-сервер и смена сцены) пишет одно предупреждение `[scene]` о точных позициях сцены и по одному на префаб для spawn, который ещё не вошёл в него. Тяжёлый префаб предупреждает при каждой загрузке. Условие и ограничения — [[Engine/EngineScene]], «Точные позиции».

Декали готовятся через `scene/decals.rs` из объявленных материалов Lit. Путь к текстуре декали должен разрешаться в исходное изображение или упакованную карту `LitMap::Base`. Без карты используется сплошной цвет. Для обычных объектов и быстрых префабов текстура принадлежит поколению сцены вместе с текстурами частиц. Для тяжёлых префабов она живёт до освобождения токена загрузки. При spawn индекс объекта в шаблоне связывает материал с новым хендлом. Смена сцены сохраняет связи постоянных объектов и переадресует входящие связи на новые хендлы. Сервер не создаёт GPU-материалы декалей. В player изменения статических проекторов, слоёв статических приёмников и тирейна при наличии статических декалей запрашивают повторное запекание зондов. Окно и вид консоли отслеживаются отдельно. Динамические декали и переключение LOD не требуют запекания.

`load_scene` (`engine/engine-runtime/src/scene.rs`) после `World::from_document` читает `.rvephysmat` коллайдеров сцены (`World::resolve_physics_materials`); шаблоны префабов получают разрешённые материалы в `load_prefab_template`. Ошибка чтения или разбора материала — ошибка загрузки сцены или префаба. `load_scene` строит `PrefabTemplate` для каждого `.rveprefab` из `[[assets]]` раскрытой сцены, даже без экземпляров. Ассеты шаблонов добавляются в ассеты сцены, поэтому `World::asset_paths` и звуковой мост видят их как ассеты сцены. Шаблон, не прошедший `PrefabTemplate::check_spawnable` (`camera`, `directional_light`, `environment`), в каталог spawn не попадает и ошибкой загрузки не является: такой префаб остаётся пригодным экземпляром сцены, поэтому префаб с окружением грузится. Если он объявлен в `[[assets]]`, но ни один экземпляр его не использует, при загрузке пишется Warn. Ошибки чтения и разбора шаблона по-прежнему дают код 2. `max_instances` берётся из записи сцены. Шаблоны и их CPU-ресурсы (FBX, PNG, замены материалов, LOD, Lua-исходники) готовятся тем же кодом, что объекты сцены. `upload_scene` кладёт уровни шаблонов в `GpuSceneTable.prefabs` по пути и индексу объекта шаблона. Клипы звука шаблонов предзагружаются вместе со сценой.

Scripts thread регистрирует каждый быстрый шаблон до `Ready` (`ScriptHost::register_prefab`); ошибка даёт код 2. После `start`, console-команд и `update` вызывается `apply_world_changes` до `sync_world_commands`. Она берёт `drain_world_changes` и:
- переносит уровни шаблона на объекты поддерева и удаляет записи удалённых объектов;
- снимает тела удалённых объектов (`Remove`), затем вставляет тела новых (`Insert`) и добавляет `SetVelocity` для скорости spawn; всё уходит в ближайший `step_with_changes`;
- передаёт звуку `StopSource` для объектов, ставших неактивными, и `PlaySource` для spawn-объектов с `play_on_start`; объекты, снова ставшие активными, тоже получают `PlaySource`, если у них `play_on_start` (`engine_scene::activity_audio_requests`, та же логика в editor play).

После `sync_world_commands` runtime вызывает `PhysicsSceneSync::sync_joints` и добавляет изменения соединений в тот же Step. При приёме результата `apply_joint_breaks` снимает компоненты разорванных соединений до передачи событий в `ScriptHost` ([[Engine/EnginePhysics#Соединения]]).

Если физика отвергла вставку (например, нулевой масштаб), `apply_world_changes` вызывает `ScriptHost::revert_spawn`: поддерево удаляется из `World` вместе с экземплярами скриптов, Error из отката печатается сразу. Удаления не попадают в следующий `drain_world_changes`, поэтому GPU и физика не получают второе удаление. Тесты без GPU проверяют физику и откат, а draw-команды по GPU-таблице сквозь `make_snapshot` не проверяются, потому что `MeshId` нельзя создать вне engine-render. Тяжёлые префабы описаны в [[#Тяжёлые префабы]].

## Тяжёлые префабы

Записи `prefabs.rveprefabs` ([[Engine/EngineProject]]) читаются в `run_from_args` до запуска модулей. Путь, который сцена уже объявила быстрым, в список не попадает: быстрый префаб приоритетнее. Остальные записи добавляются в `PrefabCatalog` со `PrefabKind::Heavy` и `max_instances` из записи. Скрипты создают такой префаб через тот же `rve.spawn`; до готовности его spawn-хендл pending.

Загрузка идёт по цепочке потоков (`engine/engine-runtime/src/prefabs.rs`):
- Scripts thread обрабатывает `PrefabRequest::Load` в `apply_world_changes` и через `PrefabLoads` ставит загрузку с новым токеном `(путь, load_id)`; `load_id` растёт, поэтому старая и новая загрузка одного пути различимы.
- Поток `rve-prefabs` вызывает `load_prefab`: `PrefabTemplate::load`, `check_spawnable` и общая подготовка `prepare_template` (модели, текстуры, Lua-исходники, LOD). Прерывание проверяется перед каждым объектом, моделью и исходником. Геометрия физики строится здесь только для моделей мешевых коллайдеров шаблона (`prefab_collider_geometry`, пути — `PrefabTemplate::mesh_collider_models`); остальные модели нужны только render. Формы `ShapeCache` строятся лениво на scripts thread при первом spawn. Ошибка уходит в scripts как `Prefab(Failed)`, успех — в render как `Upload`.
- Render thread ставит задание в `PrefabGpu::submit` и выполняет до `PREFAB_UPLOAD_BUDGET` шагов (мешей и материалов) за итерацию цикла. Пока есть незавершённая загрузка, цикл не блокируется; загрузка продолжается и на паузе. Готовый префаб возвращается scripts как `Prefab(Ready)` с GPU-уровнями и CPU-частью (шаблон, исходники, геометрия).
- Scripts thread при `Ready` с токеном не текущим сразу шлёт `Release`. Текущий токен регистрируется (`register_prefab`), получает уровни в `GpuSceneTable.prefabs`, геометрия добавляется в `SpawnPhysics`. Ожидающие spawn переходят в очередь хоста и применяются в следующем `update`. Ошибка — `prefab_failed`: pending-хендлы умирают с Error-событием.

Владение GPU-ресурсами. Модель (меши с материалами по умолчанию и текстуры этих материалов) подсчитывается ссылками токенов, поэтому два префаба с одним FBX делят GPU-меши. Материалы переопределений и ссылки на текстуры принадлежат токену; освобождение уменьшает счётчики, ресурс уничтожается при нуле. Ресурсы сцены и быстрых префабов используют тот же учёт зависимостей: каждый живой `MaterialId` удерживает свои текстуры и surface shader, а текстуры частиц — владельца поколения сцены. `MaterialUploadCaches` не закрепляет весь кэш при загрузке: `prune_unowned` удаляет зависимости без живых владельцев. При смене сцены устаревшие или заменённые ID освобождаются после последнего снимка, а ID, на которые всё ещё ссылаются объекты и резидентные префабы, сохраняются. Пост-spawn замены материалов (`VulkanBackend::upload_object_materials`) используют тот же учёт `MaterialId`. `ReleaseMaterials` сначала ждёт снимки по `last_seq`, затем уничтожает материал и снимает ссылки на его текстуры и shader. Общая зависимость остаётся, пока на неё ссылается другой живой материал; уникальная запись кэша удаляется после последней ссылки. `release_prefab` освобождает CPU-источники и ресурсы исходной загрузки, но не снимает зависимости материалов, ожидающих отложенного освобождения.

Выгрузка явная: `rve.prefabs.unload` после последнего экземпляра даёт `PrefabRequest::Unload`, автоматической выгрузки нет. Scripts thread убирает `GpuSceneTable.prefabs[путь]`, уменьшает ссылки на геометрию (при нуле удаляются геометрия и `ShapeCache::remove_model`), затем шлёт `RenderResourceRequest::Release { token, last_seq }`, где `last_seq` — номер последнего реально отправленного `FrameSnapshot`, и вызывает `prefab_released`. Render thread уничтожает ресурсы токена, когда принял снимок с `seq ≥ last_seq` или когда снимков с `seq ≤ last_seq` больше не будет; удерживаемый для перерисовки снимок с `seq ≤ last_seq` при этом сбрасывается. Поэтому освобождение происходит и на паузе, и в Background, без новых снимков. Ресурсы адресуются токеном, а не путём, поэтому освобождение старой загрузки не трогает ресурсы новой.

Тесты без GPU: учёт ресурсов проверяется подменой `GpuResources`, а поток скриптов и цикл рендера — ручными ответами загрузчика и `FakeBackend`. Draw-команды тяжёлого объекта в тестах не проверяются: `MeshId` нельзя создать вне engine-render.


## NVIDIA Reflex

`player.rs` передаёт `Reflex` из bootstrap в `RendererConfig::low_latency` и после создания renderer берёт `latency_handle()`. Handle отправляется скриптовому потоку как `ScriptControl::Latency(Arc<dyn FrameLatency>)` строго перед единственным `ScriptControl::Go`; `Go` не меняется. `FrameLatency` в `pipeline.rs` — узкий интерфейс для тестов, реализованный на `LatencyHandle`.

- Скриптовый цикл: `sleep()` вызывается до `clock.now()`, затем `SimulationStart`, `InputSample` перед `take_frame()`, `SimulationEnd` после `make_snapshot`. Идентификатор кадра — `frame_number` (он же `snapshot.sequence`).
- В background-режиме ни sleep, ни маркеров нет: id кадра в этом режиме до present не доходит.
- Render thread перед `render_frame*` вызывает `set_latency_frame(snapshot.sequence)` в `VulkanBackend::render`.
- Без handle (Reflex выключен или не поддержан) цикл работает как прежде. Тесты: `reflex_sleep_and_markers_run_in_order_for_the_submitted_sequence`, `reflex_is_not_called_while_scripts_run_in_background`, `scripts_produce_frames_without_a_reflex_handle` (`pipeline/tests.rs`).

## Сеть и rve-server

Сетевой режим включается флагами `rve-player` и `rve-server`. Без флагов мост не создаётся, поток `rve-network` не запускается, и поведение прежнее. Контракт протокола и моста — [[Engine/EngineNetwork]].

- `rve-player`: `--host` запускает listen-server с портом из `[network].port`; `--host-addr <addr:port>` задаёт адрес прослушивания. `--connect <addr:port>` требует `--server-fingerprint <hex>` или `--insecure-no-pin`. `--host` и `--connect` взаимоисключающие. `--server-key` допустим только с хостом, `--password-file` — с хостом или клиентом.
- `rve-server` (`engine/rve-server`) использует тот же разбор аргументов. Адрес прослушивания задаёт `--bind`, сервер всегда работает как хост. Флаги клиента и `--debug-view` недоступны.
- Сетевой флаг при `[network].enabled = false` в `project.rveproject` даёт код 2. Ошибка bind и ошибка запуска потока — код 1. Ошибка запуска сетевого моста на потоке скриптов тоже даёт код 1.
- Пароль берётся из `--password-file` или переменной `RVE_NET_PASSWORD` (контракт — [[Engine/EngineNetwork]]).
- Два `rve-player` на одной машине требуют `AllowMultipleInstances=true` в bootstrap: singleton lock по `ProjectSettings.id` берёт только player с окном.

Мост подключается до `ScriptHost::start` на потоке скриптов: `on_start` уже видит режим сети. Реализация `WorldSink` — `ScriptNetSink` в `engine/engine-runtime/src/net.rs`; шаги моста вызываются вокруг `update` и применения spawn и despawn (`pipeline/scripts.rs`).

### Headless-путь `run_server`

- Окна, renderer, проверка Vulkan-устройства, звуковой вывод (`AudioConfig.output = false`) и instance lock не используются. Проверка требований касается только RAM и CPU. Ошибки уходят в stderr без системного диалога, код выхода 3.
- Скрипты работают фоновым тиком с частотой `[network].tick_hz` вместо `background_tick_hz`. Снимки для renderer не строятся.
- Вместо render thread работает ответчик ресурсов (`engine/engine-runtime/src/headless.rs`). Он подтверждает загрузку тяжёлых префабов пустыми данными, чтобы `PrefabReply::Ready` приходил и не было зависания. Это проверяется тестом.
- [[Engine/EngineScene#Сплайн|Сплайны]] работают в headless тем же путём через `ScriptHost`, без кода в runtime.
- Headless не строит mip-цепочки normal map: `build_normal_chains = !headless` (см. выше про подготовку ресурсов), и сцена, префабы и смена сцены готовятся без них.
- Остановка: `--frames N` (число тиков скриптов), строка `quit` на stdin (штатный `Shutdown` без прерывания вызовов), фатальная ошибка потока или внешний сигнал завершения (SIGTERM, закрытие консоли), который завершает процесс без `on_destroy`. Ctrl+C игнорируется: `run_player` и `run_server` в начале вызывают `engine_platform::ignore_console_interrupt`.
- Каталог ресурсов: на macOS, если рядом с исполняемым файлом есть `.app` с `Contents/Resources/Engine`, используется он (`server_release_root`); иначе каталог исполняемого файла.

## Завершение и ошибки

`close_requested` посылает Shutdown scripts и render и задаёт дедлайн закрытия через 2 секунды. Скриптовый запрос `take_quit_request()` после update выходит из того же script loop: он вызывает `on_destroy`, посылает render Shutdown и завершает player с кодом 0; headless `rve-server` получает остановку через завершение того же scripts thread. При выходе `cleanup` сначала останавливает загрузчик `rve-prefabs` через `ModuleHost::stop_named` и ждёт его не дольше 2 секунд; при timeout поток отсоединяется с предупреждением, и код выхода не меняется: штатное закрытие не считается ошибкой, код 1 даёт только паника потока при `join`. Только после этого останавливается render. `next_wakeup` учитывает этот дедлайн и вне dev-console, а при открытой консоли выбирает более ранний момент repaint или закрытия. Render-поток освобождает сцену, вызывает `wait_idle` и уничтожает backend. Затем он устанавливает флаг через `mark_render_stopped`, уведомляет ожидающего через канал и запрашивает выход из оконного цикла. Если дедлайн истёк, пока render ещё работает, `update` записывает `поток рендера не завершился после закрытия окна` и завершает оконный цикл. В `exiting` поток рендера присоединяется только после подтверждения остановки; иначе главный поток ждёт до дедлайна закрытия (ноль времени, если он уже истёк; до 2 секунд при другом выходе), затем при timeout отсоединяет render handle и выставляет код 1. Затем scripts ждут до 2 секунд; после interrupt выполняется ещё одно ограниченное ожидание до 2 секунд, а при timeout поток отсоединяется без `join` и код выхода становится 1. `ModuleHost` останавливает и join-ит оставшиеся модули в обратном порядке; паника потока или stop-handler становится ошибкой запуска/завершения. `rve-scene-loader` не останавливается отдельно в `cleanup`: его stop-handler (флаг и пробуждение) вызывается в `ModuleHost::shutdown` сразу после stop-handler `rve-scripts`, а join выполняется после join `rve-scripts` и без таймаута. Задержка выхода ограничена ближайшей точкой проверки прерывания: одна модель или текстура, разбор `.rvescene`, раскрытие префабов или пробная физика крупной сцены. Внутри своих вызовов без проверок прерывания идут `load_ui`, `load_fast_prefabs`, загрузка экранных шейдеров и LUT (`load_color_luts`), чтение HDR environment (`Assets::load_hdr`) и чтение одного клипа (проверка стоит перед каждым клипом): каждая такая операция целиком входит в задержку выхода. После этого останавливается `ResourceSystem` и освобождается `InstanceLock`.

| Код | Значение |
|---:|---|
| 0 | Успешный выход, `--frames` после N успешных презентаций или активация уже работающего экземпляра |
| 1 | Ошибка ОС при acquire singleton lock, ошибка окна/renderer/runtime, паника потока, timeout startup readiness или аварийного завершения render/scripts |
| 2 | Ошибка CLI, layout/bootstrap, проекта, ресурсов, сцены, icon или загрузки Lua/ABI-библиотеки до окна |
| 3 | Vulkan probe/device или системные RAM/CPU требования; stderr и системный диалог |
| 4 | Экземпляр уже запущен, но активация не удалась (включая timeout; ошибка ОС при acquire возвращает 1) |

Ошибки с кодами 1 и 2 печатаются только в stderr. Для кода 3 runtime дополнительно показывает `show_error_dialog` с конкретными причинами.

## Отчёты о падении

`rve-player` и `rve-server` пишут два вида отчётов. Коды выхода от этого не меняются: таблица выше остаётся в силе.

**Текстовый отчёт на panic** (`engine/engine-runtime/src/crash.rs`). Хук panic ставится один раз (`Once`) сразу после установки логгера в `run_player`/`run_server` и всегда вызывает прежний хук последним, поэтому stderr и код выхода не меняются. Panic модуля, перехваченная runtime, остаётся кодом 1. Файл `crash-YYYYMMDD-HHMMSS-<pid>-<n>.txt` (UTC) содержит время, `engine_runtime::VERSION`, роль (`player` или `server`), проект, поток, сообщение, location, backtrace и хвост лога из 200 строк [[Engine/EngineConsole]]; если хвост занят другим потоком, пишется `log tail unavailable`.

Каталог отчётов выбирается после загрузки `project.rveproject` (`crash::set_target`): dev (`--project`) — `<project>/Logs`; release — `Logs` рядом с исполняемым файлом. На macOS игрок внутри `<Name>.app/Contents/MacOS` пишет рядом с `.app`, сервер вне бандла — рядом с собой. Если каталог не создаётся, берётся `save_data_path(project.developer, project.name)`, родитель `/Logs`; если и он недоступен, отчёт выводится только в stderr. Хук читает снимок каталога через `try_read`; до загрузки проекта действует каталог release.

Лимит — 8 отчётов за процесс. После каждой записи удаляются самые старые файлы `crash-*.txt|.dmp` сверх 20 (общее правило с монитором, см. `rve-crash-monitor`). Файлы моложе 10 с и собственный файл не удаляются.

**Minidump при нативном падении** (`engine/engine-runtime/src/crash_dumps.rs`, feature `crash-dumps`; `rve-player` и `rve-server` включают её по умолчанию; cfg `windows` + `x86_64` или `macos`). Игра запускает `<каталог exe>/rve-crash-monitor[.exe] --socket <path> --dir <Logs> --parent <pid>` с null stdio. Сокет лежит в приватном каталоге `temp_dir()/rve-crash-<16 hex>/` (на Unix права 0700); длина пути проверяется против лимита `sockaddr_un`. Подключение и `CrashHandler::attach` выполняются в фоновом потоке `rve-crash-monitor-client` с дедлайном 3 с, старт игры их не ждёт. При ошибке пишется предупреждение `[crash]`, монитор убивается, каталог IPC удаляется, игра работает без дампов.

Обработчик только вызывает `request_dump` и возвращает `Handled(false)`, поэтому дальнейшая обработка ОС (WER, ReportCrash, код исключения) не меняется. Обработчик `crash-handler` срабатывает также на CRT invalid parameter, pure virtual call и `abort()`; для них тоже пишется дамп. Объекты обработчика, клиента и процесса монитора живут в `OnceLock` до конца процесса; при штатном выходе runtime не ждёт монитор — тот получает отключение клиента и выходит сам.

**Монитор** (`engine/rve-crash-monitor`, [[Architecture]]). Один процесс на одну игру; пишет `crash-<UTC>-<pid игры>.dmp` в каталог отчётов по запросу `request_dump`. Игра сразу после подключения отправляет монитору hello (`HELLO_MESSAGE_KIND`, пользовательское сообщение с kind 0). Установленным считается клиент, приславший hello. Монитор выходит: после записи дампа (`on_minidump_created`); когда установленный клиент отключился и других подключений не осталось (`on_client_disconnected` с нулевым остатком); если за 10 с ни один клиент не прислал hello; при смерти процесса игры (Windows — ожидание дескриптора родителя, macOS — `getppid()` раз в секунду). Подключения без hello и посторонние подключения монитор не останавливают. Библиотека не позволяет отказать подключению, поэтому запрос дампа от подключения без hello тоже обслуживается. При выходе монитор удаляет сокет и пустой каталог IPC.

Ограничения: библиотека не имеет таймаута на ответ монитора, поэтому если процесс монитора жив, но запись дампа зависла, падающая игра остаётся в `request_dump`. Подключение без hello может запросить дамп: библиотека не даёт отказать подключению, это принятое ограничение. Оверлеи или Streamline, которые переустанавливают UnhandledExceptionFilter после attach, могут перехватить падение без дампа. Двойная panic на Windows дампа не даёт (см. выше). macOS проверяется только сборкой и тестами CI.

## Источники

| Файл | Ответственность |
|---|---|
| `engine/engine-runtime/src/lib.rs` | `run_player`, layout startup, resources, project lock, hardware check и lifecycle модулей; передача project input settings scripts thread |
| `engine/engine-runtime/src/cli.rs` | `--project`, `--scripts`, `--frames`, dev-only `--debug-view`, сетевые флаги `--host`/`--connect` и `--bind` для `rve-server`, `--editor-ipc`, `--save-path`, `--prefab-catalog`, usage |
| `engine/engine-runtime/src/editor_ipc.rs` | Протокол редакторского режима: hello, ожидание `start`, статусы, зеркало журнала, команда `stop` и EOF stdin, сторожевой поток после EOF |
| `engine/engine-runtime/src/net.rs` | `prepare`, `ScriptNetSink`, `attach`, `tick` | Сетевой план из флагов и проекта, сетевой поток и мост на потоке скриптов |
| `engine/engine-runtime/src/headless.rs` | `run_resource_responder`, `spawn_quit_listener` | Headless-путь `rve-server`: ответчик ресурсов и команда `quit` |
| `engine/rve-server/src/main.rs` | — | Бинарник выделенного сервера, вызывает `run_server` |
| `engine/engine-runtime/src/layout.rs` | release/dev пути и выбор ABI-библиотеки |
| `engine/engine-runtime/src/activation.rs` | `PendingActivation` и single-instance handshake |
| `engine/engine-runtime/src/hardware.rs` | чистое решение по device/RAM/CPU требованиям |
| `engine/engine-runtime/src/module_host.rs` | именованные потоки, stop/join в обратном порядке, panic collection и detach |
| `engine/engine-runtime/src/scene.rs` | CPU-preload сцены и тирейна, загрузка GPU-таблицы ресурсов и rollback частичного upload |
| `engine/engine-runtime/src/pipeline.rs` | общие контракты потоков: `FrameSnapshot`, `GpuSceneTable`, `ScriptControl`, `RenderControl`, `RuntimeStatus`, `Clock`, `RenderBackend`, конфигурации потоков |
| `engine/engine-runtime/src/pipeline/` | `scripts.rs` — поток скриптов; `render_thread.rs` — render loop и отложенное освобождение; `backend.rs` — `VulkanBackend`; `snapshot.rs` — сборка `FrameSnapshot`, свет, окружение и `render_post_process`; `changes.rs`, `physics.rs`, `materials.rs`, `prefab_sync.rs`, `particles.rs`, `script_events.rs` — синхронизация мира с физикой, звуком, материалами, префабами и консолью; тесты в `tests.rs` и `*_tests.rs` |
| `engine/engine-runtime/src/input.rs` | `InputAccumulator`, переходы состояния и кадровые input snapshots |
| `engine/engine-runtime/src/player.rs` | `WindowHandler`, фаза сплешскринов и поток `rve-prepare`, F8 debug-view control, renderer handoff и shutdown окна |
| `engine/engine-runtime/src/splash_screen.rs` | Кадры сплешскринов UI-проходом renderer до запуска сцены |
| `engine/engine-runtime/src/cursor.rs` | `CursorControl`: состояние курсора скриптов и консоли, отправка в окно и отложенная отправка при подключении |
| `engine/engine-runtime/src/console.rs` | UI snapshots, latest-only slot и интеграция console-команд с scripts thread |
| `engine/engine-runtime/src/crash.rs` | Хук panic, снимок каталога отчётов, текстовые отчёты и защита от рекурсии |
| `engine/engine-runtime/src/crash_dumps.rs` | Запуск `rve-crash-monitor`, приватный IPC-каталог, фоновое подключение и обработчик minidump |
| `engine/rve-crash-monitor/src/lib.rs` | Имена файлов `crash-*`, UTC-метки, хранение 20 файлов, разбор аргументов монитора |
| `engine/rve-crash-monitor/src/server.rs` | Сервер minidumper: установленный клиент по hello, выход по дампу, отключению установленного клиента без остальных подключений, смерти родителя и таймауту hello |
| `engine/rve-player/src/main.rs` | бинарный entry point |

## Зависимости и взаимодействия

- Использует `engine-project` для `BootstrapConfig` и `ProjectSettings`, [[Engine/EngineResources]] и [[Engine/EngineAssets]] для загрузки содержимого.
- Использует [[Engine/EngineFiles]] для нормализации Windows filesystem path в `Layout`.
- Использует [[Engine/EngineScene]] для `SceneDocument`, `World`, камеры и света; [[Engine/EngineAnimation]] для аниматоров и палитр; [[Engine/EngineScript]] остаётся на scripts thread и не становится `Send`.
- Использует [[Engine/EngineTerrain]] для CPU-манифестов и чанков, а [[Engine/EngineSceneRender]] для пересэмплирования карт слоёв и подготовки renderer upload.
- Передаёт окно через [[Engine/EngineWindow]], общую Vulkan-работу через [[Engine/EngineRender]] и платформенную подготовку, диалог и singleton API через [[Engine/EnginePlatform]].
- Pipeline cache приложения использует sanitized `ProjectSettings.name` под пользовательским каталогом кэша; renderer получает bytes до создания и сохраняет данные до Drop в render thread.
- Renderer создаётся на главном потоке в `init`, затем передаётся render thread. Менять зависимости и поведение upstream-крейтов для runtime не требуется.
- Поток `rve-audio` запускает звуковой движок с ресурсами проекта и устройством вывода; без устройства звук отключается с предупреждением, игра продолжается. Scripts thread связывает звук с кадром: `AudioBridge::start` после пересчёта матриц и `start` скриптов, `apply` запросов после `update`, `sync_positions` после `build_frame`; в background-режиме позиции не обновляются. `sync_positions` также отправляет изменившиеся акустические формы; `acoustic_group_margin` передаётся из настроек проекта. При загруженной Steam Audio звуковой движок запускает поток `rve-acoustics`. См. [[Engine/EngineAudio]].
- `rve-network` существует только при сетевых флагах и описан в [[Engine/EngineNetwork]]. `rve-physics` выполняет шаги физики, см. [[Engine/EnginePhysics]].
- Использует `engine-network` для сетевого потока и моста; sandbox сеть не использует.
- Отчёты о падении: `rve-crash-monitor` (библиотека для имён и хранения `crash-*` и бинарник минидампов), `crash-handler` и `minidumper` за feature `crash-dumps`; подробности в разделе «Отчёты о падении».

## Игровые действия ввода

Runtime передаёт `ProjectSettings.input` в `ScriptHost` вместе с исходниками сцены.
Action evaluation выполняется внутри общего `engine-script::ScriptHost::set_input`,
поэтому сырые клавиши и действия используют один кадр событий. Потеря фокуса и
Background сохраняют raw `released` edges и сбрасывают analog deltas; вместе с ними
обнуляются mouse/wheel actions, а пады читаются как отпущенные с нулевыми осями. См. [[Engine/EngineProject]] и [[Engine/EngineScript]].

## Профайлер

- `RuntimeStatus::profile` — `ProfileBoard` с источниками `scripts`, `render`, `resources` и `startup`. Потоки публикуют отчёты не чаще раза в 500 мс; окна (`profiling.rs`) хранят последние замеры в памяти, выделенной при создании, без аллокаций в кадре.
- Поток сцены: ожидание физики, команды консоли, регистрация ответов префабов, `update` скриптов с разбивкой ([[Engine/EngineScript]]), применение изменений мира (`world changes`), синхронизация физики, сборка кадра, подготовка снимка и ожидание отправки.
- Поток рендера: ожидание снимка, ресурсные запросы префабов (`resource requests`: загрузка и освобождение бюджетными шагами), вызов backend, CPU-фазы и GPU-проходы первого вида из `take_frame_profile` ([[Engine/EngineRender]]) и группа `Draws (last frame)` — счётчики `DrawStats` последнего кадра интервала; интервал без кадров группу не публикует. Вместе с окнами он публикует группу `Resources` (источник `resources`): дельту `ResourceStats` за интервал, `in flight`, максимумы и приблизительные p95/p99 очереди и чтения с запуска ([[Engine/EngineResources]]).
- Старт: `StartupProfile` записывает фазы до окна (`hardware probe`, `window icon`, `scene load`, `physics build`, `physics module`, `scripts start`, `scripts ready`) и в `PlayerWindow::init` — `renderer` (создание `Renderer`) и `GPU upload` (`upload_scene`: модели, текстуры, материалы). Отчёт публикуется после GPU upload, а в лог одной записью пишется при первом показанном кадре. Окружение (IBL) в отчёт старта не входит: `Renderer::create_environment` вызывается лениво на render-потоке при первом кадре с окружением, и его время попадает в фазу `render backend`.
- С `dev-console`: F3 переключает оверлей профайлера. Оверлей работает при закрытой консоли, не блокирует игровой ввод и обновляется раз в 500 мс. Команда `profile` выводит отчёты в консоль. Она перехватывается главным потоком до отправки скриптам и имеет приоритет над одноимённой командой скрипта; при затенении в лог пишется одно предупреждение. Строка `profile` добавлена в каталог команд для help и автодополнения. Таблица рисуется `engine_ui::profiler` и содержит колонку p95 между avg и max.

## Активность объектов

- Перед применением spawn и destroy `apply_world_changes` вызывает `apply_activity_changes`: тела неактивных объектов удаляются, тела активированных создаются заново, звук неактивных источников останавливается. Расписание `on_enable`, `on_disable` и `on_start` ведёт `ScriptHost` ([[Engine/EngineScript]]).

## Курсор игрока

`engine/engine-runtime/src/cursor.rs` (`CursorControl`) передаёт в окно состояние курсора, которое задают скрипты. Поток скриптов переводит `ScriptCursor` в `engine_window::CursorState` без точки удержания, то есть удержание идёт в центре окна. Эффективное состояние — обычный курсор, пока открыта dev-консоль, иначе запрос скриптов. В окно уходит только изменившееся эффективное значение; запрос, записанный до подключения окна, отправляется при подключении. Отправка идёт вне замка данных, но под отдельным замком порядка, чтобы состояния приходили в том порядке, в котором менялись.

Начальное состояние задаётся до `start` из флагов `[objects.camera.cursor]` активной камеры (`World::active_camera_cursor`). Флаги неактивных камер не применяются. После `start`, каждого `update` и выполненной консольной команды поток скриптов публикует курсор, если он изменился. Освобождение курсора при выходе и потере фокуса выполняет окно ([[Engine/EngineWindow]]).

## Окно, скриншоты и диалоги

`engine/engine-runtime/src/platform.rs` связывает скрипты и горячие клавиши с окном.

- Горячие клавиши (`PlayerPlatform::key`, по `[window]` проекта, [[Engine/EngineProject]]): F11 переключает полноэкранный режим без рамки через `WindowProxy`, F12 ставит скриншот в `screenshots_dir(project.developer, project.name)` с именем `screenshot_YYYY-MM-DD_HH-MM-SS-mmm.png` (время UTC). Клавиши всё равно доходят до ввода скриптов.
- Поток скриптов (`ScriptPlatform`) до `update` передаёт хосту состояние полноэкранного режима и готовые результаты диалогов, после `update` выполняет `take_platform_requests`: fullscreen — через `WindowLink` (запрос до подключения окна сохраняется), скриншот — путь в канал `VulkanBackend`, диалог — в очередь главного потока с пробуждением окна.
- `VulkanBackend` перед кадром превращает пути скриншотов в `request_window_capture`, после кадра забирает готовые захваты; PNG кодируется и пишется в отдельном потоке `rve-screenshot` (недостающие папки создаются).
- `DialogRunner` на главном потоке открывает по одному `rfd::AsyncFileDialog` с родительским окном: future создаётся в `update` окна (на macOS rfd так открывает sheet без блокировки цикла), ожидается в потоке `rve-file-dialog`, результат уходит в поток скриптов. Кадры продолжаются во время диалога. Потоки диалога не отслеживаются `ModuleHost`: открытый при выходе диалог не задерживает завершение.
- Без окна (`rve-server`) диалоги сразу завершаются отменой, fullscreen и скриншоты пишут предупреждение.

## Developer console

Runtime всегда зависит от `engine-console` для process logger; `dev-console` включает
консольный UI и event plumbing через `engine-ui`, egui, egui-winit и winit. Эта feature
включена у `rve-player` по умолчанию. `run_player` проверяет CLI до установки logger;
после установки уровни Info/Warn/Error идут в stdout/stderr, а при dev console также в
общий scrollback sink. Distribution player собирается с выключенными default features,
поэтому не содержит реализации overlay.

Ввод Backquote открывает/закрывает console без ввода символа. Пока overlay открыт,
game input не попадает в snapshot скрипта; при закрытии и потере фокуса held keys
освобождаются через `InputAccumulator`. Скриптовый поток принимает команду до
следующего update, использует `ScriptHost::execute_command`, а изменения каталога
публикует snapshot-ом. UI кадры передаются render thread через bounded latest-only slot:
при замене кадра накапливается `TexturesDelta`, но отбрасывается старая геометрия.
Overlay создаётся по требованию и освобождает managed textures при закрытии и teardown;
без открытого UI остаётся обычный `render_frame` путь. Подробный контракт —
[[Engine/EngineConsole]].

## GPU-частицы

- Загрузка: `load_scene_interruptible` кладёт PNG эмиттера в `PreparedRenderAssets.textures` и `PreparedRenderAssets.particles`. `upload_scene` создаёт sRGB-текстуру и эмиттер через `create_particle_emitter`; результат попадает в `GpuSceneTable.particles` (объект → `ParticleEmitterId`) и при старте передаётся `VulkanBackend::with_particle_emitters`: дальше render thread держит эмиттеры по `ObjectHandle`. Сопоставление компонента с `ParticleEmitterDesc` — общая с редактором `engine_scene_render::particle_emitter_desc` ([[Engine/EngineScene#Эмиттер частиц]]).
- Время: поток скриптов копит `sim_time` по `dt` и кладёт его в `FrameSnapshot.sim_time`; `make_snapshot` заполняет `FrameSnapshot.particles`. Render-поток считает `particle_step = sim_time − last_submitted_sim_time`; первый кадр получает шаг 0. `last_submitted_sim_time` обновляется только при `FrameOutcome.submitted`, поэтому неотправленный снимок не продвигает симуляцию. Консольный кадр частиц не содержит. Команды эмиттеров из скриптов (`particles_restart`, `particles_emit`) собираются в `scripts_thread` и попадают в `FrameSnapshot.particle_commands` — общую с редактором `engine_scene_render::ParticleCommandQueue`. Каждая команда получает мировую матрицу объекта в конце своего тика (после `build_frame`, в фоновом тике — после `recalculate_world_matrices`), поэтому выброс не сдвигается, если до отрисовки прошло несколько тиков. Restart отменяет прежние команды объекта, на эмиттер хранится не больше 64 мест. Render thread копирует их при приёме снимка в очередь `render_loop` и применяет через `RenderBackend::apply_particle_commands` ровно один раз перед отрисовкой кадра: пауза откладывает применение, перерисовка последнего снимка и его замена не повторяют и не теряют команды. `ParticleSnapshot.emitting` берётся из `ParticleEmitterInstance.emitting` (`particles_play`/`particles_stop`).
- Меш-частицы: `ParticleSnapshot.mesh` (`ParticleMeshFrame`) собирается в `pipeline/particles.rs` из `gpu_scene.by_object` того же объекта, поэтому `set_material`, `set_material_params`, быстрые и тяжёлые префабы и смена сцены работают как у обычного меша. Части с неподдержанным материалом пропускаются, `report_unsupported_particle_parts` предупреждает один раз на объект и материал.
- Spawn и destroy: `apply_changes` после физики шлёт `ParticleRequest::Create` для объектов поддерева с описанием из `GpuSceneTable.particle_templates` (быстрые шаблоны — при `upload_scene`, тяжёлые — при `Ready`), а `Destroy` со всеми удалёнными хендлами через `RenderResourceRequest::Particle`. Render thread применяет заявки по хендлу; повтор и поздний `Destroy` безопасны. Текстуры эмиттеров тяжёлого префаба создаются в `submit_prefab` и освобождаются в `release_prefab`.

## Ленты

Геометрию строит scripts thread через [[Engine/EngineSceneRender#Ленты|RibbonBuilder]] и отдаёт в `FrameSnapshot.ribbons` (`Arc`). Повторный показ снимка, Resize и свёрнутое окно новых точек не добавляют. Фоновый тик без снимка тоже вызывает `World::advance_trails`, поэтому точки headless-сервера истекают.

Материалы лежат в `GpuSceneTable.ribbons` по объекту и в `ribbon_templates` по пути префаба. Тяжёлый префаб загружает их шагом `UploadStep::Ribbon`; ошибка `.rvemat` даёт материал ошибки и не отменяет префаб. При смене сцены id входят в `SceneGpuIds`: материалы уходят с последней ссылкой, у сохраняемого объекта остаются.

## Объёмный туман

`FogQuality` из bootstrap попадает в `ScriptThreadConfig.fog_quality` и задаёт начальное значение `ScriptHost`. На каждом кадре `make_snapshot` переводит `SceneFrame.fog_volumes` через `engine_scene_render::fog_volume` с текущим качеством хоста в `FrameSnapshot.fog_volumes`, поэтому изменение из скрипта действует с того же снимка и сохраняется при смене сцены. Движение идёт от `sim_time` и останавливается вместе с ним.

## Игровой UI

Runtime загружает документы и их ассеты из ресурсов проекта, инициализирует UI registry вместе со сценой (при старте вместе с таблицами строк `[localization]`: нечитаемая или неверная таблица даёт код 2, смена сцены язык не сбрасывает), шагает его ввод на scene-потоке и помещает полученный paint в кадр render thread. Источники/текстуры UI синхронизированы с ресурсами проекта; GPU image/atlas lifecycle обслуживает `GameUi`. Контракт и границы компонентов — [[Engine/EngineGui]].

## Звуковые события

При подготовке сцены runtime читает каждый `.rvesound` из объявленных `[[assets]]`, проверяет TOML и передаёт `SoundEventCatalog` в `AudioBridge`. Тот же каталог передаётся при смене сцены; он задаёт предзагрузку клипов, looping-поведение источников и необходимость передавать позицию. Ошибка чтения или формата отменяет подготовку новой сцены до замены мира. `reverb_send` принимает `[0, 1]`; его значение по умолчанию — 1 при `spatial_blend > 0` и 0 для 2D-события, а spatial voices используют его для уровня сигнала в шине акустического ревербератора ([[Engine/EngineAudio]]). Разрешение графа и проигрывание детей выполняет `engine-audio` в `rve-audio`.

В dev runtime пути `[audio].steam_audio_windows` и `steam_audio_macos` разрешаются от каталога проекта (`--project`); в release layout путь `Engine/phonon.dll` на Windows или `Contents/Resources/Engine/libphonon.dylib` в macOS app bundle возвращается только при настройке библиотеки для текущей платформы. Имена файлов заданы в `engine-project::release_layout` и используются runtime и `rve-build`. Без настройки библиотека не загружается и предупреждение не пишется. Runtime отвергает выход из каталога проекта, включая symlink наружу. Ошибка загрузки настроенной библиотеки даёт одно предупреждение и включает встроенный микшер. Headless server пропускает разрешение настроенного пути; `output: false` библиотеку не загружает.

`AudioBridge::sync_positions_at` также обслуживает `audio_zone` объектов мира по прошедшему времени runtime: активирует петлю в пределах `margin`, позиционирует её относительно преобразованной формы и планирует `rules`. При замене сцены bridge останавливает петли зон старого мира; неактивные и удалённые зоны больше не запускают события. Формат и лимиты компонента описаны в [[Engine/EngineScene]].

`AudioBridge` получает `ResourceHandle` проекта и загружает sidecar запечённой акустики по virtual path сцены. Это использует `Assets/` в dev и RVEPAK в release, не зависит от рабочего каталога процесса и передаёт ограниченно прочитанные байты потоку `rve-acoustics`.


## Снимок тирейна для скриптов

`Initial::upload` передаёт в `Seed` снимок до первого `Worker::sync`. Рабочий поток публикует ссылки на проверенные чанки `TerrainState.chunks`, включая соседей. Для v1 передаётся неизменяемая дальняя сетка, для v2 — общее покрытие и до 64 резидентных страниц L0. При смене состава копируются только ссылки и ключи. Блокировка публикации не охватывает чтение и декодирование. Подтверждённое несовпадение `content_hash` закрывает обе сетки этой координаты до замены ресурса. Обычный сбой чтения оставляет возможность дальней выборки.

`GpuSceneTable::script_terrains` берёт только ресурсы текущей сцены. Сервер передаёт через ту же таблицу полные CPU-ресурсы без worker. Перед входом в `run_headless` он освобождает стартовый набор `render_assets`, чтобы тот не удерживал данные тирейна после передачи. До старта и в начале тика scripts thread устанавливает неизменяемый снимок для [[Engine/EngineScript]]. При успешной замене сцены старые `on_destroy` завершаются до установки новых данных. Отказ замены оставляет прежний снимок.

## Физика тирейна

`Worker::sync` передаёт изменившийся состав физических экземпляров, результаты установки и запросы контроллеров после коммита. Отсутствие свежего снимка сохраняет предыдущий спрос, пустой снимок снимает его. Блокировки подшага и разовые перемещения контроллеров имеют приоритет над прогнозом на секунду с запасом 32 м и областью камеры. Учитываются матрица слоёв и точные границы. Для пересечения шва при достаточной ёмкости остаются четыре свободных места. При нехватке мест сохраняются необходимые опоры, затронутые тела ожидают. Y уточняется из полного чанка или проверенного кадра L0 и сохраняется при продолжающемся пересечении. Обработка продолжается в фоне независимо от публикаций GPU. Подробности в [[Engine/EnginePhysics#Ожидающие области]].

`PreparedScene::physics_shapes` (`engine/engine-runtime/src/scene.rs`) строится при CPU-подготовке из `render_assets.terrains`. `PreparedScene::build_physics` использует `PhysicsSceneDesc::build_with_terrains` и возвращает драйвер вместе с полным `PhysicsSceneSync`. Клонирование кэша разделяет `Arc` heightfield, не строит формы заново. Этот путь общий для `rve-player` и headless `rve-server`; окно и GPU для построения тел не нужны. Параметры и ограничения тел-чанков описаны в [[Engine/EnginePhysics#Тела-чанки сцены]].

При старте `lib.rs` передаёт полные привязки и кэш через `ScriptThreadConfig::prebuilt_physics`; обычный `PhysicsInitialization` сохраняет свой прежний контракт. `pipeline/scripts.rs` переносит кэш в `SpawnPhysics` и подключает первый снимок через `ScriptHost::set_physics_snapshot_with_sync`. `pipeline/physics.rs` использует тот же метод для результатов следующих шагов, поэтому Lua и Rust видят объект-владельца каждого чанка уже в `on_start`.

`pipeline/changes.rs` использует общий `unbound_objects` для активируемых и созданных объектов. Вставка читает тот же кэш. При нехватке мест полный объект пропускается с предупреждением, подгружаемый сохраняет покрытие и доступные привязки. Смена сцены переносит подготовленный кэш через `PendingScene` и проверяет финальный набор привязок на копиях до изменения живого мира; пакет удалений идёт перед вставками. Поэтому переход между двумя сценами по 3000 тел-чанков не считает их как 6000 активных тел. Отказ CPU-подготовки или финальной проверки физики сохраняет прежнюю сцену.

Ошибки материала и превышение предела при загрузке стартовой сцены возвращаются существующим путём ошибки загрузки с кодом 2. При запрошенной скриптом смене сцены ошибка сообщается через `report_scene_failure`, игра продолжает прежнюю сцену. Данные чанков пока не входят в `scene_hash`.

FrameSnapshot copies runtime `World.wind()` into player `Frame.wind`. The engine-scene-render particle bridge forwards wind_influence.

## Ресурсы растительности тирейна

Подготовка сцены загружает PNG карточек и статичные модели FBX и деревья `.rvetree` с `.rvemat` на part либо материалами модели. Lit-материал части дерева сохраняет его ветер. CPU- и GPU-ресурсы используют кеши моделей, материалов и текстур сцены; карточки загружаются в sRGB. Для типов с дальними карточками (`has_billboards`) подготовка там же, в потоке загрузки, рисует их картинки (`PreparedTerrain.billboards`) и упрощённые меши теней; текстуры, меши и материал освобождаются вместе со сценой. Локальный AABB мешевого типа вычисляется из вершин всех частей. Ошибка ресурса, skinned-модель, Blend или custom surface shader отключает только соответствующий тип с одним предупреждением на тип и ресурс тирейна. Карта растительности и поверхность сохраняются. Headless-путь эту подготовку не вызывает.

Меши и материалы растительности учитываются в `GpuSceneTable.terrain_meshes`, текстуры карточек удерживаются владельцем GPU-ресурса тирейна. Замена сцены освобождает их существующим отложенным протоколом `SceneGpuIds` и кешем зависимостей материалов.

## Навигационная сетка сцены

Подготовка сцены с секцией `[navigation]` открывает `<scene>.rvenav` (`load_navigation` в `scene.rs`) вместе с остальными ресурсами, в том числе на сервере: индекс читается сразу, плитки большой сетки — в фоне. С файлами проекта хеш входов сверяется с загруженным миром, моделями и тирейнами; при `SourceMode::Registry` сверки нет — сетку гарантирует `rve-build`. Отсутствующий, повреждённый или устаревший файл даёт предупреждение, сцена загружается без сетки.

При смене сцены `NavMap` передаётся в `ScriptHost::set_navigation_map` сразу после успешного `replace_scene`; неудачная подготовка оставляет прежнюю сцену с прежней сеткой. Формат и сборка входов — [[Engine/EngineNav]].

## Текстуры Lit в релизе

При графической подготовке сцен и префабов Cooked хранит карты по роли и пути или индексу модели. Сначала разрешаются переопределения, затем выбирается готовая карта. GPU-кеш использует хеш KTX2. Старые архивы без таблицы и headless сохраняют исходный путь. Отсутствие заявленного варианта завершает загрузку ошибкой. Для каждой сцены или префаба действуют пределы 65 536 записей и 512 МиБ уникальных сжатых блоков. Каждая пара (архив, хеш) проверяется отдельно, а формат сверяется с каждой ролью. Base и Emissive могут делить BC7 sRGB. Меши листвы используют готовые карты, для CPU-запекания billboard сохраняются исходные пиксели. Быстрые шаблоны входят в бюджет сцены. Отдельная подготовка тяжёлого префаба передаёт актуальный stop при загрузке моделей, текстур и частиц.
