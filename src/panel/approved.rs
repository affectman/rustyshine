use crate::settings::{Game, save_json};
use anyhow::{Context, Result, ensure};
use rustyshine_protocol::config::ApplicationConfig;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs::File,
    path::{Path, PathBuf},
};

/// Use fresh stores: the legacy list could have been populated by reading /state.
pub(crate) fn path(dir: &Path, service: bool) -> PathBuf {
    dir.join(if service {
        "service-game-consents.json"
    } else {
        "game-consents.json"
    })
}

fn id(game: &Game) -> i32 {
    ApplicationConfig {
        title: game.name.clone(),
    }
    .id()
}

pub(crate) fn fingerprint(game: &Game) -> Result<String> {
    let bytes = serde_json::to_vec(game)?;
    Ok(hex::encode(ring::digest::digest(
        &ring::digest::SHA256,
        &bytes,
    )))
}

fn load(path: &Path) -> Result<Vec<Game>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

// A separate lock file keeps the lock stable across atomic replacement of the JSON file.
fn lock_file(path: &Path) -> Result<File> {
    Ok(File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path.with_extension("lock"))?)
}

pub(crate) fn launch<T>(
    path: &Path,
    app: i32,
    expected: &str,
    run: impl FnOnce(&Game) -> Result<T>,
) -> Result<T> {
    let lock = lock_file(path)?;
    lock.try_lock_shared()
        .context("Каталог обновляется. Повторите запуск")?;
    let games = load(path)?;
    let game = games
        .iter()
        .find(|g| id(g) == app)
        .context("Подтвердите запуск игры в локальной панели Rustyshine")?;
    ensure!(
        fingerprint(game)? == expected,
        "Команда запуска изменилась. Подтвердите игру в локальной панели"
    );
    run(game)
}

pub(super) fn annotate(path: &Path, state: &mut Value) -> Result<()> {
    let games: Vec<Game> = serde_json::from_value(state["settings"]["games"].clone())?;
    let approvals = load(path)?
        .iter()
        .map(fingerprint)
        .collect::<Result<HashSet<_>>>()?;
    let mut approved = Vec::new();
    for game in &games {
        approved.push(approvals.contains(&fingerprint(game)?));
    }
    state["game_approvals"] = json!(approved);
    Ok(())
}

pub(super) fn change(
    store: &Path,
    path: &str,
    body: Value,
    api: &impl Fn(&str, Option<Value>) -> Result<Value>,
) -> Result<Value> {
    let lock = lock_file(store)?;
    lock.lock()?;
    let mut games = load(store)?;
    if path == "/games/approve" {
        let game: Game = serde_json::from_value(body["game"].clone())?;
        game.validate_changes(None)?;
        // The service only verifies that the catalog still matches the local owner's request.
        // Never take the command to authorize from its reply.
        let result = api(path, Some(body))?;
        let app = id(&game);
        games.retain(|saved| id(saved) != app);
        games.push(game);
        save_json(store, &games).context("Не удалось сохранить подтверждение игры")?;
        return Ok(result);
    }

    let previous = games.len();
    match path {
        "/games/save" | "/games/remove" => {
            let game: Game = serde_json::from_value(body["game"].clone())?;
            let original = if path == "/games/save" {
                serde_json::from_value(body["original"].clone())?
            } else {
                Some(game)
            };
            games.retain(|approved| Some(approved) != original.as_ref());
        }
        "/settings" => {
            let submitted: Vec<Game> = serde_json::from_value(body["games"].clone())?;
            let keep = submitted
                .iter()
                .map(fingerprint)
                .collect::<Result<HashSet<_>>>()?;
            let mut remaining = Vec::new();
            for game in games {
                if keep.contains(&fingerprint(&game)?) {
                    remaining.push(game);
                }
            }
            games = remaining;
        }
        _ => anyhow::bail!("Unknown catalog change"),
    }
    if previous != games.len() {
        save_json(store, &games).context("Не удалось отозвать подтверждение игры")?;
    }
    // Revoke the exact old command before the catalog write. A lost reply cannot
    // preserve consent for that command, and a stale edit cannot revoke a newer one.
    api(path, Some(body))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn game(dir: &Path) -> Result<Game> {
        let executable = dir.join("Example.exe");
        std::fs::write(&executable, [])?;
        Ok(Game {
            name: "Example".into(),
            executable,
            args: vec!["--window".into()],
            working_directory: Some(dir.into()),
        })
    }

    #[test]
    fn approval_requires_the_exact_local_command_and_is_revoked_before_catalog_changes()
    -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = path(dir.path(), true);
        let game = game(dir.path())?;
        let body = json!({"game": game});
        let response = |_: &str, _: Option<Value>| Ok(json!({"game": "ignored reply"}));
        let mut state = json!({"settings":{"games":[game]}});
        save_json(&dir.path().join("approved-games.json"), &vec![&game])?;
        annotate(&store, &mut state)?;
        assert_eq!(state["game_approvals"], json!([false]));
        assert!(!store.exists());
        change(&store, "/games/save", body.clone(), &response)?;
        let app = id(&game);
        let command = fingerprint(&game)?;
        assert!(launch(&store, app, &command, |_| Ok(())).is_err());
        change(&store, "/games/approve", body.clone(), &response)?;
        launch(&store, app, &command, |approved| {
            assert_eq!(approved, &game);
            assert!(lock_file(&store)?.try_lock().is_err());
            Ok(())
        })?;
        assert!(launch(&path(dir.path(), false), app, &command, |_| Ok(())).is_err());
        for different in [
            Game {
                name: "Other".into(),
                ..game.clone()
            },
            Game {
                executable: r"D:\Games\Example.exe".into(),
                ..game.clone()
            },
            Game {
                args: vec![],
                ..game.clone()
            },
            Game {
                working_directory: None,
                ..game.clone()
            },
        ] {
            assert!(launch(&store, app, &fingerprint(&different)?, |_| Ok(())).is_err());
            let mut state = json!({"settings":{"games":[different]}});
            annotate(&store, &mut state)?;
            assert_eq!(state["game_approvals"], json!([false]));
        }
        let failed = |_: &str, _: Option<Value>| anyhow::bail!("catalog response lost");
        assert!(change(&store, "/games/remove", body.clone(), &failed).is_err());
        assert!(launch(&store, app, &command, |_| Ok(())).is_err());
        assert!(change(&store, "/games/approve", body.clone(), &failed).is_err());
        assert!(launch(&store, app, &command, |_| Ok(())).is_err());
        change(&store, "/games/approve", body.clone(), &response)?;
        change(
            &store,
            "/settings",
            json!({"display":"","games":[]}),
            &response,
        )?;
        assert!(launch(&store, app, &command, |_| Ok(())).is_err());
        Ok(())
    }

    #[test]
    fn rejected_stale_actions_preserve_the_approved_current_game() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = path(dir.path(), true);
        let old = game(dir.path())?;
        let current = Game {
            args: vec!["--fullscreen".into()],
            ..old.clone()
        };
        let committed = |_: &str, _: Option<Value>| Ok(Value::Null);
        let rejected = |_: &str, _: Option<Value>| anyhow::bail!("catalog record changed");
        change(
            &store,
            "/games/approve",
            json!({"game": current}),
            &committed,
        )?;
        let expected = fingerprint(&current)?;
        for (action, body) in [
            ("/games/remove", json!({"game": old})),
            ("/games/save", json!({"original": old, "game": current})),
            ("/games/save", json!({"game": old})),
            ("/games/approve", json!({"game": old})),
        ] {
            assert!(change(&store, action, body, &rejected).is_err());
            assert_eq!(
                launch(&store, id(&current), &expected, |game| Ok(game.clone()))?,
                current
            );
        }
        let edited = Game {
            args: vec!["--window".into(), "--safe-mode".into()],
            ..current.clone()
        };
        change(
            &store,
            "/games/save",
            json!({"original": current, "game": edited}),
            &|_, _| {
                assert!(load(&store)?.is_empty());
                Ok(Value::Null)
            },
        )?;
        Ok(())
    }

    #[test]
    fn an_unwritable_consent_store_cannot_commit_a_catalog_mutation() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = path(dir.path(), true);
        let game = game(dir.path())?;
        let body = json!({"game":game});
        let called = Cell::new(false);
        let api = |_: &str, _: Option<Value>| {
            called.set(true);
            Ok(Value::Null)
        };
        change(&store, "/games/approve", body.clone(), &api)?;
        called.set(false);
        // The Windows fixture prevents atomic replacement without modifying any real permissions.
        use std::os::windows::fs::OpenOptionsExt;
        let held = File::options().read(true).share_mode(1).open(&store)?;
        assert!(change(&store, "/games/remove", body.clone(), &api).is_err());
        assert!(!called.get());
        drop(held);
        change(&store, "/games/remove", body, &api)?;
        assert!(called.get());
        Ok(())
    }
}
