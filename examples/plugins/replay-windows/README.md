# Replay Window Check

Тестовый внешний картридж IPC 2. Он проверяет структуру окон и показывает максимум абсолютных значений по каждому запрошенному представлению. При отклонении окна выводит причины по каналам.

Соберите LEMON, зарегистрируйте каталог командой `target/debug/lemon plugins add examples/plugins/replay-windows` и откройте запись в Replay. На вкладке `6 Mu` нажмите `W`. Нужен Python 3 в PATH.

Пакет запрашивает `A0` и `A2`, а также Raw и Filtered. Список меняется в `capability.window` файла `plugin.json`. Формат и пределы описаны в [документации IPC](../../../docs/plugin-live.md#ipc-2--окна-replay).
