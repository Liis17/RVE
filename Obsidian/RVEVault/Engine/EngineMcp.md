# EngineMcp

Parent: [[Index]]

## Назначение

`engine-mcp` (`engine/engine-mcp/`) — локальный MCP-сервер: JSON-RPC 2.0 поверх Streamable HTTP, проверки заголовков, сессии, права и очередь вызовов инструментов к потоку-хозяину. Крейт не знает о редакторе: список инструментов и их выполнение передаёт хозяин. Единственный потребитель — `rve-editor` ([[Engine/RveEditor]]). Крейт не зависит от renderer, окна, winit, скриптов и runtime. Зависимости: `tiny_http` 0.12.0 (синхронный HTTP без tokio), `base64` 0.23.1 (PNG в ответах), `flume` 0.11.1, `getrandom` 0.4.3, `serde_json` 1.0.154.

## Источники

| Файл | Значимый символ | Роль |
|---|---|---|
| `engine/engine-mcp/src/server.rs` | `McpServer`, `McpConfig`, `ToolCall`, `wait_for_result` | Listener и воркеры, очередь вызовов, ожидание ответа с deadline и shutdown |
| `engine/engine-mcp/src/http.rs` | `handle_request`, `validate_authority`, `validate_headers`, `post_outcome`, `tool_call_outcome`, `delete_session` | HTTP-проверки, лимит тела, маршрутизация JSON-RPC (чистая логика без сокетов, тесты через `post_outcome`), сессии и их лимит |
| `engine/engine-mcp/src/protocol.rs` | `SUPPORTED_PROTOCOL_VERSIONS`, `Session`, `initialize_result` | Разбор JSON-RPC, согласование версии, фазы сессии |
| `engine/engine-mcp/src/tools.rs` | `ToolSpec`, `Permission`, `Permissions`, `ToolResult` | Описание инструментов, права, результаты (текст, JSON, PNG) |
| `editor/src/mcp/mod.rs` | `McpHost`, `McpHost::drain`, `execute_call` | Владелец сервера в редакторе: применение настроек, проверки прав и поколения, выполнение на главном потоке |

## Публичные контракты

| Контракт | Поведение |
|---|---|
| `McpServer::start` и `start_with_generation(config, wake, generation)` | Слушает только `127.0.0.1:<port>` (порт 0 — ошибка). Запускает четыре воркера `engine-mcp-N`. `wake` вызывается после постановки вызова в очередь |
| `McpServer::try_recv()` и `ToolCall` | Неблокирующее получение вызова. `ToolCall` несёт `name`, `arguments`, `deadline`, `required_permission`; `respond(ToolResult)` возвращает `false`, если ожидающего запроса уже нет; `is_abandoned()` истинно после deadline, когда воркер ушёл, клиент отключился или прислал `notifications/cancelled` |
| `McpServer::permissions`, `set_permissions`, `set_generation` | Меняют права и поколение без перезапуска listener; действуют на последующие запросы |
| `McpServer::shutdown` и `Drop` | Закрывают канал shutdown и вызывают `unblock()` у listener. Ожидающие вызовы получают 503. Join не выполняется |
| `ToolResult::text`, `json`, `image_png`, `error` | `json` даёт текстовый content и `structuredContent`; `image_png` — base64 `image/png`; `error` — `isError: true` |
| `SUPPORTED_PROTOCOL_VERSIONS` | Только `2025-11-25` |
| `VERSION` | `env!("CARGO_PKG_VERSION")`. В ответе `initialize` поле `serverInfo.version` — версия крейта `engine-mcp`, а не редактора; `serverInfo.name` — константа `rve-editor` |

## Транспорт

- Единственный путь — `/mcp`. Проверки идут в таком порядке: Bearer (401), `Host` (403), `Origin`, если он задан (403), путь (404), метод и media types (405 или 400).
- `POST` требует `Content-Type: application/json` и `Accept`, в котором перечислены оба типа `application/json` и `text/event-stream`. Ответы приходят как JSON. SSE-потока нет, поэтому `GET` отвечает 405. Уведомления получают 202 без тела.
- `DELETE` с `Mcp-Session-Id` завершает сессию.
- Тело больше 4 МиБ даёт 413. Пакетные JSON-массивы и синтаксически неверный JSON отклоняются с HTTP 400 и кодом `-32600` или `-32700`.
- `Host` принимает `127.0.0.1:<port>` и `localhost:<port>`. `Origin` принимает `http://` с теми же хостами. Это защита от DNS rebinding.
- Сервер хранит только `token_hash` (`McpConfig::token_hash`, `engine_mcp::token_hash` — blake3 в нижнем hex). Хеш предъявленного токена сравнивается с хранимым за постоянное время; предъявленный хеш вместо токена доступа не даёт. Схема `Bearer` не чувствительна к регистру. Токен — случайные 32 байта, поэтому хеша без соли достаточно.

## Сессии и версия протокола

- `initialize` без `Mcp-Session-Id` создаёт сессию: 16 случайных байт через `getrandom` в hex, id возвращается в заголовке `Mcp-Session-Id`. Клиентская версия принимается, если поддерживается. Иначе ответ содержит новейшую поддерживаемую версию, сейчас единственную `2025-11-25`. Заголовок `MCP-Protocol-Version` на `initialize` со значением вне списка даёт 400.
- В фазе `Initializing` сессия принимает только `notifications/initialized`, который переводит её в `Ready`. Другие методы получают JSON-RPC `-32002` со статусом 200. Повторный `notifications/initialized` тоже даёт `-32002`.
- Сессий не больше 64. При создании сверх лимита вытесняется сессия с самым давним обращением (общие часы `Shared::clock`, метка обновляется на каждом валидном запросе). Вытеснённый клиент получает 404 и переинициализируется.
- После `initialize` каждый запрос требует `Mcp-Session-Id` (без него 400, неизвестного 404) и `MCP-Protocol-Version`, совпадающий с версией сессии (иначе 400). Клиент получает 404 и переинициализируется, например после перезапуска listener.
- В фазе `Ready` доступны `ping`, `tools/list` и `tools/call`. Прочие методы — `-32601`.
- `tools/list` возвращает полный постоянный список независимо от прав. Описание каждого инструмента с правом, отличным от `Read`, заканчивается фразой `Requires permission: <флаг>.`. `capabilities.tools.listChanged` равен `false`: список не меняется во время сессии.
- `tools/call` с неизвестным именем даёт `-32602`. Инструмент с выключенным правом возвращает результат с `isError` и текстом о выключенном праве (HTTP 200).

## Очередь вызовов и поколение

- Воркер создаёт `ToolCall` с deadline «сейчас + 120 с», штампует текущее поколение, отправляет вызов в неограниченный канал flume и вызывает `wake`.
- Воркер ждёт ответа через `flume::Selector` на каналах ответа, shutdown и отмены, просыпаясь раз в `KEEPALIVE_INTERVAL` (1 с). Быстрый ответ уходит обычным JSON с кодом 200; shutdown — 503, deadline — 504, потерянный канал ответа — 500.
- Если ответа нет дольше интервала, воркер начинает chunked-ответ 200 `application/json` (`into_writer` tiny_http) и раз в интервал пишет `\n` — JSON допускает пробелы перед значением, поэтому тело остаётся одним JSON-RPC ответом. Ошибка такой записи значит, что клиент закрыл соединение: вызов помечается брошенным (обнаружение примерно за 2 с). После начала потока shutdown и deadline приходят JSON-RPC ошибкой `-32603` вместо HTTP-кода. HTTP/1.0 не поддерживает chunked: такое соединение не проверяется. tiny_http не даёт доступа к сокету, поэтому отключение определяется только записью.
- `notifications/cancelled` с `requestId` находит ожидающий вызов той же сессии в реестре `Shared::inflight` (ключ — id сессии и JSON-RPC id) и помечает его брошенным; ожидание заканчивается JSON-RPC ошибкой `-32800` «Request cancelled». Неизвестная или поздняя отмена игнорируется, как разрешает протокол; уже выполненную правку отмена не откатывает.
- Воркеров четыре, поэтому второй запрос обслуживается, пока первый ждёт хозяина. Лишние соединения ждут в очереди tiny_http.
- Хозяин опрашивает `try_recv` и отвечает через `respond`. `ToolCall::is_abandoned()` истинно после deadline, когда воркер перестал ждать (shutdown, deadline, отключение клиента) или клиент отменил вызов; `McpHost::drain` ([[Engine/RveEditor]]) такие вызовы не выполняет.
- Поколение — общий `AtomicU64`. Хозяин обновляет его через `set_generation` после каждого прохода. Вызов, поставленный под старым поколением, отклоняется без применения.

## Права

- `Permission` — `Read`, `EditScene`, `Assets`, `Play`, `Build`. `Read` всегда разрешён; остальные включаются флагами `Permissions`.
- Проверка идёт в два шага. Воркер отказывает в вызове с выключенным правом (ответ с `isError`, текст называет флаг). Хозяин повторно проверяет право по актуальному снимку непосредственно перед выполнением. Поэтому отзыв права после постановки в очередь останавливает выполнение.

## Остановка

- `shutdown` (явно или через `Drop`) закрывает канал shutdown, будит ожидающие воркеры (они отвечают 503) и вызывает `unblock()` у listener.
- Воркеры завершаются сами: цикл `recv_timeout` по 100 мс видит разрыв канала. Главный поток не ждёт join, поэтому выключение сервера и смена порта не блокируют UI.

## Решения и основания

- Сервер работает внутри процесса редактора и слушает только loopback: решение пользователя. Транспорт — Streamable HTTP без SSE; долгие ответы идут chunked JSON, чтобы обнаруживать отключение клиента. Синхронный `tiny_http` вместо tokio выбран в утверждённом плане; отдельного обоснования в исходниках нет.
- Порт, токен и права хранятся в настройках редактора, а не в проекте, потому что сервер живёт вместе с редактором: решение пользователя.

## Ограничения

- На Windows права файла `settings.json` (ACL) не задаются; файл не содержит секрета, потому что токен хранится только хешем (см. «Токен»).
- Нет TLS; защита обеспечивается только привязкой к loopback и проверками заголовков.
- Сессии существуют только в памяти процесса и теряются при перезапуске listener.
- Отмена и отключение останавливают только вызов, который ещё не выполнен или выполняется по шагам (`capture_view`); правка, уже применённая главным потоком, остаётся.
- Воркер, занятый чтением тела или отправкой ответа, держит listener после `shutdown`. Повторный bind на том же порту повторяется в окне 2 с (`REBIND_RETRY_WINDOW` в `editor/src/mcp/mod.rs`). Пока воркер держит listener, bind получает ошибку занятости; по истечении окна редактор показывает ошибку.
- Нет `tools/list_changed`, SSE и возобновляемых потоков. Stateless-ревизия протокола `2026-07-28` намеренно не объявляется.
- Проверено на Windows; macOS в этой работе не запускалась.

## Кисти тирейна

`terrain_brush` (EditScene) применяет мировой путь `[x, z]` общим ядром кистей и транзакцией begin/update/commit: одна запись Undo на мазок. Поддерживает raise, lower, smooth, flatten, noise, paint_layer, paint_foliage и erase_foliage. До изменений проверяет параметры, 1–1024 точки, максимум 4096 отпечатков и 64 чанка. Во время Play недоступен; точки вне тирейна ничего не меняют. Возвращает `changed_chunks` и `warnings`. Незавершённый UI-мазок сначала фиксируется. Ошибка любого отпечатка откатывает весь MCP-запрос через снимки чанков, без записи в историю.

Путь `terrain_brush` переводится из мировых X/Z вычитанием позиции объекта; `target_height` остаётся локальным. Необязательные hardness/spacing/noise_scale равны 0.5/0.25/10; Noise Scale по умолчанию совпадает с UI. Обработчик MCP проверяет `supports_surface_brushes` (число чанков + 16 ≤ 1024) для высот и слоёв тем же сообщением, что UI; растительность не ограничивается.


## Генерация тирейна

Terrain generation tools are hosted in `editor/src/mcp/terrain.rs`: `terrain_generate` and `terrain_generate_cancel` require EditScene; `terrain_generate_status` requires Read. Status and cancellation remain available during the terrain modal, with the same live permission recheck. Settings merge and asynchronous apply contracts are described in [[Engine/RveEditor#Генератор тирейна]].

`terrain_geo_import` requires both Assets (its declared permission) and EditScene (checked in the handler, because the import changes generator settings). Its contract is described in [[Engine/RveEditor#Импорт реальной местности]].
