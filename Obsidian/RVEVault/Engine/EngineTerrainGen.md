# Engine Terrain Gen

Parent: [[Index]]

`engine/engine-terrain-gen` 0.1.0 — CPU-вычисления без сцены, GPU и окна. Потребителей пока нет; эрозия реализована; применение правил пока отсутствует.
Зависимости: engine-terrain, engine-files, serde, toml, png. Версия доступна как `VERSION`.

## Контракты

`GeneratorSettings::from_toml` / `to_toml` читают и пишут настройки версии 1, запрещают неизвестные поля, проверяют диапазоны и конечность чисел. Значения по умолчанию опускаются. `validate_rules` отдельно проверяет id в `TerrainDesc`.
Отсутствующая grid остаётся None: выбор охватывающего прямоугольника выполняет вызывающая сторона.
Правила по умолчанию охватывают высоты от -1000000 до 1000000 м и уклоны 0..90°, falloff и noise равны 0, strength и coverage — 1, density — 1, patch_size — 1 м.
Пределы grid — сторона 1..64, площадь до 1024; включительная крайняя координата должна помещаться в i32.

`Noise::new` проверяет настройки и cell_size 0.25..4 м. `height(x,z)` принимает глобальные индексы вершин i64 и возвращает высоту в метрах f64. Можно выбирать вершины с шагом 16, 4 и 1. Градиентный шум использует целочисленный хеш, арифметику f64 и sqrt, без трансцендентных функций и mul_add.

`Heightmap::from_png` принимает только grayscale PNG 8/16 бит; `from_raw` — точное число u16 LE/BE. Размеры 2..16384 проверяются до выделения массива, PNG metadata ограничены 16 МиБ. Строка 0 соответствует минимальному Z.
`sample(grid,x,z)` бикубически растягивает карту на всю сетку и возвращает значение 0..1 с ограничением выбросов и продолжением края. Перевод в min_height..max_height выполняет вызывающая сторона.

Шум использует 16 равномерных направлений, сдвиг решётки каждой октавы от seed и отдельные seed warp. Plateaus смешивает шум со ступенями с плоскими площадками и плавными склонами. Настройки находятся в settings.rs.

## Erosion

`prepare(settings, desc, source) -> Plan` validates settings, the terrain manifest and the required heightmap source. The caller resolves grid bounds before preparation. Plan owns all inputs; f32 heights are relative to its constant `height_offset()`.

`Plan::coarse(threads, progress, cancel)` computes the entire grid at steps 16 and 4. `Coarse::heights()` and `size()` expose the step-four draft relative to the offset. `Plan::tile(coarse, chunks, threads, progress, cancel)` returns a Tile with global origin, dimensions and row-major i64 height quanta, including one extra vertex on every side. Use Coarse only with its originating Plan.

Steps 16 and 4 run 1..50 iterations according to duration (default 26) over the entire grid. A deterministic eight-neighbor priority flood routes depressions to boundary outlets; drainage area accumulates in reverse topological order. Stream power uses sqrt(area) and an implicit downstream-first n=1 solve. Strength controls incision, rain scales water incision, thermal and talus_angle control eight-neighbor slope exchange. Depression filling approximates trapped sediment; it is not a conservative sediment budget. Weak symmetric diffusion widens incisions. Coarse::drainage_area() computes vertex-count drainage area of the completed step-four field.

Step one uses internal 8x8-chunk windows with 256-vertex halos and ceil(coarse_iterations/8) local iterations (default 4), with incision strength reduced to 8%. The accumulated dependency radius per iteration is bounded by 4. Virtual-pipe outflows are limited by available water, followed by water update, erosion/deposition, conservative nearest-neighbor sediment transport and symmetric thermal exchange. Real edges continue terrain height and allow water and sediment to leave.

Bicubic level transitions add the previous height delta to the new base. Initialization computes independent heights in scoped threads. Scoped threads divide rows; each output cell has one writer. Local passes have no window-wide reductions. Talus tangent uses a rational continued fraction, tested for relative error below 2e-6 over 5..85 degrees. Final quantization uses `engine_terrain::quantize_height`, rejecting nonfinite heights and overflow. AtomicBool cancellation returns an error. Progress is monotonic within each call.

`cargo run --release -p engine-terrain-gen --example preview -- <side> [settings-file] <output.png>` writes height-tinted hillshade and prints coarse/fine stage durations and an array memory estimate. With a settings file, an optional final output path writes a logarithmic step-four drainage-area map. Heightmap paths in the example are relative to its working directory.
