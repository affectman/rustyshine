//! `MANIFEST.txt`: the first file of a diagnostics archive. It says when and where the
//! archive was made, lists every file in it, and tells the person who sends it what
//! is inside and what is not.
use super::{archive::Stamp, sources::Item};
use std::time::{SystemTime, UNIX_EPOCH};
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

    fn collected(&self) -> String {
        let (l, u) = (&self.local, &self.utc);
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02} по местному времени, {:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z UTC",
            l.wYear,
            l.wMonth,
            l.wDay,
            l.wHour,
            l.wMinute,
            l.wSecond,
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
    /// "Windows 11 24H2, сборка 26100.2314", when the hardware was read.
    pub system: Option<String>,
    pub installation: String,
    pub rights: &'static str,
    pub services: Vec<String>,
    pub host: String,
}

/// The folders of an archive and what each one holds.
const FOLDERS: [(&str, &str); 10] = [
    (
        "logs/owner/",
        "журналы процессов владельца: хост, панель, захват экрана, ввод",
    ),
    (
        "logs/network/",
        "журнал сетевой службы: подключения, сеансы, статистика кадров",
    ),
    (
        "logs/system/",
        "журналы службы консоли и захвата экрана входа (учётная запись SYSTEM)",
    ),
    ("profile-service/", "настройки установленного хоста"),
    (
        "profile-owner/",
        "настройки хоста, запущенного без установки",
    ),
    (
        "host/",
        "ответы работающего хоста: состояние (/state) и паспорт (/hardware)",
    ),
    (
        "local/",
        "паспорт и возможности компьютера, прочитанные этой командой",
    ),
    (
        "state/",
        "журналы экранов и звука: что трансляция изменила и ещё не вернула",
    ),
    ("setup/", "квитанции установщика"),
    (
        "events/",
        "события Windows за 48 часов: драйвер дисплея, питание, сбои Rustyshine",
    ),
];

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

/// The text of `MANIFEST.txt`, with the line ends Notepad expects.
pub(super) fn text(facts: &Facts, clock: &Clock, items: &[Item], notes: &[String]) -> String {
    let mut lines = vec![
        "Диагностика Rustyshine (Rustyshine diagnostics)".to_owned(),
        "===============================================".to_owned(),
        String::new(),
        format!("Версия:      {}", facts.version),
        format!("Программа:   {}", facts.executable),
        format!("Собрано:     {}", clock.collected()),
        "             Время в журналах и в списке файлов — UTC.".to_owned(),
        format!("Компьютер:   {}", facts.computer),
    ];
    if let Some(system) = &facts.system {
        lines.push(format!("Система:     {system}"));
    }
    lines.push(format!("Установка:   {}", facts.installation));
    lines.push(format!("Права:       {}", facts.rights));
    for (index, service) in facts.services.iter().enumerate() {
        let label = if index == 0 { "Службы:" } else { "" };
        lines.push(format!("{label:<12} {service}"));
    }
    lines.push(format!("Хост:        {}", facts.host));
    if !notes.is_empty() {
        lines.extend([
            "".to_owned(),
            "Замечания".to_owned(),
            "---------".to_owned(),
        ]);
        lines.extend(notes.iter().map(|note| format!("- {note}")));
    }
    lines.extend([
        "".to_owned(),
        "Что в архиве".to_owned(),
        "------------".to_owned(),
    ]);
    for (folder, holds) in FOLDERS {
        let count = items
            .iter()
            .filter(|item| item.name.starts_with(folder))
            .count();
        if count > 0 {
            lines.push(format!("{folder:<17}{holds} (файлов: {count})"));
        }
    }
    lines.extend(["".to_owned(), "Файлы".to_owned(), "-----".to_owned()]);
    for item in items {
        lines.push(format!(
            "{:>12}  {}  {}",
            grouped(item.data.len()),
            item.modified.map_or_else(|| "-".repeat(20), utc),
            item.name
        ));
    }
    lines.extend(
        [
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
        ]
        .map(str::to_owned),
    );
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
        assert!(clock.collected().ends_with("Z UTC"));
    }

    #[test]
    fn the_manifest_lists_the_files_and_what_is_left_out() {
        let items = [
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
        ];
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
        let text = text(&facts, &Clock::now(), &items, &notes);
        assert!(text.contains("\r\n") && !text.replace("\r\n", "").contains('\n'));
        for line in [
            "Версия:      1.3.0+abcdef0",
            "Компьютер:   TESTER-PC",
            "Система:     Windows 11 24H2, сборка 26100.2314",
            "Службы:      RustyshineConsole — работает (PID 1200)",
            "             RustyshineNetwork — остановлена",
            "Хост:        не отвечает",
            "- logs/system: Отказано в доступе.",
            "logs/owner/      журналы процессов владельца: хост, панель, захват экрана, ввод (файлов: 1)",
            "   1 234 567  2026-12-05T10:18:50Z  logs/owner/host-1.log",
            "           2  --------------------  local/hardware.json",
            "Ключа хоста (host-key.pem), списка сопряжённых устройств (trust.toml), пароля",
        ] {
            assert!(
                text.split("\r\n").any(|have| have == line),
                "no line {line:?} in\n{text}"
            );
        }
        // A folder with no files is not described.
        assert!(!text.contains("events/"));
        // Without notes the section is left out.
        let quiet = super::text(&facts, &Clock::now(), &items, &[]);
        assert!(!quiet.contains("Замечания"));
    }
}
