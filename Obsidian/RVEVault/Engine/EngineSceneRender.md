# Engine Scene Render

Parent: [[Index]]

`engine/engine-scene-render/src/model.rs` переносит цвет, маску и данные ветра [[Engine/EngineTree]] в renderer. Растительность тирейна принимает .rvetree наравне с FBX и glTF.

Функции подготовки карт в engine/engine-scene-render/src/compression.rs доступны с feature compression только сборщику и редактору. После приведения к общему размеру они измеряют линейный цвет, подставляют нейтральные карты и кодируют полные цепочки BC7, BC5 и BC4. Отрицательный Z отключает BC5 на всём тирейне.

## Назначение

`engine-scene-render` переводит CPU-контракты `engine-scene` и `engine-terrain` в типы `engine-render`. Загрузку исходных данных и срок жизни GPU-ресурсов контролирует вызывающий код. `create_model_mesh` создаёт меш и прикрепляет карточку листопада при необходимости.

## Источники

| Файл | Значимый символ | Роль |
|---|---|---|
| `engine/engine-scene-render/src/lib.rs` | реэкспорты публичного API, `fog_volume` | Общие функции-конвертеры между компонентами сцены и renderer; `fog_volume` переводит экземпляр объёмного тумана и общее `FogQuality` устройства в `FogVolume` или возвращает `None` при `Off` |
| `engine/engine-scene-render/src/lib.rs` | `particle_emitter_desc` | Перевод эмиттера сцены в renderer descriptor |
| `engine/engine-scene-render/src/particle_commands.rs` | `ParticleCommandQueue`, `PlacedParticleCommand` | Очередь команд эмиттеров с матрицей тика; общая для runtime и редактора |
| `engine/engine-scene-render/src/terrain.rs` | `terrain_chunk_data`, `terrain_publish_group`, `terrain_layer_maps`, `terrain_render_desc` | Подготовка чанков, групп публикации, карт слоёв и descriptor тирейна |
| `engine/engine-scene-render/Cargo.toml` | зависимости `engine-scene`, `engine-render`, `engine-terrain`, `engine-assets`, `engine-files`, `engine-physics`, `glam` | CPU-мост между описаниями сцены, тирейна и renderer |

## Тирейн

- `terrain_chunk_data` строит для чанка сетку высот 259×259 с рамкой из соседних высот; без соседа край повторяется. Палитра layer id переводится в индексы manifest-порядка, а веса собираются в две RGBA8-карты. Карта растительности переносится как RG8 256² с постоянными type id; sentinel 0xFF получает нулевую плотность.
- `terrain_publish_regions` выбирает загруженные чанки по пересечению глобальных областей изменённых высот с рамкой `-1..=257`, включая диагонали. Веса добавляют только указанные чанки, карта растительности добавляет только свой чанк без соседей.
- `terrain_publish_group` возвращает изменённые загруженные чанки и загруженных соседей, чьи рамки могли измениться.
- `terrain_layer_maps` принимает декодированные RGBA8-карты, выбирает максимальную ширину и высоту по всем слоям и пересэмплирует каждую карту bilinear. При несовпадающих размерах возвращается предупреждение. Нормали после пересэмплирования нормализуются; высота извлекается из красного канала.
- `terrain_render_desc` переносит параметры manifest и карты в `engine-render`. Он также переводит типы растительности и вычисляет локальный AABB карточки; bounds модели и привязка ресурсов откладываются до загрузчика. Он наполняет переданный вызывающей стороной `Vec<TerrainLayerDesc>`; этот буфер и `TerrainLayerMaps` должны жить до завершения `Renderer::create_terrain`.
- Уровень LOD задаётся и проверяется в manifest-контракте `engine-terrain`; нижняя граница совпадает с crack-free минимумом renderer.

Потребители моста сами читают manifest, загружают PNG, выделяют GPU-ресурс, публикуют чанки и управляют освобождением ресурса. Renderer не зависит от `engine-terrain`; подробности GPU-контракта — в [[Engine/EngineRender]].

`particle_emitter_desc` forwards `wind_influence` unchanged; `scene_wind` translates runtime scene wind into the renderer frame contract.

`foliage::prepare_type` выполняет общую CPU-проверку и подготовку PNG, статических FBX и glTF, `.rvetree` и Lit-материалов растительности для runtime и редактора через переданные загрузчики. `FoliageAssets` хранит модели, текстуры, материалы и пути normal maps; GPU upload и освобождение остаются у потребителей.

`billboard::bake_billboard` рисует на CPU дальнюю карточку типа из уже подготовленных `FoliageAssets`: два ортографических вида модели (спереди и сбоку) по 256×512 с mip-уровнями в одной текстуре 512×512, карту нормалей и меш из двух перекрещённых плоскостей через ось ствола. Результат детерминирован, на диск не пишется; потребители вызывают его вне render thread, один тип занимает 50–80 мс и 2,8 МБ. Приближения:

- Альбедо включает `base_color`, текстуру, тонировку вершин и `.rvemat`; normal, occlusion и emissive maps модели не учитываются, metallic и roughness усредняются.
- Mip-уровни альфы сохраняют покрытие базового уровня, цвет и нормали продолжаются в пустые тексели.
- Плоскости не затеняют себя как крона, поэтому `shade_gaps` затемняет места позади соседних листьев; остальное затенение кроны считает шейдер ([[Engine/EngineRender]]). Величины подобраны по сравнению с ближними деревьями.
- У дерева плоскости гнутся линейным приближением изгиба его вершин и не трепещут; у FBX действует `wind_bend` типа.

`Billboard.shadows` — упрощённые меши теней для дальних каскадов, по одному на часть; у моделей без данных дерева список пуст. Из каждых `SHADOW_LEAVES` карточек листвы детерминированно остаётся одна: она увеличена, сужена к концам вместо альфа-маски и сдвинута внутрь кроны, а ветер у всех её вершин общий. От коры остаются ветви, площадь которых не меньше доли `SHADOW_BRANCH`. Материал — тот же, что у части модели.

Крейт также зависит от `engine-assets` (без FBX по умолчанию), `engine-files`, `engine-physics` и `glam`. Симуляция листопада описана в [[Engine/EngineTree]].

## Подгрузка чанков

`terrain_chunk_data_from` собирает рамку из доступных соседей без полного `Terrain`. `terrain_far_chunk_data` переводит палитры дальних записей в индексы слоёв renderer. Оба преобразования находятся в `engine/engine-scene-render/src/terrain.rs`.
