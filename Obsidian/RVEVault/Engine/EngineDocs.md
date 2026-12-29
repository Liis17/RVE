# EngineDocs

Parent: [[Index]]

[[Engine/EngineTree]] описан в `engine-docs/rendering/trees.md` (там же деревья в растительности тирейна, дальние карточки и советы по производительности), окно Tree Generator — в `engine-docs/editor/tree-generator.md`.

`engine-docs/` — публичная пользовательская документация на английском для SDK. Она нужна разработчикам игр и их AI-агентам, у которых нет исходников движка: в SDK из исходников попадает только гостевой API `rve-sdk/src`. Правила написания и обновления страниц находятся в `AGENTS.md`, раздел «Публичная документация — engine-docs».

## Поставка

`rve-build sdk` (`tools/rve-build/src/sdk.rs`) копирует каталог `engine-docs/` репозитория в SDK как `docs/`: на Windows рядом с `rve-editor.exe`, на macOS в `RVE Editor.app/Contents/Resources/docs/`. Каталог `Contents/MacOS` не подходит, потому что `codesign` считает его содержимое вложенным кодом ([[Engine/RveBuild]]). `package_sdk_release.py` отклоняет SDK без `docs/README.md`. Изменение `engine-docs/` запускает выпуск SDK в `select_sdk_release.py`, а проверки Rust в CI пропускает.

`.github/scripts/check_engine_docs.py` проверяет ссылки и якоря, UTF-8, перечисление страниц в `README.md` своей папки и отсутствие путей исходников; `test_check_engine_docs.py` запускает её на текущем `engine-docs/` вместе с остальными тестами CI-скриптов.

Репозиторный `docs/rvepak-format.md` — отдельная спецификация формата для разработчиков движка, в SDK не входит.

## Соответствие компонентов и страниц

| Папка `engine-docs/` | Источники истины |
|---|---|
| `getting-started/`, `project/` | `engine-project`, `editor/templates/new_project`, `examples/demo-game`, [[Engine/SplashScreens]], `engine-files` (виртуальные пути) |
| `build/` | `tools/rve-build`, `tools/rvepak`, `engine-pak`, `engine-runtime` (layout релиза, коды выхода, отчёты о падении), `rve-player`, `rve-server`, `rve-crash-monitor` |
| `scripting/` (общие концепции и `rust/`) | `rve-sdk`, `engine-script` (`abi_host`, `library`, lifecycle, сохранения и миграции, timeline, actions, `terrain.md` для запросов поверхности) |
| `scripting/lua/` | `engine-script` (`lite`, `math_lua`, `platform_lua`, `ui_lua`, `net`, `physics`, `nav`, `terrain`) |
| `scenes/` | `engine-scene`, `engine-assets`, `engine-animation`, `engine-locomotion` и `engine-script` (`characters.md`), `engine-terrain`, `engine-nav`, `engine-nav-scene` (`navigation.md`) |
| `rendering/` | `engine-render` (пользовательские настройки), материалы и шейдеры, `.postprocess`, screen shaders, `.camerasettings` |
| `physics/` | `engine-physics`, `.rvephysmat` |
| `audio/` | `engine-audio`, звуковые события, микс-снапшоты, акустика и Steam Audio |
| `input/` | `engine-input`, клавиатура и мышь в скриптах, `.rvepadpreset` |
| `ui/` | `engine-gui` (`.rveui`), UI-API скриптов; сплешскрины описаны в `project/` |
| `console/` | `engine-console`, зарегистрированные консольные команды |
| `networking/` | `engine-network`, сетевой режим `engine-runtime`, `rve-server` |
| `editor/` | `rve-editor`, `engine-mcp`; `terrain-generation.md` — окно генератора, полный формат `.rveterraingen`, настройки и правила `engine-terrain-gen`; `real-world-terrain.md` — импорт реальной местности: `engine-geo-import`, окно Import Real World, `[geo]` и дороги; `mcp-tools.md` — генерация, статус, отмена и импорт |

## Текстуры Lit в релизе

В `engine-docs/build/archives.md` описаны поставка KTX2 для Lit, сохранение оригиналов, ограничения и CPU fallback.
