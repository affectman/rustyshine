"""Fail when commit messages or a pull request title contain Cyrillic.

Commits, pull requests, tags and releases of this repository are written in English
(.github/CONTRIBUTING.md). CI runs this on every pull request; .githooks/commit-msg does the
same check locally before a commit is made.

    python scripts/check-commit-language.py --range <base>..<head> [--text <title>]
    python scripts/check-commit-language.py --message-file .git/COMMIT_EDITMSG
"""
import argparse
import re
import subprocess
import sys

# Cyrillic, Cyrillic Supplement, Extended-A, -B and -C.
CYRILLIC = re.compile("[Ѐ-ԯᲀ-᲏ⷠ-ⷿꙀ-ꚟ]")


def offending_lines(text):
    """Lines with Cyrillic, ignoring git's comment lines."""
    return [line for line in text.splitlines() if not line.startswith("#") and CYRILLIC.search(line)]


def commits(commit_range):
    output = subprocess.check_output(
        ["git", "log", "--no-merges", "--format=%H%x00%B%x1e", commit_range],
        encoding="utf-8",
    )
    for record in output.split("\x1e"):
        record = record.strip("\n")
        if record:
            sha, _, message = record.partition("\x00")
            yield sha, message


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--range", help="commits to check, as base..head")
    parser.add_argument("--text", action="append", default=[], help="another text to check, such as a pull request title")
    parser.add_argument("--message-file", help="a commit message file, as git passes it to commit-msg")
    args = parser.parse_args()
    if not (args.range or args.text or args.message_file):
        parser.error("give --range, --text or --message-file")

    problems = []
    if args.message_file:
        with open(args.message_file, encoding="utf-8", errors="replace") as file:
            problems += [f"commit message: {line}" for line in offending_lines(file.read())]
    if args.range:
        for sha, message in commits(args.range):
            problems += [f"commit {sha[:12]}: {line}" for line in offending_lines(message)]
    for text in args.text:
        problems += [f"title: {line}" for line in offending_lines(text)]

    if problems:
        sys.stderr.reconfigure(encoding="utf-8", errors="replace")
        print("Commit messages and pull request titles in this repository are written in English.", file=sys.stderr)
        print("These lines contain Cyrillic:", file=sys.stderr)
        for problem in problems:
            print(f"  {problem}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
