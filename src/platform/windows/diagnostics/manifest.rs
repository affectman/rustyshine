//! `MANIFEST.txt`: the first file of a diagnostics archive. It says when and where the
//! archive was made, lists every file in it, and tells the person who sends it what
//! is inside and what is not. It speaks the language of the windows: Russian on a
//! Russian Windows, English everywhere else.
use super::{
    archive::Stamp,
    sources::Item,
    streams::{Short, Uneven},
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows::Win32::{
    Foundation::SYSTEMTIME,
    System::SystemInformation::{GetLocalTime, GetSystemTime},
};

/// The moment an archive was made, by the clock on the wall and in UTC. Logs are
/// written in UTC and people report problems in local time: the manifest shows both.
pub(super) struct Clock {
    local: SYSTEMTIME,
    utc: SYSTEMTIME,
}

impl Clock {
    pub(super) fn now() -> Self {
        // SAFETY: Both calls only return the current time.
        unsafe {
            Self {
                local: GetLocalTime(),
                utc: GetSystemTime(),
            }
        }
    }

    pub(super) fn stamp(&self) -> Stamp {
        let t = &self.local;
        Stamp::new(t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
    }

    /// The local time as part of a file name: `20261205-143012`.
    pub(super) fn file_stamp(&self) -> String {
        let t = &self.local;
        format!(
            "{:04}{:02}{:02}-{:02}{:02}{:02}",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
        )
    }

    fn collected(&self, words: &Words) -> String {
        let (l, u) = (&self.local, &self.utc);
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02} {}, {:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z UTC",
            l.wYear,
            l.wMonth,
            l.wDay,
            l.wHour,
            l.wMinute,
            l.wSecond,
            words.local_time,
            u.wYear,
            u.wMonth,
            u.wDay,
            u.wHour,
            u.wMinute,
            u.wSecond
        )
    }
}

/// A time in UTC the way the logs write it, to the second: `2026-12-05T11:30:12Z`.
fn utc(time: SystemTime) -> String {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64);
    let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    // Days to a date of the Gregorian calendar, counted in 400-year eras from
    // 0000-03-01: a year then ends with February and its leap day.
    let shifted = days + 719_468;
    let (era, day_of_era) = (shifted.div_euclid(146_097), shifted.rem_euclid(146_097));
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = if month_from_march < 10 {
        month_from_march + 3
    } else {
        month_from_march - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3_600,
        rest % 3_600 / 60,
        rest % 60
    )
}

/// What the archive says about the computer it was made on.
pub(super) struct Facts {
    pub version: &'static str,
    pub executable: String,
    pub computer: String,
    /// "Windows 11 24H2, build 26100.2314", when the hardware was read.
    pub system: Option<String>,
    pub installation: String,
    pub rights: &'static str,
    pub services: Vec<String>,
    pub host: String,
}

/// The folders of an archive and what each one holds, in Russian and in English.
const FOLDERS: [(&str, &str, &str); 12] = [
    (
        "logs/owner/",
        "журналы процессов владельца: хост, панель, захват экрана, ввод",
        "logs of the owner's processes: host, panel, screen capture, input",
    ),
    (
        "logs/network/",
        "журнал сетевой службы: подключения, сеансы, статистика кадров",
        "log of the network service: connections, sessions, frame statistics",
    ),
    (
        "logs/system/",
        "журналы службы консоли и захвата экрана входа (учётная запись SYSTEM)",
        "logs of the console service and the sign-in screen capture (SYSTEM account)",
    ),
    (
        "client-reports/",
        "отчёты сеансов, присланные устройствами Rustylight",
        "session reports sent by Rustylight devices",
    ),
    (
        "timelines/",
        "сеансы по секундам: что отправил хост и что сообщил клиент",
        "streams second by second: what the host sent and what the client reported",
    ),
    (
        "profile-service/",
        "настройки установленного хоста",
        "settings of the installed host",
    ),
    (
        "profile-owner/",
        "настройки хоста, запущенного без установки",
        "settings of a host started without installation",
    ),
    (
        "host/",
        "ответы работающего хоста: состояние (/state) и паспорт (/hardware)",
        "answers of the running host: state (/state) and passport (/hardware)",
    ),
    (
        "local/",
        "паспорт и возможности компьютера, прочитанные этой командой",
        "hardware passport and capabilities as this command read them",
    ),
    (
        "state/",
        "журналы экранов и звука: что трансляция изменила и ещё не вернула",
        "journals of the screens and sound: what a stream changed and has not restored",
    ),
    ("setup/", "квитанции установщика", "receipts of Setup"),
    (
        "events/",
        "события Windows за 48 часов: драйвер дисплея, питание, сбои Rustyshine",
        "Windows events of 48 hours: display driver, power, Rustyshine crashes",
    ),
];

/// The fixed text of a manifest in one language.
struct Words {
    title: &'static str,
    underline: &'static str,
    version: &'static str,
    program: &'static str,
    collected: &'static str,
    local_time: &'static str,
    utc_note: &'static str,
    computer: &'static str,
    system: &'static str,
    installation: &'static str,
    rights: &'static str,
    services: &'static str,
    host: &'static str,
    notes: &'static str,
    contents: &'static str,
    files_in: &'static str,
    files: &'static str,
    /// What the archive leaves out and what personal data it holds.
    privacy: [&'static str; 13],
}

const RUSSIAN: Words = Words {
    title: "Диагностика Rustyshine (Rustyshine diagnostics)",
    underline: "===============================================",
    version: "Версия:",
    program: "Программа:",
    collected: "Собрано:",
    local_time: "по местному времени",
    utc_note: "Время в журналах и в списке файлов — UTC.",
    computer: "Компьютер:",
    system: "Система:",
    installation: "Установка:",
    rights: "Права:",
    services: "Службы:",
    host: "Хост:",
    notes: "Замечания",
    contents: "Что в архиве",
    files_in: "файлов",
    files: "Файлы",
    privacy: [
        "",
        "Чего в архиве нет",
        "-----------------",
        "Ключа хоста (host-key.pem), списка сопряжённых устройств (trust.toml), пароля",
        "и ключей панели (panel-access.json, panel-url, service-panel-url). Аргументы",
        "запуска игр заменены на <hidden>.",
        "",
        "Что в архиве есть личного",
        "-------------------------",
        "Имя компьютера и имя пользователя Windows (в путях), адреса в локальной сети,",
        "названия сопряжённых устройств, мониторов и звуковых устройств, список игр и",
        "пути к ним. Если это важно, просмотрите архив перед отправкой.",
        "",
    ],
};

const ENGLISH: Words = Words {
    title: "Rustyshine diagnostics",
    underline: "======================",
    version: "Version:",
    program: "Program:",
    collected: "Collected:",
    local_time: "local time",
    utc_note: "Times in the logs and in the file list are UTC.",
    computer: "Computer:",
    system: "System:",
    installation: "Runs as:",
    rights: "Rights:",
    services: "Services:",
    host: "Host:",
    notes: "Notes",
    contents: "What the archive holds",
    files_in: "files",
    files: "Files",
    privacy: [
        "",
        "What the archive leaves out",
        "---------------------------",
        "The host key (host-key.pem), the list of paired devices (trust.toml), the",
        "password and the keys of the panel (panel-access.json, panel-url,",
        "service-panel-url). The launch arguments of games are replaced with <hidden>.",
        "",
        "What personal data the archive holds",
        "------------------------------------",
        "The computer name and the Windows user name (in paths), local network addresses,",
        "the names of paired devices, monitors and sound devices, the list of games and",
        "their paths. If that matters, look through the archive before sending it.",
        "",
    ],
};

fn grouped(number: usize) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(' ');
        }
        text.push(digit);
    }
    text
}

/// The streams the notes name one by one; the rest are counted.
const NAMED_STREAMS: usize = 5;

/// Notes on the streams whose client's decoder put out a part of the frames it was sent
/// (see `streams`), the newest first: whoever opens the archive reads it in the manifest
/// instead of finding it in the timelines.
pub(super) fn stream_notes(found: &[Short], russian: bool) -> Vec<String> {
    let mut notes: Vec<String> = found
        .iter()
        .take(NAMED_STREAMS)
        .map(|stream| {
            let started = utc(UNIX_EPOCH + Duration::from_millis(stream.started_unix_ms));
            let Short {
                file,
                device,
                width,
                height,
                fps,
                shown,
                sent,
                ..
            } = stream;
            if russian {
                format!(
                    "{started}, трансляция на {device} ({width}×{height}, {fps} к/с): декодер \
                     клиента выдавал {shown:.0} из {sent:.0} кадров в секунду, хотя сеть их не \
                     теряла и клиент их не выбрасывал. По секундам: {file}."
                )
            } else {
                format!(
                    "{started}, stream to {device} ({width}×{height}, {fps} FPS): the client's \
                     decoder put out {shown:.0} of the {sent:.0} frames a second it was sent, \
                     while the network lost none and the client discarded none. Second by \
                     second: {file}."
                )
            }
        })
        .collect();
    notes.extend(more_streams(found.len(), russian));
    notes
}

/// The line that counts the streams of a kind the notes did not name.
fn more_streams(found: usize, russian: bool) -> Option<String> {
    let more = found.checked_sub(NAMED_STREAMS).filter(|more| *more > 0)?;
    Some(if russian {
        format!("Ещё таких трансляций в архиве: {more}.")
    } else {
        format!("More streams like these in the archive: {more}.")
    })
}

/// Notes on the streams whose picture moved on a screen that refreshed at a rate the
/// stream's frame rate does not divide (see `streams`), the newest first. The names of the
/// two settings are the panel's.
pub(super) fn uneven_notes(found: &[Uneven], russian: bool) -> Vec<String> {
    let mut notes: Vec<String> = found
        .iter()
        .take(NAMED_STREAMS)
        .map(|stream| {
            let started = utc(UNIX_EPOCH + Duration::from_millis(stream.started_unix_ms));
            let Uneven {
                file,
                device,
                width,
                height,
                fps,
                screen_hz,
                ..
            } = stream;
            if russian {
                format!(
                    "{started}, трансляция на {device} ({width}×{height}, {fps} к/с): экран \
                     обновлялся {screen_hz} раз в секунду, а на {fps} кадров в секунду это не \
                     делится, поэтому движение шло неровно. В профиле устройства включите \
                     «Использовать виртуальный монитор» или «Применять разрешение и частоту \
                     Moonlight»: тогда частоту экрана задаёт трансляция. По секундам: {file}."
                )
            } else {
                format!(
                    "{started}, stream to {device} ({width}×{height}, {fps} FPS): the screen \
                     refreshed {screen_hz} times a second, which {fps} frames a second do not \
                     divide, so motion was uneven. In the device's profile, turn on \"Use a \
                     virtual display\" or \"Match Moonlight resolution and refresh rate\": the \
                     stream then sets the screen's rate. Second by second: {file}."
                )
            }
        })
        .collect();
    notes.extend(more_streams(found.len(), russian));
    notes
}

/// A heading of a section with its underline.
fn heading(lines: &mut Vec<String>, title: &str) {
    lines.extend([
        String::new(),
        title.to_owned(),
        "-".repeat(title.chars().count()),
    ]);
}

/// The text of `MANIFEST.txt`, with the line ends Notepad expects.
pub(super) fn text(
    facts: &Facts,
    clock: &Clock,
    items: &[Item],
    notes: &[String],
    russian: bool,
) -> String {
    let words = if russian { &RUSSIAN } else { &ENGLISH };
    let field = |label: &str, value: &str| format!("{label:<12} {value}");
    let mut lines = vec![
        words.title.to_owned(),
        words.underline.to_owned(),
        String::new(),
        field(words.version, facts.version),
        field(words.program, &facts.executable),
        field(words.collected, &clock.collected(words)),
        field("", words.utc_note),
        field(words.computer, &facts.computer),
    ];
    if let Some(system) = &facts.system {
        lines.push(field(words.system, system));
    }
    lines.push(field(words.installation, &facts.installation));
    lines.push(field(words.rights, facts.rights));
    for (index, service) in facts.services.iter().enumerate() {
        let label = if index == 0 { words.services } else { "" };
        lines.push(field(label, service));
    }
    lines.push(field(words.host, &facts.host));
    if !notes.is_empty() {
        heading(&mut lines, words.notes);
        lines.extend(notes.iter().map(|note| format!("- {note}")));
    }
    heading(&mut lines, words.contents);
    for (folder, ru, en) in FOLDERS {
        let count = items
            .iter()
            .filter(|item| item.name.starts_with(folder))
            .count();
        if count > 0 {
            let holds = if russian { ru } else { en };
            lines.push(format!("{folder:<17}{holds} ({}: {count})", words.files_in));
        }
    }
    heading(&mut lines, words.files);
    for item in items {
        lines.push(format!(
            "{:>12}  {}  {}",
            grouped(item.data.len()),
            item.modified.map_or_else(|| "-".repeat(20), utc),
            item.name
        ));
    }
    lines.extend(words.privacy.map(str::to_owned));
    lines.join("\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn times_read_like_the_log_lines() {
        let at = |seconds| utc(UNIX_EPOCH + Duration::from_secs(seconds));
        assert_eq!(at(0), "1970-01-01T00:00:00Z");
        assert_eq!(at(951_782_399), "2000-02-28T23:59:59Z");
        // 2000 is a leap year, 2100 is not.
        assert_eq!(at(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(at(951_868_800), "2000-03-01T00:00:00Z");
        assert_eq!(at(4_107_542_399), "2100-02-28T23:59:59Z");
        assert_eq!(at(4_107_542_400), "2100-03-01T00:00:00Z");
        // The receipt of Setup on the development computer: unix:1796465930.
        assert_eq!(at(1_796_465_930), "2026-12-05T10:18:50Z");
        assert_eq!(at(1_798_761_599), "2026-12-31T23:59:59Z");
    }

    #[test]
    fn the_clock_names_the_archive_by_local_time() {
        let clock = Clock::now();
        let stamp = clock.file_stamp();
        assert_eq!(stamp.len(), 15);
        assert_eq!(stamp.as_bytes()[8], b'-');
        assert!(stamp.bytes().filter(u8::is_ascii_digit).count() == 14);
        assert!(clock.collected(&ENGLISH).ends_with("Z UTC"));
        assert!(clock.collected(&RUSSIAN).contains(" по местному времени, "));
    }

    fn items() -> [Item; 2] {
        [
            Item {
                name: "logs/owner/host-1.log".into(),
                data: vec![b'x'; 1_234_567],
                modified: Some(UNIX_EPOCH + Duration::from_secs(1_796_465_930)),
            },
            Item {
                name: "local/hardware.json".into(),
                data: vec![b'{', b'}'],
                modified: None,
            },
        ]
    }

    /// Every line is found whole in the manifest.
    fn has_lines(text: &str, lines: &[&str]) {
        assert!(text.contains("\r\n") && !text.replace("\r\n", "").contains('\n'));
        for line in lines {
            assert!(
                text.split("\r\n").any(|have| have == *line),
                "no line {line:?} in\n{text}"
            );
        }
    }

    #[test]
    fn the_manifest_lists_the_files_and_what_is_left_out() {
        let items = items();
        let facts = Facts {
            version: "1.3.0+abcdef0",
            executable: r"C:\Program Files\Rustyshine\rustyshine.exe".into(),
            computer: "TESTER-PC".into(),
            system: Some("Windows 11 24H2, сборка 26100.2314".into()),
            installation: r"служба Windows, C:\Program Files\Rustyshine".into(),
            rights: "администратор",
            services: vec![
                "RustyshineConsole — работает (PID 1200)".into(),
                "RustyshineNetwork — остановлена".into(),
            ],
            host: "не отвечает".into(),
        };
        let notes = ["logs/system: Отказано в доступе.".to_owned()];
        let text = text(&facts, &Clock::now(), &items, &notes, true);
        has_lines(
            &text,
            &[
                "Диагностика Rustyshine (Rustyshine diagnostics)",
                "Версия:      1.3.0+abcdef0",
                "             Время в журналах и в списке файлов — UTC.",
                "Компьютер:   TESTER-PC",
                "Система:     Windows 11 24H2, сборка 26100.2314",
                "Службы:      RustyshineConsole — работает (PID 1200)",
                "             RustyshineNetwork — остановлена",
                "Хост:        не отвечает",
                "Замечания",
                "---------",
                "- logs/system: Отказано в доступе.",
                "logs/owner/      журналы процессов владельца: хост, панель, захват экрана, ввод (файлов: 1)",
                "   1 234 567  2026-12-05T10:18:50Z  logs/owner/host-1.log",
                "           2  --------------------  local/hardware.json",
                "Ключа хоста (host-key.pem), списка сопряжённых устройств (trust.toml), пароля",
            ],
        );
        // A folder with no files is not described.
        assert!(!text.contains("events/"));
        // Without notes the section is left out.
        let quiet = super::text(&facts, &Clock::now(), &items, &[], true);
        assert!(!quiet.contains("Замечания"));
    }

    #[test]
    fn a_decoder_that_holds_frames_back_is_told_in_the_notes() {
        let stream = |at: u64| Short {
            file: format!("timelines/owner/stream-0a1b2c3d4e5f-{at}.jsonl"),
            started_unix_ms: 1_796_465_930_000 + at,
            device: "0a1b2c3d4e5f".into(),
            width: 1280,
            height: 720,
            fps: 60,
            shown: 15.02,
            sent: 60.4,
        };
        assert_eq!(
            stream_notes(&[stream(0)], false),
            [
                "2026-12-05T10:18:50Z, stream to 0a1b2c3d4e5f (1280×720, 60 FPS): the client's \
                 decoder put out 15 of the 60 frames a second it was sent, while the network \
                 lost none and the client discarded none. Second by second: \
                 timelines/owner/stream-0a1b2c3d4e5f-0.jsonl."
            ]
        );
        let russian = stream_notes(&[stream(0)], true);
        assert!(
            russian[0].contains("декодер клиента выдавал 15 из 60 кадров в секунду"),
            "{russian:?}"
        );
        // Nine such streams: five by name, the rest by their number.
        let many: Vec<_> = (0..9).map(stream).collect();
        let notes = stream_notes(&many, false);
        assert_eq!(notes.len(), NAMED_STREAMS + 1);
        assert_eq!(notes[5], "More streams like these in the archive: 4.");
        assert!(stream_notes(&[], true).is_empty());
    }

    #[test]
    fn a_screen_whose_rate_the_stream_does_not_divide_is_told_in_the_notes() {
        let stream = |at: u64| Uneven {
            file: format!("timelines/owner/stream-0a1b2c3d4e5f-{at}.jsonl"),
            started_unix_ms: 1_796_465_930_000 + at,
            device: "0a1b2c3d4e5f".into(),
            width: 1920,
            height: 1080,
            fps: 60,
            screen_hz: 75,
        };
        assert_eq!(
            uneven_notes(&[stream(0)], false),
            [
                "2026-12-05T10:18:50Z, stream to 0a1b2c3d4e5f (1920×1080, 60 FPS): the screen \
                 refreshed 75 times a second, which 60 frames a second do not divide, so \
                 motion was uneven. In the device's profile, turn on \"Use a virtual display\" \
                 or \"Match Moonlight resolution and refresh rate\": the stream then sets the \
                 screen's rate. Second by second: timelines/owner/stream-0a1b2c3d4e5f-0.jsonl."
            ]
        );
        let russian = uneven_notes(&[stream(0)], true);
        assert!(
            russian[0].contains("экран обновлялся 75 раз в секунду, а на 60 кадров в секунду"),
            "{russian:?}"
        );
        let many: Vec<_> = (0..7).map(stream).collect();
        assert_eq!(
            uneven_notes(&many, false).last().map(String::as_str),
            Some("More streams like these in the archive: 2.")
        );
        assert!(uneven_notes(&[], true).is_empty());
    }

    #[test]
    fn an_english_windows_gets_an_english_manifest() {
        let facts = Facts {
            version: "1.3.0+abcdef0",
            executable: r"C:\Program Files\Rustyshine\rustyshine.exe".into(),
            computer: "TESTER-PC".into(),
            system: Some("Windows 11 24H2, build 26100.2314".into()),
            installation: r"Windows service, C:\Program Files\Rustyshine".into(),
            rights: "administrator",
            services: vec![
                "RustyshineConsole — running (PID 1200)".into(),
                "RustyshineNetwork — stopped".into(),
            ],
            host: "does not answer".into(),
        };
        let notes = ["logs/system: Access is denied.".to_owned()];
        let text = text(&facts, &Clock::now(), &items(), &notes, false);
        has_lines(
            &text,
            &[
                "Rustyshine diagnostics",
                "======================",
                "Version:     1.3.0+abcdef0",
                "Program:     C:\\Program Files\\Rustyshine\\rustyshine.exe",
                "             Times in the logs and in the file list are UTC.",
                "Computer:    TESTER-PC",
                "System:      Windows 11 24H2, build 26100.2314",
                r"Runs as:     Windows service, C:\Program Files\Rustyshine",
                "Rights:      administrator",
                "Services:    RustyshineConsole — running (PID 1200)",
                "             RustyshineNetwork — stopped",
                "Host:        does not answer",
                "Notes",
                "-----",
                "- logs/system: Access is denied.",
                "What the archive holds",
                "----------------------",
                "logs/owner/      logs of the owner's processes: host, panel, screen capture, input (files: 1)",
                "   1 234 567  2026-12-05T10:18:50Z  logs/owner/host-1.log",
                "What the archive leaves out",
                "What personal data the archive holds",
            ],
        );
        assert!(
            text.split("\r\n")
                .find(|line| line.starts_with("Collected:"))
                .is_some_and(|line| line.contains(" local time, ") && line.ends_with("Z UTC")),
            "{text}"
        );
        // Nothing of the Russian text is left.
        assert!(
            !text.chars().any(|c| ('\u{400}'..='\u{4ff}').contains(&c)),
            "{text}"
        );
    }
}
