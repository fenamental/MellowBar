<div align="center">

<img src="docs/preview.png" width="400" alt="MellowBar">

# MellowBar

**Dynamic Island для Windows.** Музыка, погода, файлы, буфер обмена и ИИ —
в одной пилюле сверху экрана, без лишних окон.

[![Скачать MellowBar.exe](https://img.shields.io/badge/%D0%A1%D0%BA%D0%B0%D1%87%D0%B0%D1%82%D1%8C%20MellowBar.exe-F5A623?style=for-the-badge&logo=windows11&logoColor=white)](https://github.com/fenamental/MellowBar/releases/latest)

[**Скачать**](https://github.com/fenamental/MellowBar/releases/latest) &nbsp;·&nbsp;
[Скриншоты](#скриншоты) &nbsp;·&nbsp;
[Установка](#установка) &nbsp;·&nbsp;
[Telegram](https://t.me/flowslessgo)

[![Release](https://img.shields.io/github/v/release/fenamental/MellowBar?style=flat-square&color=F5A623&label=release)](https://github.com/fenamental/MellowBar/releases/latest)
[![Windows 10/11 x64](https://img.shields.io/badge/Windows-10%2F11%20x64-0078D4?style=flat-square&logo=windows11&logoColor=white)](#установка)
[![Rust](https://img.shields.io/badge/Rust-stable-000000?style=flat-square&logo=rust&logoColor=white)](CONTRIBUTING.md)
[![GPL-3.0](https://img.shields.io/badge/license-GPL--3.0-2F80ED?style=flat-square)](LICENSE)
[![Telegram](https://img.shields.io/badge/Telegram-@flowslessgo-26A5E4?style=flat-square&logo=telegram&logoColor=white)](https://t.me/flowslessgo)

</div>

## Возможности

| Возможность | Описание |
|:--|:--|
| 🎵 **Музыка** | Обложка, эквалайзер, прогресс и кнопки через Windows SMTC. Микшер громкости по приложениям. |
| 🌤 **Погода** | Погода, ветер, влажность, давление, УФ-индекс и восход/закат. Open-Meteo, каждые 15 минут. |
| 📋 **Буфер обмена** | Текст и скриншоты, история переживает перезапуск, клик копирует запись обратно. |
| 📝 **Заметки** | Несколько пилюль, живой редактор и напоминания. |
| 📁 **Файлы** | Перетащите файлы на остров: тип, миниатюра, размер и дата, листание и «Перетащить все». |
| ⬇️ **Загрузки** | Карточка «Загружено» с настоящей иконкой и кнопкой «открыть папку». |
| 📊 **Метрики** | Процессор, память, видеокарта и сеть кольцами; ниже — яркость каждого монитора. |
| ⏱ **Таймер** | Пресеты 1–30 минут, обратный отсчёт и уведомление. |
| 💬 **Discord** | Статус аккаунта и голосового канала прямо в острове. |
| 🤖 **Ассистент** | OpenAI-совместимый чат. В режиме агента читает и правит файлы в рабочей папке. |
| ⚙️ **Настройки** | Отдельное окно в стиле macOS: поиск, категории, превью острова, тёмная и светлая тема, акцент, прозрачность с размытием, масштаб 80–200 %, ширина 100–160 %, скины, снег и гирлянда. |
| 🌫 **Прозрачность** | Ползунок делает фон полупрозрачным и размывает рабочий стол за островом — матовое стекло без утяжеления. |
| 🔄 **Автообновление** | Сам проверяет релизы и ставит новую версию одной кнопкой — без переустановки. |

## Настройки

Шестерёнка на острове, пункт **Настройки** в меню трея или кнопка в чате
открывают отдельное окно — остров при этом сворачивается. Слева поиск и
категории, справа живые контролы: превью острова, тема, акцент, прозрачность,
размеры, виджеты, скрытие в приложениях, ассистент и обновления. Всё
применяется сразу и сохраняется в `settings.ini`.

[<img src="docs/settings.png" width="820" alt="Окно настроек">](docs/settings.png)

## Скриншоты

| Музыка | Погода |
|:---:|:---:|
| [<img src="docs/music.png" width="430" alt="Музыка">](docs/music.png) | [<img src="docs/weather.png" width="430" alt="Погода">](docs/weather.png) |

| Заметки | Метрики |
|:---:|:---:|
| [<img src="docs/notes.png" width="430" alt="Заметки">](docs/notes.png) | [<img src="docs/metrics.png" width="430" alt="Метрики">](docs/metrics.png) |

<details>
<summary><b>Ещё скриншоты</b> — файлы, буфер обмена, таймер, ИИ, Discord, микшер и обновление</summary>

| Файлы | Буфер обмена |
|:---:|:---:|
| [<img src="docs/files.png" width="430" alt="Файлы">](docs/files.png) | [<img src="docs/clipboard.png" width="430" alt="Буфер обмена">](docs/clipboard.png) |

| Таймер | Ассистент |
|:---:|:---:|
| [<img src="docs/timer.png" width="430" alt="Таймер">](docs/timer.png) | [<img src="docs/chat.png" width="430" alt="Ассистент">](docs/chat.png) |

| Discord | Микшер громкости |
|:---:|:---:|
| [<img src="docs/discord.png" width="430" alt="Discord">](docs/discord.png) | [<img src="docs/mixer.png" width="430" alt="Микшер громкости">](docs/mixer.png) |

| Обновление |
|:---:|
| [<img src="docs/update.png" width="430" alt="Карточка обновления">](docs/update.png) |

</details>

## Установка

1. Скачайте [`MellowBar.exe`](https://github.com/fenamental/MellowBar/releases/latest) из **Releases**.
2. Положите в любую папку и запустите — установщик не нужен.
3. Наведите курсор на пилюлю сверху экрана: она раскроется, а уход курсора свернёт её обратно.

Левый клик по иконке в трее скрывает и показывает остров, правый — меню с настройками и выходом.

> [!NOTE]
> Нужна Windows 10/11 x64. Настройки, диалоги и картинки буфера лежат в `%APPDATA%\MellowBar\`.

> [!NOTE]
> Прозрачность ниже 100 % захватывает рабочий стол за островом и размывает его. Пока ползунок не на максимуме, остров не попадает на скриншоты и в запись экрана — иначе размытие ловило бы само себя.

> [!WARNING]
> Ключ API и токен Discord хранятся в `settings.ini` открытым текстом. Не выкладывайте этот файл.

## Автообновление

Остров проверяет [релизы](https://github.com/fenamental/MellowBar/releases) при
запуске и каждые 6 часов. Когда выходит новая версия, появляется «Вышло
обновление 1.1.0» и кнопка **Обновить**: она скачивает новый `MellowBar.exe`,
подменяет текущий файл и перезапускает остров. Настройки и данные остаются на
месте.

## Лицензия

Проект распространяется по **GNU General Public License v3.0** (GPL-3.0-only).
Код можно использовать, менять и распространять, но форки и производные работы
обязаны оставаться открытыми под той же лицензией. Полный текст — в
[LICENSE](LICENSE).

<div align="center">

<sub>© 2026 flowslessgo · Сделано для Windows</sub>

<sub>Если остров прижился на вашем экране — поставьте ⭐ репозиторию.</sub>

</div>
