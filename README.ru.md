<div align="center">

<img src="apps/desktop/icons/icon.png" alt="CodeAtlas Logo" width="84" height="84" />

# CodeAtlas

**AST-граф кода, умный упаковщик контекста и память проекта — MCP-сервер для ИИ-агентов (работает локально)**

[![Release](https://img.shields.io/github/v/release/Sovai-0/CodeAtlas?label=release&color=166b83)](https://github.com/Sovai-0/CodeAtlas/releases)
[![Build](https://img.shields.io/github/actions/workflow/status/Sovai-0/CodeAtlas/build.yml?label=build)](https://github.com/Sovai-0/CodeAtlas/actions)
[![Platforms](https://img.shields.io/badge/platform-Windows%20%7C%20macOS%20%7C%20Linux-237557)](#быстрый-старт-за-30-секунд)
[![Runtime](https://img.shields.io/badge/runtime-Local%20%C2%B7%20Offline%20ONNX-2d3544)](SECURITY.md)
[![License](https://img.shields.io/badge/license-Apache--2.0%20with%20Commons%20Clause-4c566a)](LICENSE)
[![CodeAtlas MCP server](https://glama.ai/mcp/servers/Sovai-0/CodeAtlas/badges/score.svg)](https://glama.ai/mcp/servers/Sovai-0/CodeAtlas)

[**English (README.md)**](README.md) · **Русский**

CodeAtlas даёт **OpenCode, Claude Code, OpenAI Codex, Antigravity, Cursor, Windsurf и VS Code** структурный контекст проекта. Индексация и поиск работают локально без API-ключей.

<br />

<img src="docs/hero-banner.svg" alt="Архитектура CodeAtlas и ACF-пакет первого хода" width="100%" />

</div>

---

## Зачем нужен CodeAtlas?

Современные ИИ-агенты пересылают всю накопленную историю чата (30 000 – 150 000+ токенов) на **каждом вызове инструмента**. Когда агент делает 8–15 слепых вызовов `rg` / `grep` и выгружает в контекст целые файлы по 500–800 строк — особенно когда задача сформулирована по симптомам или на русском языке, а код написан на английском — он сжигает лимит подписки и пропускает межфайловые связи.

**CodeAtlas заменяет слепой перебор одним локальным вызовом `atlas_context` (~400–1 100 реальных BPE-токенов `o200k_base`):**
- **AST-выровненные окна чтения `[read]`:** точные диапазоны строк `файл:начало-конец` по реальным границам функций Tree-sitter.
- **Сквозные цепочки `[chain]` и однострочные доказательства `[proof]`:** трассировка от HTTP-роута или фронтенд-обёртки до бизнес-логики, записи в БД и существующего интеграционного теста с ключевыми условиями (`if`) и проверками (`assert`/`expect`).
- **5-сигнальный гибридный + оффлайн мультиязычный семантический поиск:** объединяет точные идентификаторы кода, морфологический SQLite FTS5 BM25, **вшитую квантованную INT8 ONNX-модель `multilingual-e5-small`** (понимает запросы на русском, английском и десятках других языков без словарей и облака), соседство графа и якоря памяти через Reciprocal Rank Fusion (RRF).
- **Долгосрочная память проекта и координация агентов (`.codeatlas/memory/`):** хранит `decisions.jsonl`, `solved_bugs.jsonl` и `conventions.json` с автоматической проверкой актуальности сигнатур символов (`!verify:signature_changed`), а также AST-дельту изменений сессии (`atlas_delta`).
- **Глобальный режим «поставил и забыл»:** одна запись `codeatlas serve` без жёстко зашитого `--project` работает во всех ваших репозиториях (через обход `<cwd>`, авто-поиск вложенных репозиториев в мульти-репо папках, `MCP roots/list` и общий реестр проектов), а в непроиндексированных папках отдаёт **`0` инструментов** и никогда не создаёт `.codeatlas/` без вашего ведома.

### Результаты замеров

[CodeAtlas 0.4.3](VERIFICATION.md#historical-shell) — на 40–57% меньше исследовательских shell-команд в 18 запусках Codex на трёх репозиториях. Объём stdout снизился с 26,8 до 14,8 КБ (примерно на 45%). Эти показатели относятся только к работе с оболочкой.

[CodeAtlas 0.5.0](VERIFICATION.md#paired-results) — все 12 запусков Codex на одном публичном репозитории. Обе стороны прошли пять из шести проверок. Из пяти успешных пар в двух с CodeAtlas ушло меньше суммарных токенов, в трёх больше. Данных о стоимости нет.

[Замер контекста](VERIFICATION.md#retrieval-baseline) · [Как повторить](VERIFICATION.md#reproduce-metrics)

---

## Быстрый старт за 30 секунд

### 1. Скачайте CodeAtlas
Выберите готовый пакет под вашу ОС на странице [**GitHub Releases**](https://github.com/Sovai-0/CodeAtlas/releases):

| Платформа | Десктоп + фоновый вотчер в трее + CLI | Портативный архив CLI + оффлайн ONNX |
| --- | --- | --- |
| **Windows x64** | `CodeAtlas_<ver>_x64-setup.exe` | `codeatlas-windows-x64.zip` |
| **macOS (Apple Silicon)** | `CodeAtlas_<ver>_aarch64.dmg` | `codeatlas-macos-arm64.tar.gz` |
| **Linux x64** | `CodeAtlas_<ver>_amd64.deb` | `codeatlas-linux-x64.tar.gz` |

И установщик Desktop, и портативный архив уже содержат внутри бинарник `codeatlas` (CLI + MCP-сервер) **и** квантованную оффлайн-модель `multilingual-e5-small` INT8 — скачивать Python или модели из интернета при работе не требуется.

### 2. Проиндексируйте ваши репозитории
- **Remove from list** останавливает наблюдение Desktop за указанной папкой. Индекс, память проекта и настройки остаются на диске. Папку можно добавить снова.
- Для очистки базы SQLite и её журналов откройте проект и выберите **Manage project data… → Clear index only**. Память, настройки, правила Git, выгрузки и история сохранятся. Для пересборки нажмите **Index**. Номер ревизии продолжится с сохранённого значения, чтобы кеш прежней сессии не скрыл новый контекст.
- В **Delete project data** проверьте перечень файлов и количество активных и архивных записей. Выберите приватную папку вне проекта и введите `DELETE`. Перед удалением перечисленных файлов Desktop создаст и проверит незашифрованную копию памяти. Настройки, отчёты, история сессий и задачи агентов в копию не входят. Если они нужны, сохраните их отдельно. Файлы вне списка, правила Git, служебные файлы блокировок и каталоги останутся.
- Если база занята, закройте другой клиент и повторите проверку. Принудительной очистки нет. При выборе **Also remove from list** приложение уберёт карточку только после успешной очистки. При сбое сохранения списка карточка останется доступной. Для пропавшей папки используйте **Remove from list**.
- **Через Desktop-приложение:** откройте **CodeAtlas**, нажмите **+ Add repositories…** (поддерживается мультивыбор папок через `Ctrl+Click` / `Cmd+Click`). CodeAtlas проиндексирует до 50 репозиториев в `<repo>/.codeatlas/index.db` и будет в реальном времени отслеживать изменения файлов из системного трея.
- **Или через терминал (CLI):**
  ```sh
  codeatlas --project /path/to/your-repo index
  ```

### Память проекта и Git

В новых Git-проектах `.codeatlas/` по умолчанию остаётся локальной. При первой инициализации CodeAtlas получает у Git путь к `info/exclude` и добавляет правило для выбранной папки. У связанных рабочих деревьев (worktree) этот файл общий. Правило действует в них по тому же относительному пути. Старые правила и уже отслеживаемые файлы сохраняются.

- Выполните `codeatlas memory status` в проекте или раскройте **Project memory** в Desktop. Перед коммитом проверьте количество отслеживаемых и доступных для добавления файлов. Проверка правила для решений относится к `decisions.jsonl`. У других файлов правила могут отличаться.
- Кнопка **Open memory folder** открывает `.codeatlas/memory/`. Перестроение индекса не восстановит память. Перед переносом перезапустите старые процессы Desktop и MCP, чтобы все использовали общую блокировку.
- На вкладке **Memory** можно отфильтровать решения, исправленные ошибки, известные проблемы и соглашения. Нажмите на привязку, чтобы открыть исходник. Правка текста сохраняет прежние привязки. После проверки изменившегося кода обновите индекс и явно примите новые версии символов или замените привязки.
- **Refresh** загружает изменения других авторов. При конфликте сохранения черновик остаётся в редакторе. Разные решения с общей привязкой отмечаются для проверки без автоматического объединения. **Archive** исключает запись из активного контекста. В фильтре статуса выберите **Archive** для восстановления или окончательного удаления с подтверждением. Для возможности отката заранее экспортируйте память.
- Правила соглашений хранят только текст. Старые сборки могут отклонить файлы и копии с архивными правилами. Перед архивацией соглашений обновите все процессы, которые пишут в память. Архитектурные границы и предпочтительные шаблоны доступны для чтения.
- В **Project memory → Export memory** выберите приватную папку вне проекта. Проверенный JSON без шифрования содержит решения, исправленные ошибки, известные проблемы, архивные записи и соглашения. Не публикуйте его в Git. Исходные файлы, индекс, журналы и настройки агентов в копию не входят.
- **Import memory** открывает предпросмотр. Используйте только доверенные копии. Для каждого конфликта выберите **Keep current** (оставить текущую запись) или **Use incoming** (взять из копии). Соглашения сравниваются целиком. По умолчанию локальные записи сохраняются. Восстановление начнётся после выбора папки для автоматической резервной копии. Если у проекта ещё нет индекса, постройте его после импорта.
- После прерывания снова откройте тот же файл для завершения или импортируйте резервную копию для отката. **Exact recovery** удалит записи, которых нет в копии, и применит все входящие версии. Сначала проверьте список удалений. Повреждённые или неподдерживаемые записи блокируют восстановление.
- Вне Git и при сбое записи локального правила новая папка получает внутреннее исключение. При предупреждении проверьте `git status --porcelain` и `git ls-files -- .codeatlas/memory` до добавления файлов в Git.
- Для сборщиков, читающих только корневой `.gitignore`, выберите **Preview .gitignore**, затем **Apply rule**. В CLI выполните `codeatlas git-ignore`, проверьте путь и изменения, затем подставьте полученный токен в `codeatlas git-ignore --apply <token>`. В файл проекта добавится `/.codeatlas/`. Перед коммитом проверьте влияние на общую память.

### 3. Подключите ИИ-агентов
- **В Desktop** откройте **Connect Agents & CLI**. Чтобы зарегистрировать `codeatlas serve`, нажмите **Connect** у нужного клиента или **Connect all detected** для всех обнаруженных. Добавление CLI в `PATH` и установка глобальных инструкций выполняются отдельно.
- Проверьте список получателей, пути и изменения. Снимите лишние отметки и нажмите **Apply selected**. Для ручной настройки есть **Copy**. Кнопка **Disconnect** удаляет неизменённую запись, созданную этой установкой. Локальные инструкции удаляются в **Project instructions**, глобальные блоки и PATH отдельно в **Connect Agents & CLI**.
- При ошибке чтения или ожидании дольше 10 секунд нажмите **Retry**. Если удалось сохранить только часть настроек, **Retry failed** покажет новый предпросмотр только для неудачных записей. При закрытии окна начатая запись продолжится.
- Откройте проект и выберите **Connect MCP → Check server**. Desktop запустит встроенный CLI в этой папке, проверит обмен по MCP и список инструментов. Распознанная конфигурация сама по себе не подтверждает работу сервера. Без индекса Codex может получить ноль инструментов. Постройте индекс или выберите индексированный проект.
- Desktop показывает, где нашёл `codeatlas` в своём PATH. У клиента PATH может отличаться. Существующие записи сохраняются. Исправьте конфликт вручную и нажмите **Reload settings**. Перезапустите клиент, откройте новую сессию и попросите «Найди точку входа с помощью atlas_context». Проверка из Desktop не подтверждает активность агента.
- **Или одной командой в терминале:**
  ```sh
  # Автоматически найти установленные агенты (OpenCode, Codex, Claude Code, Antigravity, Cursor, Windsurf, VS Code),
  # добавить `codeatlas` в PATH пользователя и прописать глобальные правила работы с контекстом:
  codeatlas setup --global-guide --add-path

  # Либо точечно под конкретный агент (бережно дополняет существующий конфиг, не затирая ваши настройки):
  codeatlas setup --client opencode
  codeatlas setup --client claude
  codeatlas setup --client codex
  ```

Для предпросмотра используйте `codeatlas setup --client codex --dry-run` или `codeatlas disconnect --client codex --dry-run`. Чтобы применить именно проверенный вариант, замените `--dry-run` на `--apply TOKEN`. Без этих флагов команда сразу применит заново рассчитанные изменения. Отдельные варианты предпросмотра — `disconnect --global-guide codex --dry-run`, `disconnect --project-guide agents --dry-run` и `disconnect --path --dry-run`. После изменений перезапустите клиенты и обновите окружение терминала.

Сведения о добавленных элементах хранятся локально в папке `integrations/` каталога настроек приложения. Храните их приватно. Старые и изменённые вручную записи, а также неподдерживаемые форматы вроде JSON с комментариями могут потребовать ручной проверки. Повторная установка не присваивает существующие записи. Перед удалением PATH проверяются конфиги поддерживаемых клиентов. Отдельно проверьте свои скрипты и другие приложения.

`codeatlas uninstall --dry-run` показывает подключения и сохраняемые данные зарегистрированных проектов. Укажите `--project DIR` для дополнительного проекта. Отдельно отключите нужные интеграции, остановите Desktop и MCP, затем используйте штатное удаление ОС или удалите portable-папку. Индексы и память проектов сохраняются.

---

## Справочник ручной настройки MCP

Во всех агентах используется **одна глобальная запись `codeatlas serve`** (без привязки к одному пути `--project`). После добавления в `PATH` достаточно указать `"codeatlas"` (либо полный путь к бинарнику).

<details open>
<summary><b>OpenCode</b> (<code>~/.config/opencode/opencode.json</code>)</summary>

```json
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "codeatlas": {
      "type": "local",
      "command": ["codeatlas", "serve"],
      "enabled": true
    }
  }
}
```
</details>

<details>
<summary><b>Claude Code</b> (<code>~/.claude.json</code> или через CLI)</summary>

```sh
claude mcp add --scope user --transport stdio codeatlas -- codeatlas serve
```

Или в `~/.claude.json`:
```json
{
  "mcpServers": {
    "codeatlas": {
      "type": "stdio",
      "command": "codeatlas",
      "args": ["serve"]
    }
  }
}
```
</details>

<details>
<summary><b>OpenAI Codex CLI &amp; Desktop</b> (<code>~/.codex/config.toml</code>)</summary>

```toml
[mcp_servers.codeatlas]
command = 'codeatlas'
args = ['serve']
```
</details>

<details>
<summary><b>Google Antigravity / Cursor / Windsurf / Claude Desktop</b></summary>

- **Antigravity:** `~/.gemini/antigravity/mcp_config.json`
- **Cursor:** `~/.cursor/mcp.json`
- **Windsurf:** `~/.codeium/windsurf/mcp_config.json`
- **Claude Desktop:** `%APPDATA%/Claude/claude_desktop_config.json` (Windows) или `~/Library/Application Support/Claude/claude_desktop_config.json` (macOS)

```json
{
  "mcpServers": {
    "codeatlas": {
      "command": "codeatlas",
      "args": ["serve"]
    }
  }
}
```
</details>

<details>
<summary><b>VS Code / GitHub Copilot MCP</b> (<code>User/mcp.json</code>)</summary>

```json
{
  "servers": {
    "codeatlas": {
      "type": "stdio",
      "command": "codeatlas",
      "args": ["serve"]
    }
  }
}
```
</details>

### Инструкции для агентов (`AGENTS.md` / `CLAUDE.md` / `GEMINI.md`)

Чтобы агент начинал навигацию с `atlas_context` и читал точечные окна `[read]` вместо выгрузки файлов целиком, установите маркированный блок `<!-- codeatlas:begin -->` локально в репозиторий или глобально:

```sh
# В конкретный проект (AGENTS.md, CLAUDE.md или GEMINI.md):
codeatlas --project /path/to/repo install-guide --confirm agents

# Глобально (~/.codex/AGENTS.md, ~/.claude/CLAUDE.md, ~/.config/opencode/AGENTS.md, ~/.gemini/GEMINI.md):
codeatlas install-guide --global --confirm detected
```

---

## 7 инструментов MCP

CodeAtlas намеренно удерживает компактную поверхность из **7 инструментов**, чтобы JSON-схемы не раздували системный промпт агента:

| Инструмент | Назначение |
| --- | --- |
| **`atlas_context`** | **Главный инструмент первого хода.** Собирает прогрессивный контекст задачи `L0`–`L4` под строгий бюджет BPE (`[read]`, `[chain]`, `[proof]`, `[focus]`, радиус влияния `hub:N`, релевантные записи `[memory]` и дельту сессии). |
| **`atlas_inspect`** | Точечная инспекция символа, роута, файла или модуля: поток выполнения (`mode="flow"`), кратчайший путь между двумя символами `A <-> B` (`mode="path"` с параметром `to`), радиус влияния (`"impact"`), `"callers"`, `"callees"`, `"deps"`, `"tests"`, `"symbol"`. |
| **`atlas_search`** | Быстрый 5-сигнальный гибридный поиск RRF (`"all"`, `"symbol"`, `"semantic"`) без тяжёлых простыней кода. |
| **`atlas_delta`** | Возвращает только AST-изменения символов, сигнатур, архитектуры и тестов с указанной ревизии или водяного знака сессии. |
| **`atlas_memory`** | Запись, поиск и архивация долгосрочной памяти проекта (`decision`, `solved_bug`, `known_issue`, `convention`) с привязкой к символам кода. |
| **`atlas_handoff`** | Передача подзадач (`T-001`) с готовым контекстом и отслеживанием блокировок файлов между несколькими агентами. |
| **`atlas_refresh`** | Инкрементальное досканирование изменившихся файлов (`mtime + size` stat-skip + параллельный Rayon AST + батчинг ONNX). |

---

## Поддерживаемые языки и фреймворки

- **Языки программирования и шейдеры (Tree-sitter AST + межфайловый резолвер):**
  - **TypeScript / TSX и JavaScript / JSX** — ES-модули, barrel re-exports (`export * from`), JSONC `tsconfig.json` `paths` и `baseUrl`, Next.js App Router и Server Actions, фронтенд API-вызовы (`apiPost('/api/...')` -> `route.ts`), методы типизированных объектов, привязка тестов Vitest / Jest / Playwright.
  - **Rust** — мультикрейтовые Cargo workspaces (`::` вызовы между крейтами, `use`-деревья, `pub use` / `pub mod`, команды Tauri `#[tauri::command]`, тесты `#[test]`).
  - **Go** — пакеты `go.mod`, соседние файлы одного пакета, методы ресиверов `func (s *Store) Method(...)`, вывод типов локальных переменных (`s := pkg.NewStore(...)`), HTTP-роуты `HandleFunc`, `*_test.go`.
  - **Python** — относительные и пакетные импорты, реэкспорты `__init__.py`, роуты FastAPI, `pytest` / `unittest`.
  - **Java, Kotlin и C#** — пакеты и пространства имён, статические и пакетные вызовы `ClassName.method()`, построение цепочек между методами при запросах по именам классов, `.csproj` и Gradle.
  - **C / C++**, **SQL и Prisma** (чтение/мутации моделей БД), **Bash / Shell** (shebang `#!`, `source`), **PowerShell** (`Import-Module`), **HLSL и GLSL**.
- **DevOps, конфиги и разметка:**
  - `Dockerfile`, `Caddyfile`, `systemd` (`.service`, `.timer`, `.socket`, `.mount`), `.ini` / `.properties`, `.xml`, `.toml`, `.yaml`, `.json`, `.html`, `.css`, `.md`, `.cmd` / `.bat`, а также скрипты без расширения по `#!`.

---

## Первый запуск (SmartScreen, Gatekeeper и проверка `SHA256SUMS.txt`)

Все релизы CodeAtlas собираются прозрачно в GitHub Actions и снабжены файлом контрольных сумм `SHA256SUMS.txt`.

- **Проверка контрольной суммы:**
  - Windows (PowerShell): `Get-FileHash .\CodeAtlas_*_x64-setup.exe -Algorithm SHA256`
  - macOS / Linux: `shasum -a 256 codeatlas-*`
- **Windows SmartScreen:** open-source сборки пока не подписаны платным EV-сертификатом. Если при первом запуске появится окно защитника Windows SmartScreen, нажмите **Подробнее (More info)** → **Выполнить в любом случае (Run anyway)**.
- **macOS Gatekeeper:** после переноса `CodeAtlas.app` в `/Applications` снимите атрибут карантина одной командой, если macOS предупредит о неподписанном приложении:
  ```sh
  xattr -cr /Applications/CodeAtlas.app
  ```

---

## Сборка из исходников

```sh
# 1. Скачать и проверить квантованную INT8 ONNX-модель multilingual-e5-small (~118 МБ)
python scripts/stage_model.py

# 2. Установить зависимости UI и собрать фронтенд
npm --prefix ui ci
npm --prefix ui run build

# 3. Прогнать все автотесты Rust workspace
cargo test --workspace --locked

# 4. Собрать release CLI/MCP и выполнить end-to-end smoke-тест протокола MCP
cargo build --release --locked -p codeatlas
python scripts/smoke.py target/release/codeatlas

# 5. (Опционально) Собрать нативный десктопный установщик (.exe / .dmg / .deb)
npm --prefix ui run desktop -- build
```

---

## Приватность, безопасность и лицензия

- **Локальная работа и редактирование секретов по умолчанию:** никакой телеметрии и сетевых запросов, автоматическая фильтрация `.env`, приватных ключей и токенов до попадания в индекс, защита от обхода симлинков. Подробнее — в [`SECURITY.md`](SECURITY.md).
- **Лицензия:** распространяется по лицензии **Apache License, Version 2.0 с условием Commons Clause License Condition v1.0** ([`LICENSE`](LICENSE) · [`NOTICE`](NOTICE) · [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md)).
  Вы и ваша компания можете свободно и бесплатно использовать, дорабатывать, форкать и распространять CodeAtlas для личных и корпоративных задач с сохранением указания авторства (`Sovai-0`), но без права перепродавать сам CodeAtlas как коммерческий продукт или платный облачный сервис.
