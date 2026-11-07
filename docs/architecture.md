# Архитектура

Поток данных LEMON:

```text
SignalSource → bounded queue → Raw storage → Processor → Broadcast
                                      ├── TUI
                                      ├── analysis
                                      └── optional consumers
```

`source` получает и декодирует данные. `storage` сохраняет Raw до DSP. `processing` выполняет проверку, классификацию артефактов, причинные фильтры, warmup, PSD, band power и quality. `analysis` сохраняет численный AnalysisBundle. `report` представляет готовые данные и не повторяет DSP.

Публичный шов спектральной математики находится в `processing::one_sided_psd`. Processor и аналитические плагины используют одну реализацию symmetric Hann, one-sided нормировки и интегрирования диапазонов. При разрыве состояние фильтров, спектральный буфер и EMA сбрасываются; новый `segment_id` не объединяется с предыдущим.

Plugin Platform находится после `analysis`:

```text
AnalysisBundle ──→ report
              └─→ plugins registry/validator ──→ отдельный процесс плагина
```

Плагины не входят в live DSP pipeline. Они получают уже созданный неизменяемый bundle, не могут подменять Raw, Filtered или базовые численные результаты и записывают артефакты в отдельный output. `report` и плагины используют публичные файлы bundle; повторять базовый DSP без явно заявленной новой методики не требуется.

Ключевые правила:

- Raw никогда не заменяется Filtered.
- Пропуски не превращаются в нули.
- Очереди ограничены по размеру.
- Медленный необязательный consumer получает счётчик dropped.
- Пауза TUI останавливает отображение, но не запись и обработку.
- DSP-конфигурация не меняется через визуальные настройки активной записи.
- Аналитические окна состоят только из пригодных post-warmup отсчётов одного сегмента.

Workspace разделён на `core`, `source`, `processing`, `storage`, `experiment`, `study`, `analysis`, `report`, `plugins`, `lemon-plugin-sdk`, `tui` и `app`. TUI, experiment, study, report и Plugin Platform не являются зависимостями DSP.

CLI сгруппирован вокруг `lemon run`: `RunAction` описывает пользовательские режимы,
после разбора канонический и совместимый старый синтаксис нормализуются в один
внутренний запрос. Диспетчеризация, порядок разрешения настроек и обработчики после
этого общие, поэтому alias не создают отдельный путь исполнения. Служебные операции
`config`, `plugins`, `import`, `export`, `ports` и `probe` остаются вне `run`.
Offline study реализован отдельным глубоким модулем `study`: его интерфейс принимает
manifest, единый `Config` и output, а реализация валидирует роли, многократно вызывает
существующий `analysis::analyze`, собирает provenance и атомарно публикует весь набор.
CLI остаётся тонким адаптером `RunAction::Study`.

`experiment` — глубокий модуль над временной шкалой записи. Он валидирует protocol, детерминированно формирует resolved plan и превращает команды start/pause/resume/cancel и текущий source timestamp в structured events. `app` адаптирует эти события к существующему `events.csv`; EEG source и DSP продолжают работать непрерывно.

`experiment::library` обнаруживает протоколы и владеет очередью, статусами заданий,
проверкой итогового sidecar, переносом каталога записи и атомарным session manifest.
`app` передаёт ему единый `ExecutionOutcome` и не редактирует `SessionItem` напрямую.
`experiment::semantic` нормализует v2 в совместимый trial plan.
Основной `tui::View` владеет UI-состояниями Home, Program, Saving, FolderPicker,
Preflight, Experiment, SignalDiagnostics, BetweenExperiments и SessionSummary. Весь
guided-маршрут использует один renderer, event loop и terminal lifecycle. TUI выдаёт
типизированные `UiAction`, а фоновый координатор `app::interactive` возвращает
`AppEvent` с монотонным `run_id`; события закрытого Runtime отбрасываются. Координатор
открывает и закрывает отдельные preflight/recording Runtime, а файловые операции
проводника проходят через `FolderAccess`. `experiment` по-прежнему владеет session
storage и применяет единый `ExecutionOutcome`. Основной экран задания отделён от
диагностики Raw-потока.

Terminal lifecycle задаётся явной политикой `TerminalPresentation`: guided-запуск
использует `Inline`, обычные dashboard и direct experiment — `Alternate`, headless и
offline-команды не создают TUI. `--config` меняет acquisition/DSP, но не presentation.
Оба TUI-режима используют RAII cleanup для raw mode, cursor и terminal styling.

Оболочка TUI разделяет три явные поверхности. `Home` запускает пользовательские
сценарии без Runtime, `ServiceState` показывает общее меню, Settings, Plugins, Help и
About с типизированным `ReturnContext`, а signal dashboard существует только рядом с
успешно запущенным live/replay/demo Runtime. Переход Home → Dashboard выполняет
`app::interactive`: inline lifecycle завершается, Runtime проверяется, затем открывается
alternate dashboard. Ошибка запуска возвращает ту же форму Home с сохранённым request
и исходным сообщением. Settings/Plugins не входят в список dashboard tabs и не создают
synthetic Runtime. Возврат из dashboard сначала выполняет `Runtime::shutdown`, после
чего заново открывает чистый inline Home в том же процессе.

Settings показывает provenance эффективной номинальной частоты: итоговое значение,
источник (`переопределение CLI`, `config JSON`, метаданные воспроизводимой записи или
значение по умолчанию) и базовое значение до применения CLI-переопределения. Во время
активного Runtime параметры источника и DSP доступны только для чтения.

Общий `processing::windows` формирует принятие и исключение кандидатов для `analysis` и Mu-плагина. Буфер ограничен одним окном; незавершённый хвост выдаётся один раз. Сброс непрерывности очищает опорное Raw, а сброс после Outlier/Saturation сохраняет его. Новая семантика отмечена DSP v3 / windowing v1 без изменения файлового формата AnalysisBundle v2.
