# Session Handoff — DiscImageStudio (Rust)

Дата сохранения: **2026-11-27**  
Репозиторий: `/home/imexo/disc-image-studio-rs` (референс оригинала C#/Python: `/home/imexo/DiscImageStudio`)

## 1. Текущее состояние (Priority 1 + физическая проба скорости, защита RW-калибровки и форматирование)
- **Сборка и тесты**: `cargo check --workspace --all-targets`, `cargo test --workspace` и `cargo build --release --workspace` завершились с кодом `0`, **0 предупреждений**, **43/43 тестов пройдены** (`disc-burn`: 9, `disc-cli`: 1, `disc-core`: 25, `disc-gui`: 8), аудит `strict_qa_verifier` вернул `СТАТУС: PASS`. `scripts/build_appimage.sh` прошёл `bash -n` (для создания `.AppImage` файла требуется внешний `appimagetool`).
- **Установка**: выполнен `install.sh --no-build` → бинарники `/home/imexo/.local/bin/disc-image-studio`, `/home/imexo/.local/bin/disc-studio` и `/home/imexo/.local/share/applications/disc-image-studio.desktop`.
- **Реализованные задачи Приоритета 1 (`ROADMAP.md`)**:
  - **UI/UX и иконки**: векторные иконки `crates/disc-gui/src/icons.rs`, адаптивные вкладки сессий, чистый `Launcher` с модалками, смена пресета внутри проекта, имена с датой/временем, `next_step_button`, плотная вёрстка `1240×780`, подсказки `on_hover_text`.
  - **Надёжность и редактирование**: gesture-scoped `Undo`/`Redo` (`Ctrl+Z`/`Ctrl+Y`), сдвиг стрелками, Drag & Drop (`PNG/JPG`/`.discproj.json`), desktop-уведомления (`notify-send`) + `auto_eject`, ротируемый логгер (`disc_core::logging`), просмотр журнала/копирование отчёта, `--log-file` в CLI, `scripts/build_appimage.sh`.
  - **Калибровка и CV**: `PhotoRectify` (Pratt-окружности по кнопке + сброс при сдвиге), скрытие прогноза `Boundary` до вычисления, динамические фрагменты `Fine` по `mod π/2`, сквозной конвейер `Coarse → Boundary → Fine` (`fit_*_with_prior` + 3 RMS), CV-автодетект `auto_detect_disc_contours` / `auto_trace_pattern_curves` + синтетические тесты, автопереключение `WriteSafeStrong` + выбор `Защита записи DVD` в Шаге 1 при RW-диске и предупреждение о порядке `Fine`.
  - **Прожиг, остановка шпинделя и скорость на Linux**: `SpeedPolicy` (`OptimalForArt`, `Fastest`, `Minimum`, `Custom`, `Exact(f64)` от `0.1x`, `DriveNativeNoFlag`), групповое завершение `SIGINT`/`SIGTERM`/`SIGKILL` + `CDROMSTOP` (`stop_drive_spindle`) при прерывании, физический замер `run_physical_speed_probe` (`SimulateDummy`, `ReadRate`, `RewritableWriteTest`, `growisofs -use-the-force-luke=dummy`), настраиваемый `FIFO`, preflight + 1-клик фиксы, fallback `dvd+rw-format -force=full → -force` + контроль `BG Format Status: suspended`, телеметрия `@Nx`/`RBU`/`UBU`, сохранение параметров в пресет + тесты `crates/disc-burn/tests/burn_tests.rs`.

## 2. Следующие задачи (`ROADMAP.md`)
- **КРИТИЧНО / СРОЧНО (`ROADMAP.md §1.4` — БЛОКЕР №1):** результаты аудита vs оригинал (`/home/imexo/DiscImageStudio`) подтвердили конкретные расхождения (при этом скремблер, ECC-смещения и байты `0xA5`/`0x92` совпадают 1-в-1):
  1. **Геометрия DVD 1-в-1 с оригиналом:** исправить `clockwise: false` -> `true` (как `Clockwise: true` в `DvdStreamingGenerator.cs`) и инверсию `-y_mm` (как в `FastDispersionImageWriter.cs`);
  2. **Считывание реального `TotalSectors` с вставленного диска** в Шаге 1 калибровки перед генерацией мишени;
  3. **`Fine` (`crates/disc-core/src/patterns.rs`):** вернуть **оба** направления как в оригинале — **кольца (вдоль) + перекрестия (поперёк)** с умеренно увеличенной толщиной (`~1.0–1.4 мм` вместо `0.70 мм`) + обновить солвер/автотрассировку/превью;
  4. **Авто-Readback контраст в Шаге 1** (с учётом `WriteSafeStrong` на RW) и подсказка по съёмке под углом `30–45°` + `AngleSweep` модуляция в `Coarse`;
  5. **Именование файлов калибровки** по названию калибровки + этапу (`coarse`/`boundary`/`fine`) вместо `calibration_dvd.iso` / `calibration_cd.wav` в `views/calibration.rs`.
- **Ключевой принцип (`AGENTS.md`, `ROADMAP.md §1.5`):** программа создаётся для **обычных конечных пользователей** — интерфейс, статусы и подсказки должны простыми словами объяснять, *что происходит* и *что делать дальше*.
- **Ближайшее UX-улучшение (`ROADMAP.md §1.5`)**:
  - полная ревизия и зачистка лишних / перемудрённых кнопок и параметров по всем экранам;
  - флажок **«Расширенные настройки»** (по умолчанию выключен: понятные человеку формулировки, скрытие низкоуровневых опций вроде `Без флага -speed=`, `-tty`, `-dvd-compat`, выбора утилиты, `FIFO`, сырой команды);
  - автоподбор оптимальных параметров скорости и понятные рекомендации под связку «привод + диск».
- Далее — **Приоритет 2** (творческие инструменты дизайна, радиальные массивы/текст/QR, Tone Wedge, CD-Extra, Audio+графика, дифракционные голограммы) и **Приоритет 3**.

## 3. Технические заметки окружения
- Все команды `cargo test` и `cargo build` работают внутри sandbox (`BypassSandbox: false`, зависимости закэшированы в `~/.cargo`).
- Установка в `/home/imexo/.local/{bin,share/applications}` требует запуска `install.sh --no-build` с `BypassSandbox: true` (после попытки в sandbox с тем же `toolSummary`).
- Ошибка `growisofs` с кодом 5 (`WRITE ERROR / stopping de-icing`) возникает при `BG Format: suspended` на RW — для неё в GUI предусмотрено быстрое/полное форматирование RW (`format_rw_disc`).
- При старте следующей сессии достаточно прочитать `SESSION_HANDOFF.md`, `ROADMAP.md` и учитывать правило `AGENTS.md` (субагент проверки `.agents/skills/strict-qa-verifier/SKILL.md`).
