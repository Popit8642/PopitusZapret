# PopitusZapret

Лёгкая и понятная программа для Windows на базе [Flowseal/zapret-discord-youtube](https://github.com/Flowseal/zapret-discord-youtube) и [bol-van/zapret2](https://github.com/bol-van/zapret2) с простым интерфейсом на Rust (`egui`).

## Возможности

* **Бесплатный режим (YouTube)** — обход DPI-блокировок через `zapret` (`winws2.exe`) по одной кнопке. Программа сама перебирает стратегии из `general*.bat`, проверяет доступность YouTube и запоминает рабочую стратегию для мгновенного подключения в следующий раз.
* **Прокси Pro (YouTube + ChatGPT — 40 руб./мес)** — встроенный локальный HTTP/SOCKS5 прокси-мост с автоматическим включением системного прокси Windows и чистым отключением при выходе. Открывает YouTube, ChatGPT и другие зарубежные сервисы.
* **Простой интерфейс** — три вкладки («Главная», «FAQ», «Авторы»), автозапрос прав администратора (UAC) и скрытый запуск `winws2.exe` без лишних консольных окон.

---

## Установка и запуск (Windows)

1. Скачайте архив `PopitusZapret-Windows.zip` со страницы **[Releases](https://github.com/Popit8642/PopitusZapret/releases)**.
2. Нажмите правой кнопкой по архиву → **Свойства** → поставьте галочку **«Разблокировать»** → **ОК** *(если пользуетесь 7-Zip — можно пропустить)*.
3. Распакуйте папку в короткий путь без кириллицы и спецсимволов, например `C:\PopitusZapret`.
4. Запустите **`PopitusZapret.exe`** и нажмите **«Включить»**.

> **Важно про антивирус:** драйвер `bin/WinDivert64.sys` используется для фильтрации сетевых пакетов и может вызывать ложное срабатывание антивирусов (`RiskTool.WinDivert`). Добавьте папку `C:\PopitusZapret` в исключения антивируса.
>
> **Важно про DNS:** для стабильной работы YouTube в бесплатном режиме включите **Безопасный DNS (Secure DNS)** в браузере или Windows 11 (подробная инструкция есть прямо во вкладке **FAQ** внутри программы).

---

## Сборка из исходников (Linux → Windows)

```bash
sudo apt update && sudo apt install -y mingw-w64
./build-windows.sh
```

Релизный `PopitusZapret.exe` появится в корне репозитория.

---

## Авторы и благодарности

* **Автор PopitusZapret:** Pop it (Telegram: [@Pop_it016](https://t.me/Pop_it016))
* **Основано на:** [Flowseal/zapret-discord-youtube](https://github.com/Flowseal/zapret-discord-youtube)
* **Движок обхода DPI:** [bol-van/zapret2](https://github.com/bol-van/zapret2)

Распространяется по лицензии [MIT](./LICENSE.txt).
