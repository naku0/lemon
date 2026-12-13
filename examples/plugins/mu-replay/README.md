# Mu на Replay

Модуль использует Python 3.9+ без внешних библиотек. Из корня репозитория:

```bash
cargo build --locked
chmod +x examples/plugins/mu-replay/mu_panel.py
./target/debug/lemon plugins add examples/plugins/mu-replay
./target/debug/lemon run replay /path/to/recording --speed 1
```

Для запуска из Home откройте `./target/debug/lemon run`, выберите
«Открыть или воспроизвести запись» и укажите каталог. На Dashboard
`6` открывает Mu, `K` запускает или останавливает модуль. Повторный запуск
использует новые метрики текущего Replay. При EOF панель сохраняет последнюю
оценку с её временем.

LEMON передаёт мощность настроенной полосы `Mu` или `Alpha/Mu` и техническое
качество входа. Модуль показывает название и границы полосы из DSP-профиля,
использует ID каналов записи и квадрат исходных единиц. AnalysisBundle
и отдельный запуск анализа для этого сценария не нужны.
