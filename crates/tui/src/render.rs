use super::{EditTarget, Overlay, View};
use crate::{
    settings::{nearest_xterm, xterm_rgb, Palette, PowerMode, WaveMode, WaveStyle},
    settings_ui::{CATEGORIES, FIELDS},
};
use core_types::*;
use ratatui::{
    prelude::*,
    symbols,
    widgets::{Axis, Block, Chart, Clear, Dataset, GraphType, Paragraph, Tabs, Wrap},
};

fn panel<'a>(title: impl Into<Line<'a>>, v: &View) -> Block<'a> {
    let p = v.settings.appearance.palette();
    let b = if v.settings.appearance.borders {
        Block::bordered()
    } else {
        Block::default()
    };
    b.title(title)
        .style(Style::default().fg(p.text).bg(p.background))
        .border_style(Style::default().fg(p.muted))
}
fn para(f: &mut Frame, area: Rect, title: &str, text: String, v: &View) {
    f.render_widget(
        Paragraph::new(text)
            .wrap(Wrap { trim: false })
            .block(panel(title, v)),
        area,
    );
}
pub(super) fn clock(ns: u64) -> String {
    let s = ns / 1_000_000_000;
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}
fn quality_color(q: SignalQuality, p: &Palette) -> Color {
    match q {
        SignalQuality::Good => p.good,
        SignalQuality::Acceptable => p.warning,
        SignalQuality::Poor | SignalQuality::Disconnected => p.error,
        SignalQuality::Unknown => p.muted,
    }
}
fn brightness(color: Color, background: Color, amount: f64) -> Color {
    fn rgb(c: Color) -> Option<(u8, u8, u8)> {
        Some(match c {
            Color::Black => (0, 0, 0),
            Color::White => (255, 255, 255),
            Color::Gray => (192, 192, 192),
            Color::DarkGray => (100, 100, 100),
            Color::Red => (205, 49, 49),
            Color::Green => (13, 188, 121),
            Color::Yellow => (229, 229, 16),
            Color::Blue => (36, 114, 200),
            Color::Magenta => (188, 63, 188),
            Color::Cyan => (17, 168, 205),
            Color::Rgb(r, g, b) => (r, g, b),
            Color::Indexed(index) => xterm_rgb(index),
            _ => return None,
        })
    }
    if amount >= 1. {
        return color;
    }
    match (rgb(color), rgb(background)) {
        (Some((r, g, b)), Some((br, bg, bb))) => {
            let blend = |a: u8, b: u8| (b as f64 + (a as f64 - b as f64) * amount).round() as u8;
            let mixed = (blend(r, br), blend(g, bg), blend(b, bb));
            if matches!((color, background), (Color::Indexed(_), Color::Indexed(_))) {
                Color::Indexed(nearest_xterm(mixed))
            } else {
                Color::Rgb(mixed.0, mixed.1, mixed.2)
            }
        }
        _ => color,
    }
}
fn quality(v: &View, s: &RuntimeStatus, i: usize) -> SignalQuality {
    if s.finished || s.connection == "Disconnected" {
        SignalQuality::Disconnected
    } else {
        v.latest
            .as_ref()
            .and_then(|b| b.channel_quality.get(i))
            .copied()
            .unwrap_or(SignalQuality::Unknown)
    }
}
fn units(config: &Config) -> &str {
    if config.source.mode == "synthetic" {
        "a.u."
    } else {
        config.source.units.as_deref().unwrap_or("a.u.")
    }
}
pub(super) fn summary(s: &RecordingSummary) -> String {
    format!(
        "Duration: {} (source time)\nSamples: {}\nLost: {}\nErrors: {}\nPath: {}",
        clock(s.duration_ns),
        s.samples,
        s.lost,
        s.errors,
        s.path
    )
}
fn visible(v: &View, name: &str) -> bool {
    v.settings.spectral.visible_bands.is_empty()
        || v.settings.spectral.visible_bands.iter().any(|b| b == name)
}

pub(super) fn draw(
    f: &mut Frame,
    config: &Config,
    ports: &[String],
    v: &View,
    status: &RuntimeStatus,
    dropped: u64,
) {
    let p = v.settings.appearance.palette();
    let area = f.area();
    f.render_widget(
        Block::default().style(Style::default().fg(p.text).bg(p.background)),
        area,
    );
    if area.width < 52 || area.height < 14 {
        f.render_widget(
            Paragraph::new(
                "LEMON\nTerminal too small. Resize to at least 52 x 14 (recommended 120 x 35).",
            )
            .style(Style::default().fg(p.text).bg(p.background))
            .wrap(Wrap { trim: false }),
            area,
        );
        return;
    }
    if v.service.is_some() {
        service_screen(f, area, v, status, config, &p);
        return;
    }
    if v.guided.is_some() {
        guided_screen(f, area, v);
        return;
    }
    if v.page == 7 && v.experiment.is_some() {
        experiment_screen(f, area, v, status);
        if v.overlay.is_some() {
            overlay(f, v, status, config, &p);
        }
        return;
    }
    if area.width < 52 || area.height < 14 {
        f.render_widget(
            Paragraph::new("LEMON\nTerminal too small. Resize to at least 52 x 14 (recommended 120 x 35).\nQ: exit | recording continues")
                .style(Style::default().fg(p.text).bg(p.background))
                .wrap(Wrap{trim:false}),
            area,
        );
        if v.overlay.is_some() {
            overlay(f, v, status, config, &p);
        }
        ascii(f, v);
        return;
    }
    let compact = v.settings.general.compact || area.width < 110 || area.height < 30;
    let parts = Layout::vertical([
        Constraint::Length(2),
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(if compact { 2 } else { 3 }),
    ])
    .split(area);
    let mode = match config.source.mode.as_str() {
        "synthetic" => "DEMO",
        "serial" | "serial-test" => "LIVE",
        "replay" => "REPLAY",
        _ => "SOURCE",
    };
    let elapsed = status
        .recording_started_ns
        .map_or(0, |t| status.now_ns.saturating_sub(t));
    let rec = if status.recording_active {
        format!(
            "{} REC {}",
            if v.settings.general.unicode {
                "●"
            } else {
                "*"
            },
            clock(elapsed)
        )
    } else {
        "IDLE".into()
    };
    let header = Line::from(vec![
        Span::styled(" LEMON ", Style::default().fg(p.accent).bold()),
        Span::raw(format!(
            "| {mode} · {} channels · {} Hz | ",
            config.source.channels, config.source.sample_rate_hz
        )),
        Span::styled(
            &status.connection,
            Style::default().fg(if status.connection == "Connected" {
                p.good
            } else {
                p.muted
            }),
        ),
        Span::raw(" | "),
        Span::styled(
            rec,
            Style::default()
                .fg(if status.recording_active {
                    p.error
                } else {
                    p.muted
                })
                .bold(),
        ),
        Span::styled(
            if v.paused {
                " | PAUSED — DISPLAY ONLY"
            } else {
                ""
            },
            Style::default().fg(p.warning).bold(),
        ),
    ]);
    f.render_widget(Paragraph::new(header).wrap(Wrap { trim: false }), parts[0]);
    let mut titles = if compact {
        vec!["1 Src", "2 Wave", "3 FFT", "4 Bands", "5 Rec"]
    } else {
        vec![
            "1 Sources",
            "2 Waveform",
            "3 Spectrum",
            "4 Bands",
            "5 Recording",
        ]
    };
    if v.experiment.is_some() {
        titles.push(if compact { "8 Exp" } else { "8 Experiment" });
    }
    if v.replay_panel.is_some() {
        titles.push("6 Mu");
    }
    let selected_tab = if v.page == 7 || (v.page == 5 && v.replay_panel.is_some()) {
        5
    } else {
        v.page.min(4)
    };
    f.render_widget(
        Tabs::new(titles)
            .select(selected_tab)
            .highlight_style(Style::default().fg(p.accent).bold()),
        parts[1],
    );
    match v.page {
        0 => sources(f, parts[2], v, status, config, ports, dropped),
        1 => waveform(f, parts[2], v, status, config, &p),
        2 => spectrum(f, parts[2], v, config, &p),
        3 => bands(f, parts[2], v, status, config, &p, compact),
        4 => recording(f, parts[2], v, status),
        5 if v.replay_panel.is_some() => replay_mu(f, parts[2], v),
        5 => settings(f, parts[2], v, config, &p),
        6 => plugins(f, parts[2], v, &p),
        _ => experiment_view(f, parts[2], v),
    }
    let commands = if v.page == 5 && v.replay_panel.is_some() {
        "[K] Mu · [W] Окна Raw/Filtered · повторное нажатие останавливает · [Q] Выход"
    } else if v.page == 5 {
        "Tab Screen  Up/Down Select  Enter Edit  Left/Right Change  Space Toggle  S Save  R Reset group  ? Help  Q Quit"
    } else if v.page == 6 {
        "Tab Screen  Up/Down Select  Enter Details  A Add  Space Enable/Disable  X Remove  R Refresh  ? Help  Q Quit"
    } else if v.replay_panel.is_some() && v.page != 7 {
        "[6] Mu · Tab Screen  R Record  M Menu  Space Pause  Q Quit"
    } else if v.page == 7 {
        "Tab Screen  Enter Start  Space Pause/Resume timer  Esc Cancel  Q Quit"
    } else {
        "Tab Screen  R Record  M Menu  Space Pause  ? Help  Q Quit"
    };
    let context = match v.page {
        0 => "D Disconnect",
        1 => "G Line/Points/Envelope  V Raw/Filtered  C Channel  A Scale  +/- Window",
        2 => "C Channel  Settings: linear/log PSD",
        3 => "P Absolute/Relative/Baseline  C Channel",
        4 => "Up/Down Select field  Enter Edit (before recording)",
        5 if v.replay_panel.is_some() => "Относительная мощность диапазона DSP",
        5 => "[/] категория (PgUp/PgDn — алиасы) | Ctrl+R Сбросить всё | Параметры записи/DSP заблокированы",
        6 => "Plugins are inspected only; this screen never builds or runs plugin code",
        _ => "Protocol timing uses the recording timeline; EEG recording continues while paused",
    };
    let message = status.fatal_error.as_ref().unwrap_or(&v.message);
    f.render_widget(
        Paragraph::new(format!(
            "{commands}\n{context}{}",
            if message.is_empty() {
                String::new()
            } else {
                format!(" | {message}")
            }
        ))
        .wrap(Wrap { trim: false })
        .style(Style::default().fg(if status.fatal_error.is_some() {
            p.error
        } else {
            p.muted
        })),
        parts[3],
    );
    if v.overlay.is_some() {
        overlay(f, v, status, config, &p);
    }
    ascii(f, v);
}

fn service_screen(
    f: &mut Frame,
    area: Rect,
    v: &View,
    status: &RuntimeStatus,
    config: &Config,
    p: &Palette,
) {
    f.render_widget(Clear, area);
    f.render_widget(
        Block::default().style(Style::default().fg(p.text).bg(p.background)),
        area,
    );
    let service = v.service.as_ref().expect("service surface checked above");
    let parts = Layout::vertical([
        Constraint::Length(3),
        Constraint::Min(4),
        Constraint::Length(5),
    ])
    .split(area);
    let context = match service.return_context {
        super::ReturnContext::Home => "Главный экран",
        super::ReturnContext::Dashboard { mode } => match mode {
            super::DashboardMode::Live => "LIVE dashboard",
            super::DashboardMode::Replay => "REPLAY dashboard",
            super::DashboardMode::Demo => "DEMO dashboard",
        },
    };
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" LEMON", Style::default().fg(p.accent).bold()),
            Span::raw(format!(" · Служебные разделы · возврат: {context}")),
        ]))
        .style(Style::default().fg(p.text).bg(p.background)),
        parts[0],
    );
    match service.page {
        super::ServicePage::Menu => {
            let items = [
                "Настройки",
                "Плагины",
                "Документация и помощь",
                "О программе",
                "Выйти",
            ];
            let lines = items
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    Line::from(format!(
                        "{} {item}",
                        if index == service.selection { ">" } else { " " }
                    ))
                    .style(
                        Style::default()
                            .fg(if index == service.selection {
                                p.accent
                            } else {
                                p.text
                            })
                            .add_modifier(if index == service.selection {
                                Modifier::BOLD
                            } else {
                                Modifier::empty()
                            }),
                    )
                })
                .collect::<Vec<_>>();
            f.render_widget(
                Paragraph::new(lines).block(
                    Block::bordered()
                        .title("Общее меню")
                        .border_style(Style::default().fg(p.muted)),
                ),
                parts[1],
            );
        }
        super::ServicePage::Settings => settings(f, parts[1], v, config, p),
        super::ServicePage::Plugins => plugins(f, parts[1], v, p),
        super::ServicePage::Help => {
            f.render_widget(
                Paragraph::new(
                    "Справка LEMON\n\nHome запускает сценарии без Runtime.\nDashboard показывает только активный live, replay или demo поток.\n[M] открывает общее меню, [Esc] возвращает на предыдущий уровень.\n\nВо время записи и управляемого эксперимента общее меню недоступно.",
                )
                .wrap(Wrap { trim: false })
                .block(panel("Документация и помощь", v)),
                parts[1],
            );
        }
        super::ServicePage::About => {
            f.render_widget(
                Paragraph::new("LEMON — локальный инженерный инструмент записи и технического анализа EEG.\n\nИнтерфейс не выполняет медицинскую или физиологическую интерпретацию.")
                    .wrap(Wrap { trim: false })
                    .block(panel("О программе", v)),
                parts[1],
            );
        }
    }
    let active_runtime = matches!(
        service.return_context,
        super::ReturnContext::Dashboard { .. }
    );
    let help = match service.page {
        super::ServicePage::Menu => {
            "[↑/↓] Выбрать  [Enter] Открыть  [Esc/M] Назад  [?] Помощь".to_string()
        }
        super::ServicePage::Settings => {
            let provenance = v.guided.as_ref().map(|guided| {
                format!(
                    " · Источник: {} · Базовое значение: {:.1} Hz · Файл: {}",
                    guided.options.configuration.sample_rate_source,
                    guided.options.configuration.sample_rate_base_hz,
                    guided.options.configuration.file
                )
            }).unwrap_or_else(|| {
                format!(
                    " · Источник: {} · Базовое значение: {:.1} Hz",
                    v.sample_rate_source, v.sample_rate_base_hz
                )
            });
            format!(
                "[↑/↓] Параметр  [←/→] Изменить  [S] Сохранить  [Esc] Назад\nНоминальная частота: {:.1} Hz{}{}",
                config.source.sample_rate_hz,
                provenance,
                if active_runtime {
                    "\nПараметры источника и DSP текущего Runtime доступны только для чтения"
                } else {
                    ""
                }
            )
        }
        super::ServicePage::Plugins => "[↑/↓] Выбрать  [/] Фильтр  [Enter] Подробности  [A] Добавить  [Space] Вкл/выкл  [X] Удалить  [Esc] Назад".into(),
        super::ServicePage::Help | super::ServicePage::About => {
            "[Enter/Esc] Вернуться в общее меню".into()
        }
    };
    let message = if service.confirm_unsaved {
        "Есть несохранённые изменения. [S] Сохранить  [D] Не сохранять  [Esc] Остаться"
    } else {
        &v.message
    };
    f.render_widget(
        Paragraph::new(format!("{help}\n{message}"))
            .style(
                Style::default()
                    .fg(if service.confirm_unsaved {
                        p.warning
                    } else {
                        p.muted
                    })
                    .bg(p.background),
            )
            .wrap(Wrap { trim: false }),
        parts[2],
    );
    if v.overlay.is_some() {
        overlay(f, v, status, config, p);
    }
}

fn guided_screen(f: &mut Frame, area: Rect, v: &View) {
    let Some(g) = &v.guided else { return };
    let p = v.settings.appearance.palette();
    f.render_widget(Clear, area);
    f.render_widget(
        Block::default().style(Style::default().fg(p.text).bg(p.background)),
        area,
    );
    let header = match g.page {
        super::GuidedPage::Home => "Главный экран",
        super::GuidedPage::Program => "Шаг 1 из 4 · Программа сессии",
        super::GuidedPage::Saving => "Шаг 2 из 4 · Сохранение",
        super::GuidedPage::FolderPicker => "Шаг 2 из 4 · Выбор папки",
        super::GuidedPage::Preflight => "Шаг 3 из 4 · Проверка оборудования",
        super::GuidedPage::Experiment => "Шаг 4 из 4 · Проведение эксперимента",
        super::GuidedPage::Diagnostics => "Диагностика сигнала",
        super::GuidedPage::BetweenExperiments => "Задание завершено",
        super::GuidedPage::Summary => "Сессия завершена",
        super::GuidedPage::HomeReplayInput => "Открыть или воспроизвести запись",
        super::GuidedPage::HomeAnalyzeInput => "Анализировать запись",
        super::GuidedPage::HomeLiveSetup => "Подключиться к живому источнику",
        super::GuidedPage::HomeDemoSetup => "Запустить демонстрацию",
        super::GuidedPage::AnalysisResult => "Результат анализа",
    };
    let parts = Layout::vertical([
        Constraint::Length(3),
        Constraint::Min(4),
        Constraint::Length(4),
    ])
    .split(area);
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" LEMON", Style::default().fg(p.accent).bold()),
            Span::raw(" · EEG-сессии"),
        ]))
        .style(Style::default().fg(p.text).bg(p.background)),
        parts[0],
    );
    if g.page == super::GuidedPage::Experiment {
        render_experiment_screen(f, parts[1], g, &p, v.settings.general.unicode);
        f.render_widget(
            Paragraph::new(format!(
                "[Space] Пауза/продолжить таймер  [D] Диагностика сигнала  [Esc] Безопасная остановка\n{}",
                g.message
            ))
            .style(Style::default().fg(p.muted).bg(p.background))
            .wrap(Wrap { trim: false }),
            parts[2],
        );
        if let Some(editing) = &g.editing {
            guided_edit_overlay(f, area, editing, &p);
        }
        return;
    }
    let body = match g.page {
        super::GuidedPage::Home => {
            let c = &g.options.configuration;
            let mut text = format!("Что вы хотите сделать?\n\nАктивная конфигурация\n  Файл: {}\n  Источник: {}\n  Порты: {}\n  Каналы: {}\n  Номинальная частота: {:.3} Гц\n\n", c.file, c.source, if c.ports.is_empty() { "не указаны".into() } else { c.ports.join(", ") }, if c.channels.is_empty() { "не указаны".into() } else { c.channels.join(", ") }, c.sample_rate_hz);
            for (i, item) in ["Провести новую сессию", "Подключиться к живому источнику", "Открыть или воспроизвести запись", "Анализировать запись", "Запустить демонстрацию"].iter().enumerate() { text.push_str(&format!("{} {}\n", if g.library_selection == i { "▶" } else { " " }, item)); }
            text.push_str("\n[M] Общее меню");
            text
        }
        super::GuidedPage::Program => {
            let selected_marker = if v.settings.general.unicode { "▶" } else { ">" };
            let mut left = String::new();
            if !g.warnings.is_empty() {
                left.push_str(&format!("Предупреждение: {}\n\n", g.warnings.join("; ")));
            }
            for (i, entry) in g.entries.iter().enumerate() { left.push_str(&format!("{} {}\n  {} подходов · {:.1} мин\n", if g.focus == super::GuidedFocus::Library && g.library_selection == i { selected_marker } else { " " }, entry.protocol().display_name, entry.trial_count(), entry.estimated_seconds() / 60.)); }
            let mut right = String::new();
            for (i, entry) in g.queue.entries().iter().enumerate() { right.push_str(&format!("{} {}. {}\n", if g.focus == super::GuidedFocus::Session && g.session_selection == i { selected_marker } else { " " }, i + 1, entry.protocol().display_name)); }
            let (trials, seconds) = g.queue.totals();
            right.push_str(&format!("\nИтого: {} заданий · {} подходов · {:.1} мин", g.queue.len(), trials, seconds / 60.));
            guided_panels(f, parts[1], header, &left, &right, v);
            let help = if g.focus == super::GuidedFocus::Library {
                "Библиотека · [↑/↓] Выбрать  [Tab] В этой сессии  [Enter] Добавить\n[Esc] Главный экран  [?] Помощь"
            } else if g.queue.is_empty() {
                "В этой сессии · [Tab] Библиотека  [Enter] Продолжить\nЧтобы продолжить, добавьте хотя бы одно задание.  [Esc] Главный экран"
            } else {
                "В этой сессии · [↑/↓] Выбрать  [Tab] Библиотека  [Enter] Продолжить\n[Ctrl+↑/↓] или [/] Порядок  [Backspace/X] Удалить  [Esc] Главный экран"
            };
            f.render_widget(
                Paragraph::new(format!("{help}\n{}", g.message))
                    .style(Style::default().fg(p.muted).bg(p.background))
                    .wrap(Wrap { trim: false }),
                parts[2],
            );
            return;
        }
        super::GuidedPage::Saving => format!("Корневая папка\n  {}\n\nИмя сессии\n  {}\n\nИтоговый путь\n  {}\n\nВнутри будут session.json и отдельные каталоги заданий.\n\n{}", g.root.display(), g.name, experiment::planned_session_path(&g.root, &g.name).map(|(path, _)| path.display().to_string()).unwrap_or_else(|_| "путь не прошёл проверку".into()), g.message),
        super::GuidedPage::FolderPicker => {
            let mut text = format!("Текущий каталог\n{}\n\n", g.root.display());
            for (i, path) in g.folder_entries.iter().enumerate() { text.push_str(&format!("{}{} {}\n", if i + 1 == g.folder_entries.len() { "└─" } else { "├─" }, if g.folder_selection == i { "▶" } else { " " }, path.file_name().unwrap_or_default().to_string_lossy())); }
            text.push_str(&format!("\n{}", g.message));
            text
        }
        super::GuidedPage::Preflight => {
            if let Some(snapshot) = &g.preflight {
                let status = match snapshot.readiness {
                    super::PreflightReadiness::Waiting => "Ожидание данных",
                    super::PreflightReadiness::Ready => "Готово",
                    super::PreflightReadiness::Warning => "Есть предупреждения",
                    super::PreflightReadiness::Critical => "Старт недоступен",
                };
                let mut text = format!(
                    "Состояние: {status}\n\nИсточник: {}\nПорты: {}\nКаналы: {}\nНоминальная частота: {:.1} Гц\nФактическая скорость: {:.1} отсчётов/с\nПропуски: {} · ошибки: {}\n",
                    snapshot.source,
                    if snapshot.ports.is_empty() { "не указаны".into() } else { snapshot.ports.join(", ") },
                    if snapshot.channels.is_empty() { "ожидание данных".into() } else { snapshot.channels.join(", ") },
                    snapshot.nominal_rate_hz,
                    snapshot.actual_rate_hz,
                    snapshot.lost_samples,
                    snapshot.errors
                );
                for (channel, min, max) in &snapshot.ranges {
                    text.push_str(&format!("\n{channel}: {min:.2} … {max:.2}"));
                }
                for warning in &snapshot.warnings {
                    text.push_str(&format!("\n⚠ {warning}"));
                }
                if let Some(error) = &snapshot.fatal_error {
                    text.push_str(&format!("\nОшибка: {error}"));
                }
                text.push_str("\n\nЭто инженерная проверка потока, не физиологическая оценка EEG.");
                text
            } else {
                format!("{}\n\nИсточник подготавливается. Интерфейс остаётся доступным.", g.message)
            }
        }
        super::GuidedPage::Experiment => unreachable!(),
        super::GuidedPage::Diagnostics => {
            let snapshot = g.experiment.as_ref();
            let context = if g.replay_active {
                "Воспроизведение записи"
            } else if g.diagnostics_return == super::GuidedPage::Preflight {
                "Проверка оборудования продолжается"
            } else {
                "Эксперимент продолжается"
            };
            let mut text = format!(
                "{context} · Подход {} из {} · {} · {}\n\nЗапись: {}\nФактическая скорость: {:.1} отсчётов/с\nПропуски: {} · ошибки: {}\n",
                snapshot.and_then(|s| s.trial_number).map_or("—".into(), |n| n.to_string()),
                snapshot.map_or(0, |s| s.total_trials),
                snapshot.and_then(|s| s.label.as_deref()).unwrap_or("Проверка оборудования"),
                snapshot.map_or("00:00".into(), |s| format!("{:02}:{:02}", s.phase_remaining_ns / 60_000_000_000, s.phase_remaining_ns / 1_000_000_000 % 60)),
                if g.recording_active { "идёт" } else { "не активна" },
                g.runtime_rate_hz,
                g.runtime_lost,
                g.runtime_errors
            );
            for (channel, min, max) in &g.runtime_ranges {
                text.push_str(&format!("\n{channel}: диапазон {min:.2} … {max:.2}"));
            }
            text.push_str("\n\nRaw и инженерные статусы не являются физиологической интерпретацией.");
            text
        }
        super::GuidedPage::BetweenExperiments => {
            if let Some(item) = &g.completed_item {
                format!(
                    "{}\nСтатус: {:?}\nЗавершено подходов: {} / {}\nЗапись: {}\n{}\n\nСледующее задание: {}",
                    item.name,
                    item.status,
                    item.completed_trials,
                    item.total_trials,
                    item.recording_path.as_ref().map_or("Запись недоступна".into(), |path| path.display().to_string()),
                    item.warnings.join("\n"),
                    g.next_name.as_deref().unwrap_or("очередь завершена")
                )
            } else { "Сохранение результата…".into() }
        }
        super::GuidedPage::Summary => {
            let mut text = format!("Каталог сессии: {}\n\n", g.summary_directory.as_ref().map_or("—".into(), |path| path.display().to_string()));
            for (index, item) in g.summary_items.iter().enumerate() {
                text.push_str(&format!("{} {}. {}   {:?}   {}/{}\n", if index == g.summary_selection { ">" } else { " " }, index + 1, item.name, item.status, item.completed_trials, item.total_trials));
            }
            if g.summary_items.get(g.summary_selection).and_then(|item| item.recording_path.as_ref()).is_none() {
                text.push_str("\nЗапись недоступна");
            }
            if !g.message.is_empty() { text.push_str(&format!("\n\n{}", g.message)); }
            text
        }
        super::GuidedPage::HomeReplayInput | super::GuidedPage::HomeAnalyzeInput => {
            if g.pending {
                "Подготовка…".into()
            } else {
                let mut text = format!("Текущий каталог\n{}\n\n", g.root.display());
                for (index, path) in g.folder_entries.iter().enumerate() {
                    text.push_str(&format!(
                        "{}{} {}\n",
                        if index + 1 == g.folder_entries.len() { "└─" } else { "├─" },
                        if g.folder_selection == index { "▶" } else { " " },
                        path.file_name().unwrap_or_default().to_string_lossy()
                    ));
                }
                text.push_str("\nВыберите папку записи или введите путь вручную.");
                text
            }
        }
        super::GuidedPage::HomeLiveSetup => {
            let c = &g.options.configuration;
            format!(
                "Проверьте параметры подключения\n\nИсточник: {}\nПорты: {}\nКаналы: {}\nНоминальная частота: {:.1} Гц\n\n[Enter/R] Подключиться\n[Esc] Назад\n\n{}",
                c.source,
                if c.ports.is_empty() { "не указаны".into() } else { c.ports.join(", ") },
                if c.channels.is_empty() { "не указаны".into() } else { c.channels.join(", ") },
                c.sample_rate_hz,
                g.message
            )
        }
        super::GuidedPage::HomeDemoSetup => format!(
            "Синтетический источник использует текущую DSP-конфигурацию и не требует оборудования.\n\n[Enter/R] Запустить демонстрацию\n[Esc] Назад\n\n{}",
            g.message
        ),
        super::GuidedPage::AnalysisResult => format!(
            "{}\n\n{}",
            if g.analysis_result.is_some() { "Анализ завершён" } else { "Анализ не выполнен" },
            g.message
        ),
    };
    f.render_widget(
        Paragraph::new(body).wrap(Wrap { trim: false }).block(
            Block::bordered()
                .title(header)
                .border_style(Style::default().fg(p.muted))
                .style(Style::default().fg(p.text).bg(p.background)),
        ),
        parts[1],
    );
    let help = match g.page {
        super::GuidedPage::Home => {
            "[↑/↓] Выбрать  [Enter] Открыть  [M] Общее меню  [?] Помощь  [Q] Выйти"
        }
        super::GuidedPage::Program => "[Tab] Область  [Enter] Добавить  [Delete] Удалить  [Ctrl+↑/↓] Порядок (PgUp/PgDn — алиасы)  [→] К сохранению  [Esc] Назад",
        super::GuidedPage::Saving => "[F] Выбрать папку  [N] Имя сессии  [Enter] Проверить и продолжить  [←] Назад",
        super::GuidedPage::FolderPicker => "[↑/↓] Выбрать  [Enter] Открыть  [Backspace] Вверх  [P] Ввести путь  [C] Создать  [S] Выбрать  [Esc] Назад",
        super::GuidedPage::Preflight => match g.preflight.as_ref().map(|snapshot| snapshot.readiness) {
            Some(super::PreflightReadiness::Ready) => "[Enter] Начать запись  [D] Диагностика сигнала  [Esc] Назад",
            Some(super::PreflightReadiness::Warning) => "[Enter] Начать несмотря на предупреждения  [D] Диагностика сигнала  [Esc] Назад",
            Some(super::PreflightReadiness::Critical) => "Старт недоступен  [D] Диагностика сигнала  [Esc] Назад",
            _ => "Ожидание данных  [D] Диагностика сигнала  [Esc] Назад",
        },
        super::GuidedPage::Experiment => "[Space] Пауза/продолжить таймер  [D] Диагностика сигнала  [Esc] Безопасная остановка",
        super::GuidedPage::Diagnostics => "[D/Esc] Вернуться к заданию",
        super::GuidedPage::BetweenExperiments => "[Enter] Следующее задание  [F] Завершить сессию",
        super::GuidedPage::Summary => "[O] Открыть выбранную запись  [A] Анализировать  [Enter] На главный экран",
        super::GuidedPage::HomeReplayInput => "[↑/↓] Выбрать  [Enter] Открыть папку  [Backspace] Вверх  [S] Воспроизвести эту папку  [P] Ввести путь  [Esc] На главный экран",
        super::GuidedPage::HomeAnalyzeInput => "[↑/↓] Выбрать  [Enter] Открыть папку  [Backspace] Вверх  [S] Анализировать эту папку  [P] Ввести путь  [Esc] На главный экран",
        super::GuidedPage::HomeLiveSetup => "[Enter/R] Подключиться  [Esc] На главный экран",
        super::GuidedPage::HomeDemoSetup => "[Enter/R] Запустить  [Esc] На главный экран",
        super::GuidedPage::AnalysisResult => "[Enter] На главный экран",
    };
    f.render_widget(
        Paragraph::new(format!("{}\n{}", help, g.message))
            .style(Style::default().fg(p.muted).bg(p.background))
            .wrap(Wrap { trim: false }),
        parts[2],
    );
    if let Some(editing) = &g.editing {
        guided_edit_overlay(f, area, editing, &p);
    }
}

fn guided_edit_overlay(f: &mut Frame, area: Rect, editing: &super::GuidedEdit, palette: &Palette) {
    let (title, value, hint) = match editing {
        super::GuidedEdit::Name(value) => ("Имя сессии", value, "Введите безопасное имя"),
        super::GuidedEdit::Path(value) => ("Путь к папке", value, "Введите существующий каталог"),
        super::GuidedEdit::FolderName(value) => ("Создать папку", value, "Введите имя новой папки"),
        super::GuidedEdit::ReplayPath(value) => ("Открыть запись", value, "Введите путь к записи"),
        super::GuidedEdit::AnalyzeInput(value) => {
            ("Анализировать запись", value, "Введите путь к записи")
        }
        super::GuidedEdit::AnalyzeOutput { value, .. } => {
            ("Результат анализа", value, "Введите каталог AnalysisBundle")
        }
    };
    let width = area.width.saturating_sub(4).min(72);
    let height = 8.min(area.height.saturating_sub(2));
    let rect = Rect::new(
        area.x + area.width.saturating_sub(width) / 2,
        area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    );
    f.render_widget(Clear, rect);
    f.render_widget(
        Paragraph::new(format!(
            "{hint}\n\n{value}_\n\n[Enter] Подтвердить  [Esc] Отмена"
        ))
        .wrap(Wrap { trim: false })
        .style(Style::default().fg(palette.text).bg(palette.background))
        .block(
            Block::bordered()
                .title(title)
                .border_style(Style::default().fg(palette.accent)),
        ),
        rect,
    );
}

fn render_experiment_screen(
    f: &mut Frame,
    area: Rect,
    g: &super::GuidedState,
    p: &Palette,
    unicode: bool,
) {
    let block = Block::bordered()
        .title("Шаг 4 из 4 · Проведение эксперимента")
        .border_style(Style::default().fg(p.muted))
        .style(Style::default().fg(p.text).bg(p.background));
    let inner = block.inner(area);
    f.render_widget(block, area);
    let Some(snapshot) = &g.experiment else {
        f.render_widget(
            Paragraph::new("Подготовка записи…")
                .alignment(Alignment::Center)
                .style(Style::default().fg(p.accent).bold()),
            inner,
        );
        return;
    };
    let top = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(3),
        Constraint::Length(2),
    ])
    .split(inner);
    let timer = format!(
        "{:02}:{:02}",
        snapshot.phase_remaining_ns / 60_000_000_000,
        snapshot.phase_remaining_ns / 1_000_000_000 % 60
    );
    let trial = snapshot.trial_number.map_or("—".into(), |n| n.to_string());
    f.render_widget(
        Paragraph::new(format!(
            "{} · Подход {} из {} · {} · {} {}",
            snapshot.display_name,
            trial,
            snapshot.total_trials,
            timer,
            if unicode { "●" } else { "*" },
            if g.recording_active {
                "Запись"
            } else {
                "Запись не активна"
            }
        ))
        .alignment(Alignment::Center)
        .style(Style::default().fg(p.text).bold()),
        top[0],
    );
    let (instruction, phase) = match snapshot.status {
        experiment::Status::Ready | experiment::Status::Preparation => (
            "Устройтесь удобно. Эксперимент скоро начнётся.".to_string(),
            "Подготовка",
        ),
        experiment::Status::Baseline => (
            format!(
                "{}\n\nСмотрите на точку и расслабьтесь",
                if unicode { "•" } else { "+" }
            ),
            "Фон",
        ),
        experiment::Status::Cue => (
            format!(
                "Приготовьтесь\n\n{}",
                snapshot.label.as_deref().unwrap_or("Следующее задание")
            ),
            "Следующее задание",
        ),
        experiment::Status::Task => (
            snapshot
                .label
                .clone()
                .unwrap_or_else(|| "Выполняйте задание".into()),
            "Выполняйте задание",
        ),
        experiment::Status::Rest => ("Расслабьтесь. Ожидайте следующий подход.".into(), "Отдых"),
        experiment::Status::Paused => (
            "Эксперимент приостановлен. Запись продолжается.".into(),
            "Пауза · запись продолжается",
        ),
        experiment::Status::Completed => {
            ("Задание завершено. Запись сохраняется.".into(), "Завершено")
        }
        experiment::Status::Cancelled => (
            "Эксперимент остановлен. Записанные данные сохраняются.".into(),
            "Остановлено",
        ),
        experiment::Status::Failed => (
            if g.message.is_empty() {
                "Не удалось продолжить эксперимент.".into()
            } else {
                g.message.clone()
            },
            "Ошибка · данные сохраняются",
        ),
    };
    let instruction_height = wrapped_instruction_height(&instruction, top[1].width)
        .min(top[1].height)
        .max(1);
    let instruction = Paragraph::new(instruction)
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: false })
        .style(Style::default().fg(p.accent).add_modifier(Modifier::BOLD));
    let instruction_area = Rect::new(
        top[1].x,
        top[1].y + top[1].height.saturating_sub(instruction_height) / 2,
        top[1].width,
        instruction_height,
    );
    f.render_widget(instruction, instruction_area);
    let phase = if g.recording_active {
        phase.to_string()
    } else {
        format!("{phase} · запись не активна")
    };
    f.render_widget(
        Paragraph::new(phase)
            .alignment(Alignment::Center)
            .style(Style::default().fg(p.muted)),
        top[2],
    );
}

fn wrapped_instruction_height(text: &str, width: u16) -> u16 {
    let width = usize::from(width.max(1));
    text.split('\n')
        .map(|line| {
            let mut rows = 1usize;
            let mut used = 0usize;
            for word in line.split_whitespace() {
                let word_width = word.chars().count();
                let separator = usize::from(used > 0);
                if used + separator + word_width <= width {
                    used += separator + word_width;
                } else {
                    rows += 1;
                    used = word_width;
                }
            }
            rows
        })
        .sum::<usize>()
        .try_into()
        .unwrap_or(u16::MAX)
}

fn guided_panels(f: &mut Frame, area: Rect, title: &str, left: &str, right: &str, v: &View) {
    let p = v.settings.appearance.palette();
    let Some(guided) = &v.guided else { return };
    let active_marker = if v.settings.general.unicode {
        "▶"
    } else {
        ">"
    };
    let library_active = guided.focus == super::GuidedFocus::Library;
    let session_active = !library_active;
    let chunks = if area.width >= 90 {
        Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).split(area)
    } else {
        Layout::vertical([
            Constraint::Length((area.height / 2).max(4)),
            Constraint::Min(4),
        ])
        .split(area)
    };
    f.render_widget(
        Paragraph::new(left)
            .wrap(Wrap { trim: false })
            .style(Style::default().fg(p.text).add_modifier(if library_active {
                Modifier::BOLD
            } else {
                Modifier::empty()
            }))
            .block(
                Block::bordered()
                    .title(format!(
                        "{} Библиотека готовых заданий",
                        if library_active { active_marker } else { " " }
                    ))
                    .border_style(Style::default().fg(if library_active {
                        p.accent
                    } else {
                        p.muted
                    })),
            ),
        chunks[0],
    );
    f.render_widget(
        Paragraph::new(right)
            .wrap(Wrap { trim: false })
            .style(Style::default().fg(p.text).add_modifier(if session_active {
                Modifier::BOLD
            } else {
                Modifier::empty()
            }))
            .block(
                Block::bordered()
                    .title(format!(
                        "{} В этой сессии",
                        if session_active { active_marker } else { " " }
                    ))
                    .border_style(Style::default().fg(if session_active {
                        p.accent
                    } else {
                        p.muted
                    })),
            ),
        chunks[1],
    );
    let _ = title;
}
fn sources(
    f: &mut Frame,
    area: Rect,
    v: &View,
    s: &RuntimeStatus,
    c: &Config,
    ports: &[String],
    dropped: u64,
) {
    let skew = v
        .latest
        .as_ref()
        .and_then(|b| b.skew_ms)
        .map_or("unknown".into(), |x| format!("{x:.2} ms"));
    para(f,area,"Sources",format!("LEMON — Lightweight EEG Monitoring Of Neuroactivity\n\nMode: {}\nPorts: {}\nSelected: {:?}\nChannels: {} | nominal: {} Hz | arrival: {:.1} samples/s/channel\nSamples: {} | blocks: {} | lost: {} | errors: {} | outliers: {}\nChannel skew: {}\nDisplay dropped: {} | consumer blocks: {} | consumer dropped: {}\n\n{}\n\nQuality: {:?}",c.source.mode,if ports.is_empty(){"No serial ports detected".into()}else{ports.join(", ")},c.source.ports,c.source.channels,c.source.sample_rate_hz,s.rate_hz,s.received_samples,s.processed_blocks,s.lost_samples,s.errors,s.outliers,skew,dropped,s.consumer_blocks,s.consumer_dropped,if matches!(c.source.mode.as_str(), "serial" | "serial-test"){"Serial protocol from configuration. Nominal rate; reconstructed timestamps do not synchronize devices."}else{"Raw recording and processing continue independently of display refresh and pause."},(0..c.source.channels).map(|i|quality(v,s,i)).collect::<Vec<_>>()),v);
}
fn waveform(f: &mut Frame, area: Rect, v: &View, status: &RuntimeStatus, c: &Config, p: &Palette) {
    let indices: Vec<_> = (0..v.history.len()).filter(|i| v.selected(*i)).collect();
    if indices.is_empty() {
        para(
            f,
            area,
            "Waveform",
            "Selected channel is unavailable. Press C to select all channels.".into(),
            v,
        );
        return;
    }
    let areas = Layout::vertical(vec![
        Constraint::Ratio(1, indices.len() as u32);
        indices.len()
    ])
    .split(area);
    for (row, &i) in indices.iter().enumerate() {
        if v.history[i].is_empty() {
            para(
                f,
                areas[row],
                &format!("ch{} | Unknown", i + 1),
                "Waiting for samples...".into(),
                v,
            );
            continue;
        }
        let end = v.history[i].iter().last().map_or(0., |v| v.time);
        let start = (end - v.settings.waveform.seconds).max(0.);
        let right = (start + v.settings.waveform.seconds).max(end);
        let width = areas[row].width.saturating_sub(12).max(1) as usize;
        let mut style = v.settings.waveform.style;
        let threshold = v.settings.waveform.auto_envelope_threshold;
        if style == WaveStyle::Line
            && threshold > 0.
            && v.history[i].iter().filter(|p| p.time >= start).count() as f64 / width as f64
                > threshold
        {
            style = WaveStyle::Envelope;
        }
        let raw = crate::waveform::series(&v.history[i], false, start, right, width, style);
        let clean = crate::waveform::series(&v.history[i], true, start, right, width, style);
        let max = if v.settings.waveform.auto_scale {
            raw.iter()
                .chain(&clean)
                .flat_map(|v| v.points.iter())
                .map(|v| v.1.abs())
                .fold(1f64, f64::max)
                * 1.1
        } else {
            v.settings.waveform.fixed_max
        };
        let marker = if v.settings.general.unicode && style != WaveStyle::Points {
            symbols::Marker::Braille
        } else {
            symbols::Marker::Dot
        };
        let mut sets = Vec::new();
        if v.settings.waveform.mode != WaveMode::Filtered {
            for (n, s) in raw.iter().enumerate() {
                let dataset = Dataset::default()
                    .marker(marker)
                    .graph_type(if s.line {
                        GraphType::Line
                    } else {
                        GraphType::Scatter
                    })
                    .style(Style::default().fg(brightness(
                        p.raw,
                        p.background,
                        if v.settings.waveform.mode == WaveMode::Both {
                            v.settings.waveform.raw_brightness
                        } else {
                            1.
                        },
                    )))
                    .data(&s.points);
                sets.push(if n == 0 {
                    dataset.name(format!("Raw {style:?}"))
                } else {
                    dataset
                });
            }
        }
        if v.settings.waveform.mode != WaveMode::Raw {
            for (n, s) in clean.iter().enumerate() {
                let dataset = Dataset::default()
                    .marker(marker)
                    .graph_type(if s.line {
                        GraphType::Line
                    } else {
                        GraphType::Scatter
                    })
                    .style(Style::default().fg(brightness(
                        p.filtered,
                        p.background,
                        v.settings.waveform.filtered_brightness,
                    )))
                    .data(&s.points);
                sets.push(if n == 0 {
                    dataset.name(format!("Filtered {style:?}"))
                } else {
                    dataset
                });
            }
        }
        let q = quality(v, status, i);
        let title = Line::from(vec![
            Span::styled(
                format!(
                    "{} ",
                    v.latest
                        .as_ref()
                        .and_then(|b| b.raw_channels.get(i))
                        .map_or("channel", |c| c.id.as_str())
                ),
                Style::default().fg(p.channels[i % 2]).bold(),
            ),
            Span::styled(format!("{q:?}"), Style::default().fg(quality_color(q, p))),
            Span::raw(format!(
                " | {style:?} | {} s | {} | {}",
                v.settings.waveform.seconds,
                units(c),
                if v.settings.waveform.auto_scale {
                    "Auto"
                } else {
                    "Fixed"
                }
            )),
        ]);
        let mut chart = Chart::new(sets)
            .style(Style::default().fg(p.text).bg(p.background))
            .hidden_legend_constraints((Constraint::Percentage(50), Constraint::Percentage(80)))
            .block(panel(title, v))
            .x_axis(
                Axis::default()
                    .title("Time, s")
                    .bounds([start, right])
                    .labels([format!("{start:.1}"), format!("{right:.1}")]),
            )
            .y_axis(Axis::default().title(units(c)).bounds([-max, max]).labels([
                format!("{:.1}", -max),
                "0".into(),
                format!("{max:.1}"),
            ]));
        if !v.settings.appearance.legends {
            chart = chart.legend_position(None);
        }
        f.render_widget(chart, areas[row]);
    }
}
fn replay_mu(f: &mut Frame, area: Rect, v: &View) {
    use crate::ReplayPanelState::*;
    let Some(ui) = &v.replay_panel else { return };
    let snapshot = ui.snapshot.lock().expect("replay panel").clone();
    let mut body = match &snapshot.state {
        Idle => "Модуль не запущен".into(),
        Waiting => "Ожидание данных".into(),
        Running => "Модуль активен".into(),
        Stopped => "Модуль остановлен".into(),
        Failed(reason) => format!("! Ошибка · {reason}"),
        Finished(detail) => {
            let suffix = if snapshot.panel.is_some() {
                ""
            } else {
                " · результата нет"
            };
            format!(
                "Воспроизведение завершено{suffix}{}",
                detail
                    .as_ref()
                    .map_or_else(String::new, |detail| format!("\n{detail}"))
            )
        }
    };
    if let Some(panel) = snapshot.panel {
        if matches!(snapshot.state, Failed(_)) {
            body.push_str("\nДанные не обновляются");
        }
        body.push_str(&format!(
            "\n\n{} · {}.{:03}\n",
            panel.text,
            clock(panel.time_ns),
            panel.time_ns / 1_000_000 % 1000
        ));
    }
    if let Some(frame) = snapshot.unknown_frame {
        body.push_str(&format!("\nОтвет на неизвестный кадр {frame} пропущен"));
    }
    let gaps = snapshot.gaps;
    body.push_str(&format!(
        "\nПропуски записи: {} · мост: {} · модуль: {}",
        gaps.source_lost_samples, gaps.bridge_dropped_blocks, gaps.plugin_dropped_frames
    ));
    para(
        f,
        area,
        if snapshot.windows {
            "Окна Replay · IPC 2"
        } else {
            "Mu"
        },
        body,
        v,
    );
}

fn spectrum(f: &mut Frame, area: Rect, v: &View, c: &Config, p: &Palette) {
    // Panel positions follow acquisition channels, never the number of ready FFTs.
    let indices: Vec<_> = (0..c.source.channels).filter(|i| v.selected(*i)).collect();
    if indices.is_empty() {
        para(
            f,
            area,
            "Spectrum",
            "Selected channel unavailable. Press C.".into(),
            v,
        );
        return;
    }
    let areas = Layout::vertical(vec![
        Constraint::Ratio(1, indices.len() as u32);
        indices.len()
    ])
    .split(area);
    let convert = |y: f64| {
        if v.settings.spectral.log_scale {
            10. * y.max(1e-12).log10()
        } else {
            y
        }
    };
    for (row, &i) in indices.iter().enumerate() {
        let id = v
            .latest
            .as_ref()
            .and_then(|block| block.raw_channels.get(i))
            .map(|channel| channel.id.clone())
            .unwrap_or_else(|| format!("ch{}", i + 1));
        let ready = v.spectrum.as_ref().and_then(|spectrum| {
            spectrum
                .channels
                .iter()
                .find(|channel| channel.channel == id)
                .map(|channel| (spectrum, channel))
        });
        let Some((s, ch)) = ready else {
            let warming = v
                .latest
                .as_ref()
                .and_then(|block| block.sample_metadata.get(i))
                .and_then(|samples| samples.last())
                .is_some_and(|sample| sample.filter_warmup);
            let state = if v.source_finished_seen {
                "Source stopped"
            } else if warming {
                "Filter warmup"
            } else {
                "Waiting for valid window"
            };
            para(f, areas[row], &format!("{id} | {state}"), format!(
                "No current PSD. A contiguous window of {} samples ({:.2} s) is required after warmup.\nInvalidated spectra are not displayed.",
                c.processing.window_samples, c.processing.window_samples as f64 / c.source.sample_rate_hz), v);
            continue;
        };
        let raw: Vec<_> = s
            .frequencies
            .iter()
            .copied()
            .zip(ch.raw_psd.iter().map(|v| convert(*v)))
            .collect();
        let clean: Vec<_> = s
            .frequencies
            .iter()
            .copied()
            .zip(ch.filtered_psd.iter().map(|v| convert(*v)))
            .collect();
        let peak = ch
            .filtered_psd
            .iter()
            .enumerate()
            .skip(1)
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map_or(0., |(i, _)| s.frequencies[i]);
        let min = if v.settings.spectral.log_scale {
            -120.
        } else {
            0.
        };
        let max = raw
            .iter()
            .chain(&clean)
            .map(|v| v.1)
            .fold(min + 1., f64::max);
        let max = if v.settings.spectral.log_scale {
            max + 3.
        } else {
            max * 1.1
        };
        let band_points: Vec<Vec<_>> = c
            .processing
            .bands
            .iter()
            .map(|b| {
                if visible(v, &b.name) {
                    clean
                        .iter()
                        .copied()
                        .filter(|(hz, _)| *hz >= b.low_hz && *hz < b.high_hz)
                        .collect()
                } else {
                    Vec::new()
                }
            })
            .collect();
        let mut sets = vec![
            Dataset::default()
                .name("Raw PSD")
                .data(&raw)
                .graph_type(GraphType::Line)
                .style(Style::default().fg(p.raw)),
            Dataset::default()
                .name("Filtered PSD")
                .data(&clean)
                .graph_type(GraphType::Line)
                .style(Style::default().fg(p.filtered)),
        ];
        for (j, points) in band_points.iter().enumerate() {
            if !points.is_empty() {
                sets.push(
                    Dataset::default()
                        .name(c.processing.bands[j].name.as_str())
                        .data(points)
                        .graph_type(GraphType::Line)
                        .style(Style::default().fg(p.bands[j % 3])),
                );
            }
        }
        let nyquist = c.source.sample_rate_hz / 2.;
        let unit = if v.settings.spectral.log_scale {
            format!("dB re 1 {}^2/Hz", units(c))
        } else {
            format!("{}^2/Hz", units(c))
        };
        let mut chart = Chart::new(sets)
            .style(Style::default().fg(p.text).bg(p.background))
            .hidden_legend_constraints((Constraint::Percentage(70), Constraint::Percentage(90)))
            .block(panel(
                format!(
                    "{} | peak {:.1} Hz | raw 48-52 Hz: {:.1}%",
                    ch.channel,
                    peak,
                    ch.mains_ratio * 100.
                ),
                v,
            ))
            .x_axis(
                Axis::default()
                    .title("Frequency, Hz")
                    .bounds([0., nyquist])
                    .labels([
                        "0".into(),
                        format!("{:.1}", nyquist / 2.),
                        format!("{nyquist:.1}"),
                    ]),
            )
            .y_axis(
                Axis::default()
                    .title(unit)
                    .bounds([min, max])
                    .labels([format!("{min:.1}"), format!("{max:.1}")]),
            );
        if !v.settings.appearance.legends {
            chart = chart.legend_position(None);
        }
        f.render_widget(chart, areas[row]);
    }
}
fn bands(
    f: &mut Frame,
    area: Rect,
    v: &View,
    status: &RuntimeStatus,
    c: &Config,
    p: &Palette,
    compact: bool,
) {
    let parts = Layout::vertical([
        Constraint::Min(4),
        Constraint::Length(if compact { 3 } else { 7 }),
    ])
    .split(area);
    let indices: Vec<_> = (0..c.source.channels).filter(|i| v.selected(*i)).collect();
    if indices.is_empty() {
        para(
            f,
            area,
            "Bands",
            "Selected channel unavailable. Press C.".into(),
            v,
        );
        return;
    }
    let areas = Layout::vertical(vec![
        Constraint::Ratio(1, indices.len() as u32);
        indices.len()
    ])
    .split(parts[0]);
    let mode = v.settings.spectral.power;
    let unit = match mode {
        PowerMode::Absolute => format!("{}^2", units(c)),
        PowerMode::Relative => "% total".into(),
        PowerMode::Baseline => "% baseline change".into(),
    };
    let end = v.band_history.latest_time().unwrap_or(0.);
    let start = (end - v.settings.spectral.history_seconds).max(0.);
    let right = end.max(start + 1.);
    for (row, &ch) in indices.iter().enumerate() {
        let id = v
            .latest
            .as_ref()
            .and_then(|b| b.raw_channels.get(ch))
            .map(|c| c.id.clone())
            .unwrap_or_else(|| format!("ch{}", ch + 1));
        let mut lines = Vec::new();
        for (i, b) in c
            .processing
            .bands
            .iter()
            .enumerate()
            .filter(|(_, b)| visible(v, &b.name))
        {
            for line in v
                .band_history
                .series(&id, &b.name, mode, v.settings.spectral.smoothed)
            {
                lines.push((i, b.name.clone(), line));
            }
        }
        if lines.is_empty() {
            para(
                f,
                areas[row],
                &format!("{} | {:?}", id, quality(v, status, ch)),
                if mode == PowerMode::Baseline {
                    "No baseline values. Configure baseline in experiment JSON; restart to apply."
                        .into()
                } else {
                    "Waiting for band power history. A contiguous FFT window is required.".into()
                },
                v,
            );
            continue;
        }
        let low = lines
            .iter()
            .flat_map(|(_, _, line)| line.iter().map(|p| p.1))
            .fold(0f64, f64::min);
        let high = lines
            .iter()
            .flat_map(|(_, _, line)| line.iter().map(|p| p.1))
            .fold(0.01f64, f64::max);
        let bounds = [if low < 0. { low * 1.1 } else { 0. }, high * 1.1];
        let mut named = Vec::new();
        let datasets: Vec<_> = lines
            .iter()
            .map(|(i, name, line)| {
                let first = !named.contains(i);
                named.push(*i);
                let d = Dataset::default()
                    .data(line)
                    .marker(symbols::Marker::Dot)
                    .graph_type(if line.len() > 1 {
                        GraphType::Line
                    } else {
                        GraphType::Scatter
                    })
                    .style(Style::default().fg(p.bands[*i % 3]));
                if first {
                    d.name(name.as_str())
                } else {
                    d
                }
            })
            .collect();
        let mut chart = Chart::new(datasets)
            .style(Style::default().fg(p.text).bg(p.background))
            .hidden_legend_constraints((Constraint::Percentage(65), Constraint::Percentage(90)))
            .block(panel(
                format!(
                    "{} | {:?} | {:?} history{}",
                    id,
                    quality(v, status, ch),
                    mode,
                    if v.settings.spectral.smoothed && mode == PowerMode::Absolute {
                        " (EMA)"
                    } else {
                        ""
                    }
                ),
                v,
            ))
            .x_axis(
                Axis::default()
                    .title("Time, s")
                    .bounds([start, right])
                    .labels([format!("{start:.1}"), format!("{right:.1}")]),
            )
            .y_axis(
                Axis::default()
                    .title(unit.clone())
                    .bounds(bounds)
                    .labels([format!("{:.1}", bounds[0]), format!("{:.1}", bounds[1])]),
            );
        if !v.settings.appearance.legends {
            chart = chart.legend_position(None);
        }
        f.render_widget(chart, areas[row]);
    }
    let mut table =
        String::from("Channel / Band       Absolute   Relative   EMA      Baseline    Asymmetry\n");
    for b in &v.bands {
        if visible(v, &b.band) {
            table.push_str(&format!(
                "{} {:12} {:8.2} {:7.1}% {:8.2} {:>10} {:>9}\n",
                b.channel,
                b.band,
                b.absolute,
                b.relative * 100.,
                b.smoothed,
                b.baseline_change_pct
                    .map_or("--".into(), |v| format!("{v:+.1}%")),
                b.asymmetry.map_or("--".into(), |v| format!("{v:+.3}"))
            ));
        }
    }
    if v.bands.is_empty() {
        table.push_str("No current window. History is kept with gaps, never filled with zero.\n");
    }
    f.render_widget(Paragraph::new(table), parts[1]);
}
fn recording(f: &mut Frame, area: Rect, v: &View, s: &RuntimeStatus) {
    let names = [
        "Session name",
        "User ID",
        "Electrode 1",
        "Electrode 2",
        "Note",
        "Destination",
    ];
    let mut text = String::new();
    for (i, name) in names.iter().enumerate() {
        text.push_str(&format!(
            "{} {name}: {}\n",
            if i == v.session_selection { ">" } else { " " },
            v.edit_value(i)
        ));
    }
    let elapsed = s
        .recording_started_ns
        .map_or(0, |t| s.now_ns.saturating_sub(t));
    text.push_str(&format!("\n{} | {} (source time)\nRecorded channel-samples: {} | stream lost: {} | stream errors: {}\nFile: {}\n{}\n\nRecent markers and events:\n",if s.recording_active{"REC - session fields locked"}else{"IDLE"},clock(elapsed),s.recording_samples,s.lost_samples,s.errors,s.recording.as_deref().unwrap_or("No recording yet"),v.message));
    for event in s.events.iter().filter(|e| {
        matches!(
            e.kind.as_str(),
            "Marker" | "RecordingStarted" | "RecordingStopped" | "RecordingError" | "SourceError"
        )
    }) {
        text.push_str(&format!(
            "{:.3}s {}: {}\n",
            event.timestamp_ns as f64 / 1e9,
            event.kind,
            event.text
        ));
    }
    if !s.recording_active {
        if let Some(summary) = &s.recording_summary {
            text.push_str(&format!("\nLast recording\n{}", self::summary(summary)));
        }
    }
    para(f, area, "Recording", text, v);
}
fn settings(f: &mut Frame, area: Rect, v: &View, c: &Config, p: &Palette) {
    let field = FIELDS[v.selection];
    let title = format!(
        "Settings{} | {}",
        if v.dirty { " * unsaved" } else { "" },
        CATEGORIES[field.category()]
    );
    let frame = panel(title, v);
    let inner = frame.inner(area);
    f.render_widget(frame, area);
    if inner.height < 10 {
        f.render_widget(
            Paragraph::new(format!(
                "[/] {}\n> {}\n{}\n{}",
                CATEGORIES[field.category()],
                field.name(),
                field.value(&v.settings, c),
                field.hint()
            ))
            .wrap(Wrap { trim: false }),
            inner,
        );
        return;
    }
    let parts = Layout::vertical([Constraint::Min(1), Constraint::Length(5)]).split(inner);
    let (categories, content) = if inner.width >= 88 {
        let split =
            Layout::horizontal([Constraint::Length(20), Constraint::Min(1)]).split(parts[0]);
        (split[0], split[1])
    } else {
        let split = Layout::vertical([Constraint::Length(4), Constraint::Min(1)]).split(parts[0]);
        (split[0], split[1])
    };
    let navigation: Vec<Line> = if inner.width >= 88 {
        CATEGORIES
            .iter()
            .enumerate()
            .map(|(i, name)| {
                Line::from(format!(
                    "{} {}",
                    if i == field.category() { ">" } else { " " },
                    name
                ))
                .style(Style::default().fg(if i == field.category() {
                    p.accent
                } else {
                    p.text
                }))
            })
            .collect()
    } else {
        [0..3, 3..5]
            .into_iter()
            .map(|range| {
                Line::from(
                    range
                        .map(|i| {
                            Span::styled(
                                format!(
                                    "{}{} ",
                                    if i == field.category() { ">" } else { " " },
                                    CATEGORIES[i]
                                ),
                                Style::default().fg(if i == field.category() {
                                    p.accent
                                } else {
                                    p.text
                                }),
                            )
                        })
                        .collect::<Vec<_>>(),
                )
            })
            .collect()
    };
    f.render_widget(
        Paragraph::new(navigation).block(
            Block::bordered()
                .title("Categories")
                .border_style(Style::default().fg(p.muted)),
        ),
        categories,
    );
    let body = Block::bordered()
        .title(format!(" {} ", field.section()))
        .border_style(Style::default().fg(p.muted));
    let body_area = body.inner(content);
    f.render_widget(body, content);
    let entries: Vec<_> = FIELDS
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.category() == field.category())
        .collect();
    let selected = entries
        .iter()
        .position(|(i, _)| *i == v.selection)
        .unwrap_or(0);
    let rows = body_area.height as usize / 2;
    let start = selected
        .saturating_sub(rows.saturating_sub(1) / 2)
        .min(entries.len().saturating_sub(rows));
    let lines: Vec<Line> = entries
        .into_iter()
        .skip(start)
        .take(rows)
        .flat_map(|(i, field)| {
            let value = field.value(&v.settings, c);
            let style = if i == v.selection {
                Style::default().fg(p.accent).bold()
            } else {
                Style::default().fg(p.text)
            };
            [
                Line::from(format!(
                    "{} {}{}",
                    if i == v.selection { ">" } else { " " },
                    field.name(),
                    if field.group() == 5 { " [locked]" } else { "" },
                ))
                .style(style),
                Line::from(format!(
                    "    {}",
                    if value.is_empty() {
                        "(inherit / all)".into()
                    } else {
                        value
                    }
                ))
                .style(Style::default().fg(p.muted)),
            ]
        })
        .collect();
    f.render_widget(Paragraph::new(lines), body_area);
    f.render_widget(
        Paragraph::new(format!(
            "[/] категория (PgUp/PgDn — алиасы) | ↑/↓: параметр\n{}\n{}\n{}",
            field.hint(),
            field.name(),
            field.value(&v.settings, c)
        ))
        .wrap(Wrap { trim: false }),
        parts[1],
    );
}
fn plugin_status(plugin: &plugins::PluginInfo) -> (&'static str, bool) {
    match plugin.state {
        plugins::PluginState::Ready if plugin.enabled => ("ГОТОВ · ВКЛ", true),
        plugins::PluginState::Ready | plugins::PluginState::Disabled => ("ГОТОВ · ВЫКЛ", true),
        plugins::PluginState::Unavailable => ("НЕДОСТУПЕН", false),
        plugins::PluginState::Incompatible => ("НЕСОВМЕСТИМ", false),
    }
}

fn plugin_status_color(plugin: &plugins::PluginInfo, p: &Palette) -> Color {
    match plugin.state {
        plugins::PluginState::Ready if plugin.enabled => p.good,
        plugins::PluginState::Ready | plugins::PluginState::Disabled => p.muted,
        plugins::PluginState::Unavailable => p.warning,
        plugins::PluginState::Incompatible => p.error,
    }
}

fn clip_end(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.into();
    }
    if width <= 1 {
        return "…".into();
    }
    format!("{}…", text.chars().take(width - 1).collect::<String>())
}

fn clip_middle(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.into();
    }
    if width <= 1 {
        return "…".into();
    }
    let left = (width - 1) / 2;
    let right = width - 1 - left;
    let chars = text.chars().collect::<Vec<_>>();
    format!(
        "{}…{}",
        chars[..left].iter().collect::<String>(),
        chars[chars.len() - right..].iter().collect::<String>()
    )
}

fn wrapped_lines(text: &str, width: usize, limit: usize) -> Vec<String> {
    if width == 0 {
        return Vec::new();
    }
    let mut lines = Vec::new();
    for source_line in text.lines() {
        let mut current = String::new();
        for word in source_line.split_whitespace() {
            let needed =
                current.chars().count() + usize::from(!current.is_empty()) + word.chars().count();
            if needed > width && !current.is_empty() {
                lines.push(current);
                current = String::new();
                if lines.len() == limit {
                    return lines;
                }
            }
            if !current.is_empty() {
                current.push(' ');
            }
            current.push_str(word);
        }
        if !current.is_empty() {
            lines.push(current);
            if lines.len() == limit {
                return lines;
            }
        }
    }
    lines
}

fn plugin_name(plugin: &plugins::PluginInfo) -> &str {
    plugin
        .manifest
        .as_ref()
        .map_or(plugin.id.as_str(), |manifest| {
            manifest.display_name.as_str()
        })
}

fn plugin_list(f: &mut Frame, area: Rect, v: &View, p: &Palette) {
    let inner_width = area.width.saturating_sub(4) as usize;
    let mut lines = Vec::new();
    if v.plugins.is_empty() {
        lines.push(Line::from("Плагины не зарегистрированы."));
        lines.push(
            Line::from("Нажмите [A], чтобы добавить плагин").style(Style::default().fg(p.muted)),
        );
    } else if v.filtered_plugin_indices().is_empty() {
        lines.push(Line::from("Нет плагинов, подходящих фильтру."));
        lines.push(Line::from("[/] Изменить фильтр").style(Style::default().fg(p.muted)));
    }
    let indices = v.filtered_plugin_indices();
    let selected_position = indices
        .iter()
        .position(|index| *index == v.plugin_selection)
        .unwrap_or(0);
    let rows = area.height.saturating_sub(2) as usize;
    let capacity = ((rows.saturating_sub(2)) / 2).max(1);
    let start = selected_position.saturating_sub(capacity.saturating_sub(1));
    let end = (start + capacity).min(indices.len());
    if start > 0 {
        lines.push(Line::from(format!("↑ ещё {start}")).style(Style::default().fg(p.muted)));
    }
    for index in &indices[start..end] {
        let plugin = &v.plugins[*index];
        let version = plugin
            .manifest
            .as_ref()
            .map_or("?", |manifest| manifest.version.as_str());
        let (status, ready) = plugin_status(plugin);
        let marker = if *index == v.plugin_selection {
            ">"
        } else {
            " "
        };
        lines.push(Line::from(vec![
            Span::styled(format!("{marker} "), Style::default().fg(p.accent).bold()),
            Span::styled(
                clip_end(plugin_name(plugin), inner_width.saturating_sub(2)),
                Style::default()
                    .fg(if *index == v.plugin_selection {
                        p.accent
                    } else {
                        p.text
                    })
                    .bold(),
            ),
        ]));
        lines.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(format!("v{version} · "), Style::default().fg(p.muted)),
            Span::styled(
                format!("{} {status}", if ready { "●" } else { "!" }),
                Style::default().fg(plugin_status_color(plugin, p)).bold(),
            ),
        ]));
    }
    if end < indices.len() {
        lines.push(
            Line::from(format!("↓ ещё {}", indices.len() - end))
                .style(Style::default().fg(p.muted)),
        );
    }
    let title = if indices.is_empty() {
        "Плагины".into()
    } else {
        format!("Плагины · {} из {}", selected_position + 1, indices.len())
    };
    let title = if v.plugin_filter.is_empty() {
        title
    } else {
        format!("{title} · /{}", clip_end(&v.plugin_filter, 20))
    };
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(panel(title, v)),
        area,
    );
}

fn plugin_inspector(f: &mut Frame, area: Rect, v: &View, p: &Palette) {
    let Some(plugin) = v.selected_plugin() else {
        f.render_widget(
            Paragraph::new(if v.plugins.is_empty() {
                "Плагины не зарегистрированы\n\n[A] Добавить плагин"
            } else {
                "Нет плагинов, подходящих фильтру.\n\n[/] Изменить фильтр"
            })
            .wrap(Wrap { trim: false })
            .block(panel("Модуль", v)),
            area,
        );
        return;
    };
    plugin_inspector_text(f, area, v, plugin, p);
}

fn plugin_inspector_text(
    f: &mut Frame,
    area: Rect,
    v: &View,
    plugin: &plugins::PluginInfo,
    p: &Palette,
) {
    let version = plugin
        .manifest
        .as_ref()
        .map_or("?", |manifest| manifest.version.as_str());
    let (status, ready) = plugin_status(plugin);
    let width = area.width.saturating_sub(4) as usize;
    let mut lines = vec![
        Line::from(plugin_name(plugin)).style(Style::default().fg(p.accent).bold()),
        Line::from(format!("Версия: {version}")),
        Line::from(vec![
            Span::raw("Статус: "),
            Span::styled(
                format!("{} {status}", if ready { "●" } else { "!" }),
                Style::default().fg(plugin_status_color(plugin, p)).bold(),
            ),
        ]),
    ];
    if let Some(reason) = &plugin.reason {
        lines.push(
            Line::from(format!("Причина: {reason}"))
                .style(Style::default().fg(plugin_status_color(plugin, p))),
        );
    }
    if let Some(manifest) = &plugin.manifest {
        lines.push(Line::from(""));
        lines.push(Line::from("Описание:").style(Style::default().fg(p.muted)));
        lines.extend(
            wrapped_lines(&manifest.description, width, 3)
                .into_iter()
                .map(Line::from),
        );
    }
    lines.push(Line::from(""));
    lines.push(
        Line::from(format!(
            "Путь: {}",
            clip_middle(&plugin.path.display().to_string(), width.saturating_sub(6))
        ))
        .style(Style::default().fg(p.muted)),
    );
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(panel("Выбранный модуль", v)),
        area,
    );
}

fn plugins(f: &mut Frame, area: Rect, v: &View, p: &Palette) {
    if area.width < 80 {
        plugin_list(f, area, v, p);
        return;
    }
    let usable = area.width.saturating_sub(1);
    let left_width = ((usable as u32 * 45) / 100).max(40) as u16;
    let left_width = left_width.min(usable.saturating_sub(36));
    let list = Rect::new(area.x, area.y, left_width, area.height);
    let inspector = Rect::new(
        area.x + left_width + 1,
        area.y,
        area.width.saturating_sub(left_width + 1),
        area.height,
    );
    plugin_list(f, list, v, p);
    plugin_inspector(f, inspector, v, p);
}
fn experiment_view(f: &mut Frame, area: Rect, v: &View) {
    let text = v.experiment.as_ref().map_or_else(
        || "No experiment protocol is active. Start with `lemon experiment run`.".into(),
        |ui| {
            let snapshot = ui
                .snapshot
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            format!(
                "Protocol: {}\nState: {:?}\nTrial: {} / {}\nCondition: {}\nInstruction: {}\nRemaining: {:.1} s\n\nRecording continues during protocol pause.",
                snapshot.display_name,
                snapshot.status,
                snapshot
                    .trial_number
                    .map_or_else(|| "—".into(), |value| value.to_string()),
                snapshot.total_trials,
                snapshot.condition.as_deref().unwrap_or("—"),
                snapshot.label.as_deref().unwrap_or("—"),
                snapshot.phase_remaining_ns as f64 / 1e9,
            )
        },
    );
    para(f, area, "Experiment", text, v);
}
fn experiment_screen(f: &mut Frame, area: Rect, v: &View, status: &RuntimeStatus) {
    use experiment::Status;
    let ui = v
        .experiment
        .as_ref()
        .expect("experiment screen requires engine");
    let snapshot = ui.snapshot.lock().unwrap_or_else(|p| p.into_inner());
    let parts = Layout::vertical([
        Constraint::Length(5),
        Constraint::Min(3),
        Constraint::Length(5),
    ])
    .split(area);
    let channels = v
        .latest
        .as_ref()
        .map(|b| {
            b.raw_channels
                .iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_else(|| "ожидание потока".into());
    let header = format!(
        "{}\nПодход {} / {} • Осталось {:.1} с\nКаналы: {} • Запись: {}",
        snapshot.display_name,
        snapshot.trial_number.map_or("—".into(), |n| n.to_string()),
        snapshot.total_trials,
        snapshot.phase_remaining_ns as f64 / 1e9,
        channels,
        if status.recording_active {
            "идёт"
        } else {
            "не активна"
        }
    );
    para(
        f,
        parts[0],
        "Шаг 4 из 4 · Проведение эксперимента",
        header,
        v,
    );
    let (phase, instruction) = match snapshot.status {
        Status::Ready => (
            "Готово",
            "Нажмите Enter, чтобы начать эксперимент.".to_string(),
        ),
        Status::Preparation => (
            "Подготовка",
            "Устройтесь удобно. Эксперимент скоро начнётся.".into(),
        ),
        Status::Baseline => ("Фон", "●\n\nСмотрите на точку и расслабьтесь".into()),
        Status::Cue => (
            "Следующее задание",
            format!(
                "Приготовьтесь\n\n{}",
                snapshot.label.as_deref().unwrap_or("")
            ),
        ),
        Status::Task => ("Задание", snapshot.label.clone().unwrap_or_default()),
        Status::Rest => (
            "Отдых",
            "Расслабьтесь\n\nОжидайте следующего подхода".into(),
        ),
        Status::Paused => (
            "Пауза",
            "Таймер приостановлен. Запись продолжается.\n[Space] Продолжить".into(),
        ),
        Status::Completed => (
            "Завершено",
            "Задание завершено. Запись сохраняется автоматически.".into(),
        ),
        Status::Cancelled => (
            "Остановлено",
            "Эксперимент отменён. Уже записанные данные сохранены.".into(),
        ),
        Status::Failed => (
            "Ошибка",
            "Проверьте сообщение об ошибке. Уже записанные данные сохранены.".into(),
        ),
    };
    let instruction = if parts[1].height < 8 {
        instruction.replace("\n\n", "\n")
    } else {
        format!("\n{instruction}")
    };
    f.render_widget(
        Paragraph::new(instruction)
            .alignment(ratatui::layout::Alignment::Center)
            .wrap(Wrap { trim: false })
            .style(
                Style::default()
                    .fg(v.settings.appearance.palette().text)
                    .bold(),
            )
            .block(panel(phase, v)),
        parts[1],
    );
    let channel_warning = v.latest.as_ref().and_then(|block| {
        block
            .raw_channels
            .iter()
            .enumerate()
            .find_map(|(index, channel)| {
                if block.sample_metadata.get(index).is_some_and(|samples| {
                    samples
                        .iter()
                        .any(|s| s.flags.contains(&SignalFlag::Saturation))
                }) {
                    Some(format!("Канал {}: превышен ожидаемый диапазон", channel.id))
                } else if channel.samples.len() >= 16
                    && channel
                        .samples
                        .first()
                        .is_some_and(|first| channel.samples.iter().all(|s| s.value == first.value))
                {
                    Some(format!(
                        "Канал {}: постоянный уровень в текущем блоке",
                        channel.id
                    ))
                } else {
                    None
                }
            })
    });
    let technical = if let Some(error) = &status.fatal_error {
        format!("Ошибка: {error}")
    } else if let Some(warning) = channel_warning {
        warning
    } else if status.lost_samples > 0 {
        format!("Есть пропуски данных: {}", status.lost_samples)
    } else if status.received_samples == 0 {
        "Ожидание данных".into()
    } else {
        "Поток поступает; пропусков не обнаружено".into()
    };
    para(f,parts[2],"Техническое состояние",format!("{technical}\n[Space] Пауза / продолжить   [Esc] Безопасно остановить   [D] Диагностика сигнала"),v);
}
fn overlay(f: &mut Frame, v: &View, status: &RuntimeStatus, c: &Config, p: &Palette) {
    let Some(overlay) = &v.overlay else {
        return;
    };
    let area = f.area();
    let width = area.width.saturating_sub(4).min(104);
    let height = area.height.saturating_sub(2).min(match overlay {
        Overlay::Help => 25,
        Overlay::Summary(_) => 12,
        Overlay::Details(_) | Overlay::PluginDetails => 20,
        _ => 9,
    });
    let rect = Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    );
    let (title,text)=match overlay {
        Overlay::Details(field) => ("Setting details (read only)", format!("{}\n\n{}\n\n{}\n\nEnter / Esc: close", field.name(), field.value(&v.settings, c), field.hint())),
        Overlay::PluginDetails => ("Сведения о плагине",v.plugins.get(v.plugin_selection).map(|plugin|format!("Название: {}\nID: {}\nВерсия: {}\nAPI: {}\nСтатус: {}\nПуть: {}\nПоследняя проверка: {}\nПричина: {}\n\nКод плагина не загружался и не запускался.",plugin.manifest.as_ref().map_or(plugin.id.as_str(),|m|m.display_name.as_str()),plugin.id,plugin.manifest.as_ref().map_or("?",|m|m.version.as_str()),plugin.manifest.as_ref().map_or("?".into(),|m|m.api_version.to_string()),plugin.state,plugin.path.display(),plugins::checked_at_text(plugin.checked_at),plugin.reason.as_deref().unwrap_or("—"))).unwrap_or_else(||"Плагин не выбран".into())),
        Overlay::Help=>("LEMON Help",format!("Lightweight EEG Monitoring Of Neuroactivity\n\nTab / 1-8: screen | R: record | M: marker | Space: pause display | Q: quit\nSettings: Up/Down select; Enter edit; Left/Right change; S save; R reset group; Ctrl+R reset all.\nPlugins: A add; Space enable/disable; X remove from registry; R refresh.\nExperiment: Enter start; Space pause/resume timer; Esc cancel with confirmation.\nCurrent screen: {}\nWaveform: G Line/Points/Envelope; V raw/filtered/both; C channel; A scale; +/- seconds.\nBands: P absolute/relative/baseline; C channel. Recording: Up/Down, Enter edit.\nSources: D disconnect.\n\nRaw: original samples. Filtered: causal high-pass, low-pass and optional notch.\nTheta, Alpha/Mu and Beta are frequency-component power estimates.\nAlpha and Mu overlap (usually 8-13 Hz); electrode placement and experimental context distinguish them. 8-13 Hz alone is NOT MuERD.\n\nGood / Acceptable / Poor / Disconnected / Unknown: heuristic quality; not a validated clinical metric.\nPause affects display only. Raw recording continues. Gaps and absent baseline are never zeros.\nThis application is NOT a medical device. Serial clocks are reconstructed from the nominal rate; hardware timing is not verified.\n\nEsc closes Help; it does not exit LEMON.",["Sources","Waveform","Spectrum","Bands","Recording","Mu / Settings","Plugins","Experiment"][v.page])),
        Overlay::Quit=>("Confirm exit",if status.recording_active || v.record_requested{"Запись активна. Остановить запись и выйти?\n[Y] Да  [N] Вернуться\n\nQueued samples will be flushed before exit.".into()}else{"Exit LEMON?\n[Y] Yes  [N] Return".into()}),
        Overlay::ExperimentCancel=>("Безопасная остановка","Остановить текущее задание? Уже записанный EEG и все маркеры сохранятся.\n[Y] Остановить   [N/Esc] Продолжить".into()),
        Overlay::Reset=>("Reset all settings","Reset every preference to defaults?\n[Y] Reset  [N] Return\nThis does not change experiment/DSP configuration. Save with S to persist.".into()),
        Overlay::Summary(s)=>("Recording complete",format!("{}\n\nEnter / Esc: close",summary(s))),
        Overlay::Edit(target,text)=>("Ввод",format!("{}\n\n{}\n\n[Enter] Применить  [Esc] Отмена\n{}",match target{EditTarget::Setting(field)=>field.name(),EditTarget::Session(_)=>"Поле сеанса",EditTarget::Marker=>"Маркер",EditTarget::PluginPath=>"Каталог плагина",EditTarget::PluginFilter=>"Фильтр по имени или ID"},text,v.message)),
    };
    let _ = c;
    f.render_widget(Clear, rect);
    f.render_widget(
        Paragraph::new(text)
            .wrap(Wrap { trim: false })
            .style(Style::default().fg(p.text).bg(p.background))
            .block(
                Block::bordered()
                    .title(title)
                    .border_style(Style::default().fg(p.accent)),
            ),
        rect,
    );
}
fn ascii(f: &mut Frame, v: &View) {
    if v.settings.general.unicode {
        return;
    }
    for cell in &mut f.buffer_mut().content {
        let text = cell.symbol();
        let replacement = match text {
            "│" | "┃" => Some("|"),
            "─" | "━" => Some("-"),
            "┌" | "┐" | "└" | "┘" | "┼" | "┤" | "├" | "┬" | "┴" => Some("+"),
            "●" | "•" | "·" => Some("*"),
            "—" | "–" => Some("-"),
            _ => None,
        };
        if let Some(r) = replacement {
            cell.set_symbol(r);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        settings::{Settings, Theme},
        UiOptions,
    };
    use ratatui::{backend::TestBackend, Terminal};
    use std::{
        path::{Path, PathBuf},
        sync::{atomic::AtomicBool, Arc},
        time::SystemTime,
    };

    struct NoopFolderAccess;

    impl crate::FolderAccess for NoopFolderAccess {
        fn directories(&self, _root: &Path) -> core_types::Result<Vec<PathBuf>> {
            Ok(Vec::new())
        }
        fn create_directory(&self, root: &Path, name: &str) -> core_types::Result<PathBuf> {
            Ok(root.join(name))
        }
        fn validate_directory(&self, _path: &Path) -> core_types::Result<()> {
            Ok(())
        }
    }

    fn guided_runtime_view() -> View {
        let config = Config::default();
        let (actions, _actions_rx) = std::sync::mpsc::sync_channel(4);
        let (_events_tx, events) = std::sync::mpsc::sync_channel(4);
        View::new(
            &config,
            UiOptions {
                settings: Settings::default(),
                settings_path: "unused".into(),
                interrupt: Arc::new(AtomicBool::new(false)),
                data_directory_locked: false,
                experiment_directory: config.recording_dir.clone(),
                experiment_session_name: config.session.name.clone(),
                plugin_registry_path: "unused-plugins.json".into(),
                experiment: None,
                presentation: crate::TerminalPresentation::Inline,
                guided: Some(crate::GuidedOptions {
                    protocols_directory: "unused".into(),
                    output_root: "recordings".into(),
                    demo: true,
                    configuration: crate::ActiveConfigurationOwned {
                        file: "config.json".into(),
                        source: "synthetic".into(),
                        ports: Vec::new(),
                        channels: vec!["A0".into(), "A2".into()],
                        sample_rate_hz: 250.0,
                        sample_rate_source: "значение по умолчанию".into(),
                        sample_rate_base_hz: 250.0,
                    },
                    folder_access: Arc::new(NoopFolderAccess),
                    bridge: crate::GuidedBridge {
                        actions,
                        events: Arc::new(std::sync::Mutex::new(events)),
                    },
                    dashboard_resume: None,
                }),
                sample_rate_source: "значение по умолчанию".into(),
                sample_rate_base_hz: 250.0,
                return_to_home: false,
                replay_panel: None,
            },
        )
    }

    fn plugin_info(
        id: &str,
        state: plugins::PluginState,
        enabled: bool,
        description: &str,
        reason: Option<&str>,
    ) -> plugins::PluginInfo {
        plugins::PluginInfo {
            id: id.into(),
            path: PathBuf::from(format!("/Users/example/very-long-plugin-path/{id}")),
            enabled,
            state,
            manifest: Some(plugins::PluginManifest {
                schema_version: 1,
                id: id.into(),
                display_name: format!("Модуль {id}"),
                version: "0.2.0".into(),
                api_version: 1,
                capability: None,
                protocol_version: None,
                description: description.into(),
                entrypoint: plugins::Entrypoint {
                    program: "entrypoint".into(),
                    args: Vec::new(),
                },
            }),
            reason: reason.map(str::to_owned),
            checked_at: SystemTime::now(),
        }
    }

    fn plugins_view(items: Vec<plugins::PluginInfo>) -> View {
        let mut view = guided_runtime_view();
        view.guided = None;
        view.plugins = items;
        view.open_service_menu(super::super::ReturnContext::Home);
        view.service.as_mut().expect("service").page = super::super::ServicePage::Plugins;
        view
    }

    fn render_plugins(view: &View, width: u16) -> String {
        let config = Config::default();
        let mut terminal = Terminal::new(TestBackend::new(width, 30)).expect("terminal");
        terminal
            .draw(|frame| draw(frame, &config, &[], view, &RuntimeStatus::default(), 0))
            .expect("plugins render");
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    #[test]
    fn plugins_use_list_and_inspector_by_width() {
        let view = plugins_view(vec![plugin_info(
            "mu-erd",
            plugins::PluginState::Ready,
            true,
            "Описание выбранного модуля",
            None,
        )]);
        let wide = render_plugins(&view, 110);
        assert!(wide.contains("Плагины · 1 из 1"));
        assert!(wide.contains("Выбранный модуль"));
        assert!(!wide.contains("Предпросмотр модуля"));
        assert!(wide.contains("ГОТОВ · ВКЛ"));

        let medium = render_plugins(&view, 80);
        assert!(medium.contains("Выбранный модуль"));
        assert!(medium.contains("ГОТОВ · ВКЛ"));

        let compact = render_plugins(&view, 79);
        assert!(!compact.contains("Выбранный модуль"));
        assert!(compact.contains("ГОТОВ · ВКЛ"));
        assert!(compact.contains("[Enter] Подробности"));
    }

    #[test]
    fn plugins_inspector_tracks_selected_item_and_statuses_are_textual() {
        let mut view = plugins_view(vec![
            plugin_info(
                "ready",
                plugins::PluginState::Ready,
                true,
                "Первое описание",
                None,
            ),
            plugin_info(
                "disabled",
                plugins::PluginState::Disabled,
                true,
                "Второе описание",
                None,
            ),
            plugin_info(
                "missing",
                plugins::PluginState::Unavailable,
                true,
                "Третье описание",
                Some("Файл entrypoint не найден"),
            ),
            plugin_info(
                "old",
                plugins::PluginState::Incompatible,
                false,
                "Четвёртое описание",
                Some("Нужна другая версия API"),
            ),
        ]);
        let all = render_plugins(&view, 110);
        for status in ["ГОТОВ · ВКЛ", "ГОТОВ · ВЫКЛ", "НЕДОСТУПЕН", "НЕСОВМЕСТИМ"]
        {
            assert!(all.contains(status), "{all}");
        }
        view.plugin_selection = 2;
        let selected = render_plugins(&view, 110);
        assert!(selected.contains("Третье описание"));
        assert!(selected.contains("Причина: Файл entrypoint не найден"));
        assert!(!selected.contains("Первое описание"));
    }

    #[test]
    fn plugins_empty_states_and_path_clipping_are_safe() {
        let view = plugins_view(Vec::new());
        for width in [110, 80, 79] {
            let text = render_plugins(&view, width);
            assert!(
                text.contains("Плагины не зарегистрированы"),
                "{width}: {text}"
            );
            assert!(text.contains("[A]"), "{width}: {text}");
            assert!(!text.contains("Статус:"), "{width}: {text}");
        }
        let path = "/Users/example/very-long-plugin-path/mu-erd";
        let clipped = clip_middle(path, 20);
        assert!(clipped.starts_with("/Users"));
        assert!(clipped.ends_with("mu-erd"));
        assert!(clipped.chars().count() <= 20);
    }

    #[test]
    fn plugins_filter_and_scroll_indicators_keep_selection_visible() {
        let mut view = plugins_view(
            (0..12)
                .map(|index| {
                    plugin_info(
                        &format!("module-{index}"),
                        plugins::PluginState::Ready,
                        true,
                        &format!("Описание {index}"),
                        None,
                    )
                })
                .collect(),
        );
        view.plugin_selection = 11;
        let scrolled = render_plugins(&view, 79);
        assert!(scrolled.contains("↑ ещё"));
        assert!(scrolled.contains("Плагины · 12 из 12"));

        view.plugin_filter = "module-3".into();
        view.ensure_visible_plugin_selection();
        let filtered = render_plugins(&view, 80);
        assert!(filtered.contains("Плагины · 1 из 1 · /module-3"));
        assert!(filtered.contains("Модуль module-3"));
        assert!(!filtered.contains("Модуль module-11"));
    }

    #[test]
    fn plugins_render_in_every_theme_and_ascii_mode() {
        let mut view = plugins_view(vec![plugin_info(
            "module",
            plugins::PluginState::Ready,
            true,
            "Описание",
            None,
        )]);
        for theme in [
            Theme::Dark,
            Theme::Light,
            Theme::HighContrast,
            Theme::Monochrome,
        ] {
            view.settings.appearance.theme = theme;
            for unicode in [true, false] {
                view.settings.general.unicode = unicode;
                let text = render_plugins(&view, 110);
                assert!(text.contains("ГОТОВ · ВКЛ"));
                assert!(text.contains("Выбранный модуль"));
                assert!(!text.contains("Предпросмотр модуля"));
            }
        }
    }

    #[test]
    fn runtime_guided_surfaces_render_in_all_themes_and_compact_mode() {
        let config = Config::default();
        let mut view = guided_runtime_view();
        let snapshot = experiment::Snapshot {
            protocol_id: "test".into(),
            display_name: "Тест".into(),
            status: experiment::Status::Task,
            trial_number: Some(3),
            total_trials: 10,
            condition: Some("test".into()),
            label: Some("Представляйте движение".into()),
            phase_remaining_ns: 8_000_000_000,
        };
        {
            let guided = view.guided.as_mut().expect("guided state");
            guided.experiment = Some(snapshot);
            guided.recording_active = true;
            guided.runtime_rate_hz = 249.8;
            guided.runtime_ranges = vec![("A0".into(), 10.0, 90.0)];
            guided.message = "Есть предупреждения".into();
        }
        for theme in [
            Theme::Dark,
            Theme::Light,
            Theme::HighContrast,
            Theme::Monochrome,
        ] {
            view.settings.appearance.theme = theme;
            for (page, required) in [
                (super::super::GuidedPage::Preflight, "Проверка оборудования"),
                (
                    super::super::GuidedPage::Experiment,
                    "Проведение эксперимента",
                ),
                (super::super::GuidedPage::Diagnostics, "Диагностика сигнала"),
                (
                    super::super::GuidedPage::BetweenExperiments,
                    "Задание завершено",
                ),
                (super::super::GuidedPage::Summary, "Сессия завершена"),
            ] {
                view.guided.as_mut().expect("guided state").page = page;
                for (width, height) in [(100, 30), (52, 14)] {
                    let mut terminal =
                        Terminal::new(TestBackend::new(width, height)).expect("terminal");
                    terminal
                        .draw(|frame| {
                            draw(frame, &config, &[], &view, &RuntimeStatus::default(), 0)
                        })
                        .expect("guided render");
                    let buffer = terminal.backend().buffer();
                    let text = buffer
                        .content
                        .iter()
                        .map(|cell| cell.symbol())
                        .collect::<String>();
                    assert!(
                        text.contains(required),
                        "{theme:?} {width}x{height}: {text}"
                    );
                    assert_eq!(
                        buffer[(0, 0)].bg,
                        view.settings.appearance.palette().background
                    );
                }
            }
        }
    }

    #[test]
    fn guided_home_and_program_use_the_full_terminal_width() {
        let config = Config::default();
        let mut view = guided_runtime_view();
        for page in [
            super::super::GuidedPage::Home,
            super::super::GuidedPage::Program,
        ] {
            view.guided.as_mut().expect("guided state").page = page;
            let width = 140;
            let mut terminal = Terminal::new(TestBackend::new(width, 30)).expect("terminal");
            terminal
                .draw(|frame| {
                    frame.render_widget(
                        Paragraph::new("[".repeat(usize::from(width) * 30)),
                        frame.area(),
                    );
                })
                .expect("stale content render");
            terminal
                .draw(|frame| draw(frame, &config, &[], &view, &RuntimeStatus::default(), 0))
                .expect("guided render");
            let buffer = terminal.backend().buffer();
            assert_eq!(buffer[(0, 3)].symbol(), "┌", "{page:?}");
            assert_eq!(buffer[(width - 1, 3)].symbol(), "┐", "{page:?}");
            assert_eq!(buffer[(width - 1, 0)].symbol(), " ", "{page:?}");
            assert_eq!(
                buffer[(0, 0)].bg,
                view.settings.appearance.palette().background
            );
        }
    }

    #[test]
    fn guided_resize_wide_compact_wide_clears_previous_edges() {
        let config = Config::default();
        let mut view = guided_runtime_view();
        view.guided.as_mut().expect("guided state").page = super::super::GuidedPage::Program;
        let mut terminal = Terminal::new(TestBackend::new(140, 30)).expect("terminal");
        for (width, height) in [(140, 30), (52, 14), (140, 30)] {
            terminal.backend_mut().resize(width, height);
            terminal
                .resize(Rect::new(0, 0, width, height))
                .expect("resize");
            terminal
                .draw(|frame| {
                    frame.render_widget(
                        Paragraph::new("~".repeat(usize::from(width) * usize::from(height))),
                        frame.area(),
                    );
                })
                .expect("stale content render");
            terminal
                .draw(|frame| draw(frame, &config, &[], &view, &RuntimeStatus::default(), 0))
                .expect("guided render");
            let buffer = terminal.backend().buffer();
            assert!(!buffer.content.iter().any(|cell| cell.symbol() == "~"));
            assert_eq!(
                buffer[(0, 0)].bg,
                view.settings.appearance.palette().background
            );
            assert_eq!(
                buffer[(width - 1, 0)].bg,
                view.settings.appearance.palette().background
            );
            assert_eq!(
                buffer[(width - 1, height - 1)].bg,
                view.settings.appearance.palette().background
            );
            assert!((0..height).all(|y| {
                buffer[(width - 1, y)].symbol() != "[" && buffer[(width - 1, y)].symbol() != "]"
            }));
        }
    }

    #[test]
    fn guided_experiment_centers_the_instruction_inside_the_full_width_frame() {
        let config = Config::default();
        let mut view = guided_runtime_view();
        let label = "Представляйте движение правой кисти";
        {
            let guided = view.guided.as_mut().expect("guided state");
            guided.page = super::super::GuidedPage::Experiment;
            guided.recording_active = true;
            guided.experiment = Some(experiment::Snapshot {
                protocol_id: "test".into(),
                display_name: "Тест".into(),
                status: experiment::Status::Task,
                trial_number: Some(3),
                total_trials: 10,
                condition: Some("test".into()),
                label: Some(label.into()),
                phase_remaining_ns: 8_000_000_000,
            });
        }
        let width = 140;
        let height = 30;
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        terminal
            .draw(|frame| draw(frame, &config, &[], &view, &RuntimeStatus::default(), 0))
            .expect("experiment render");
        let buffer = terminal.backend().buffer();
        assert_eq!(buffer[(0, 3)].symbol(), "┌");
        assert_eq!(buffer[(width - 1, 3)].symbol(), "┐");
        let (row, column) = (0..height)
            .find_map(|y| {
                let row = (0..width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>();
                row.find(label)
                    .map(|byte_index| (y, row[..byte_index].chars().count()))
            })
            .expect("complete task instruction");
        let label_width = label.chars().count();
        let left = column;
        let right = usize::from(width) - column - label_width;
        assert!(left.abs_diff(right) <= 1, "left={left}, right={right}");
        assert!((12..=16).contains(&row), "instruction row={row}");
    }

    #[test]
    fn program_focus_is_legible_without_unicode_in_every_theme() {
        let config = Config::default();
        let mut view = guided_runtime_view();
        view.settings.general.unicode = false;
        view.guided.as_mut().expect("guided state").page = super::super::GuidedPage::Program;
        for theme in [
            Theme::Dark,
            Theme::Light,
            Theme::HighContrast,
            Theme::Monochrome,
        ] {
            view.settings.appearance.theme = theme;
            let mut terminal = Terminal::new(TestBackend::new(120, 30)).expect("terminal");
            terminal
                .draw(|frame| draw(frame, &config, &[], &view, &RuntimeStatus::default(), 0))
                .expect("program render");
            let text = terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>();
            assert!(text.contains("> Библиотека готовых заданий"), "{theme:?}");
            assert!(text.contains("Библиотека · [↑/↓]"), "{theme:?}");
        }
    }

    #[test]
    fn service_surfaces_are_full_area_and_do_not_render_dashboard_chrome() {
        let config = Config::default();
        let mut view = guided_runtime_view();
        view.settings.general.unicode = false;
        view.open_service_menu(super::super::ReturnContext::Home);
        for theme in [
            Theme::Dark,
            Theme::Light,
            Theme::HighContrast,
            Theme::Monochrome,
        ] {
            view.settings.appearance.theme = theme;
            for (width, height) in [(140, 35), (52, 14)] {
                let mut terminal =
                    Terminal::new(TestBackend::new(width, height)).expect("terminal");
                terminal
                    .draw(|frame| draw(frame, &config, &[], &view, &RuntimeStatus::default(), 0))
                    .expect("service render");
                let buffer = terminal.backend().buffer();
                let text = buffer
                    .content
                    .iter()
                    .map(|cell| cell.symbol())
                    .collect::<String>();
                assert!(text.contains("Общее меню"), "{theme:?} {width}x{height}");
                assert!(!text.contains("IDLE"));
                assert!(!text.contains("Connecting"));
                assert!(!text.contains("Waveform"));
                assert_eq!(
                    buffer[(width - 1, 0)].bg,
                    view.settings.appearance.palette().background
                );
            }
        }
    }

    #[test]
    fn settings_show_effective_value_source_and_base_value() {
        let config = Config::default();
        let mut view = guided_runtime_view();
        view.guided = None;
        view.sample_rate_source = "переопределение CLI (--sample-rate)".into();
        view.sample_rate_base_hz = 200.0;
        view.open_service_menu(super::super::ReturnContext::Home);
        view.service.as_mut().expect("service menu").page = super::super::ServicePage::Settings;
        let mut terminal = Terminal::new(TestBackend::new(120, 30)).expect("terminal");
        terminal
            .draw(|frame| draw(frame, &config, &[], &view, &RuntimeStatus::default(), 0))
            .expect("settings render");
        let text = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(text.contains("Номинальная частота:"));
        assert!(text.contains("Источник:"));
        assert!(text.contains("Базовое значение:"));
        assert!(text.contains("переопределение CLI"));
        assert!(text.contains("200.0 Hz"));
    }
    #[test]
    fn dark_waveform_brightness_stays_in_256_color_space() {
        let p = Settings::default().appearance.palette();
        assert!(matches!(
            brightness(p.raw, p.background, 0.5),
            Color::Indexed(_)
        ));
        assert!(matches!(
            brightness(p.filtered, p.background, 0.7),
            Color::Indexed(_)
        ));
    }
    #[test]
    fn experiment_phase_is_legible_without_diagnostic_panels() {
        let config = Config::default();
        let (commands, _receiver) = std::sync::mpsc::sync_channel(4);
        let snapshot = Arc::new(std::sync::Mutex::new(experiment::Snapshot {
            protocol_id: "test".into(),
            display_name: "Тестовый эксперимент".into(),
            status: experiment::Status::Baseline,
            trial_number: Some(2),
            total_trials: 15,
            condition: Some("imagined-right-hand-squeeze".into()),
            label: Some("Представляйте сжатие правой руки".into()),
            phase_remaining_ns: 2_000_000_000,
        }));
        let mut v = View::new(
            &config,
            UiOptions {
                settings: Settings::default(),
                settings_path: "unused".into(),
                interrupt: Arc::new(AtomicBool::new(false)),
                data_directory_locked: true,
                experiment_directory: config.recording_dir.clone(),
                experiment_session_name: config.session.name.clone(),
                plugin_registry_path: "unused-plugins.json".into(),
                experiment: Some(crate::ExperimentUi {
                    managed_session: true,
                    snapshot: snapshot.clone(),
                    commands,
                }),
                presentation: crate::TerminalPresentation::Alternate,
                guided: None,
                sample_rate_source: "значение по умолчанию".into(),
                sample_rate_base_hz: 250.0,
                return_to_home: false,
                replay_panel: None,
            },
        );
        assert_eq!(v.page, 7);
        for theme in [Theme::Dark, Theme::Light] {
            v.settings.appearance.theme = theme;
            for (width, height) in [(120, 35), (80, 24), (52, 14)] {
                let mut terminal =
                    Terminal::new(TestBackend::new(width, height)).expect("terminal");
                terminal
                    .draw(|f| draw(f, &config, &[], &v, &RuntimeStatus::default(), 0))
                    .expect("render");
                let text = terminal
                    .backend()
                    .buffer()
                    .content
                    .iter()
                    .map(|c| c.symbol())
                    .collect::<String>();
                assert!(
                    text.contains("Смотрите на точку"),
                    "{width}x{height}: {text}"
                );
                assert!(text.contains("2 / 15"));
                assert!(text.contains("2.0"));
                assert!(!text.contains("Spectrum"));
                assert!(!text.contains("Bands"));
            }
        }
    }
    #[test]
    fn settings_selected_fields_visible_in_wide_and_compact_layouts() {
        let c = Config::default();
        let mut v = View::new(
            &c,
            UiOptions {
                settings: Settings::default(),
                settings_path: "unused".into(),
                interrupt: Arc::new(AtomicBool::new(false)),
                data_directory_locked: false,
                experiment_directory: c.recording_dir.clone(),
                experiment_session_name: c.session.name.clone(),
                plugin_registry_path: std::path::PathBuf::from("unused-plugins.json"),
                experiment: None,
                presentation: crate::TerminalPresentation::Alternate,
                guided: None,
                sample_rate_source: "значение по умолчанию".into(),
                sample_rate_base_hz: 250.0,
                return_to_home: false,
                replay_panel: None,
            },
        );
        v.page = 5;
        for theme in [Theme::Dark, Theme::Light] {
            v.settings.appearance.theme = theme;
            for (w, h) in [(160, 42), (80, 24), (52, 14)] {
                let mut terminal = Terminal::new(TestBackend::new(w, h)).expect("terminal");
                for (i, field) in FIELDS.iter().enumerate() {
                    v.selection = i;
                    terminal
                        .draw(|f| draw(f, &c, &[], &v, &RuntimeStatus::default(), 0))
                        .expect("draw");
                    let buffer = terminal.backend().buffer();
                    let text = buffer
                        .content
                        .chunks(w as usize)
                        .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
                        .collect::<Vec<_>>()
                        .join("\n");
                    assert!(
                        text.contains(&format!(
                            "> {}",
                            field.name().chars().take(20).collect::<String>()
                        )),
                        "{w}x{h}: {field:?}\n{text}"
                    );
                    if h >= 24 {
                        for category in CATEGORIES {
                            assert!(text.contains(category), "{text}");
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn screens_and_overlay_render_at_small_sizes() {
        let c = Config::default();
        let mut v = View::new(
            &c,
            UiOptions {
                settings: Settings::default(),
                settings_path: PathBuf::from("test"),
                interrupt: Arc::new(AtomicBool::new(false)),
                data_directory_locked: false,
                experiment_directory: c.recording_dir.clone(),
                experiment_session_name: c.session.name.clone(),
                plugin_registry_path: std::path::PathBuf::from("unused-plugins.json"),
                experiment: None,
                presentation: crate::TerminalPresentation::Alternate,
                guided: None,
                sample_rate_source: "значение по умолчанию".into(),
                sample_rate_base_hz: 250.0,
                return_to_home: false,
                replay_panel: None,
            },
        );
        for (w, h) in [(160, 42), (80, 24), (40, 10)] {
            let mut terminal = Terminal::new(TestBackend::new(w, h)).expect("terminal");
            for page in 0..8 {
                v.page = page;
                terminal
                    .draw(|f| draw(f, &c, &[], &v, &RuntimeStatus::default(), 0))
                    .expect("draw");
            }
            v.overlay = Some(Overlay::Help);
            terminal
                .draw(|f| draw(f, &c, &[], &v, &RuntimeStatus::default(), 0))
                .expect("help");
            v.overlay = None;
        }
        v.settings.appearance.theme = Theme::Light;
        let mut terminal = Terminal::new(TestBackend::new(120, 35)).expect("terminal");
        terminal
            .draw(|f| draw(f, &c, &[], &v, &RuntimeStatus::default(), 0))
            .expect("theme");
        assert_eq!(terminal.backend().buffer()[(0, 0)].bg, Color::White);
    }
    #[test]
    fn populated_waveform_renders_styles_modes_themes_and_ascii_with_theme_background() {
        let c = Config::default();
        let mut v = View::new(
            &c,
            UiOptions {
                settings: Settings::default(),
                settings_path: "unused".into(),
                interrupt: Arc::new(AtomicBool::new(false)),
                data_directory_locked: false,
                experiment_directory: c.recording_dir.clone(),
                experiment_session_name: c.session.name.clone(),
                plugin_registry_path: std::path::PathBuf::from("unused-plugins.json"),
                experiment: None,
                presentation: crate::TerminalPresentation::Alternate,
                guided: None,
                sample_rate_source: "значение по умолчанию".into(),
                sample_rate_base_hz: 250.0,
                return_to_home: false,
                replay_panel: None,
            },
        );
        for i in 0..2 {
            let raw = ChannelSamples {
                id: format!("ch{}", i + 1),
                device: "artificial".into(),
                samples: (0..2500)
                    .map(|n| Sample {
                        sequence: n,
                        timestamp_ns: n * 4_000_000,
                        value: (n as f64 * 0.25).sin() * 10.,
                        flags: if n == 1200 {
                            vec![SignalFlag::LostSample]
                        } else {
                            vec![]
                        },
                    })
                    .collect(),
            };
            let filtered = FilteredChannel {
                id: raw.id.clone(),
                samples: raw
                    .samples
                    .iter()
                    .map(|s| {
                        if s.sequence == 1200 {
                            None
                        } else {
                            Some(s.value * 0.5)
                        }
                    })
                    .collect(),
            };
            v.history[i].accept(&raw, Some(&filtered), false, 250., 2.5);
        }
        v.page = 1;
        v.settings.waveform.seconds = 10.;
        for theme in [
            Theme::Dark,
            Theme::Light,
            Theme::HighContrast,
            Theme::Monochrome,
        ] {
            v.settings.appearance.theme = theme;
            for unicode in [false, true] {
                v.settings.general.unicode = unicode;
                for style in [WaveStyle::Line, WaveStyle::Points, WaveStyle::Envelope] {
                    v.settings.waveform.style = style;
                    for mode in [WaveMode::Raw, WaveMode::Filtered, WaveMode::Both] {
                        v.settings.waveform.mode = mode;
                        for channel in 0..3 {
                            v.settings.waveform.channels = channel;
                            let mut terminal =
                                Terminal::new(TestBackend::new(100, 30)).expect("terminal");
                            terminal
                                .draw(|f| draw(f, &c, &[], &v, &RuntimeStatus::default(), 0))
                                .expect("waveform");
                            assert_eq!(
                                terminal.backend().buffer()[(40, 10)].bg,
                                v.settings.appearance.palette().background
                            );
                        }
                    }
                }
            }
        }
    }
}
