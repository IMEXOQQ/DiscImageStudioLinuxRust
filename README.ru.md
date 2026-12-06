[English version](README.md)

# ОСТОРОЖНО!!! ПОЛНЕЙШИЙ ВАЙБКОД!!! ПОЛЬЗУЙТЕСЬ ЕСЛИ ХОТИТЕ, НО Я ДЕЛАЮ ЛИЧНО ДЛЯ СЕБЯ!!!

**Проверено на реальном DVD+RW: калибровка Coarse → Boundary → Fine, генерация и запись изображения работают.**

<img src="images/Result.jpg" alt="Изображение, записанное DiscImageStudio на DVD+RW" width="720">

*Реальный результат записи на DVD+RW после калибровки. [Фото процесса и интерфейса — в вики](wiki/Home.md#проверено-на-dvd).*

# DiscImageStudio Rust (`disc-image-studio-rs`)

Кросс-платформенная (Linux-нативная) реализация **DiscImageStudio** на **100% Rust** — физическое ядро генерации, многослойный редактор изображений, поэтапная калибровка оптики и геометрии диска, симулятор Readback, безопасный движок прожига, CLI (`disc-studio`) и нативный GUI (`disc-image-studio` на `eframe` / `egui`).

Подробная документация разделена по страницам в каталоге [`wiki/`](./wiki/Home.md).

---

## Основные возможности

### 1. Разделённый интерфейс и настройка под Linux (`disc-gui`)
- **Раздельные режимы работы (`WorkspaceMode`)**:
  - **Стартовый экран (`Launcher`)** — выбор типа носителя (`CD`, `DVD`, `Blu-ray`) и калиброванного пресета до старта проекта, переход в отдельный мастер калибровки, недавние проекты и статус привода.
  - **Рабочий проект (`Project`)** — этапы `1. Дизайн` → `2. Генерация` → `3. Запись`.
  - **Мастер калибровки (`CalibrationWizard`)** — изолированный 4-шаговый цикл калибровки и сохранения нового пользовательского пресета.
- **Подвижные разделители панелей**: перетаскиваемые границы колонок (`split_columns_draggable`) с сохранением ширины в `~/.config/disc-image-studio/app_settings.json`.
- **Темы оформления и настройки (`⚙ Настройки`)**: 8 тем — `Системная (KDE/GTK)` (читает `~/.config/kdeglobals` и GTK `settings.ini`), `Breeze Dark / Light`, `Adwaita Dark / Light`, `Nord`, `Catppuccin Mocha / Latte`, а также переключатели направляющих, рамки трансформации и увеличения пре-рендера при наведении. По умолчанию включён простой интерфейс; **«Расширенные настройки»** открывают backend, FIFO, инженерные флаги, физические тесты и технический журнал.
- **Русский и английский интерфейс**: язык определяется по системной локали — русская локаль выбирает русский, остальные и отсутствие локали — английский. Явный выбор языка сохраняется в `app_settings.json`; переведены кнопки, подсказки, файловые диалоги и статусы в обычном и расширенном режимах.

### 2. Многослойный дизайн PNG/JPG и Пре-рендер
- **Поддержка слоёв (`ImageLayer` / `LoadedLayer`)**: наложение нескольких изображений (`PNG` с прозрачным альфа-каналом и `JPG`) с изменением порядка (`↑` / `↓`), видимости, непрозрачности и трансформацией мышью.
- **Раздельный и совместный тон**: у каждого слоя настраиваются собственные `Яркость`, `Контраст` и опциональный `Дизеринг/Шум слоя`, поверх которых применяются общие мастер-настройки и симуляция прожига (`render_design_layers_preview`).
- **Автомиграция проектов**: проекты старого формата (`schema_version = 1` с одним изображением) при открытии автоматически преобразуются в первый слой (`promote_legacy_image_if_needed`).

### 3. Точная физика спирали и калибровка (`disc_core::solver`)
- **Точная геометрия спирали (`ExactSpiralGeometry`)**: решение $\frac{dr}{d\theta} = b(1 + c_1 x + c_2 x^2 + c_3 x^3)$ через квадратуру Гаусса–Лежандра, адаптивные сегменты Эрмита и метод Ньютона (`asinh`).
- **Выравнивание перспективы (`PhotoRectify`)**: авторасстановка `6+6` контрольных точек (`suggest_photo_contours`), аппроксимация окружностей Пратта (`fit_circle_pratt`), 7-DOF проективная гомография (`rectify_disc_photo`) и ресемплинг фото в миллиметровые координаты (`rectify_rgba`) для дисков `120 мм` и `80 мм`.
- **Специализированные калибровочные решатели**:
  - `Coarse` — радиальный луч с полосами `B1..B6` (`solve_radii_from_coarse_bands`);
  - `Boundary` — трассировка S-образных волн и фазовый решатель (`fit_boundary_curves`);
  - `Fine` — трассировка 4 спирально-изогнутых лучей креста (`0° / 90° / 180° / 270°`) и 5-DOF Левенберг–Марквардт для $(R_{in}, R_{out}, c_1, c_2, c_3)$ (`fit_fine_cross_curves`).
- **Масштабирование к курсору (`apply_zoom_to_cursor`)**: при прокрутке колеса мыши камера приближает точку под курсором, а не центр полотна.

### 4. Запись на диск без ошибок 252 и диагностика ошибки 5 (`disc-burn`)
- **Перезапись `DVD+RW` без терминала (`код 252`)**: автоматический флаг `-use-the-force-luke=tty`, `-use-the-force-luke=notray`, снятие принудительного `-dvd-compat` для `DVD+RW`, одновременное чтение `stdout`/`stderr` и проверка `/proc/mounts` (с кнопкой отмонтирования).
- **Диагностика и лечение ошибки `5` (`stopping de-icing` / `BG Format: suspended`)**: детектирование состояния `BG Format` из `dvd+rw-mediainfo`, кнопка **«Подготовить RW»**, а в расширенном режиме — **«Полное форматирование RW»** (`format_rw_disc`).
- **Автоподбор записи**: кнопка **«Подобрать автоматически»** безопасно сравнивает конфигурации без записи на диск, учитывает диагностику скорости, применяет подходящий вариант и сохраняет его в пресет.
- **Форматы записи**:
  - **DVD (`disc_core::dvd`)**: ECMA-267 + 6 режимов `DvdReadCompatibilityMode` (`write-safe-light-v1` и др.) + гибридный `ISO9660 + Joliet` (`--data-dir`, `--files-outer-ring`).
  - **CD (`disc_core::cd`)**: CIRC-интерливинг (109 кадров), `.wav` / `.raw` + `.cue`, 2/4 уровня тона, Readback с деинтерливингом.
  - **Blu-ray 25 ГБ (`disc_core::bluray`)**: кластеры по 32 сектора и калибровочные/дизайнерские ISO.

---

## Структура репозитория

```text
disc-image-studio-rs/
├── Cargo.toml                  # Рабочее пространство Cargo
├── AGENTS.md                   # Обязательные правила проверки кода (strict_qa_verifier)
├── README.md                   # Общее описание проекта
├── install.sh                  # Сборка release и установка в ~/.local
├── assets/                     # Иконка приложения
├── .agents/skills/             # Скилл strict-qa-verifier (аудит логики и тестов)
├── wiki/                       # Документация проекта (Вики)
│   ├── Home.md
│   ├── Design-Layers.md
│   ├── Calibration-Guide.md
│   └── Burning-And-Troubleshooting.md
└── crates/
    ├── disc-core/              # Ядро: геометрия, композитинг слоёв, ISO/WAV/BD, Readback, калибровка
    ├── disc-burn/              # Детектор приводов/носителей, format_rw_disc и BurnExecutor
    ├── disc-cli/               # Консольная утилита `disc-studio`
    └── disc-gui/               # Нативный GUI `disc-image-studio` (eframe / egui)
```

---

## Сборка, тестирование и запуск

### Требования (Linux / Fedora / Ubuntu)
- Rust toolchain (`rustc` + `cargo`, edition 2024)
- При установке через `install.sh` для записи/форматирования дисков: `dvd+rw-tools` (`growisofs`, `dvd+rw-mediainfo`, `dvd+rw-format`) и/или `cdrskin` / `xorriso`
- **В AppImage инструменты прожига уже включены** вместе с необходимыми сторонними библиотеками — отдельно устанавливать их не нужно. При самостоятельной упаковке они должны присутствовать на сборочной системе.
- Для диалогов выбора файлов (резервно): `kdialog` или `zenity`

### Тесты и релизная сборка
```bash
cd ~/disc-image-studio-rs
cargo test --workspace
cargo build --release --workspace
```

### Установка в `~/.local/bin` и меню приложений
```bash
cd ~/disc-image-studio-rs
chmod +x install.sh
./install.sh          # пересборка + установка (или ./install.sh --no-build)
```
Установленные файлы:
- GUI: `~/.local/bin/disc-image-studio` и ярлык `~/.local/share/applications/disc-image-studio.desktop`
- CLI: `~/.local/bin/disc-studio`

### Сборка версионированного AppImage
```bash
./scripts/build_appimage.sh
# dist/DiscImageStudio-0.1.2-x86_64.AppImage
# dist/DiscImageStudio-0.1.2-x86_64.AppImage.sha256
```
Скрипт читает версию из `Cargo.toml`, включает инструменты прожига, создаёт симлинк совместимости `DiscImageStudio-x86_64.AppImage` и записывает SHA-256. Проверка: `sha256sum -c dist/DiscImageStudio-0.1.2-x86_64.AppImage.sha256`.

### Быстрый старт через CLI (`disc-studio`)
```bash
# Проверка привода и вставленного диска
disc-studio info

# Список доступных пресетов
disc-studio presets

# Генерация DVD ISO + гибридная папка файлов
disc-studio generate --family dvd --preset dvd-5-120mm --input art.png --data-dir ./files -o out.iso

# Симуляция Readback в PNG
disc-studio preview --readback out.iso -o check.png

# Пробная (dry-run) или реальная запись с разрешением перезаписи RW
disc-studio burn --input out.iso --dry-run
disc-studio burn --input out.iso --allow-overwrite
```

---

## Навигация по Вики
- [Вики: Главная](wiki/Home.md)
- [Вики: Многослойный дизайн и пре-рендер](wiki/Design-Layers.md)
- [Вики: Пошаговое руководство по калибровке](wiki/Calibration-Guide.md)
- [Вики: Запись на Linux, скорости и ошибки 252 / 5](wiki/Burning-And-Troubleshooting.md)
