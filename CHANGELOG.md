# CodeAtlas 0.6.2

[English](#en) · [Русский](#ru)

<a id="en"></a>

## Changes in 0.6.2

- **MCP behavioral annotations & 100% schema coverage:** All seven MCP tools now declare standard MCP safety annotations (`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`), 100% parameter descriptions, and concise tool-routing guidance while keeping prompt token overhead compact.
- **Container & registry packaging:** Added `glama.json`, `Dockerfile`, and `.dockerignore` for automated MCP registry inspection and containerized stdio usage.

## Changes in 0.6.1

- **Turn-1 `[excerpt]` in `L2` context:** `atlas_context` (`L2`, budgets `>= 900` BPE) now includes a budget-guarded, line-numbered `[excerpt]` for the primary `[read]` window so coding agents can answer or `apply_patch` directly without an extra shell file-read round-trip. Tight budgets automatically drop `[excerpt]` first.
- **Lower session token overhead:** Compacted the 7-tool MCP JSON schema by >50% and refined project/global agent guides to skip routine `atlas_memory` writes on localized bug fixes while upgrading `0.5.0`/`0.6.0` guide blocks seamlessly.
- **Polyglot search & AST analyzer (`ANALYZER_VERSION = 4`):** Added top-level `const` extraction for Go, Rust, TypeScript/JavaScript, and C# (`const` fields and expression-bodied `=>` properties), camelCase/subword boundary symbol matching (`autostart` → `SetAutoStart`, `occlusion` → `UpdatePreviewOcclusion`), filename-stem symbol boosting (`idle` → `cmd/labweb/idle.go`), multi-term protection against single-identifier hijack, and secondary focus `[read]` coverage.
- **Early `.codeatlas/.gitignore` creation & Desktop polish:** `.codeatlas/.gitignore` is now written before SQLite opens `index.db-shm` (preventing bundler watcher races during first indexing), alongside the post-`0.6.0` repository selection and agent modal UI refinements.

## Changes in 0.6.0 (since 0.5.0)

**Removing a repository from Desktop now keeps its index and memory.** Use **Manage project data** to rebuild the index or explicitly delete project data. Review the affected paths before confirming.

### Upgrade

1. Quit Desktop and stop any running CodeAtlas MCP servers. Copy `.codeatlas/memory/` outside each project. In 0.5.0, uncheck **Delete .codeatlas folder in repo** if you remove a project from the list.
2. Update Desktop and the CLI together. For portable installs, replace the entire extracted directory, including `models`. Check the executable path in your MCP client.
3. Reopen the project, wait for indexing and use **Agents → Check server**. Restart the client and try `atlas_context` for a known symbol. The same seven MCP tools are available in indexed projects.

### Search and context

- L2 read ranges keep the action and its event handler together. Ranking better distinguishes a setting change from a status display and finds window actions in their handlers.
- The default still batches symbol embeddings. **Stable symbol vectors** processes symbols individually and triggers a vector refresh when switched. It can change ranking, indexing time and token use.
- The BPE budget still allows one minimal location when a positive budget cannot fit the path. A zero budget returns empty ACF. Metrics separate suggested reading from measured sessions and show overruns.

### Desktop

- Use English or Russian, keep separate searches and context results when changing tabs, and navigate controls with the keyboard. Closing the window keeps enabled watchers running. **Quit** stops them.
- Manage up to 50 projects. Search, pin, group and filter repositories, inspect watcher failures, and pause, resume or update an explicit selection.
- Explore callers, impact, tests and paths between symbols. Navigate back and forward with the camera position preserved. Save named views, inspect directed relationships from the keyboard and export the frame or loaded graph to PNG.

### Memory and Git

- New project memory stays local by default. Existing ignore rules are preserved. Choose Personal, Shared or Disabled per project. Sharing applies to whole selected files and their future edits. Previously tracked files remain in Git history.
- Edit, archive and restore notes with conflict checks. Export memory to a private location and preview a restore before applying it. Backups are unencrypted and exclude the source tree and index.

### Clients and diagnostics

- Preview client configuration changes, retry failed writes separately and disconnect verified integrations. Review PATH and agent instructions independently.
- Run `codeatlas status`, `codeatlas doctor` and `codeatlas setup --verify --client codex`. Use `codeatlas uninstall --dry-run` to review remaining data.
- Activity logging is local and off by default. It records call metadata without query text or source code. A successful server check and an actual agent call are tracked separately.
- Updated `serde_json`, `rusqlite` with bundled SQLite, and the Vite development toolchain.

[English guide](README.md)

---

<a id="ru"></a>

## Что изменилось в 0.6.2

- **MCP-аннотации безопасности и 100% покрытие схем параметров:** все семь инструментов MCP теперь объявляют стандартные флаги поведения (`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`), полные краткие описания каждого параметра и подсказки по выбору инструмента при сохранении компактного расхода токенов.
- **Контейнеризация и реестры MCP:** добавлены `glama.json`, `Dockerfile` и `.dockerignore` для автоматической инспекции в каталогах MCP и запуска сервера по `stdio` в контейнере.

## Что изменилось в 0.6.1

- **Блок `[excerpt]` с номерами строк прямо в `L2`:** при стандартном бюджете (`>= 900` BPE) `atlas_context` сразу включает компактный нумерованный срез `[excerpt]` для главного окна `[read]`, позволяя агенту отвечать или применять `apply_patch` без лишнего чтения файла через оболочку. При малом бюджете `[excerpt]` отбрасывается первым.
- **Меньше расход токенов в сессиях агентов:** JSON-схема 7 инструментов MCP сжата более чем вдвое; обновлённые проектные и глобальные инструкции `AGENTS.md` / `CLAUDE.md` / `GEMINI.md` исключают лишний ход записи в `atlas_memory` на мелких локальных правках и автоматически обновляют блоки версий `0.5.0`/`0.6.0`.
- **Кросс-языковой поиск и анализатор (`ANALYZER_VERSION = 4`):** добавлено извлечение констант верхнего уровня в Go, Rust, TypeScript/JavaScript и C# (`const`-поля и вычисляемые `=>`-свойства), поиск символов по границам `camelCase` и слитным подсловам (`autostart` → `SetAutoStart`, `occlusion` → `UpdatePreviewOcclusion`), буст символов по имени файла (`idle` → `cmd/labweb/idle.go`), защита многословных запросов от перехвата одиночным именем класса и окна `[read]` для вторичных символов `[focus]`.
- **Защита от гонок сборщиков и доработки UI/документации:** внутренний `.codeatlas/.gitignore` теперь создаётся до открытия SQLite `index.db-shm`; синхронизирован русский перевод `README.ru.md` и прямые ссылки загрузки.

## Что изменилось в 0.6.0 (с 0.5.0)

**При удалении репозитория из списка Desktop сохраняет индекс и память.** Для очистки индекса или явного удаления данных открой **Управление данными**. Перед подтверждением проверь список путей.

### Как обновиться

1. Полностью закрой Desktop и останови серверы MCP CodeAtlas. Скопируй `.codeatlas/memory/` каждого проекта за пределы репозитория. Если убираешь проект из списка в 0.5.0, сними флажок **Delete .codeatlas folder in repo**.
2. Обнови Desktop и CLI вместе. Для переносимой версии замени всю распакованную папку, включая `models`. Проверь путь к программе в настройках MCP-клиента.
3. Открой проект, дождись индексации и выбери **Агенты → Проверить сервер**. Перезапусти клиент и вызови `atlas_context` для знакомой функции. В проиндексированных проектах доступны те же семь инструментов MCP.

### Поиск и контекст

- В L2 рекомендуемые строки чтения охватывают обработчик события вместе с действием. Поиск лучше различает изменение настройки и показ её состояния, находит действия в обработчиках окна.
- По умолчанию векторы вычисляются пакетами. Опция **Стабильные векторы символов** включает поштучную обработку. При переключении векторы пересчитываются. Порядок результатов, время индексации и расход токенов могут измениться.
- Если положительного бюджета BPE не хватает даже на путь, сохраняется одна минимальная координата. При нулевом бюджете ACF пуст. В метриках оценка чтения отделена от замеров реальных сессий, виден перерасход.

### Desktop

- Интерфейс доступен на русском и английском. Поиск и контекст сохраняют результаты при смене вкладок. Улучшена навигация с клавиатуры. При закрытии окна наблюдение продолжается, для полной остановки нажми **Выйти**.
- В списке до 50 проектов доступны поиск, закрепление, группировка и фильтры. Видны ошибки наблюдения. Можно приостановить, возобновить или обновить выбранные проекты.
- В графе можно найти вызывающие функции, связанные тесты, возможные последствия изменения и путь между символами. При переходах назад и вперёд сохраняется положение камеры. Добавлены именованные виды, выбор направленных связей с клавиатуры и экспорт кадра или загруженного графа в PNG.

### Память и Git

- Память новых проектов по умолчанию остаётся локальной. Существующие правила исключения сохраняются. Для каждого проекта доступны режимы «Личная», «Общая» и «Отключена». Общий доступ охватывает выбранные файлы целиком и будущие изменения. Уже опубликованные данные остаются в истории Git.
- Заметки можно редактировать, архивировать и восстанавливать с проверкой конфликтов. Перед импортом доступен просмотр изменений. Резервные копии не зашифрованы, исходный код и индекс в них не входят.

### Подключение и диагностика

- Перед применением видны изменения настроек клиента. Можно повторить только неудачные операции записи и отключить проверенные интеграции. Изменения PATH и инструкций агента выбираются отдельно.
- Для диагностики добавлены `codeatlas status`, `codeatlas doctor` и `codeatlas setup --verify --client codex`. Команда `codeatlas uninstall --dry-run` показывает, какие данные останутся.
- Локальный журнал по умолчанию выключен. Он хранит метаданные вызовов без текста запросов и исходного кода. Проверка сервера и реальный вызов агента учитываются отдельно.
- Обновлены `serde_json`, `rusqlite` со встроенной SQLite и инструменты разработки Vite.

[Руководство на русском](README.ru.md)
