"""Fail when a log message or an error text in the Rust sources contains Cyrillic.

Log messages and error texts are written in English (.github/CONTRIBUTING.md): one language in
the log keeps issue reports readable for everyone. The check covers what reaches the log:
`tracing` macros, `bail!`, `anyhow!`, `ensure!`, panics, `.context(…)`,
`.with_context(…)`, `.expect(…)`, `io::Error::other(…)` and the log helpers
(`report`, `event`, the setup's `log`, `last_error`, `.fail`). Test code is not checked.

A message kept in a variable escapes that check, so a Cyrillic string literal outside tests
is allowed only in the files of `INTERFACE`, which build text for people: the panel, the
tray, dialogs, the installer, the diagnostics archive. Like `#[expect]`, the list is a
ratchet: a file whose last Cyrillic literal is gone has to leave it.

    python scripts/check-log-language.py [path ...]
"""
import json
import re
import subprocess
import sys

# Cyrillic, Cyrillic Supplement, Extended-A, -B and -C.
CYRILLIC = re.compile("[Ѐ-ԯᲀ-᲏ⷠ-ⷿꙀ-ꚟ]")
ROOTS = ["src", "protocol/src", "drivers"]
TEST_FILE = re.compile(r"(^|/)(tests?|[^/]*_tests?)(\.rs$|/)")
# Named like tests, but the host's encoder test: code that runs in every build.
NOT_TESTS = {"src/platform/encoder_test.rs", "src/platform/windows/capture/encoder_test.rs"}
CALL = re.compile(
    r"(?<![\w:])(?:\w+::)*(?:trace|debug|info|warn|error|bail|anyhow|ensure|panic|unreachable|todo|unimplemented)!\s*[(\[{]"
    r"|\.(?:context|with_context|expect)\s*\("
    # Log helpers: the service and broker logs, the setup progress, error builders.
    r"|(?<![\w.:])(?:report|event|log|last_error)\s*\("
    r"|\.fail\s*\("
    r"|\bError::other\s*\("
)
CLOSE = {"(": ")", "[": "]", "{": "}"}
CATALOG = "ui/src/shared/i18n/ru.json"
SLOT = re.compile(r"\{[^{}]*\}")
# The only files whose string literals may hold Cyrillic outside tests.
# Texts the panel shows. It finds them in its catalogs by their Russian wording, so each one has
# to be in `CATALOG`; a text with values, piece by piece.
PANEL = {
    # Answers and errors the panel shows as they are.
    "src/host/network.rs",
    "src/host/settings.rs",
    "src/host/status.rs",
    "src/host/tuning.rs",
    "src/panel/api/host.rs",
    "src/panel/api/profiles.rs",
    "src/panel/api/settings.rs",
    "src/panel/api/validation.rs",
    "src/panel/http.rs",
    "src/platform/encoder_test.rs",
    # What the host can do, and the names of its screens and devices.
    "src/platform/linux/mod.rs",
    "src/platform/macos/mod.rs",
    "src/platform/windows/capture/video/inventory.rs",
    "src/platform/windows/capture/video/outputs.rs",
    "src/platform/windows/mod.rs",
    "src/platform/windows/service/stream.rs",
}
INTERFACE = PANEL | {
    # The names Windows gives the virtual microphone, in the language of Windows.
    "src/platform/windows/sound/cable.rs",
    # Windows itself shows these: the tray, dialogs, the installer, power and restart reasons.
    "src/platform/windows/extensions/binary_clipboard/consent.rs",
    "src/platform/windows/extensions/binary_clipboard/dialog.rs",
    "src/platform/windows/power.rs",
    "src/platform/windows/service/native/power.rs",
    "src/platform/windows/service/panel.rs",
    "src/platform/windows/setup/install.rs",
    "src/platform/windows/setup/mod.rs",
    "src/platform/windows/setup/receipt.rs",
    "src/platform/windows/setup/startup.rs",
    "src/platform/windows/setup/ui.rs",
    "src/platform/windows/setup/uninstall.rs",
    "src/platform/windows/tray.rs",
    "src/platform/windows/tray/notices.rs",
    # The notes of the diagnostics archive, for the owner who reads it.
    "src/platform/windows/diagnostics/manifest.rs",
    "src/platform/windows/diagnostics/mod.rs",
    "src/platform/windows/diagnostics/sources.rs",
}


def mask(text):
    """The text with comments and the contents of string and char literals blanked.

    Offsets and line breaks stay where they were. Returns the masked text and the spans
    of the string literals as (start, end) offsets into `text`.
    """
    out = list(text)
    strings = []
    i, n = 0, len(text)

    def blank(start, end):
        for k in range(start, end):
            if out[k] != "\n":
                out[k] = " "

    while i < n:
        c = text[i]
        if text.startswith("//", i):
            end = text.find("\n", i)
            end = n if end < 0 else end
            blank(i, end)
            i = end
        elif text.startswith("/*", i):
            depth, j = 1, i + 2
            while j < n and depth:
                if text.startswith("/*", j):
                    depth, j = depth + 1, j + 2
                elif text.startswith("*/", j):
                    depth, j = depth - 1, j + 2
                else:
                    j += 1
            blank(i, j)
            i = j
        elif (raw := re.match(r'b?r(#*)"', text[i : i + 260])) and (i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")):
            close = '"' + raw.group(1)
            start = i + raw.end()
            end = text.find(close, start)
            end = n if end < 0 else end
            strings.append((start, end))
            blank(start, end)
            i = end + len(close)
        elif c == '"' or (c == "b" and text.startswith('b"', i) and (i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_"))):
            start = i + (2 if c == "b" else 1)
            j = start
            while j < n and text[j] != '"':
                j += 2 if text[j] == "\\" else 1
            strings.append((start, j))
            blank(start, j)
            i = j + 1
        elif c == "'":
            # A char literal, or a lifetime / label.
            if i + 1 < n and text[i + 1] == "\\":
                j = text.find("'", i + 2)
                blank(i + 1, j)
                i = j + 1
            elif i + 2 < n and text[i + 2] == "'":
                blank(i + 1, i + 2)
                i += 3
            else:
                i += 1
        else:
            i += 1
    return "".join(out), strings


def test_blocks(masked):
    """Spans of `#[cfg(test)]` items (modules and functions) in the masked text."""
    spans = []
    for found in re.finditer(r"#\[cfg\(test\)\]", masked):
        brace = masked.find("{", found.end())
        semicolon = masked.find(";", found.end())
        if brace < 0 or (0 <= semicolon < brace):
            continue
        depth, j = 0, brace
        while j < len(masked):
            if masked[j] == "{":
                depth += 1
            elif masked[j] == "}":
                depth -= 1
                if depth == 0:
                    break
            j += 1
        spans.append((found.start(), j))
    return spans


def closing(masked, open_at):
    opener = masked[open_at]
    depth, j = 0, open_at
    while j < len(masked):
        if masked[j] == opener:
            depth += 1
        elif masked[j] == CLOSE[opener]:
            depth -= 1
            if depth == 0:
                return j
        j += 1
    return len(masked)


def untranslated(literal, wordings):
    """Whether a panel text, or a piece of it between its `{}` values, is missing from the catalog."""
    pieces = (piece.strip(" :.,«»") for piece in SLOT.split(literal.replace("\\n", " ")))
    return any(CYRILLIC.search(piece) and not any(piece in w for w in wordings) for piece in pieces)


def problems(path, text, interface=None, wordings=None):
    """Cyrillic literals that reach the log, that sit outside the interface files, or that
    the panel shows and its catalog does not know.

    Adds `path` to the `interface` set, when given, if the file is allowed and holds
    such a literal.
    """
    masked, strings = mask(text)
    skip = test_blocks(masked)
    cyrillic = [
        (start, stop)
        for start, stop in strings
        if CYRILLIC.search(text[start:stop]) and not any(a <= start < b for a, b in skip)
    ]
    found = set()
    for call in CALL.finditer(masked):
        if any(start <= call.start() < end for start, end in skip):
            continue
        open_at = call.end() - 1
        end = closing(masked, open_at)
        found.update(start for start, _ in cyrillic if open_at < start < end)
    if path in INTERFACE:
        if cyrillic and interface is not None:
            interface.add(path)
    else:
        found.update(start for start, _ in cyrillic)
    for start, stop in cyrillic:
        if start in found:
            line = text.count("\n", 0, start) + 1
            literal = text[start:stop].replace("\n", " ")
            yield f"{path}:{line}: {literal[:100]}"
        elif path in PANEL and wordings is not None and untranslated(text[start:stop], wordings):
            line = text.count("\n", 0, start) + 1
            literal = text[start:stop].replace("\n", " ")
            yield f"{path}:{line}: not in {CATALOG}: {literal[:100]}"


def tracked(paths):
    files = subprocess.check_output(["git", "ls-files", "--", *paths], encoding="utf-8").splitlines()
    return [f for f in files if f.endswith(".rs") and (f in NOT_TESTS or not TEST_FILE.search(f))]


def main():
    found, interface = [], set()
    with open(CATALOG, encoding="utf-8") as file:
        wordings = list(json.load(file).values())
    for path in tracked(sys.argv[1:] or ROOTS):
        with open(path, encoding="utf-8") as file:
            found += problems(path, file.read(), interface, wordings)
    # The ratchet needs the whole tree: a narrower run cannot tell a stale entry.
    stale = [] if sys.argv[1:] else sorted(INTERFACE - interface)
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    if found:
        print(
            "Log messages and error texts are written in English, and Cyrillic text for people"
            " lives only in the INTERFACE files of this script; a text the panel shows has its"
            " wording in the panel's Russian catalog. These contain Cyrillic:"
        )
        for problem in found:
            print(f"  {problem}")
        print(f"{len(found)} found.")
    if stale:
        print("INTERFACE lists files without a Cyrillic literal outside tests. Remove them:")
        for path in stale:
            print(f"  {path}")
    return 1 if found or stale else 0


if __name__ == "__main__":
    sys.exit(main())
