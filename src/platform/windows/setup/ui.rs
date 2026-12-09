//! The windows of Setup. A question, the run itself and its outcome are task dialogs
//! of Windows: what is asked, which step is under way, how it ended, and the log of
//! the run under Details. Where the task dialog is unavailable, message boxes ask.
//! Like the tray, they speak Russian on a Russian Windows and English everywhere else.
use super::*;
use std::{
    cell::{Cell, RefCell},
    sync::{Arc, Mutex, OnceLock},
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, S_FALSE, S_OK, WPARAM},
        System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW},
        UI::{
            Controls::{
                PFTASKDIALOGCALLBACK, TASKDIALOG_BUTTON, TASKDIALOG_FLAGS,
                TASKDIALOG_NOTIFICATIONS, TASKDIALOGCONFIG, TD_ERROR_ICON, TDE_CONTENT,
                TDE_EXPANDED_INFORMATION, TDF_ALLOW_DIALOG_CANCELLATION, TDF_CALLBACK_TIMER,
                TDF_EXPAND_FOOTER_AREA, TDF_SHOW_MARQUEE_PROGRESS_BAR, TDF_USE_HICON_MAIN,
                TDM_ENABLE_BUTTON, TDM_NAVIGATE_PAGE, TDM_SET_ELEMENT_TEXT,
                TDM_SET_PROGRESS_BAR_MARQUEE, TDN_BUTTON_CLICKED, TDN_CREATED, TDN_TIMER,
            },
            WindowsAndMessaging::{
                GetSystemMetrics, HICON, IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW, SM_CXICON,
                SM_CYICON, SendMessageW,
            },
        },
    },
    core::{BOOL, HRESULT, PCWSTR, s, w},
};

/// Esc, the close box and every Cancel or Close end a dialog with this button.
pub(super) const CANCEL: i32 = 2;
/// The first button of a page that has its own.
pub(super) const ACCEPT: i32 = 100;
/// Open the Rustyshine panel, on the last page of an installation.
pub(super) const OPEN_PANEL: i32 = 101;
/// The width of every page in dialog units, so a long step does not resize it.
const WIDTH: u32 = 260;
/// How many lines of the log a running page shows under Details.
const RUNNING_LINES: usize = 12;
const FINISHED_LINES: usize = 40;

/// Whether Setup speaks Russian: the interface of this user's Windows is Russian.
pub(super) fn russian() -> bool {
    crate::platform::windows::russian_interface()
}

/// The text of a window in the language of Setup.
pub(super) fn pick(ru: &'static str, en: &'static str) -> &'static str {
    if russian() { ru } else { en }
}

/// `pick` for text with format arguments: `say!("Обновить до {v}?", "Update to {v}?")`.
macro_rules! say {
    ($ru:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        if $crate::platform::windows::setup::ui::russian() {
            format!($ru $(, $arg)*)
        } else {
            format!($en $(, $arg)*)
        }
    };
}
pub(super) use say;

/// The buttons many pages share.
pub(super) fn close() -> &'static str {
    pick("Закрыть", "Close")
}
pub(super) fn cancel() -> &'static str {
    pick("Отмена", "Cancel")
}
pub(super) fn open_panel() -> &'static str {
    pick("Открыть панель Rustyshine", "Open the Rustyshine panel")
}

/// How a page looks: the icon of Rustyshine, or the error sign of Windows.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Look {
    App,
    Error,
}

pub(super) struct Page {
    pub title: &'static str,
    pub instruction: String,
    pub content: String,
    pub look: Look,
    /// The buttons from left to right; the first one is the default.
    pub buttons: Vec<(i32, String)>,
    /// A check box under the buttons, and whether it starts checked.
    pub check: Option<(String, bool)>,
    /// Shown under «Подробности»; a run adds its log.
    pub details: String,
}

impl Page {
    pub(super) fn new(title: &'static str, instruction: impl Into<String>) -> Self {
        Self {
            title,
            instruction: instruction.into(),
            content: String::new(),
            look: Look::App,
            buttons: Vec::new(),
            check: None,
            details: String::new(),
        }
    }
    pub(super) fn content(mut self, content: impl Into<String>) -> Self {
        self.content = content.into();
        self
    }
    pub(super) fn button(mut self, id: i32, text: impl Into<String>) -> Self {
        self.buttons.push((id, text.into()));
        self
    }
    pub(super) fn check(mut self, text: impl Into<String>, checked: bool) -> Self {
        self.check = Some((text.into(), checked));
        self
    }
    pub(super) fn error(mut self) -> Self {
        self.look = Look::Error;
        self
    }
    pub(super) fn details(mut self, details: impl Into<String>) -> Self {
        self.details = details.into();
        self
    }
}

/// The button that closed the dialog and the state of its check box.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub(super) struct Answer {
    pub button: i32,
    pub checked: bool,
}

type Indirect =
    unsafe extern "system" fn(*const TASKDIALOGCONFIG, *mut i32, *mut i32, *mut BOOL) -> HRESULT;

/// TaskDialogIndirect of Common Controls 6, which the manifest of rustyshine.exe
/// selects. It is looked up rather than imported: version 5 has no task dialog, and
/// an import it cannot resolve would stop every Rustyshine process from starting.
fn indirect() -> Option<Indirect> {
    static FUNCTION: OnceLock<Option<Indirect>> = OnceLock::new();
    *FUNCTION.get_or_init(|| {
        // SAFETY: comctl32 stays loaded for the life of the process, and the export
        // has the signature of TaskDialogIndirect in commctrl.h.
        unsafe {
            let module = LoadLibraryW(w!("comctl32.dll")).ok()?;
            let function = GetProcAddress(module, s!("TaskDialogIndirect"))?;
            Some(std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                Indirect,
            >(function))
        }
    })
}

/// A page with the strings and buttons its configuration points to.
struct Built {
    config: TASKDIALOGCONFIG,
    _text: Vec<Vec<u16>>,
    _buttons: Vec<TASKDIALOG_BUTTON>,
}

fn build(
    page: &Page,
    flags: TASKDIALOG_FLAGS,
    callback: PFTASKDIALOGCALLBACK,
    data: isize,
) -> Box<Built> {
    let mut text: Vec<Vec<u16>> = Vec::new();
    let mut keep = |s: &str| -> PCWSTR {
        let wide: Vec<u16> = s.encode_utf16().chain([0]).collect();
        let pointer = PCWSTR(wide.as_ptr());
        text.push(wide);
        pointer
    };
    let optional = |s: &str, keep: &mut dyn FnMut(&str) -> PCWSTR| {
        if s.is_empty() {
            PCWSTR::null()
        } else {
            keep(s)
        }
    };
    let buttons: Vec<_> = page
        .buttons
        .iter()
        .map(|(id, label)| TASKDIALOG_BUTTON {
            nButtonID: *id,
            pszButtonText: keep(label),
        })
        .collect();
    // The configuration is packed: its flags are gathered here and set once.
    let mut flags = flags | TDF_ALLOW_DIALOG_CANCELLATION;
    let mut config = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        pszWindowTitle: keep(page.title),
        pszMainInstruction: keep(&page.instruction),
        pszContent: optional(&page.content, &mut keep),
        cButtons: buttons.len() as u32,
        pButtons: buttons.as_ptr(),
        nDefaultButton: page.buttons.first().map_or(0, |(id, _)| *id),
        pfCallback: callback,
        lpCallbackData: data,
        cxWidth: WIDTH,
        ..Default::default()
    };
    if let Some((label, checked)) = &page.check {
        config.pszVerificationText = keep(label);
        if *checked {
            flags |= windows::Win32::UI::Controls::TDF_VERIFICATION_FLAG_CHECKED;
        }
    }
    if !page.details.is_empty() {
        flags |= TDF_EXPAND_FOOTER_AREA;
        config.pszExpandedInformation = keep(&page.details);
        config.pszCollapsedControlText = keep(pick("Подробности", "Details"));
        config.pszExpandedControlText = keep(pick("Скрыть подробности", "Hide details"));
    }
    match page.look {
        Look::App => match app_icon() {
            Some(icon) => {
                flags |= TDF_USE_HICON_MAIN;
                config.Anonymous1.hMainIcon = icon;
            }
            None => config.Anonymous1.pszMainIcon = PCWSTR::null(),
        },
        Look::Error => config.Anonymous1.pszMainIcon = TD_ERROR_ICON,
    }
    config.dwFlags = flags;
    Box::new(Built {
        config,
        _text: text,
        _buttons: buttons,
    })
}

/// The icon of rustyshine.exe (rustyshine.rc, 101) at the size of a dialog icon.
fn app_icon() -> Option<HICON> {
    // SAFETY: the module is this executable; a shared icon from its resources needs
    // no release.
    unsafe {
        let module = GetModuleHandleW(None).ok()?;
        let icon = LoadImageW(
            Some(module.into()),
            PCWSTR(101 as *const u16),
            IMAGE_ICON,
            GetSystemMetrics(SM_CXICON),
            GetSystemMetrics(SM_CYICON),
            LR_DEFAULTCOLOR,
        )
        .ok()?;
        Some(HICON(icon.0))
    }
}

/// Show one page and wait for a button.
pub(super) fn show(page: &Page) -> Answer {
    let Some(dialog) = indirect() else {
        return fallback(page);
    };
    let built = build(page, TASKDIALOG_FLAGS(0), None, 0);
    let (mut button, mut checked) = (0, BOOL(0));
    // SAFETY: the configuration and everything it points to live in `built`.
    let shown = unsafe {
        dialog(
            &built.config,
            &mut button,
            std::ptr::null_mut(),
            &mut checked,
        )
    };
    if shown.is_err() {
        return fallback(page);
    }
    Answer {
        button,
        checked: checked.as_bool(),
    }
}

/// The same question in message boxes: a page with two buttons becomes Yes and No,
/// its check box a second question.
fn fallback(page: &Page) -> Answer {
    let text = [page.instruction.as_str(), page.content.as_str()]
        .iter()
        .filter(|s| !s.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("\n\n");
    let accept = page.buttons.first().map_or(CANCEL, |(id, _)| *id);
    if page.buttons.len() < 2 {
        win::tell(page.title, &text, page.look == Look::Error);
        return Answer {
            button: accept,
            checked: false,
        };
    }
    if !win::ask(page.title, &text) {
        return Answer {
            button: CANCEL,
            checked: false,
        };
    }
    let checked = page
        .check
        .as_ref()
        .is_some_and(|(label, _)| win::ask(page.title, &format!("{label}?")));
    Answer {
        button: accept,
        checked,
    }
}

/// What the running page shows, filled by `log` from the thread of the work.
#[derive(Default)]
struct Progress {
    lines: Vec<String>,
    step: Option<&'static str>,
    changed: bool,
    done: Option<Page>,
}

static ACTIVE: Mutex<Option<Arc<Mutex<Progress>>>> = Mutex::new(None);

/// A line of the log, for the page of the run that is under way.
pub(super) fn note(line: &str) {
    let active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(progress) = active {
        let mut progress = progress.lock().unwrap_or_else(|e| e.into_inner());
        progress.lines.push(line.to_owned());
        if let Some((ru, en)) = step(line) {
            progress.step = Some(pick(ru, en));
        }
        progress.changed = true;
    }
}

/// The step a line of the log begins, as the page names it in Russian and in English.
pub(super) fn step(line: &str) -> Option<(&'static str, &'static str)> {
    const DRIVERS: (&str, &str) = ("Установка драйверов…", "Installing drivers…");
    Some(match line {
        "Copying files" => ("Копирование файлов…", "Copying files…"),
        "Registering services" => ("Регистрация служб…", "Registering services…"),
        "Starting services" => ("Запуск служб…", "Starting services…"),
        "Stopping services" => ("Остановка служб…", "Stopping services…"),
        "Saving the previous version" => {
            ("Сохранение прежней версии…", "Saving the previous version…")
        }
        "Replacing files" => ("Замена файлов…", "Replacing files…"),
        "Removing services" => ("Удаление служб…", "Removing services…"),
        "Removing files" => ("Удаление файлов…", "Removing files…"),
        "Handing the package to the Rustyshine service"
        | "The service is updating Rustyshine; this takes up to a minute" => (
            "Служба Rustyshine устанавливает обновление…",
            "The Rustyshine service is installing the update…",
        ),
        "Registering the Rustyshine driver publisher" => DRIVERS,
        "Removing SudoVDA: Rustyshine Virtual Display replaced it" => {
            ("Удаление SudoVDA…", "Removing SudoVDA…")
        }
        _ if line.starts_with("Installing driver") || line.starts_with("Creating device") => {
            DRIVERS
        }
        _ if line.starts_with("Removing Rustyshine Virtual") => {
            ("Удаление драйверов…", "Removing drivers…")
        }
        _ => return None,
    })
}

fn tail(lines: &[String], count: usize) -> String {
    lines[lines.len().saturating_sub(count)..].join("\n")
}

/// State of the callback, which runs on the thread of the dialog.
struct Context {
    progress: Arc<Mutex<Progress>>,
    finished: Cell<bool>,
    last: RefCell<Option<Box<Built>>>,
}

unsafe extern "system" fn running(
    hwnd: HWND,
    message: TASKDIALOG_NOTIFICATIONS,
    _: WPARAM,
    _: LPARAM,
    data: isize,
) -> HRESULT {
    // SAFETY: `run` passes its Context, which outlives the dialog.
    let context = unsafe { &*(data as *const Context) };
    let send = |message: u32, w: usize, l: isize| {
        // SAFETY: a message to the dialog on its own thread; a string in `l` lives
        // until the call returns, and the dialog copies it.
        unsafe { SendMessageW(hwnd, message, Some(WPARAM(w)), Some(LPARAM(l))) };
    };
    match message {
        TDN_CREATED => {
            send(TDM_SET_PROGRESS_BAR_MARQUEE.0 as u32, 1, 0);
            send(TDM_ENABLE_BUTTON.0 as u32, CANCEL as usize, 0);
        }
        TDN_TIMER if !context.finished.get() => {
            let mut progress = context.progress.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(mut page) = progress.done.take() {
                let log = tail(&progress.lines, FINISHED_LINES);
                page.details = [page.details.as_str(), log.as_str()]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n\n");
                let built = build(&page, TASKDIALOG_FLAGS(0), None, 0);
                context.finished.set(true);
                let config = &built.config as *const TASKDIALOGCONFIG as isize;
                *context.last.borrow_mut() = Some(built);
                send(TDM_NAVIGATE_PAGE.0 as u32, 0, config);
            } else if progress.changed {
                progress.changed = false;
                if let Some(step) = progress.step {
                    let text: Vec<u16> = step.encode_utf16().chain([0]).collect();
                    send(
                        TDM_SET_ELEMENT_TEXT.0 as u32,
                        TDE_CONTENT.0 as usize,
                        text.as_ptr() as isize,
                    );
                }
                let log: Vec<u16> = tail(&progress.lines, RUNNING_LINES)
                    .encode_utf16()
                    .chain([0])
                    .collect();
                send(
                    TDM_SET_ELEMENT_TEXT.0 as u32,
                    TDE_EXPANDED_INFORMATION.0 as usize,
                    log.as_ptr() as isize,
                );
            }
        }
        // The dialog stays until the work is done.
        TDN_BUTTON_CLICKED if !context.finished.get() => return S_FALSE,
        _ => {}
    }
    S_OK
}

/// Run `work` under a page that shows its steps, then show the page it ends with.
/// Returns what the work returned and the button pressed on its last page.
pub(super) fn run<R: Send>(
    running_page: Page,
    work: impl FnOnce() -> (R, Page) + Send,
) -> (R, Answer) {
    let Some(dialog) = indirect() else {
        let (result, last) = work();
        return (result, show(&last));
    };
    let progress = Arc::new(Mutex::new(Progress::default()));
    *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = Some(progress.clone());
    let context = Context {
        progress: progress.clone(),
        finished: Cell::new(false),
        last: RefCell::new(None),
    };
    let title = running_page.title;
    let (result, answer) = std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            // A panic still ends the page, or the dialog would wait for it forever.
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
            let mut progress = progress.lock().unwrap_or_else(|e| e.into_inner());
            match outcome {
                Ok((result, page)) => {
                    progress.done = Some(page);
                    Ok(result)
                }
                Err(panic) => {
                    progress.done = Some(
                        Page::new(
                            title,
                            pick(
                                "Работа прервалась из-за внутренней ошибки",
                                "Setup stopped on an internal error",
                            ),
                        )
                        .error()
                        .button(CANCEL, close()),
                    );
                    Err(panic)
                }
            }
        });
        let mut page = running_page;
        if page.details.is_empty() {
            page.details = "…".into();
        }
        if !page.buttons.iter().any(|(id, _)| *id == CANCEL) {
            page.buttons.push((CANCEL, close().into()));
        }
        let built = build(
            &page,
            TDF_SHOW_MARQUEE_PROGRESS_BAR | TDF_CALLBACK_TIMER,
            Some(running),
            &context as *const Context as isize,
        );
        let (mut button, mut checked) = (0, BOOL(0));
        // SAFETY: the configuration, the context and the pages they point to live
        // until the dialog returns.
        let shown = unsafe {
            dialog(
                &built.config,
                &mut button,
                std::ptr::null_mut(),
                &mut checked,
            )
        };
        let result = worker
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        let answer = if shown.is_ok() && context.finished.get() {
            Answer {
                button,
                checked: checked.as_bool(),
            }
        } else {
            let last = progress
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .done
                .take();
            last.map_or(
                Answer {
                    button: CANCEL,
                    checked: false,
                },
                |page| show(&page),
            )
        };
        (result, answer)
    });
    *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = None;
    (result, answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_of_the_log_name_the_page_in_both_languages() {
        assert_eq!(
            step("Copying files"),
            Some(("Копирование файлов…", "Copying files…"))
        );
        assert_eq!(
            step("Installing driver Rustyshine Virtual Display"),
            Some(("Установка драйверов…", "Installing drivers…"))
        );
        assert_eq!(
            step("Removing Rustyshine Virtual Gamepads"),
            Some(("Удаление драйверов…", "Removing drivers…"))
        );
        assert_eq!(step("Rustyshine 1.6.0+abcdef0"), None);
        assert_eq!(tail(&["a".into(), "b".into(), "c".into()], 2), "b\nc");
    }

    #[test]
    fn setup_speaks_russian_only_on_a_russian_windows() {
        let is_russian = crate::platform::windows::is_russian;
        assert!(is_russian(0x0419));
        assert!(!is_russian(0x0409), "English (United States)");
        assert!(!is_russian(0x0809), "English (United Kingdom)");
        assert!(!is_russian(0x0422), "Ukrainian");
        assert!(!is_russian(0x0407), "German");
    }

    /// The windows as the owner sees them, for a look by eye:
    /// `cargo test preview_of_the_setup_windows -- --ignored`.
    #[test]
    #[ignore = "opens windows on the desktop and waits for a person"]
    fn preview_of_the_setup_windows() {
        let title = super::super::title();
        show(&super::super::uninstall_question());
        run(
            Page::new(
                title,
                pick("Установка Rustyshine 1.6.0", "Installing Rustyshine 1.6.0"),
            )
            .content(pick("Подготовка…", "Preparing…")),
            || {
                for line in [
                    "Rustyshine 1.6.0+0000000",
                    "Copying files",
                    "Registering services",
                    "Starting services",
                    "Installing driver Rustyshine Virtual Display",
                    "Installing driver Rustyshine Virtual Gamepads",
                ] {
                    note(line);
                    std::thread::sleep(std::time::Duration::from_millis(1500));
                }
                let receipt = std::path::Path::new(r"C:\Program Files\Rustyshine\release-1.json");
                let page = Page::new(
                    title,
                    pick("Rustyshine 1.6.0 установлен", "Rustyshine 1.6.0 installed"),
                )
                .content(pick(
                    "Rustyshine запускается вместе с Windows. Панель открывается из значка \
                     в трее и из меню «Пуск».",
                    "Rustyshine starts with Windows. Open the panel from the tray icon or \
                     the Start menu.",
                ))
                .details(say!("Квитанция: {}", "Receipt: {}", receipt.display()))
                .button(OPEN_PANEL, open_panel())
                .button(CANCEL, close());
                ((), page)
            },
        );
    }

    #[test]
    fn a_page_without_its_own_buttons_answers_in_a_message_box_with_the_first() {
        let page = Page::new("Rustyshine", "Готово")
            .button(ACCEPT, "Закрыть")
            .details("line");
        let built = build(&page, TASKDIALOG_FLAGS(0), None, 0);
        // The fields of the packed configuration are copied before they are compared.
        let (buttons, default, details) = (
            { built.config.cButtons },
            { built.config.nDefaultButton },
            { built.config.pszExpandedInformation },
        );
        assert_eq!(buttons, 1);
        assert_eq!(default, ACCEPT);
        assert!(!details.is_null());
        assert_eq!(page.look, Look::App);
    }
}
