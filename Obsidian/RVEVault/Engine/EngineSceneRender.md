# Engine Scene Render

Parent: [[Index]]

`engine/engine-scene-render/src/model.rs` переносит цвет, маску и данные ветра [[Engine/EngineTree]] в renderer. Растительность тирейна не принимает .rvetree, для деревьев нужен Mesh Renderer.

## Назначение

`engine-scene-render` переводит CPU-контракты `engine-scene` и `engine-terrain` в типы `engine-render`. Он не читает файлы, не декодирует изображения и не создаёт GPU-ресурсы: исходные данные и срок жизни буферов остаются у вызывающего кода.

## Источники

| Файл | Значимый символ | Роль |
|---|---|---|
| `engine/engine-scene-render/src/lib.rs` | реэкспорты публичного API, `fog_volume` | Общие функции-конвертеры между компонентами сцены и renderer; `fog_volume` переводит экземпляр объёмного тумана и общее `FogQuality` устройства в `FogVolume` или возвращает `None` при `Off` |
| `engine/engine-scene-render/src/lib.rs` | `particle_emitter_desc` | Перевод эмиттера сцены в renderer descriptor |
| `engine/engine-scene-render/src/terrain.rs` | `terrain_chunk_data`, `terrain_publish_group`, `terrain_layer_maps`, `terrain_render_desc` | Подготовка чанков, групп публикации, карт слоёв и descriptor тирейна |
| `engine/engine-scene-render/Cargo.toml` | зависимости `engine-scene`, `engine-render`, `engine-terrain`, `engine-assets`, `engine-files` | CPU-мост между описаниями сцены, тирейна и renderer |

## Тирейн

- `terrain_chunk_data` строит для чанка сетку высот 259×259 с рамкой из соседних высот; без соседа край повторяется. Палитра layer id переводится в индексы manifest-порядка, а веса собираются в две RGBA8-карты. Карта растительности переносится как RG8 256² с постоянными type id; sentinel 0xFF получает нулевую плотность.
- `terrain_publish_regions` выбирает загруженные чанки по пересечению глобальных областей изменённых высот с рамкой `-1..=257`, включая диагонали. Веса добавляют только указанные чанки, карта растительности добавляет только свой чанк без соседей.
- `terrain_publish_group` возвращает изменённые загруженные чанки и загруженных соседей, чьи рамки могли измениться.
- `terrain_layer_maps` принимает декодированные RGBA8-карты, выбирает максимальную ширину и высоту по всем слоям и пересэмплирует каждую карту bilinear. При несовпадающих размерах возвращается предупреждение. Нормали после пересэмплирования нормализуются; высота извлекается из красного канала.
- `terrain_render_desc` переносит параметры manifest и карты в `engine-render`. Он также переводит типы растительности и вычисляет локальный AABB карточки; bounds модели и привязка ресурсов откладываются до загрузчика. Он наполняет переданный вызывающей стороной `Vec<TerrainLayerDesc>`; этот буфер и `TerrainLayerMaps` должны жить до завершения `Renderer::create_terrain`.
- Уровень LOD задаётся и проверяется в manifest-контракте `engine-terrain`; нижняя граница совпадает с crack-free минимумом renderer.

Потребители моста сами читают manifest, загружают PNG, выделяют GPU-ресурс, публикуют чанки и управляют освобождением ресурса. Renderer не зависит от `engine-terrain`; подробности GPU-контракта — в [[Engine/EngineRender]].

`particle_emitter_desc` forwards `wind_influence` unchanged; `scene_wind` translates runtime scene wind into the renderer frame contract.

`foliage::prepare_type` выполняет общую CPU-проверку и подготовку PNG, статических FBX и Lit-материалов растительности для runtime и редактора через переданные загрузчики. `FoliageAssets` хранит модели, текстуры, материалы и пути normal maps; GPU upload и освобождение остаются у потребителей. Крейт также зависит от `engine-assets` (без FBX по умолчанию) и `engine-files`.
