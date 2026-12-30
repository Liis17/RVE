# Engine Terrain Gen

Parent: [[Index]]

`engine/engine-terrain-gen` 0.3.0 — CPU-вычисления без сцены, GPU и окна. Потребители — rve-editor и [[Engine/EngineGeoImport]]; эрозия, применение правил и сборка Terrain реализованы.
Зависимости: engine-terrain, engine-files, serde, toml, png, zstd, sysinfo. Версия доступна как `VERSION`.

## Контракты

`GeneratorSettings::from_toml` / `to_toml` читают и пишут настройки версии 1, запрещают неизвестные поля, проверяют диапазоны и конечность чисел. Значения по умолчанию опускаются. `validate_rules` отдельно проверяет id в `TerrainDesc`.
Отсутствующая grid остаётся None: выбор охватывающего прямоугольника выполняет вызывающая сторона.
Правила по умолчанию охватывают высоты от -1000000 до 1000000 м и уклоны 0..90°, falloff и noise равны 0, strength и coverage — 1, density — 1, patch_size — 1 м.
Каждая сторона grid положительна, включительная крайняя координата помещается в i32. Размеры полей, очередь обхода, рабочее окно 8×8 с рамкой и байты версии рассчитываются до выделения в расширенной арифметике (`GeneratorSettings::estimate` в `engine/engine-terrain-gen/src/budget.rs`). Для крупных выделений проверяется доступная память. Слишком большой расчёт завершается ошибкой без изменения шага или границ. Лимиты исходной карты высот и участка местности независимы.

`Noise::new` проверяет настройки и cell_size 0.25..4 м. `height(x,z)` принимает глобальные индексы вершин i64 и возвращает высоту в метрах f64. Можно выбирать вершины с шагом 16, 4 и 1. Градиентный шум использует целочисленный хеш, арифметику f64 и sqrt, без трансцендентных функций и mul_add.

`Heightmap::from_png` принимает только grayscale PNG 8/16 бит; `from_raw` — точное число u16 LE/BE. Размеры 2..16384 проверяются до выделения массива, PNG metadata ограничены 16 МиБ. `Heightmap::png_working_bytes` читает только IHDR и учитывает одновременно кадр декодера, массив нормализованных u16 и резерв декодера. Для 8 бит это 3 байта на пиксель, для 16 бит — 4. Перед декодированием повторно проверяется доступная память. Редактор отдельно добавляет длину файла в оценку. Строка 0 соответствует минимальному Z.
`sample(grid,x,z)` бикубически растягивает карту на всю сетку и возвращает значение 0..1 с ограничением выбросов и продолжением края. Перевод в min_height..max_height выполняет вызывающая сторона.

Шум использует 16 равномерных направлений, сдвиг решётки каждой октавы от seed и отдельные seed warp. Plateaus смешивает шум со ступенями с плоскими площадками и плавными склонами. Настройки находятся в settings.rs.

## Участок .rvegeo

`GeoArea` (`src/geo.rs`) хранит участок реальной местности: центр WGS84, сторону квадрата 1–200 км, имена исходных файлов без путей, сетку высот f32 и объекты OSM. Высоты и OSM необязательны по отдельности, но хотя бы одно есть.

Координаты — реальные метры от центра: X — восток, −Z — север. Сетка высот построчная от северного края, сторона 2–8192, один шаг на обе оси, накрывает весь участок. Объект имеет класс `GeoClass` (14 классов, порядок `ALL` — коды файла) и форму: полигон из незамкнутых колец с заливкой even-odd либо линию с полной шириной (больше 0 и до `GEO_MAX_LINE_WIDTH`, 60 м) и признаком моста. Точки объектов могут лежать за участком, вершин до 16 млн на файл.

Файл: `RVGA`, версия u16 = 1, затем один кадр zstd с контрольной суммой; числа little-endian. `encode` и `decode` вызывают `validate`. При чтении размеры проверяются до выделения памяти, распаковка идёт потоком и не выходит за ожидаемое содержимое; лишние данные после него — ошибка. `validate_place` проверяет центр и сторону отдельно, до чтения исходных файлов.

### Участок в генераторе

`[geo]` (`GeoSettings`) задаёт путь и размещение: `scale` — игровых метров на реальный, `height_scale` (без него равен `scale`), `base_height` — реальная высота на Y = 0, `offset` — точка участка в реальных метрах, которая попадает в начало координат тирейна. Без `offset` там центр участка. `path` допускает только `.rvegeo`.

`base.kind = "geo"` берёт высоты участка: та же бикубическая интерполяция Catmull-Rom, что у карты высот, `(H − base_height) · height_scale` и шум амплитудой `detail`. Дальше обычные шаги 16, 4, 1 и эрозия.

Правила слоёв и растительности принимают `areas` и `exclude_areas` — списки классов участка; работают с любой базой и вместе с высотой, уклоном и coverage. Пустой `areas` — везде. Маски (`areas.rs`):

- полигон заливается по even-odd, соседние полигоны с общим ребром не дают ни щели, ни перекрытия; линия — точки не дальше половины ширины от оси;
- у линий road, track, path, railway ширина в метрах тирейна при любом `scale`; водотоки и полигоны масштабируются с участком;
- линия не тоньше шага сетки, иначе она распалась бы на точки: в черновике дороги видны шириной 16 вершин;
- мост маски не даёт;
- `area_falloff` (0–64 м, только слои) действует наружу: внутри класса вес полный, снаружи плавно падает до нуля. У `exclude_areas` внутри класса ноль, снаружи вес растёт до полного;
- слои проверяются в вершинах, растительность — в центрах ячеек.

Индекс строится на одну операцию по её чанкам и классам из правил. Значение зависит только от глобальной точки, поэтому швы, частичное применение и число потоков результата не меняют.

`prepare`, `apply_layers` и `apply_foliage` принимают загруженный `GeoArea`; он обязателен при наличии `[geo]`, даже если ничего его не использует. Ошибки: нет высот при базе geo, нет OSM при правилах с классами, изменяемые чанки выходят за участок (сообщение содержит нужную и имеющуюся сторону в реальных метрах).

`GeneratorSettings::height_inputs()` — часть настроек, от которой зависят высоты: без правил, а `geo` остаётся только при базе geo. Дороги в неё не входят. Пока она и высоты участка прежние, `Plan::replace_rules` меняет правила, дороги, размещение и сам участок без пересчёта эрозии.

### Дороги

`[geo.roads]` (`RoadSettings`, `roads.rs`) выравнивает рельеф под линиями класса `road` при любой базе. Порядок: рельеф → эрозия → дороги → квантование → слои → растительность. Все длины в метрах тирейна:

| Поле | Диапазон | По умолчанию | Смысл |
|---|---|---|---|
| `enabled` | | `true` | выравнивание; маски от него не зависят |
| `width_scale` | 0,25–4 | 1 | множитель ширины полотна и масок road, track, path, railway |
| `smoothing` | 0–500 | 40 | стандартное отклонение усреднения высоты вдоль дороги |
| `slope` | 10–60 | 34 | предельный угол откоса в градусах |
| `reach` | 0–128 | 48 | дальность от края полотна, за которой рельеф не меняется |

Грунтовки, тропы, железные дороги, полигоны `road` и мосты не выравниваются.

Бюджеты считаются до выделения памяти, превышение — ошибка с советом, какие настройки менять: до 4 млн отрезков профиля у сетки (`MAX_EDGES`; длина отрезка — `smoothing`/4 в пределах 4–16 м) и до 32 млн записей отрезков в корзинах одного куска рельефа (`MAX_BIN_ENTRIES`). Построение профиля и маски классов проверяют отмену внутри циклов.

Профиль считается один раз на сетку по высотам шага 4. Отрезки линий образуют граф: одинаковые точки файла — общий узел, пересечение без общей точки перекрёстка не создаёт. Высоты узлов сглаживает неявная схема с не более чем 200 итерациями сопряжённых градиентов. Отрезки сортируются по координатам, поэтому порядок объектов и направление линий результата не меняют. Свободные концы (узлы с одним отрезком) сохраняют высоту земли: выровненный тупик на склоне висел бы над землёй или уходил в неё. Мост в граф не входит, поэтому подъезд кончается у его начала на высоте земли. Откос подъезда может изменить землю под краем моста в пределах `reach`.

Граница сетки: дороги учитываются немного дальше `reach` за ней и там обрываются; высота за сеткой — высота ближайшей точки её края. Поэтому дорога подходит к краю без ступени, но соседний тирейн с другой сеткой профиль не продолжит.

Каждая вершина считается отдельно, без запаса окна:

- H — интеграл высоты по осям ближних дорог. Вес зависит от разности квадратов расстояний до точки оси и до ближайшего полотна: поперёк прямой дороги он постоянен, поэтому поперечного уклона нет, а на перекрёстках, между параллельными полотнами и внутри серпантина нет скачков;
- полотно получает H; дальше высота ограничена отрезком H ± d·tan(`slope`), где d — расстояние до края полотна; на последней четверти `reach` она плавно возвращается к рельефу. При `reach = 0` меняется только полотно.

Если перепад не умещается в `reach`, откос в последней четверти круче `slope`. Это не ошибка: `Tile::steep` и `Generated::steep` содержат число вершин, где возврат сдвинул высоту больше чем на шаг квантования. Вершина на границе относится к одному чанку, поэтому сумма не зависит от кеша. Переход между близкими дорогами разной высоты тоже бывает круче `slope`, но в число не входит.

Черновик шага 16 показывает маски без выравнивания. `apply_layers` и `apply_foliage` дороги не перестраивают.

## Erosion

`prepare(settings, desc, source, area) -> Plan` validates settings, the terrain manifest and the required heightmap source and geo area. The caller resolves grid bounds before preparation. Plan owns all inputs; f32 heights are relative to its constant `height_offset()`.

`Plan::draft(threads, progress, cancel)` computes step 16 only. `Draft::size()`, `step()` and `heights()` expose its relative heights. `Plan::continue_coarse_ref(&draft, threads, progress, cancel)` borrows the originating plan's draft and computes step 4 without repeating step 16. Both calls support cancellation and monotonic progress. `Plan::coarse(threads, progress, cancel)` runs both stages. `Coarse::heights()` and `size()` expose the step-four draft relative to the offset. `Plan::relief(coarse, chunks, threads, progress, cancel)` returns exact f32 heights before roads, including one extra vertex on every side. `Plan::grade(coarse, relief, threads, cancel)` grades roads and quantizes them to a Tile with global origin, dimensions, row-major i64 height quanta and steep vertex counts per chunk. `Plan::tile` does both. Use Coarse only with its originating Plan.

Steps 16 and 4 run 1..50 iterations according to duration (default 26) over the entire grid. A deterministic eight-neighbor priority flood routes depressions to boundary outlets; drainage area accumulates in reverse topological order. Stream power uses sqrt(area) and an implicit downstream-first n=1 solve. Strength controls incision, rain scales water incision, thermal and talus_angle control eight-neighbor slope exchange. Spill barriers are lowered along receivers with a bounded cut per iteration. Removed material is distributed over a normalized footprint whose weights grow with sqrt(area); upstream sediment follows receivers and only a fraction can settle below spill height. Deposits cannot exceed incoming removed material; remaining sediment leaves at boundary outlets. Incision weakens on very small slopes. Weak symmetric diffusion widens incisions. Drainage is recomputed every four iterations; flood ties prefer lower original heights to avoid index-aligned paths across filled basins. Coarse::drainage_area() computes vertex-count drainage area of the completed step-four field.

Step one uses internal 8x8-chunk windows with 256-vertex halos and ceil(coarse_iterations/8) local iterations (default 4), with incision strength reduced to 0.5%. The accumulated dependency radius per iteration is bounded by 4. Virtual-pipe outflows are limited by available water, followed by water update, erosion/deposition, conservative nearest-neighbor sediment transport and symmetric thermal exchange. Real edges continue terrain height and allow water and sediment to leave.

Cubic B-spline level transitions add the previous height delta to the new base. The step-four delta receives a separable [1,4,1]/6 filter before sampling to suppress modulation of diagonal one-cell channels. Linear continuation at field edges preserves affine deltas through filtering and interpolation. The delta filter leaves coarse heights unchanged; erosion coefficients are unchanged. Ridge noise rounds abs(n) with sqrt(n*n+epsilon*epsilon)-epsilon; epsilon scales with octave frequency, cell size and warp to cover at least six full-step vertices. Initialization computes independent heights in scoped threads. Scoped threads divide rows; each output cell has one writer. Local passes have no window-wide reductions. Talus tangent uses a rational continued fraction, tested for relative error below 2e-6 over 5..85 degrees. Final quantization uses `engine_terrain::quantize_height`, rejecting nonfinite heights and overflow. AtomicBool cancellation returns an error. Progress is monotonic within each call.

`cargo run --release -p engine-terrain-gen --example preview -- <side> [settings-file] <output.png>` writes height-tinted hillshade and prints the step-four fraction of interior vertices below 0.2 degrees, coarse/fine stage durations and an array memory estimate. The example also prints the step-sixteen draft duration. The library does not read environment variables or print timings. With a settings file, an optional final output path writes a logarithmic step-four drainage-area map. Heightmap paths in the example are relative to its working directory.

## Rules and assembly

`Plan::generate_streamed` выводит чанки по одному из окна 8×8, сохраняет порядок Z/X окон и чанков и учитывает готовые куски Exact. Общие поля шагов 16 и 4, сток и профиль дорог рассчитываются на весь прямоугольник. Глобальные поля не выделяют воду, осадок и четыре массива локальных потоков. Старый граф освобождается до построения следующего. Сохранённое поле содержит высоты и, при эрозии, дельту для следующего уровня.

`apply_streamed` обрабатывает только фактическое покрытие из `TerrainCoverage`. Партия до восьми чанков читает существующих соседей, включая диагонали. Разреженная карта не требует выделения поля по границам. Обе операции проверяют выходные швы через `TerrainSeams`. Результаты приёмника предварительные до успешного завершения, отмена и ошибка приёмника прерывают работу.

`Plan::generate(threads, progress, cancel)` returns a validated Terrain declaring the prepared grid. `Progress` reports draft, coarse and chunks with a monotonic fraction. `generate_with_chunks(ready, coarse: Option<&Coarse>, threads, progress, cancel)` consumes exact preview chunks from the same plan paired with their counts from `Tile::steep` and returns `Generated` with the terrain and the total count: cached windows skip fine generation, cached chunks skip assembly inside partially cached windows. A supplied Coarse skips draft/coarse computation; a complete set of ready chunks skips all height stages. Grid membership uses signed coordinate bounds. Callers invalidate ready chunks when any inputs change; Coarse is invalidated when height inputs change, while rule and road changes may reuse it. Generation keeps one eight-by-eight fine window with its exact and quantized heights at a time, not a second full-resolution height grid.

`Plan::chunks(coarse, rect, threads, progress, cancel)` produces an exact full-resolution preview with layers and foliage. Assembly uses scoped threads in deterministic coordinate order. `draft_chunks` and `draft_chunks_rect` return step-sixteen chunks in a local reduced coordinate grid starting at zero; position them at the source rectangle origin with sixteen times the source cell spacing. Padding continues the actual terrain edge; foliage is empty. Reduced cell spacing exceeds the regular manifest limit, so these previews return chunk vectors rather than Terrain.

Rules are validated against the descriptor before generation or repainting. Layers use central differences of quantized heights and tangent comparisons (90 degrees has no upper bound), smooth inward falloffs, eight-metre smooth noise shifting height bounds by up to noise * 8 metres and tangent bounds by noise * 0.25, and strength. Later rules overlay earlier ones; uncovered weight belongs to the first rule. Without rules the lowest layer id is used. Stable largest-remainder rounding produces exactly 255 total weight with at most eight palette entries. Foliage uses the mean and gradient of the four cell corners; the last matching rule wins. Rule seeds hash the seed and rule index independently. Tangent thresholds are prepared outside vertex loops. Noise zero preserves the original masks, including hard bounds. Coverage zero/one is exact, intermediate coverage thresholds smooth seed-based patch noise.

`apply_layers` and `apply_foliage` accept current Terrain heights, settings, the geo area, threads, a Progress callback and cancellation and return a new validated Terrain. Only the requested rules are evaluated, in scoped chunk workers; progress reports layers/foliage monotonically. Heights and the other component remain unchanged. Each worker reads a local height array with a one-vertex halo; missing boundaries inspect only adjacent chunks. Sparse terrain uses canonical global samples and continues the nearest available boundary when a neighbor is absent; coordinate order resolves distance ties. Shared vertices receive identical results.

`preview --full <side> <default|mountains|hills> <layers.png>` runs full generation with four layer and two foliage rules, prints stage durations and total/mean encoded sizes, and writes layer colors over hillshade. Thresholds follow the actual coarse height range: grass base, sand lowlands, snow peaks and rock above 25 degrees. It also times both repaint operations; output `-` skips image encoding for benchmarks. The hills preset uses amplitude 60 and feature_size 500. Mountains selects ridges 0.6; other relief settings are unchanged. Measure peak resident memory from the parent process.

Хранение настроек `.rveterraingen`, Undo/Redo и Save редактора описаны в [[Engine/RveEditor#Генератор тирейна]]. Runtime и rve-build от engine-terrain-gen не зависят.

Инициализация полей, как и итерации, соблюдает переданное число потоков; редактор передаёт число доступных процессоров минус один (минимум один worker).

`Plan::replace_rules` validates replacement settings and geo area against the manifest and updates assembly inputs without rebuilding height stages or decoding the source. It rejects different height settings, trusts the caller about equal area heights, and returns `Invalidated`: `Roads` when tiles and chunks are outdated (road settings, or placement or contents of the area while roads are graded), `Chunks` when only chunks are, or `Nothing`. Relief stays valid in every case.

`Plan::chunks_from_tile` assembles layer and foliage rules from a cached exact Tile of the same originating plan and rectangle. It validates rectangle, tile dimensions and rules; no height stage runs. Rule-only replacement preserves compatibility of the cached Tile.

Пользовательский контракт настроек, пресетов и правил: `engine-docs/editor/terrain-generation.md`, участка местности и дорог: `engine-docs/editor/real-world-terrain.md`. Редактор выполняет полный конвейер: draft → exact предпросмотр, Generate All и частичные Apply Layers/Apply Foliage; библиотека не выполняет Save или GPU-публикацию. Пустой тирейн без явной grid отклоняется в `Input::capture`; с явной grid работают предпросмотр и Generate All, а Apply Layers и Apply Foliage требуют существующих чанков.
