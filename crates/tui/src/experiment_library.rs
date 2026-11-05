//! Interactive protocol selection and filesystem navigation. No acquisition here.
use crate::{settings::Palette, settings::Settings, TerminalGuard, TerminalPresentation};
use core_types::Result;
use crossterm::{
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    terminal,
};
use experiment::{discover, Queue};
use ratatui::{
    backend::CrosstermBackend,
    layout::{Constraint, Layout},
    style::{Style, Stylize},
    widgets::{Block, Borders, Paragraph, Wrap},
    Frame, Terminal,
};
use std::{
    io::{self, IsTerminal},
    path::{Path, PathBuf},
    time::Duration,
};

pub struct Screen {
    terminal: Terminal<CrosstermBackend<io::Stdout>>,
    palette: Palette,
    _terminal_lifecycle: TerminalGuard,
}
impl Screen {
    fn visible_items(&self) -> usize {
        self.terminal.size().map_or(1, |size| {
            (size.height.saturating_sub(12) as usize / 3).clamp(1, 8)
        })
    }
    pub fn open(settings: &Settings) -> Result<Self> {
        if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
            return Err("Интерактивный запуск требует терминала. Для автоматизации используйте run experiment --headless.".into());
        }
        terminal::enable_raw_mode().map_err(|e| e.to_string())?;
        let terminal_lifecycle = TerminalGuard {
            presentation: TerminalPresentation::Inline,
        };
        let terminal =
            Terminal::new(CrosstermBackend::new(io::stdout())).map_err(|e| e.to_string())?;
        Ok(Self {
            terminal,
            palette: settings.appearance.palette(),
            _terminal_lifecycle: terminal_lifecycle,
        })
    }
    pub fn show(&mut self, title: &str, body: &str, help: &str) -> Result<Option<KeyCode>> {
        self.terminal
            .draw(|frame| draw_session_surface(frame, &self.palette, title, body, help))
            .map_err(|e| e.to_string())?;
        if event::poll(Duration::from_millis(50)).map_err(|e| e.to_string())? {
            if let Event::Key(k) = event::read().map_err(|e| e.to_string())? {
                if k.kind != KeyEventKind::Release {
                    if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
                        return Ok(Some(KeyCode::Esc));
                    }
                    return Ok(Some(k.code));
                }
            }
        }
        Ok(None)
    }
    pub fn input(&mut self, title: &str, initial: &str) -> Result<Option<String>> {
        let mut value = initial.to_string();
        loop {
            match self.show(
                title,
                &value,
                "Введите текст • Enter сохранить • Esc отменить",
            )? {
                Some(KeyCode::Enter) => return Ok(Some(value)),
                Some(KeyCode::Esc) => return Ok(None),
                Some(KeyCode::Backspace) => {
                    value.pop();
                }
                Some(KeyCode::Char(c)) => value.push(c),
                _ => {}
            }
        }
    }
    pub fn folder(&mut self, initial: &Path) -> Result<Option<PathBuf>> {
        let mut current = initial.to_path_buf();
        let mut selected = 0;
        let mut message = String::new();
        loop {
            let mut dirs = Vec::new();
            match std::fs::read_dir(&current) {
                Ok(items) => {
                    for item in items.flatten() {
                        if item.path().is_dir() {
                            dirs.push(item.path());
                        }
                    }
                    dirs.sort();
                }
                Err(e) => {
                    message = format!("{e}. Выберите «Ввести путь» или вернитесь на уровень выше.")
                }
            }
            selected = selected.min(dirs.len().saturating_sub(1));
            let mut body = format!("{}\n{message}\n\n", current.display());
            for (i, p) in dirs
                .iter()
                .enumerate()
                .skip(selected.saturating_sub(self.visible_items() - 1))
                .take(self.visible_items())
            {
                body.push_str(&format!(
                    "{} {}\n",
                    if i == selected { ">" } else { " " },
                    p.file_name().unwrap_or_default().to_string_lossy()
                ));
            }
            match self.show("Выбор папки",&body,"[↑/↓] Выбрать   [Enter] Открыть   [Backspace] На уровень выше\n[S] Выбрать эту папку   [N] Создать папку   [P] Ввести путь   [Esc] Назад")? {
                Some(KeyCode::Up)=>selected=selected.saturating_sub(1),Some(KeyCode::Down)=>selected=(selected+1).min(dirs.len().saturating_sub(1)),
                Some(KeyCode::Enter)=>if let Some(p)=dirs.get(selected){current=p.clone();selected=0;message.clear();},
                Some(KeyCode::Backspace)=>if let Some(p)=current.parent(){current=p.to_path_buf();selected=0;message.clear();},
                Some(KeyCode::Char('s'|'S'))=>return Ok(Some(current)),Some(KeyCode::Esc)=>return Ok(None),
                Some(KeyCode::Char('p'|'P'))=>if let Some(p)=self.input("Путь к папке",&current.to_string_lossy())?{current=PathBuf::from(p);selected=0;message.clear();},
                Some(KeyCode::Char('n'|'N'))=>if let Some(name)=self.input("Имя нового каталога","")? {
                    match experiment::validate_name(&name).and_then(|()|std::fs::create_dir(current.join(&name)).map_err(|e|e.to_string())) {
                        Ok(())=>{current=current.join(name);selected=0;message.clear();},Err(e)=>message=e,
                    }
                },_=>{}
            }
        }
    }
}

fn draw_session_surface(frame: &mut Frame, palette: &Palette, title: &str, body: &str, help: &str) {
    frame.render_widget(
        Block::default().style(Style::default().fg(palette.text).bg(palette.background)),
        frame.area(),
    );
    let areas = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(1),
        Constraint::Length(if frame.area().width < 80 { 5 } else { 3 }),
    ])
    .split(frame.area());
    frame.render_widget(
        Paragraph::new(" LEMON · EEG-сессии").style(
            Style::default()
                .fg(palette.accent)
                .bg(palette.background)
                .bold(),
        ),
        areas[0],
    );
    frame.render_widget(
        Paragraph::new(body).wrap(Wrap { trim: false }).block(
            Block::default()
                .title(title)
                .borders(Borders::ALL)
                .style(Style::default().fg(palette.text).bg(palette.background))
                .border_style(Style::default().fg(palette.muted)),
        ),
        areas[1],
    );
    frame.render_widget(
        Paragraph::new(help)
            .wrap(Wrap { trim: false })
            .style(Style::default().fg(palette.muted).bg(palette.background)),
        areas[2],
    );
}

pub struct Selection {
    pub queue: Queue,
    pub root: PathBuf,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WizardStep {
    Program,
    Saving,
}

struct Wizard {
    step: WizardStep,
    queue: Queue,
    root: PathBuf,
    name: String,
    selected_program: usize,
    message: String,
}
impl Wizard {
    fn new(root: &Path, demo: bool) -> Self {
        Self {
            step: WizardStep::Program,
            queue: Queue::default(),
            root: root.to_path_buf(),
            name: if demo { "demo-session" } else { "eeg-session" }.into(),
            selected_program: 0,
            message: String::new(),
        }
    }
    fn continue_to_saving(&mut self) -> bool {
        if self.queue.is_empty() {
            self.message = "Добавьте хотя бы одно задание, чтобы продолжить.".into();
            false
        } else {
            self.step = WizardStep::Saving;
            self.message.clear();
            true
        }
    }
    fn back(&mut self) {
        self.step = WizardStep::Program;
        self.message.clear();
    }
    fn into_selection(self) -> Selection {
        Selection {
            queue: self.queue,
            root: self.root,
            name: self.name,
        }
    }
}

pub enum HomeChoice {
    Session(Selection),
    Replay(PathBuf),
    Analyze { input: PathBuf, output: PathBuf },
    Plugins,
    Settings,
    Quit,
}

pub struct ActiveConfiguration<'a> {
    pub file: &'a str,
    pub source: &'a str,
    pub ports: &'a [String],
    pub channels: &'a [String],
    pub sample_rate_hz: f64,
}

fn home(screen: &mut Screen, active: &ActiveConfiguration<'_>) -> Result<Option<usize>> {
    let actions = [
        "Провести новую сессию",
        "Открыть или воспроизвести запись",
        "Анализировать запись",
        "Плагины",
        "Настройки",
    ];
    let mut selected = 0;
    loop {
        let ports = if active.ports.is_empty() {
            "не указаны".into()
        } else {
            active.ports.join(", ")
        };
        let channels = if active.channels.is_empty() {
            "не указаны".into()
        } else {
            active.channels.join(", ")
        };
        let mut body = format!(
            "Что вы хотите сделать?\n\nАктивная EEG-конфигурация\n  Файл: {}\n  Источник: {}\n  Порты: {}\n  Каналы: {}\n  Номинальная частота: {:.3} Гц\n\n",
            active.file, active.source, ports, channels, active.sample_rate_hz
        );
        for (index, action) in actions.iter().enumerate() {
            body.push_str(&format!(
                "{} {}\n",
                if index == selected { ">" } else { " " },
                action
            ));
        }
        match screen.show(
            "Главный экран",
            &body,
            "[↑/↓] Выбрать действие   [Enter] Открыть   [Esc] Выйти",
        )? {
            Some(KeyCode::Up) => selected = selected.saturating_sub(1),
            Some(KeyCode::Down) => selected = (selected + 1).min(actions.len() - 1),
            Some(KeyCode::Enter) => return Ok(Some(selected)),
            Some(KeyCode::Esc) => return Ok(None),
            _ => {}
        }
    }
}

pub fn select_session(
    directory: &Path,
    root: &Path,
    demo: bool,
    active: &ActiveConfiguration<'_>,
    settings: &Settings,
) -> Result<HomeChoice> {
    let mut screen = Screen::open(settings)?;
    if let Some(choice) = choose_home(&mut screen, active)? {
        return Ok(choice);
    }
    let mut directory = directory.to_path_buf();
    let mut wizard = Wizard::new(root, demo);
    let mut selected_library = 0;
    let mut focus_program = false;
    loop {
        let (entries, warnings) = match discover(&directory) {
            Ok(v) => v,
            Err(e) => (Vec::new(), vec![e]),
        };
        match wizard.step {
            WizardStep::Program => {
                selected_library = selected_library.min(entries.len().saturating_sub(1));
                wizard.selected_program = wizard
                    .selected_program
                    .min(wizard.queue.len().saturating_sub(1));
                let (trials, seconds) = wizard.queue.totals();
                let mut body = format!(
                    "Выберите задания, которые человек выполнит в этой EEG-сессии.\n{}\n\nГотовые задания{}\n",
                    warnings.join("\n"),
                    if focus_program { "" } else { "  ◀" }
                );
                for (i, entry) in entries
                    .iter()
                    .enumerate()
                    .skip(selected_library.saturating_sub(2))
                    .take(4)
                {
                    body.push_str(&format!(
                        "{} {}\n   {} подходов · около {:.1} мин · {}\n",
                        if !focus_program && i == selected_library {
                            ">"
                        } else {
                            " "
                        },
                        entry.protocol().display_name,
                        entry.trial_count(),
                        entry.estimated_seconds() / 60.,
                        entry.protocol().description
                    ));
                }
                body.push_str(&format!(
                    "\nВ этой сессии{}\n",
                    if focus_program { "  ◀" } else { "" }
                ));
                if wizard.queue.is_empty() {
                    body.push_str("  Пока ничего не выбрано.\n");
                }
                for (i, entry) in wizard.queue.entries().iter().enumerate() {
                    body.push_str(&format!(
                        "{} {}. {}\n",
                        if focus_program && i == wizard.selected_program {
                            ">"
                        } else {
                            " "
                        },
                        i + 1,
                        entry.protocol().display_name
                    ));
                }
                body.push_str(&format!(
                    "\nИтого: {} задания · {trials} подходов · около {:.1} мин\n{}",
                    wizard.queue.len(),
                    seconds / 60.,
                    wizard.message
                ));
                let next = if wizard.queue.is_empty() {
                    "Продолжить пока нельзя: добавьте хотя бы одно задание."
                } else {
                    "[→] Продолжить к сохранению"
                };
                match screen.show("Шаг 1 из 4 · Программа сессии",&body,&format!("[Tab] Библиотека / выбранные   [Enter] {}   [↑/↓] Выбрать\n[PgUp] Переместить выше   [PgDn] Переместить ниже   [Delete] Удалить   {next}   [Esc] Главный экран",if focus_program{"Описание задания"}else{"Добавить в сессию"}))? {
                    Some(KeyCode::Esc)=>{
                        if let Some(choice)=choose_home(&mut screen,active)?{return Ok(choice);}
                    },
                    Some(KeyCode::Tab)=>focus_program = !focus_program,
                    Some(KeyCode::Up)=>if focus_program {wizard.selected_program=wizard.selected_program.saturating_sub(1)}else{selected_library=selected_library.saturating_sub(1)},
                    Some(KeyCode::Down)=>if focus_program {wizard.selected_program=(wizard.selected_program+1).min(wizard.queue.len().saturating_sub(1))}else{selected_library=(selected_library+1).min(entries.len().saturating_sub(1))},
                    Some(KeyCode::Enter) if !focus_program=>if let Some(entry)=entries.get(selected_library){wizard.queue.add(entry.clone());wizard.message=format!("Добавлено: {}",entry.protocol().display_name);},
                    Some(KeyCode::Enter) if focus_program=>if let Some(entry)=wizard.queue.entry(wizard.selected_program){show_details(&mut screen,entry)?;},
                    Some(KeyCode::Delete|KeyCode::Backspace) if focus_program && !wizard.queue.is_empty()=>{wizard.queue.remove(wizard.selected_program);wizard.message="Задание удалено из сессии.".into();},
                    Some(KeyCode::Char('[')|KeyCode::PageUp) if focus_program && wizard.selected_program>0=>{wizard.queue.move_item(wizard.selected_program,wizard.selected_program-1);wizard.selected_program-=1;wizard.message="Задание перемещено выше.".into();},
                    Some(KeyCode::Char(']')|KeyCode::PageDown) if focus_program && wizard.selected_program+1<wizard.queue.len()=>{wizard.queue.move_item(wizard.selected_program,wizard.selected_program+1);wizard.selected_program+=1;wizard.message="Задание перемещено ниже.".into();},
                    Some(KeyCode::Right)=>{wizard.continue_to_saving();},
                    Some(KeyCode::Char('p'|'P'))=>if let Some(path)=screen.folder(&directory)?{directory=path;selected_library=0;},
                    _=>{}
                }
            }
            WizardStep::Saving => {
                let preview = experiment::planned_session_path(&wizard.root, &wizard.name);
                let (final_path, conflict) = preview
                    .clone()
                    .unwrap_or_else(|_| (wizard.root.join(&wizard.name), false));
                let body=format!("Записи каждого задания будут находиться внутри одной папки сессии.\n\nКорневая папка\n  {}\n\nИмя сессии\n  {}\n\nИтоговый путь\n  {}\n{}\n\nВнутри будут session.json и отдельная папка для каждого задания.\n{}",wizard.root.display(),wizard.name,final_path.display(),if conflict{"Имя уже существует — LEMON добавит безопасный суффикс."}else{"Имя свободно."},wizard.message);
                match screen.show("Шаг 2 из 4 · Сохранение",&body,"[F] Выбрать папку   [N] Изменить имя   [Enter] Проверить папку и продолжить\n[←/Esc] Назад к программе сессии")? {
                    Some(KeyCode::Esc|KeyCode::Left)=>wizard.back(),
                    Some(KeyCode::Char('f'|'F'))=>if let Some(path)=screen.folder(&wizard.root)?{wizard.root=path;wizard.message.clear();},
                    Some(KeyCode::Char('n'|'N'))=>if let Some(name)=screen.input("Имя сессии",&wizard.name)? {match experiment::validate_name(&name){Ok(())=>{wizard.name=name;wizard.message.clear();},Err(e)=>wizard.message=e}},
                    Some(KeyCode::Enter)=>match experiment::verify_output(&wizard.root,&wizard.name){Ok((path,conflict))=>{wizard.message=if conflict{format!("Папка доступна. Будет создано: {}",path.display())}else{"Папка доступна для записи.".into()};return Ok(HomeChoice::Session(wizard.into_selection()));},Err(e)=>wizard.message=e},
                    _=>{}
                }
            }
        }
    }
}

fn choose_home(
    screen: &mut Screen,
    active: &ActiveConfiguration<'_>,
) -> Result<Option<HomeChoice>> {
    loop {
        let Some(action) = home(screen, active)? else {
            return Ok(Some(HomeChoice::Quit));
        };
        if action == 0 {
            return Ok(None);
        }
        if let Some(choice) = route_home_action(screen, action)? {
            return Ok(Some(choice));
        }
    }
}

fn route_home_action(screen: &mut Screen, action: usize) -> Result<Option<HomeChoice>> {
    if action == 0 {
        return Ok(None);
    }
    if action == 1 || action == 2 {
        let title = if action == 1 {
            "Открыть запись"
        } else {
            "Анализировать запись"
        };
        let Some(path) = screen.input(title, "")? else {
            return Ok(None);
        };
        if path.trim().is_empty() {
            return Err("Укажите путь к записи.".into());
        }
        if action == 1 {
            return Ok(Some(HomeChoice::Replay(PathBuf::from(path))));
        }
        let Some(output) = screen.input("Куда сохранить результаты анализа", "analysis")?
        else {
            return Ok(None);
        };
        if output.trim().is_empty() {
            return Err("Укажите каталог для результатов анализа.".into());
        }
        return Ok(Some(HomeChoice::Analyze {
            input: PathBuf::from(path),
            output: PathBuf::from(output),
        }));
    }
    if action == 3 {
        return Ok(Some(HomeChoice::Plugins));
    }
    if action == 4 {
        return Ok(Some(HomeChoice::Settings));
    }
    Ok(None)
}

pub fn revise_saving(mut selection: Selection, settings: &Settings) -> Result<Option<Selection>> {
    let mut screen = Screen::open(settings)?;
    let mut message =
        "Параметры сессии сохранены. Измените их или повторите проверку оборудования.".to_string();
    loop {
        let (path, conflict) = experiment::planned_session_path(&selection.root, &selection.name)
            .unwrap_or_else(|_| (selection.root.join(&selection.name), false));
        let body = format!(
            "Корневая папка\n  {}\n\nИмя сессии\n  {}\n\nИтоговый путь\n  {}\n{}\n\n{message}",
            selection.root.display(),
            selection.name,
            path.display(),
            if conflict {
                "Имя занято — будет добавлен безопасный суффикс."
            } else {
                "Имя свободно."
            }
        );
        match screen.show("Шаг 2 из 4 · Сохранение",&body,"[F] Выбрать папку   [N] Изменить имя   [Enter] Снова проверить оборудование\n[Esc] Завершить без записи")? {
            Some(KeyCode::Esc)=>return Ok(None),
            Some(KeyCode::Char('f'|'F'))=>if let Some(path)=screen.folder(&selection.root)?{selection.root=path;message.clear();},
            Some(KeyCode::Char('n'|'N'))=>if let Some(name)=screen.input("Имя сессии",&selection.name)?{match experiment::validate_name(&name){Ok(())=>{selection.name=name;message.clear()},Err(e)=>message=e}},
            Some(KeyCode::Enter)=>match experiment::verify_output(&selection.root,&selection.name){Ok(_)=>return Ok(Some(selection)),Err(e)=>message=e},_=>{}
        }
    }
}

fn show_details(screen: &mut Screen, entry: &experiment::Entry) -> Result<()> {
    let details = format!(
        "{}\n{}\n\n{} подходов · около {:.1} мин\n\n{}",
        entry.protocol().display_name,
        entry.protocol().description,
        entry.trial_count(),
        entry.estimated_seconds() / 60.,
        entry
            .protocol()
            .trials
            .iter()
            .map(|t| format!(
                "{}\nФон {} с → подготовка {} с → задание {} с → отдых {} с",
                t.label, t.baseline_seconds, t.cue_seconds, t.task_seconds, t.rest_seconds
            ))
            .collect::<Vec<_>>()
            .join("\n\n")
    );
    loop {
        if matches!(
            screen.show("Описание задания", &details, "[Enter/Esc] Вернуться")?,
            Some(KeyCode::Enter | KeyCode::Esc)
        ) {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod wizard_tests {
    use super::*;

    #[test]
    fn session_surface_renders_each_configured_theme() {
        use ratatui::backend::TestBackend;

        for theme in [
            crate::settings::Theme::Dark,
            crate::settings::Theme::Light,
            crate::settings::Theme::HighContrast,
            crate::settings::Theme::Monochrome,
        ] {
            let mut settings = Settings::default();
            settings.appearance.theme = theme;
            let palette = settings.appearance.palette();
            let mut terminal = Terminal::new(TestBackend::new(90, 16)).expect("terminal");
            terminal
                .draw(|frame| {
                    draw_session_surface(frame, &palette, "Экран", "Основной текст", "Подсказка")
                })
                .expect("render session surface");
            let buffer = terminal.backend().buffer();
            assert_eq!(buffer[(89, 15)].bg, palette.background, "{theme:?}");
            assert_eq!(buffer[(1, 0)].fg, palette.accent, "{theme:?}");
            assert_eq!(buffer[(0, 2)].fg, palette.muted, "{theme:?}");
            assert_eq!(buffer[(1, 3)].fg, palette.text, "{theme:?}");
            assert_eq!(buffer[(0, 13)].fg, palette.muted, "{theme:?}");
        }
    }

    #[test]
    fn cannot_continue_without_task_and_back_preserves_state() {
        let mut wizard = Wizard::new(Path::new("recordings"), false);
        assert!(!wizard.continue_to_saving());
        assert!(wizard.message.contains("хотя бы одно"));
        let (entries, _) =
            discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../experiments"))
                .expect("protocol library");
        wizard.queue.add(entries[0].clone());
        wizard.root = "chosen".into();
        wizard.name = "subject-1".into();
        assert!(wizard.continue_to_saving());
        assert_eq!(wizard.step, WizardStep::Saving);
        wizard.back();
        assert_eq!(wizard.step, WizardStep::Program);
        assert_eq!(wizard.queue.len(), 1);
        assert_eq!(wizard.root, PathBuf::from("chosen"));
        assert_eq!(wizard.name, "subject-1");
    }
}
