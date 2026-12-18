"""scripts/check-log-language.py finds Cyrillic in log messages and error texts, and in any
string literal outside the interface files."""
import importlib.util
import pathlib
import unittest

SCRIPT = pathlib.Path(__file__).resolve().parents[1] / "check-log-language.py"
spec = importlib.util.spec_from_file_location("check_log_language", SCRIPT)
check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check)


INTERFACE_FILE = "src/host/status.rs"


def found(source, path="lib.rs"):
    return [line.split(": ", 1)[1] for line in check.problems(path, source)]


class LogLanguageTest(unittest.TestCase):
    def test_log_macros_and_errors_are_checked(self):
        source = """
fn run() -> Result<()> {
    tracing::warn!("Экран {id}: {error:#}");
    info!(target: "x", "Готово");
    anyhow::bail!("Нет службы {name}");
    let file = open().context("Чтение журнала")?;
    ensure!(ok, "Ключ неверный");
    report(Level::WARN, &format!("Сеанс прерван: {msg}"));
    Err(io::Error::other("Нет ответа"))
}
"""
        self.assertEqual(
            found(source),
            ["Экран {id}: {error:#}", "Готово", "Нет службы {name}", "Чтение журнала",
             "Ключ неверный", "Сеанс прерван: {msg}", "Нет ответа"],
        )

    def test_interface_strings_comments_and_tests_are_not_checked(self):
        source = """
// Комментарий: warn!("не код")
/// Документация с bail!("тоже не код")
const TITLE: &str = "Установка Rustyshine";
fn label() -> String { format!("Экран {} · {} Гц", 1, 2) }
fn english() { tracing::info!("Capture resumed: {}", 'ы'); }
fn lifetime<'a>(x: &'a str) -> &'a str { warn!("ok {x}"); x }
#[cfg(test)]
mod tests {
    #[test]
    fn a() { bail!("Тестовая ошибка"); }
}
"""
        self.assertIn(INTERFACE_FILE, check.INTERFACE)
        self.assertEqual(found(source, INTERFACE_FILE), [])

    def test_cyrillic_outside_the_interface_files_is_checked(self):
        # A message kept in a variable escapes the call check.
        source = """
const MESSAGE: &str = "Windows отклонила ввод";
fn blocked() { report(Level::WARN, MESSAGE); }
#[cfg(test)]
mod tests {
    const SAMPLE: &str = "тест";
}
"""
        self.assertEqual(found(source), ["Windows отклонила ввод"])
        # The same text is allowed in an interface file, which then counts as using it.
        used = set()
        self.assertEqual(list(check.problems(INTERFACE_FILE, source, used)), [])
        self.assertEqual(used, {INTERFACE_FILE})

    def test_a_panel_text_needs_its_wording_in_the_catalog(self):
        # The panel finds a host text by its Russian wording; one it does not know it shows
        # as it came, in Russian, whatever the page's language.
        source = 'fn f() -> String { format!("Экран {} готов", 1) }\nconst NEW: &str = "Новый текст";'
        wordings = ["Экран {display} готов к трансляции"]
        lines = [line.split(": ", 1)[1] for line in check.problems(INTERFACE_FILE, source, None, wordings)]
        self.assertEqual(lines, [f"not in {check.CATALOG}: Новый текст"])
        # Texts Windows shows are not the panel's.
        self.assertEqual(list(check.problems("src/platform/windows/tray.rs", source, None, wordings)), [])

    def test_the_encoder_test_is_code_not_a_test(self):
        files = ["src/platform/encoder_test.rs", "src/platform/windows/capture/encoder_test.rs",
                 "src/platform/windows/display/lease/tests.rs", "protocol/src/media/gamepad_tests.rs"]
        kept = [f for f in files if f in check.NOT_TESTS or not check.TEST_FILE.search(f)]
        self.assertEqual(kept, files[:2])

    def test_raw_and_continued_strings(self):
        source = 'fn f() { bail!(r#"Путь "C:\\\\" недоступен"#); warn!("first \\\n    вторая"); }'
        self.assertEqual(len(found(source)), 2)


if __name__ == "__main__":
    unittest.main()
