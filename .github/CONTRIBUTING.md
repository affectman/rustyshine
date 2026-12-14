# Contributing to Rustyshine

Thank you for helping. Bug reports, fixes, documentation and translations are all welcome.

## Before you start

- **Bugs.** Open an issue with the bug report form. On Windows attach the diagnostics archive from the tray (**Collect diagnostics…**); it holds the version, GPU, drivers, settings and logs, without keys.
- **Larger changes.** Open an issue or a discussion first, so we can agree on the approach before you write the code.
- **Security problems** go through private reporting, not issues: see [SECURITY.md](SECURITY.md).

## Language

Everything that goes into the repository history is written in **English**:

- commit messages, pull request titles and descriptions;
- branch names, tags, release titles and release notes;
- code identifiers, comments and developer documentation;
- log messages and error texts: `tracing` messages and the texts of errors (`bail!`, `anyhow!`, `ensure!`, `.context(…)` and the like). One language in the log keeps issue reports readable; `scripts/check-log-language.py` checks it, and CI runs it on every push. A message kept in a variable would slip past that check, so outside tests a Cyrillic string literal is allowed only in the files the script lists in `INTERFACE`: the ones that build text for people, such as panel answers, the tray, dialogs and the installer. A new file with such text goes on the list in the same change.

Every text of the panel has a stable id, `<area>.<name>` such as `games.edit`, and the code passes only ids to `tr()`: a mistyped or missing id fails the build. A new text goes into all six catalogs in `ui/src/shared/i18n/` (`ru`, `en`, `de`, `es`, `ja`, `zh`) under one id, and a test of the host checks that they hold the same ids and `{name}` values. Rewording a text changes its catalogs, not its id. The panel finds a text the host sends by its whole wording (an English error, or a Russian panel text such as a preset's name), so an error the panel shows needs an entry too, with the host's English text in `en.json`.

Turn on the commit hook once per clone. It rejects a commit message with Cyrillic text, and CI runs the same check on every pull request:

```sh
git config core.hooksPath .githooks
```

## Branches and commits

- Name a branch `<type>/<short-name>` in kebab case: `fix/ds4-clock`, `feature/gamepad-led`, `docs/hdr-guide`, `chore/update-deps`.
- Write the commit subject as a short sentence about what changes and why, up to about 72 characters: `Tray menu follows the Windows interface language`. Use the body for the reason and for anything a reviewer would otherwise have to rediscover.
- Keep a pull request to one topic. Rebase on `main` rather than merging `main` into your branch.
- Work on a branch in a worktree next to the clone: `pwsh -File scripts/worktree.ps1 add <name> -Branch <type>/<name>`, and remove it with `scripts/worktree.ps1 remove <name>`. Don't link `node_modules` or other folders into a worktree with a junction: `git worktree remove` on Windows deletes what a junction points to. The script unlinks them before removing the worktree.

## Building and checking

What to install and how to build for each system is on the site: [Building from source](https://affectman.github.io/rustyshine/en/dev/build/). Before opening a pull request run the checks and list the result in the pull request:

```powershell
pwsh -File scripts/check.ps1
```

It runs formatting, Clippy with warnings as errors, the Rust, Python and panel tests, and the documentation site check. CI runs the same steps on Windows, macOS and Linux. Changes to video, input or the drivers also need a check on real hardware: say in the pull request what you tested and on which GPU.

The drivers need the WDK and a signing certificate; see [Drivers](https://affectman.github.io/rustyshine/en/dev/drivers/). Pull requests can change driver code, but signed driver packages are built only by the maintainer.

## Documentation and translations

The documentation site lives in `website/`. English is the source; Russian, Chinese, Japanese, Spanish and German are translations. When you change behavior, update the English page, and the Russian one if you can. The Chinese, Japanese, Spanish and German pages were translated with AI, and corrections from native speakers are especially welcome. How the site works: [Docs and translations](https://affectman.github.io/rustyshine/en/dev/docs/).

## License

Rustyshine is licensed under the [GNU General Public License v3.0 only](../LICENSE). By submitting a contribution you agree that it is licensed under the same terms. Code copied from another project must have a compatible license and keep its notice; mention it in the pull request and in [THIRD-PARTY.md](../docs/THIRD-PARTY.md).

## Code of conduct

Everyone taking part follows the [Code of Conduct](CODE_OF_CONDUCT.md).
