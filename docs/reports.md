# Jupyter-отчёты

`lemon run report create` создаёт notebook с таблицами и графиками. Он использует готовый AnalysisBundle и не выполняет фильтрацию, FFT или расчёт band power заново.

## Самый простой вариант

```bash
lemon run report create recording.csv --output reports/recording
```

Команда сначала выполнит `analyze`, затем создаст и выполнит notebook через управляемое Python-окружение. Она не открывает браузер без `--open`.

Результат:

```text
reports/recording/
  report.ipynb
  report-manifest.json
  report-requirements.txt
  analysis/
  figures/
```

## Как исследовать запись

Запустите ячейки сверху вниз. В начале проверьте источник, каналы, частоту дискретизации, число непрерывных сегментов, предупреждения и параметры обработки. Число сегментов суммируется по каналам. Два сегмента у двухканальной записи могут означать по одному непрерывному участку на канал.

В разделе качества посмотрите начало сегментов и причины исключения окон. Если анализ исключил все окна, PSD и мощность диапазонов останутся пустыми даже при наличии Raw и Filtered. Нулевую мощность из этого вывести нельзя.

Далее идут отдельные графики Raw, Filtered, их сравнения, PSD и мощности диапазонов. Alpha обозначена зелёным, Beta оранжевым, Mu голубым с дополнительной штриховкой на PSD и пунктиром на графике мощности. Если анализ сохранил общий диапазон `Alpha/Mu`, он остаётся одной серией.

Раздел маркеров показывает ручные метки из `quality-events.csv` и события эксперимента. При наличии `experiment.json` доступны также протокол и план испытаний. Учитывайте, что подписи меток и сведения об эксперименте попадут в переносимый отчёт и Colab.

В последнем разделе можно изменять примеры и добавлять ячейки. Основные переменные доступны сразу после загрузки данных.

| Переменная | Содержание |
|---|---|
| `raw`, `filtered`, `processed` | Исходный сигнал, отфильтрованный сигнал и общая таблица |
| `psd`, `band_power` | Сохранённые спектры и мощность по диапазонам |
| `quality`, `excluded_windows` | События анализа и исключённые спектральные окна |
| `markers` | Время, тип и текст метки |
| `metadata` | Словарь с ключами `manifest`, `summary`, `experiment`, `warnings` |

Например, для просмотра первых пяти секунд первого канала выполните в новой ячейке

```python
start = RECORDING_START_SECONDS
fragment = select_interval(filtered, start, start + 5, AVAILABLE_CHANNELS[0])
display(fragment.head())
fig, ax = plot_signal(fragment, AVAILABLE_CHANNELS[0])
```

В компактном Colab сигналы представлены минимумами и максимумами по интервалам, PSD усреднена по окнам, мощность и события качества агрегированы. Точные метки доступны отдельно в `markers`. Для работы с отсчётами проверьте `FULL_SAMPLE_DATA` и `DATA_GRANULARITY`. Прежние имена таблиц с суффиксом `_df` сохранены.

## 1. Настройте Python один раз

```bash
lemon run report setup
lemon run report healthcheck
```

`setup` создаёт отдельный venv LEMON в каталоге данных ОС и устанавливает зависимости отчётов. Системный Python и окружение проекта не изменяются.

Успешный `healthcheck` показывает:

- путь к Python внутри venv;
- версии `numpy`, `pandas`, `matplotlib`, `nbformat`, `nbclient` и `ipykernel`;
- результат выполнения тестового notebook.

Если окружение повреждено:

```bash
lemon run report setup --recreate
```

## 2. Создайте локальный выполненный отчёт

Из исходной записи:

```bash
lemon run report create recording.dat \
  --sample-rate 250 \
  --output reports/recording
```

Из уже готового AnalysisBundle:

```bash
lemon run report create \
  --analysis reports/recording-analysis \
  --output reports/recording
```

Открыть notebook после создания:

```bash
lemon run report create INPUT --output reports/recording --open
```

Без `--open` GUI не запускается.

## Notebook без Python

Чтобы только сгенерировать `.ipynb`:

```bash
lemon run report create INPUT \
  --no-execute \
  --output reports/recording
```

Все Markdown и Code cells будут на месте, outputs останутся пустыми. Этот режим подходит для переноса в другое окружение.

## Переносимый ZIP

```bash
lemon run report create INPUT --portable --output reports/recording
```

Рядом появится `.lemon-report.zip` с notebook, полным AnalysisBundle, PNG, manifest, requirements и README. После распаковки относительные пути продолжают работать.

## Один notebook для Google Colab

```bash
lemon run report create INPUT --colab --output reports/recording-colab
```

LEMON встраивает компактный Report Dataset в `.ipynb`. Для стандартного просмотра отдельные CSV загружать не нужно.

Попытаться добавить полный sample-level Raw:

```bash
lemon run report create INPUT --colab --include-raw \
  --output reports/recording-colab-raw
```

Если лимит размера превышен, LEMON создаст отдельный data ZIP и upload cell вместо огромного notebook. Это будет явно записано в manifest.

## Работа в VS Code или Jupyter

Откройте `report.ipynb` и выберите kernel из управляемого окружения, путь к которому показывает:

```bash
lemon run report healthcheck
```

Если редактор выбрал `/usr/local/bin/python3`, может появиться `ModuleNotFoundError`, даже когда `healthcheck` успешен: это другой Python.

## Где смотреть статус

Откройте `report-manifest.json`. Поле `execution_status` различает выполненный notebook, режим без выполнения и ошибку. При ошибке исходный сгенерированный notebook сохраняется.

## Частые команды

```bash
lemon run report --help
lemon run report healthcheck
lemon run report setup --recreate
lemon run report create --analysis ANALYSIS --no-execute --output REPORT
```

Дополнительные решения находятся в [troubleshooting.md](troubleshooting.md#notebook-не-выполняется).
