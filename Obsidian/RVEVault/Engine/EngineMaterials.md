# EngineMaterials

Parent: [[Index]]

## Назначение и границы

engine-scene задаёт форматы .rvemat и .rveshader без зависимости от renderer. engine-render превращает Surface GLSL в Vulkan pipelines во время создания shader resource. engine-runtime и rve-editor связывают эти форматы с GPU-материалами; rve-build проверяет и упаковывает зависимости, но не компилирует GLSL. Контракт сцены и per-FBX-part слотов описан также в [[Engine/EngineScene]], renderer API — в [[Engine/EngineRender]].

## Источники

| Файл | Значимый символ | Роль |
|---|---|---|
| engine/engine-scene/src/material_asset.rs | MaterialAsset, ResolvedMaterialAsset | TOML-формат .rvemat, зависимости, разрешение свойств по shader schema |
| engine/engine-scene/src/shader_asset.rs | ShaderAsset, ShaderSchema, ShaderProperty | Заголовок и GLSL-код .rveshader, проверка схемы и назначение фиксированных слотов |
| engine/engine-render/src/surface_shader.rs | SurfaceShaderSource, compile_surface_shader | Runtime GLSL → SPIR-V через naga без Vulkan device; line mapping ошибок |
| engine/engine-render/shaders/mesh.frag | surface(inout Surface) insertion point | Общий кадр, освещение и шаблон для встроенного Lit и пользовательских surface-функций |
| engine/engine-runtime/src/scene.rs, engine/engine-runtime/src/prefabs.rs | подготовка render assets и GPU upload | Загрузка .rvemat/.rveshader, shader cache и magenta fallback |
| tools/rve-build/src/project.rs | material dependency collection | Проверка материала и упаковка рекурсивных shader/texture dependencies |
| editor/src/materials.rs, editor/src/ui/asset_inspector.rs, editor/src/ui/material_preview.rs | MaterialLibrary и asset UI | Кэш материалов/шейдеров, инспектор и отдельный viewport предпросмотра |

## Формат .rvemat

Файл — строгий TOML-документ с необязательным shader, alpha_mode (opaque, mask, blend), alpha_cutoff (конечный [0, 1], default 0.5), double_sided (default false) и таблицей [properties]. Без shader применяется встроенная Lit schema renderer. Значения свойств — конечное число, массив из 2–4 конечных чисел либо строка с canonical virtual path. Некорректные TOML, диапазоны и virtual paths дают MaterialAssetError с путём и, когда доступно, строкой.

Встроенная Lit schema предоставляет base_color, metallic, roughness, emissive, opacity, normal_scale, occlusion_strength, height_scale и карты base_color_texture, metallic_roughness_texture, normal_texture, emissive_texture, occlusion_texture, roughness_texture, metallic_texture и height_texture. Отдельные roughness_texture и metallic_texture (слоты 5 и 6, канал R) нужны для наборов PBR-текстур с раздельными картами: итог равен фактору × канал metallic_roughness_texture × канал R отдельной карты, поэтому старые материалы без новых карт не меняются. Эти слоты есть только у `.rvemat`; inline-переопределение MeshRenderer.material их не содержит. Цветовые данные используют sRGB, карты параметров — linear. Слот `normal_texture` встроенного Lit (модельный материал, переопределение MeshRenderer.material и .rvemat) загружается с ролью `Normal`: mip-уровни нормализуются на CPU, runtime и редактор строят их в потоках загрузки (см. [[Engine/EngineRender]], [[Engine/EngineRuntime]]). Остальные слоты и все текстуры пользовательского shader, включая `fallback = normal`, загружаются с ролью `Color`. Для выбранной schema отсутствующее значение получает объявленный default без предупреждения, несовместимое — default и предупреждение; ключи, которых нет в schema, сохраняются при редактировании, но не влияют на результат и тоже предупреждаются.

### Карта высот встроенного Lit

В инспекторе материала укажите `height texture` (например, `wall_disp_4k.png`) и `height scale`. Имя файла произвольное. Канал R читается в линейном пространстве как данные: белый — верх исходной поверхности, чёрный — самое глубокое место. Масштаб задаёт глубину в долях UV: по умолчанию 0.04, допустимый диапазон 0…0.2. Пример `.rvemat`:

Рядом с каждой 2D-картой в Inspector есть свой **Texture Scale** (0.01–100, сброс ↺ к 1): значение 2 повторяет текстуру дважды на исходный UV-тайл, 0.5 увеличивает рисунок вдвое. Масштаб хранится по имени слота в необязательной таблице [texture_scales] файла .rvemat (например, base_color_texture = 2.0); прежние файлы используют 1. Поддерживаются встроенный Lit и объявленные 2D-текстуры пользовательских шейдеров, читаемые через sample_<name>(uv), но не отдельный Terrain или импортированные FBX-материалы без .rvemat. Масштаб карты высоты меняет частоту рельефа, а глубина параллакса по-прежнему задаётся height_scale. POM вычисляет поправку к исходным UV, после чего у каждой карты применяется её масштаб.

```toml
[properties]
base_color_texture = "/textures/wall_color_4k.png"
normal_texture = "/textures/wall_normal_4k.png"
roughness_texture = "/textures/wall_rough_4k.png"
height_texture = "/textures/wall_disp_4k.png"
height_scale = 0.04
```

Parallax Occlusion Mapping смещает UV по направлению взгляда и применяет **одни** координаты к цвету, альфе, нормалям, шероховатости, металличности, свечению и затенению. Прямо по нормали сдвига нет; он виден под углом и плавно исчезает у почти касательного луча. Освещение по карте нормалей остаётся отдельным эффектом. Без карты или при нулевом масштабе используется обычный Lit без прохода по высоте; старые материалы не требуют пересохранения. Эффект не меняет меш, глубину геометрии, силуэт меша или коллизии. Отбрасываемые тени остаются плоскими; у материалов с вырезами по альфе видимая маска сдвигается вместе с цветом, а её тень берётся по исходным UV. Terrain и пользовательские Surface Shader не получают POM автоматически, их слоты остаются независимыми.

При назначении слота Lit .rvemat задаёт материал вместо FBX material этой части. Затем применяется MeshRenderer.texture как замена base-color, затем заданные поля legacy MeshRenderer.material. Если слот пуст, сохраняется FBX material и тот же texture/override порядок. Пользовательский shader применяет только объявленные properties; legacy MeshRenderer.texture и MeshRenderer.material к нему не применяются.

MaterialAsset::dependencies() возвращает уникальные пути shader и texture properties. В runtime каждый dependency читается через project ResourceHandle; в сцене материал назначается через MeshRenderer.materials. Ошибка чтения или разбора .rvemat, отсутствующий dependency, ошибка GLSL compile или GPU resource creation журналируется, а часть рисуется общим magenta Lit error material без panic. Редактор сохраняет последнюю успешную GPU-версию при неудачном hot reload.

### Намокание поверхности Lit

В Inspector у встроенного Lit параметр `Wetness` принимает значения 0…1; в `.rvemat` это число `wetness` в `[properties]`. Отсутствие поля и 0 сохраняют прежний сухой материал, включая POM. При 1 намокают также вершины рельефа. Между ними вода сначала покрывает чёрные (низкие) участки линейного R-канала `height_texture`, затем более светлые. Граница мягкая. Карта читается на тех же видимых UV, что альбедо и нормаль, даже если `height_scale = 0` и POM не смещает UV. Без загруженной карты покрытие равномерно, равно `wetness`; белая заглушка не считается картой.

Мокрая область немного темнеет. Над исходными metallic/roughness/normal появляется более гладкая диэлектрическая плёнка: её блик усиливается к скользящим углам, а свет под нею ослабляется. Это только материал: без погодной системы, геометрии воды и изменений коллизии.

Для дождя или высыхания во время игры вызывайте `object:set_material_params({wetness = amount})` в Lua или `object.set_mesh_wetness(ctx, amount)?` в Rust SDK. Перезапись действует на части одного объекта; общий файл, материалы соседних экземпляров и descriptor sets не меняются. Значение приходит в снимке каждого кадра, не ставит материал в очередь перезагрузки и не меняет группировку экземпляров. Если скрипт не переопределял значение, каждая часть использует собственный `.rvemat`. Для сравнения проверьте одну плитку при 0, 0.25, 0.5 и 1 спереди и сбоку, затем уберите карту и повторите.

### Рябь на мокрой плёнке Lit

`Ripple Strength` (0…1, по умолчанию 0) хранится как `ripple_strength` в `[properties]` материала. Она не меняет Wetness, высоту, POM и исходные карты материала: двигается только отражение плёнки там, где поверхность уже мокрая. При 0 плёнка спокойна, при 0.5 видна мелкая рябь, при 1 блик искажается сильнее. Без карты высот мокрая маска остаётся равномерной; сила ряби всё равно умножается на неё.

Для изменения от ветра в игре: Lua `object:set_material_params({ripple_strength = strength})`, Rust SDK `object.set_mesh_ripple_strength(ctx, strength)?`. Можно задать Wetness и рябь вместе или отдельно. Перезапись относится к экземпляру объекта и не перезагружает ассет. Конечные значения вне диапазона ограничиваются; неконечные значения в файле и скрипте отклоняются. Оба свойства можно указать также в inline-переопределении MeshRenderer.

Рябь процедурная, привязана к мировым координатам и игровому времени, не требует дополнительных текстур. Мелкие волны плавно затухают, когда становятся меньше нескольких пикселей. Анимацию видно в Scene и предпросмотре материала без запуска игры; Play использует масштабированные часы симуляции.

## Формат .rveshader

Файл состоит из TOML header и GLSL body, разделённых строкой ---. Header содержит [shader] с lighting = "lit" (default) или "unlit" и упорядоченные `[[properties]]`:

- name — уникальный GLSL identifier; label необязателен и по умолчанию получается из name;
- type — float, vec2, vec3, vec4, color или texture; default, min и max задают default и диапазон чисел;
- texture property может задавать color_space (srgb/linear), fallback (white/black/normal) и путь default texture.

Поддерживаются до 16 числовых и 8 texture properties. Их независимые слоты назначаются в порядке объявления. Имена проверяются на дубли, зарезервированные идентификаторы и GLSL validity; texture-specific поля запрещены у числовых свойств. Числовое свойство становится макросом, поэтому его имя не может совпадать с полем Surface, глобальным именем шаблона или встроенной функцией GLSL и не может начинаться с `sample_` (список в `is_macro_conflict`, `engine/engine-scene/src/shader_asset.rs`).

GLSL body определяет void surface(inout Surface s). Surface несёт albedo, emissive, metallic, roughness, opacity, normal, occlusion, uv и position; renderer предоставляет объявленные числовые имена как макросы, а для texture properties — функцию sample_<name>(uv); текстура макроса не создаёт, поэтому её имя может совпадать с полем Surface (например, `albedo`). Naga собирает фрагмент в порядке helpers → defines → surface body → #undef → main, чтобы макросы не затрагивали встроенный main. Встроенная Lit реализация после выделения этой точки сохраняет прежнюю формулу и результат.

## Renderer и время жизни

Renderer::create_surface_shader(&SurfaceShaderSource) компилирует SPIR-V для alpha Opaque, Mask и Blend, после чего создаёт четыре graphics pipelines: opaque, opaque-after-depth-prepass, mask и blend. Частичный сбой уничтожает уже созданные shader/pipeline объекты. Выбор pipeline учитывает ShaderId, alpha mode и проход; wireframe и overdraw debug draws используют встроенные pipelines.

Material.shader: Option<ShaderId>, `user_values: [[f32; 4]; 16]` и user_textures: [Option<TextureId>; 8] передают выбранный Surface Shader и его фиксированные данные. create_material проверяет shader id, layout slots, texture ids и color spaces; нарушение shader-контракта возвращает RenderError::InvalidShader, а material/texture ошибки — InvalidMaterial. destroy_surface_shader возвращает ошибку, пока хоть один живой material ссылается на этот shader. Сначала уничтожаются такие materials, затем shader.

Пользовательский shader проходит через тот же Lit lighting path при lighting = "lit" либо не добавляет освещение при unlit. Ошибка shader/material не уничтожает прежнюю валидную GPU-версию при editor reload; для нового слота runtime и editor показывают magenta Lit error material и пишут ошибку в log/Console. Этот fallback принадлежит потребителям renderer, не renderer API.

## Сборка и ограничения

Встроенные GLSL shaders компилируются engine-render/build.rs во время сборки. Пользовательские .rveshader компилирует naga GLSL frontend во время создания surface shader; Vulkan SDK и glslc не нужны. rve-build проверяет структуру .rveshader и зависимости материалов, но намеренно не зависит от engine-render и не компилирует пользовательский GLSL. Поэтому синтаксическая ошибка в body обнаруживается редактором/runtime при загрузке, а builder может упаковать её; потребитель заменит material на error material и запишет диагностику.

## Текстуры Lit в релизе

Текстуры встроенного Lit в релизе используют BC7 sRGB для base color и emissive, BC7 linear для metallic-roughness, BC4 для occlusion и BC5 для normal без отрицательного Z. Пользовательские свойства Surface продолжают читать исходные карты.
