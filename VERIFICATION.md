# Верификация CodeAtlas 0.3.0 (AI Context OS)

## 0. Что изменено и замерено в 0.3.0 (scripts/agent_bench.py на saas-booking-monolith)

| Сценарий | 0.2.3 (до) | 0.3.0 (после) |
| --- | --- | --- |
| **1. Точный путь** (src/orders/transitions.ts) | 1101 мс, без [chain], без теста | **222 мс (~5x быстрее)**, [chain] (POST → changeOrderStatus → canTransition) + тест |
| **2. Точный path:symbol** (	ransitions.ts:changeOrderStatus) | 1115 мс, без [chain] | **211 мс (~5.3x быстрее)**, [chain] + прямой тест |
| **3. Симптом на русском** (*«почему слетает авторизация и сессия»*) | 1224 ток (превысил 1200), лишняя память | **879–1191 ток (<= 1200)**, нитка equirePlatformPage → getCurrentActor → loadActor → Company + session-expiry.int.test.ts:112 (против 1938 ток у g на одном CLAUDE.md) |
| **4. Сквозной поток отмены** (*«от HTTP-роута до базы и чем проверить»*) | 1294 ток (превысил 1200), has_chain=false, 	est=false | **1165 ток (<= 1200)**, сквозная нитка POST → cancelOrderByToken → commitStatusChange → applyStatusChange → writeAudit + order-events.int.test.ts:205 |
| **6. Жёсткий бюджет max_tokens=120** (0 совпадений и совпадение) | **Ошибка / пробитие лимита** (~164–487 ток) | **110 / 110 BPE-токенов (100% <= 120)**, координаты сохранены |
| **7. Локальная правка файла поверх context_cache** | Ложный stale=0 (alse) | **Честный stale=1 (	rue)** + метка !stale на файле |
| **8. Повтор с тем же session_id** | .0% экономии (дубль полного ответа) | **−93.2% токенов** (epeat=1 с сохранением ключевых path:start-end на случай /compact) |

> **0.2.3 / 0.2.2:** глобальный режим codeatlas serve без --project — пустой 	ools/list для codex-mcp-client в непроиндексированных папках, изоляция по границе .git и защита при удалении .codeatlas на лету.

## 1. Автотесты и проверка протокола

- **Rust workspace (`cargo test --locked`):** пройдены все модульные и интеграционные тесты (`atlas-engine`, `atlas-core`, `codeatlas`, проверка `codeatlas-desktop`):
  - 19 грамматик Tree-sitter + извлечение однострочных сигнатур (`signature`), doc-комментариев (`doc`), стабильных хешей `sig_hash` / `body_hash` и транзитивное разрешение barrel re-exports (`export { x } from './y'`, `export * from './y'`, Python `__init__.py`).
  - Инкрементальное обновление SQLite v2 с параллельным парсингом (`rayon`), `mtime+size` stat-skip и безопасным откатом транзакции при отмене.
  - Оффлайн семантический поиск (`multilingual-e5-small` INT8 через `ort` + `tokenizers`): русскоязычный симптомный запрос находит английские функции без общих слов и без захардкоженного словаря, приоритизируя исполняемый код над Markdown-документацией.
  - Разрешение составных целей `path:symbol` и `path:line` в `atlas_inspect`, а также ранжирование production-вызовов выше тестовых файлов (`.test.` / `.spec.`).
  - Постоянная память проекта (`.codeatlas/memory/*.jsonl`) с автоматической проверкой протухания символьных якорей (`!verify:signature_changed`).
  - AST Symbol Delta (`atlas_delta`) с проверкой водяных знаков сессий (`session_verified`) и передача пакетных задач между агентами (`atlas_handoff` `T-001` + `runtime/locks.json`).
- **Smoke-тест (`scripts/smoke.py`):** проверены CLI (`json` и `acf`), смена Git-веток и все **7 инструментов MCP** (`atlas_context`, `atlas_inspect`, `atlas_search`, `atlas_delta`, `atlas_memory`, `atlas_handoff`, `atlas_refresh`) без двойного дублирования `structuredContent`.
- **Desktop & NSIS Installer (`CodeAtlas_0.2.1_x64-setup.exe`):** исправлены все 4 бага десктопной версии (`tauri-plugin-single-instance` + клик по иконке в трее, сохранение `auto_update` в `projects.json` вне `.codeatlas/`, команда `remove_project` с остановкой `notify`-вотчера, устранение артефактов `.legend` при полноэкранном режиме и ресайзе окна WebView2). В установщик вшиты и `codeatlas.exe`, и локальная квантованная модель `models/multilingual-e5-small-int8/`.

## 2. Бенчмарк на трёх реальных репозиториях (изолированные копии, `o200k_base` BPE)

Замеры выполнены скриптом `scripts/agent_bench.py` на чистых временных копиях без модификации исходных рабочих деревьев (бюджет `1500` BPE-токенов, уровень `L2` ACF):

| Репозиторий | Файлы | Символы | ONNX-векторы | Холодный индекс (с ONNX) | Холостой `update` | Recall CodeAtlas v0.3.0 | Recall `rg` | BPE-токены CodeAtlas | BPE-токены `rg` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **CodeAtlas** (Rust + TS/React) | 58 | 660 | 452 | 6.67 с | **39 мс** | **7 / 7 (100%)** | 1 / 7 (14%) | ~2 900 – 4 644 | 4 366 |
| **native-desktop-client** (C++ + TS + Python) | 61 | 310 | 160 | 2.79 с | **42 мс** | **4 / 5 (80%)** | 0 / 5 (0%) | **2 799 (−47.9%)** | 5 371 |
| **saas-booking-monolith** (Next.js + TS + Prisma) | 1 247 | 9 134 | 5 897 | 68.38 с | **94 мс** | Находит `order-commit.ts`, `status.ts`, `transitions.ts`, `auth-session.ts`, `route.ts` | 0 / 15 (0%) | **6 987 (−21.5% к `rg`, −70.4% к v0.1.0)** | 8 895 |

### Сравнение `saas-booking-monolith`: CodeAtlas v0.1.0 vs v0.2.1
- **Суммарный объём контекста на 6 задач:** снижен с **~23 600 токенов** (v0.1.0 JSON со сниппетами, забивавший потолок `3 861–3 986` токенов на каждый вызов) до **6 987 реальных BPE-токенов** в компактном формате **ACF** (**экономия −70.4%** на выдаче + отсутствие двойного чтения исходников + 7 инструментов вместо 14).
- **Повторные запросы в рамках сессии (`Delta Context`):** вместо повторной отправки карты проекта возвращают только AST-дифф (`~35–120` BPE-токенов).
- **Честная семантика:** удалён хардкод из 9 русских слов v0.1.0 — русскоязычные запросы по симптомам (*«почему слетает авторизация и сессия пользователя»*, *«нативное меню управления ресурсами и памятью вкладки»*) работают на любом проекте за счёт вшитой мультиязычной модели `multilingual-e5-small` INT8.

## 3. Живая проверка в Codex Plus (`compare_codex_sessions.py` на `saas-booking-monolith`)

На живом исчерпывающем аудите (*«Найди все места, где проверяется и меняется статус заявки сотрудника, проследи цепочку от HTTP-роута до базы и тестов…»*) на `saas-booking-monolith` (`59 815` рёбер графа после фикса barrel re-exports):

| Прогон | Режим | Uncached Input (свежее чтение) | Cached Input | Output | Quota-Weighted Units | Вызовы CodeAtlas / Ошибки | Полнота ответа |
| --- | --- | ---: | ---: | ---: | ---: | ---: | --- |
| **Run A** | Без CodeAtlas (`rg` + чтение файлов) | 76 033 | 561 152 | 7 315 | 161 408 | 0 | Только `Lead` (без полной цепочки `Booking` HTTP API) |
| **Run C** | **С CodeAtlas 0.2.1** (ACF + barrel-reexports + V8 `GUIDE`) | **60 526 (−20.4%)** | 663 808 | 7 787 | **158 055 (−2.1%)** | **15 вызовов / 0 ошибок** | Полностью закрыты **обе** сущности (`Booking` HTTP/UI/TG/БД/E2E + `Lead`) |
