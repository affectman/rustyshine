"""Fail when a log message or an error text in the Rust sources contains Cyrillic.

Log messages and error texts are written in English (.github/CONTRIBUTING.md): one language in
the log keeps issue reports readable for everyone. The check covers what reaches the log:
`tracing` macros, `bail!`, `anyhow!`, `ensure!`, panics, `.context(…)`,
`.with_context(…)`, `.expect(…)`, `io::Error::other(…)` and the log helpers
(`report`, `event`, the setup's `log`, `last_error`, `.fail`). Test code is not checked,
and neither are interface strings built elsewhere (the panel, the tray, dialogs).

    python scripts/check-log-language.py [path ...]
"""
import re
import subprocess
import sys

# Cyrillic, Cyrillic Supplement, Extended-A, -B and -C.
CYRILLIC = re.compile("[Ѐ-ԯᲀ-᲏ⷠ-ⷿꙀ-ꚟ]")
ROOTS = ["src", "protocol/src", "drivers"]
TEST_FILE = re.compile(r"(^|/)(tests?|[^/]*_tests?)(\.rs$|/)")
CALL = re.compile(
    r"(?<![\w:])(?:\w+::)*(?:trace|debug|info|warn|error|bail|anyhow|ensure|panic|unreachable|todo|unimplemented)!\s*[(\[{]"
    r"|\.(?:context|with_context|expect)\s*\("
    # Log helpers: the service and broker logs, the setup progress, error builders.
    r"|(?<![\w.:])(?:report|event|log|last_error)\s*\("
    r"|\.fail\s*\("
    r"|\bError::other\s*\("
)
CLOSE = {"(": ")", "[": "]", "{": "}"}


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


def problems(path, text):
    masked, strings = mask(text)
    skip = test_blocks(masked)
    for call in CALL.finditer(masked):
        if any(start <= call.start() < end for start, end in skip):
            continue
        open_at = call.end() - 1
        end = closing(masked, open_at)
        for start, stop in strings:
            if open_at < start < end and CYRILLIC.search(text[start:stop]):
                line = text.count("\n", 0, start) + 1
                literal = text[start:stop].replace("\n", " ")
                yield f"{path}:{line}: {literal[:100]}"


def tracked(paths):
    files = subprocess.check_output(["git", "ls-files", "--", *paths], encoding="utf-8").splitlines()
    return [f for f in files if f.endswith(".rs") and not TEST_FILE.search(f)]


def main():
    found = []
    for path in tracked(sys.argv[1:] or ROOTS):
        with open(path, encoding="utf-8") as file:
            found += problems(path, file.read())
    if found:
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")
        print("Log messages and error texts are written in English. These contain Cyrillic:")
        for problem in found:
            print(f"  {problem}")
        print(f"{len(found)} found.")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
