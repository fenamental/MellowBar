# Разработка WinIsland

## Сборка

```bash
cargo build --release
```

Нужен стабильный Rust с GNU-тулчейном (`x86_64-pc-windows-gnu`). Готовый файл:
`target\release\winisland.exe`.

Тесты и снапшоты:

```bash
cargo test --release
winisland.exe --snapshot snapshots
```

`--snapshot` рендерит все экраны в PNG без показа окна — удобно проверять
вёрстку после правок интерфейса.

## Как выпустить обновление

Автообновление сравнивает тег последнего релиза с версией сборки
(`CARGO_PKG_VERSION`), поэтому новая версия — это всегда новый тег.

1. Поднимите `version` в `Cargo.toml`, например `1.0.0` → `1.1.0`.
2. Соберите `cargo build --release`.
3. Создайте релиз с тегом `v1.1.0`.
4. Прикрепите к релизу `target\release\winisland.exe` — имя файла должно
   оканчиваться на `.exe`, иначе кнопка «Обновить» откроет страницу загрузки
   вместо автоматической установки.

Репозиторий обновлений задаётся строкой `update_repo=owner/name` в
`settings.ini` (по умолчанию `fenamental/WinIsland`). Остров проверяет
`https://api.github.com/repos/<owner>/<name>/releases/latest`.

Установка устроена так: скачивается exe, текущий файл переименовывается в
`*.old.exe`, новый встаёт на его место, а маленькая копия программы ждёт выхода
старого процесса и запускает новую версию. Данные в `%APPDATA%\WinIsland` не
затрагиваются.

## Структура проекта

```
src/main.rs      окно, цикл сообщений, трей, режим снапшотов
src/app.rs       состояние приложения, ввод, анимации, настройки
src/ui.rs        вся отрисовка интерфейса
src/render.rs    Direct2D/DirectWrite, слоистое окно, шрифты, пути
src/system.rs    settings.ini, железо, батарея, яркость, буфер обмена
src/media.rs     Windows SMTC и аудиосессии
src/weather.rs   Open-Meteo
src/discord.rs   Discord
src/ai.rs        OpenAI-совместимый клиент
src/agent.rs     инструменты ИИ-агента
src/tools.rs     файловые операции агента
src/drag.rs      перетаскивание файлов
src/spectrum.rs  эквалайзер
src/icons.rs     векторные иконки
src/appicon.rs   иконка трея
src/update.rs    проверка релизов GitHub и самообновление
assets/          PNG-логотипы Discord
docs/            скриншоты для README
```
