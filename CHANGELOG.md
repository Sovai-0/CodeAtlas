# CodeAtlas 0.6.0

[English](#en) · [Русский](#ru)

<a id="en"></a>

## Changes since 0.5.0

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

## Что изменилось с 0.5.0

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
