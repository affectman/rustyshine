//! Games installed on this computer, found in the libraries of Steam, the Epic Games
//! Launcher, Battle.net, GOG and Ubisoft Connect, so that the catalog is filled with a
//! click instead of paths typed by hand.
//! A game of Steam starts through Steam (`steam.exe -applaunch <id>`), which keeps its
//! updates, its overlay and its DRM; its cover comes from Steam's own cache.
//!
//! The apps an owner set up in Sunshine or Apollo are found the same way, from their
//! `apps.json`, so a host that moves to Rustyshine keeps its list and its covers.
use super::{commands, settings::Game};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::path::{Component, Path, PathBuf};

/// Where the launchers keep what they installed. Each is None when not installed.
#[derive(Clone, Debug, Default)]
pub(crate) struct Sources {
    /// The Steam folder: `steam.exe`, `steamapps`, `appcache`.
    pub steam: Option<PathBuf>,
    /// The folder of the Epic Games Launcher's `*.item` manifests.
    pub epic: Option<PathBuf>,
    /// What Battle.net put into Windows' list of installed programs.
    pub battle_net: Vec<Installed>,
    /// The games of GOG, installed by GOG Galaxy or by an installer of its own: the number
    /// GOG gives a game and its folder.
    pub gog: Vec<(String, PathBuf)>,
    pub ubisoft: Option<Ubisoft>,
    /// The installation folders of Sunshine and Apollo ("sunshine", "apollo") that hold a
    /// `config/apps.json`.
    pub gamestream: Vec<(&'static str, PathBuf)>,
}

/// Ubisoft Connect: its program and what it installed, the number and the folder of each.
#[derive(Clone, Debug)]
pub(crate) struct Ubisoft {
    pub executable: PathBuf,
    pub games: Vec<(String, PathBuf)>,
}

/// An entry of Windows' list of installed programs.
#[derive(Clone, Debug)]
pub(crate) struct Installed {
    pub name: String,
    pub folder: PathBuf,
    pub executable: PathBuf,
}

/// A game found in a library, as the catalog would hold it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct Found {
    #[serde(flatten)]
    pub game: Game,
    /// "steam", "epic", "battlenet", "gog", "ubisoft", "sunshine" or "apollo".
    pub store: &'static str,
    /// The launcher has a cover for it.
    pub cover: bool,
}

/// Steam's own tools and runtimes, which its libraries list next to the games.
const STEAM_TOOLS: [&str; 4] = [
    "228980",  // Steamworks Common Redistributables
    "1070560", // Steam Linux Runtime
    "1391110", // Steam Linux Runtime - Soldier
    "1628350", // Steam Linux Runtime - Sniper
];

/// Every game the sources know, sorted by name.
pub(crate) fn discover(sources: &Sources) -> Vec<Found> {
    let mut found = Vec::new();
    if let Some(steam) = &sources.steam {
        found.extend(steam_games(steam));
    }
    if let Some(epic) = &sources.epic {
        found.extend(epic_games(epic));
    }
    found.extend(battle_net_games(&sources.battle_net));
    found.extend(
        sources
            .gog
            .iter()
            .filter_map(|(id, folder)| gog_game(id, folder)),
    );
    found.extend(sources.ubisoft.iter().flat_map(ubisoft_games));
    for (store, folder) in &sources.gamestream {
        found.extend(
            gamestream_apps(store, folder, sources.steam.as_deref())
                .into_iter()
                .map(|(found, _)| found),
        );
    }
    // A stable sort: of two entries with one name, a launcher's comes before the same game
    // set up by hand in Sunshine.
    found.sort_by_key(|game| game.game.name.to_lowercase());
    found.dedup_by(|a, b| a.game.name.eq_ignore_ascii_case(&b.game.name));
    found
}

fn steam_games(steam: &Path) -> Vec<Found> {
    let exe = steam.join("steam.exe");
    let folders = std::fs::read_to_string(steam.join("steamapps").join("libraryfolders.vdf"))
        .map(|vdf| steam_libraries(&vdf))
        .unwrap_or_default();
    let mut libraries = vec![steam.to_path_buf()];
    libraries.extend(folders);
    libraries.dedup();
    let mut found = Vec::new();
    for library in libraries {
        let Ok(entries) = std::fs::read_dir(library.join("steamapps")) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !(name.starts_with("appmanifest_") && name.ends_with(".acf")) {
                continue;
            }
            let Some(app) = std::fs::read_to_string(entry.path())
                .ok()
                .and_then(|acf| steam_app(&acf))
            else {
                continue;
            };
            found.push(Found {
                cover: steam_cover(steam, &app.id).is_some(),
                game: Game {
                    name: app.name,
                    executable: exe.clone(),
                    args: vec!["-applaunch".into(), app.id],
                    ..Default::default()
                },
                store: "steam",
            });
        }
    }
    found
}

/// The library folders of `libraryfolders.vdf`: every `"path"` value.
fn steam_libraries(vdf: &str) -> Vec<PathBuf> {
    vdf.lines()
        .filter_map(|line| match vdf_pair(line)? {
            ("path", value) => Some(PathBuf::from(value)),
            _ => None,
        })
        .collect()
}

struct SteamApp {
    id: String,
    name: String,
}

/// A game of an `appmanifest_<id>.acf`, if it is installed in full and is no tool of Steam.
fn steam_app(acf: &str) -> Option<SteamApp> {
    let (mut id, mut name, mut flags) = (None, None, None);
    for line in acf.lines() {
        match vdf_pair(line) {
            Some(("appid", value)) if id.is_none() => id = Some(value),
            Some(("name", value)) if name.is_none() => name = Some(value),
            Some(("StateFlags", value)) if flags.is_none() => flags = value.parse::<u32>().ok(),
            _ => {}
        }
    }
    let id = id.filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))?;
    // Bit 4: fully installed. A game being downloaded does not start yet.
    let installed = flags.is_some_and(|flags| flags & 4 != 0);
    let name = name.filter(|name| !name.trim().is_empty())?;
    let tool = STEAM_TOOLS.contains(&id.as_str()) || name.trim().starts_with("Proton ");
    (installed && !tool).then(|| SteamApp {
        name: clean_name(&name),
        id,
    })
}

/// `"key"  "value"` of a line of Valve's KeyValues text, with `\\` unescaped.
fn vdf_pair(line: &str) -> Option<(&str, String)> {
    let mut parts = line
        .trim()
        .split('"')
        .filter(|part| !part.trim().is_empty());
    let key = parts.next()?;
    let value = parts.next()?;
    Some((key, value.replace("\\\\", "\\")))
}

/// What the Epic Games Launcher installed: its manifests are JSON, one per game.
fn epic_games(manifests: &Path) -> Vec<Found> {
    let Ok(entries) = std::fs::read_dir(manifests) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|e| e == "item"))
        .filter_map(|entry| epic_game(&std::fs::read_to_string(entry.path()).ok()?))
        .filter(|found| found.game.executable.is_file())
        .collect()
}

fn epic_game(item: &str) -> Option<Found> {
    let item: serde_json::Value = serde_json::from_str(item).ok()?;
    let text = |key: &str| item[key].as_str().map(str::trim).filter(|v| !v.is_empty());
    // Plugins and engines show up as manifests too; a game has an executable to start.
    if item["bIsIncompleteInstall"].as_bool() == Some(true) {
        return None;
    }
    let location = PathBuf::from(text("InstallLocation")?);
    let executable = location.join(text("LaunchExecutable")?);
    let args = text("LaunchCommand")
        .map(|command| command.split_whitespace().map(str::to_owned).collect())
        .unwrap_or_default();
    Some(Found {
        game: Game {
            name: clean_name(text("DisplayName")?),
            executable,
            args,
            working_directory: Some(location),
            ..Default::default()
        },
        store: "epic",
        cover: false,
    })
}

/// The games of Battle.net. An entry stays in Windows' list after its game is gone, and
/// some versions of World of Warcraft get none, so an entry counts while its .exe exists,
/// and the versions are read from the folder they share.
fn battle_net_games(installed: &[Installed]) -> Vec<Found> {
    let listed = installed
        .iter()
        .filter(|entry| entry.executable.is_file())
        .map(|entry| (clean_name(&entry.name), entry.executable.clone()));
    let versions = installed
        .iter()
        .flat_map(|entry| warcraft_versions(&entry.folder));
    let mut found: Vec<Found> = Vec::new();
    for (name, executable) in listed.chain(versions) {
        if found.iter().any(|known| {
            known
                .game
                .executable
                .as_os_str()
                .eq_ignore_ascii_case(&executable)
        }) {
            continue;
        }
        found.push(Found {
            game: Game {
                name,
                executable,
                ..Default::default()
            },
            store: "battlenet",
            cover: false,
        });
    }
    found
}

/// The versions of World of Warcraft in its folder, each in one of its own: `_retail_`,
/// `_classic_era_`. Test realms have an .exe with another name and are left out.
fn warcraft_versions(folder: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let version = name.strip_prefix('_')?.strip_suffix('_')?;
            let executable = ["Wow.exe", "WowClassic.exe"]
                .map(|exe| entry.path().join(exe))
                .into_iter()
                .find(|exe| exe.is_file())?;
            Some((warcraft_name(version), executable))
        })
        .collect()
}

/// "retail" is World of Warcraft itself, "classic_era" World of Warcraft Classic Era.
fn warcraft_name(version: &str) -> String {
    let mut name = "World of Warcraft".to_owned();
    for word in version.split('_').filter(|word| *word != "retail") {
        name.push(' ');
        let mut letters = word.chars();
        name.extend(letters.next().map(|first| first.to_ascii_uppercase()));
        name.push_str(letters.as_str());
    }
    name
}

/// A game of GOG, from the `goggame-<id>.info` its installer leaves in the folder: the
/// program GOG Galaxy's Play button starts. The game needs no launcher. An addition to a
/// game has a file of its own that names nothing to start.
fn gog_game(id: &str, folder: &Path) -> Option<Found> {
    let info = std::fs::read_to_string(folder.join(format!("goggame-{id}.info"))).ok()?;
    let info: serde_json::Value = serde_json::from_str(info.trim_start_matches('\u{feff}')).ok()?;
    let play = info["playTasks"]
        .as_array()?
        .iter()
        .find(|task| task["isPrimary"].as_bool() == Some(true))?;
    let text = |key: &str| play[key].as_str().map(str::trim).filter(|v| !v.is_empty());
    // A path of the file stays inside the game's folder.
    let inside = |path: &str| {
        path.split(['\\', '/'])
            .filter(|part| !part.is_empty() && *part != ".")
            .try_fold(folder.to_owned(), |inside, part| {
                let mut parts = Path::new(part).components();
                matches!(
                    (parts.next(), parts.next()),
                    (Some(Component::Normal(_)), None)
                )
                .then(|| inside.join(part))
            })
    };
    let executable = inside(text("path")?)?;
    let is_exe = executable
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("exe"));
    if play["type"] != "FileTask" || !is_exe || !executable.is_file() {
        return None;
    }
    Some(Found {
        game: Game {
            name: clean_name(info["name"].as_str()?),
            args: text("arguments").map(split_arguments).unwrap_or_default(),
            working_directory: text("workingDir")
                .and_then(inside)
                .filter(|dir| dir.is_dir()),
            executable,
            ..Default::default()
        },
        store: "gog",
        cover: false,
    })
}

/// The games of Ubisoft Connect. It names none of them outside its own cache, so a game has
/// the name of its folder; it starts through Ubisoft Connect, which signs the player in.
fn ubisoft_games(ubisoft: &Ubisoft) -> Vec<Found> {
    ubisoft
        .games
        .iter()
        .filter(|(id, folder)| id.bytes().all(|b| b.is_ascii_digit()) && folder.is_dir())
        .filter_map(|(id, folder)| {
            Some(Found {
                game: Game {
                    name: clean_name(folder.file_name()?.to_str()?),
                    executable: ubisoft.executable.clone(),
                    args: vec![format!("uplay://launch/{id}/0")],
                    ..Default::default()
                },
                store: "ubisoft",
                cover: false,
            })
        })
        .collect()
}

/// The apps of a Sunshine or Apollo installation, with the file of each one's cover. An app
/// counts when its command starts an existing .exe, or is a `steam://` link Steam opens;
/// Desktop, which has no command, and commands of a shell or with variables do not.
fn gamestream_apps(
    store: &'static str,
    folder: &Path,
    steam: Option<&Path>,
) -> Vec<(Found, Option<PathBuf>)> {
    let Some(list) = std::fs::read_to_string(folder.join("config").join("apps.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
    else {
        return Vec::new();
    };
    let assets = folder.join("assets");
    list["apps"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|app| gamestream_app(store, app, &assets, steam))
        .collect()
}

fn gamestream_app(
    store: &'static str,
    app: &serde_json::Value,
    assets: &Path,
    steam: Option<&Path>,
) -> Option<(Found, Option<PathBuf>)> {
    let text = |key: &str| app[key].as_str().map(str::trim).filter(|v| !v.is_empty());
    let name = clean_name(text("name")?);
    // `cmd` runs for the length of the stream, `detached` commands only start something.
    let command = text("cmd").or_else(|| {
        app["detached"]
            .as_array()?
            .iter()
            .find_map(|c| c.as_str().map(str::trim).filter(|c| !c.is_empty()))
    })?;
    let (executable, args) = if is_steam_link(command) {
        (steam?.join("steam.exe"), vec![command.to_owned()])
    } else {
        split_command(command)?
    };
    let is_exe = executable
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("exe"));
    if !is_exe || !executable.is_absolute() || !executable.is_file() {
        return None;
    }
    let working_directory = text("working-dir")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute() && dir.is_dir());
    // Sunshine reads a relative image path in its assets folder.
    let cover = text("image-path")
        .map(PathBuf::from)
        .map(|path| {
            if path.is_absolute() {
                path
            } else {
                assets.join(path)
            }
        })
        .filter(|path| path.is_file());
    let found = Found {
        game: Game {
            name,
            executable,
            args,
            working_directory,
            before: gamestream_commands(app, "do", steam),
            // Sunshine takes back in the reverse order what the first commands did.
            after: {
                let mut commands = gamestream_commands(app, "undo", steam);
                commands.reverse();
                commands
            },
            ..Default::default()
        },
        store,
        cover: cover.is_some(),
    };
    Some((found, cover))
}

fn is_steam_link(command: &str) -> bool {
    command
        .get(..8)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("steam://"))
}

/// The commands of `prep-cmd` that this host can run: `do` before the app, `undo` after it.
/// One that runs as administrator, reads a variable of Sunshine or Apollo or does not start
/// with a program is left out.
fn gamestream_commands(app: &serde_json::Value, side: &str, steam: Option<&Path>) -> Vec<String> {
    app["prep-cmd"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|step| {
            !(step["elevated"].as_bool() == Some(true) || step["elevated"].as_str() == Some("true"))
        })
        .filter_map(|step| step[side].as_str().map(str::trim))
        .filter_map(|command| {
            if is_steam_link(command) {
                let steam = steam?.join("steam.exe");
                return Some(format!("\"{}\" {command}", steam.display()));
            }
            Some(command.to_owned())
        })
        .filter(|command| {
            let upper = command.to_ascii_uppercase();
            !["%SUNSHINE_", "%APOLLO_"].iter().any(|v| upper.contains(v))
                && commands::split(command).is_some()
        })
        .collect()
}

/// The command line of an app as its program and arguments.
fn split_command(command: &str) -> Option<(PathBuf, Vec<String>)> {
    let (program, rest) = commands::file_and_rest(command)?;
    Some((program, split_arguments(rest)))
}

/// Arguments split at spaces outside double quotes, the quotes removed.
fn split_arguments(text: &str) -> Vec<String> {
    let (mut args, mut current, mut quoted, mut started) =
        (Vec::new(), String::new(), false, false);
    for c in text.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            c if c.is_whitespace() && !quoted => {
                if started {
                    args.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            c => {
                current.push(c);
                started = true;
            }
        }
    }
    if started {
        args.push(current);
    }
    args
}

/// A store's name made fit for the catalog: no trademark signs, no control characters.
fn clean_name(name: &str) -> String {
    let name: String = name
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '™' | '®' | '©'))
        .collect();
    name.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The cover Steam keeps for a game: a portrait capsule, in the layout of its current
/// client (`librarycache/<id>/`) or of earlier ones.
fn steam_cover(steam: &Path, id: &str) -> Option<PathBuf> {
    let cache = steam.join("appcache").join("librarycache");
    [
        cache.join(id).join("library_600x900.jpg"),
        cache.join(format!("{id}_library_600x900.jpg")),
    ]
    .into_iter()
    .find(|path| path.is_file())
}

/// The cover of a catalog entry, when it is a game of Steam that has one. Found again
/// from the entry itself: a request never names a file for the host to read.
pub(crate) fn cover_for(game: &Game, sources: &Sources) -> Option<PathBuf> {
    let is_steam = game
        .executable
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("steam.exe"));
    if let (Some(steam), true, [flag, id]) = (&sources.steam, is_steam, game.args.as_slice())
        && flag == "-applaunch"
    {
        return steam_cover(steam, id);
    }
    // An app of Sunshine or Apollo: the cover of the app the entry was made from.
    sources.gamestream.iter().find_map(|(store, folder)| {
        gamestream_apps(store, folder, sources.steam.as_deref())
            .into_iter()
            .find(|(found, _)| {
                found.game.name.eq_ignore_ascii_case(&game.name)
                    && found.game.executable == game.executable
                    && found.game.args == game.args
            })?
            .1
    })
}

/// The largest cover the host serves (see `/appasset`).
const COVER_BYTES: usize = 512 * 1024;

/// Write `source` as the PNG cover clients ask the host for, small enough to be served.
pub(crate) fn write_cover(source: &Path, destination: &Path) -> Result<()> {
    let image = image::ImageReader::open(source)?
        .with_guessed_format()?
        .decode()
        .context("The cover could not be read")?;
    for width in [600u32, 400, 300] {
        let resized = image.thumbnail(width, width * 3 / 2);
        let mut png = Vec::new();
        resized.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)?;
        if png.len() <= COVER_BYTES {
            if let Some(dir) = destination.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let temporary = destination.with_extension("png.part");
            std::fs::write(&temporary, &png)?;
            std::fs::rename(&temporary, destination)?;
            return Ok(());
        }
    }
    ensure!(false, "The cover is too large");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIBRARIES: &str = r#""libraryfolders"
{
	"0"
	{
		"path"		"C:\\Program Files (x86)\\Steam"
		"label"		""
	}
	"1"
	{
		"path"		"D:\\SteamLibrary"
		"apps"
		{
			"1245620"		"52345678901"
		}
	}
}"#;

    fn manifest(id: &str, name: &str, flags: u32) -> String {
        format!(
            "\"AppState\"\n{{\n\t\"appid\"\t\t\"{id}\"\n\t\"Universe\"\t\t\"1\"\n\t\"name\"\t\t\"{name}\"\n\t\"StateFlags\"\t\t\"{flags}\"\n\t\"installdir\"\t\t\"x\"\n}}\n"
        )
    }

    #[test]
    fn steam_libraries_and_manifests_are_read_as_steam_writes_them() {
        assert_eq!(
            steam_libraries(LIBRARIES),
            [
                PathBuf::from(r"C:\Program Files (x86)\Steam"),
                PathBuf::from(r"D:\SteamLibrary")
            ]
        );
        let elden = steam_app(&manifest("1245620", "ELDEN RING™", 4)).unwrap();
        assert_eq!(
            (elden.id.as_str(), elden.name.as_str()),
            ("1245620", "ELDEN RING")
        );
        // Being downloaded, a tool of Steam, a compatibility layer: not games to start.
        assert!(steam_app(&manifest("570", "Dota 2", 1026)).is_none());
        assert!(steam_app(&manifest("228980", "Steamworks Common Redistributables", 4)).is_none());
        assert!(steam_app(&manifest("2348590", "Proton 8.0", 4)).is_none());
        assert!(steam_app(&manifest("12a", "Odd", 4)).is_none());
    }

    #[test]
    fn a_folder_of_steam_becomes_catalog_entries_with_their_covers() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let steam = dir.path().join("Steam");
        let apps = steam.join("steamapps");
        std::fs::create_dir_all(&apps)?;
        std::fs::write(
            apps.join("appmanifest_1245620.acf"),
            manifest("1245620", "ELDEN RING", 4),
        )?;
        std::fs::write(
            apps.join("appmanifest_228980.acf"),
            manifest("228980", "Redist", 4),
        )?;
        let cache = steam.join("appcache").join("librarycache").join("1245620");
        std::fs::create_dir_all(&cache)?;
        image::RgbImage::from_pixel(600, 900, image::Rgb([200, 120, 40]))
            .save_with_format(cache.join("library_600x900.jpg"), image::ImageFormat::Jpeg)?;
        let sources = Sources {
            steam: Some(steam.clone()),
            ..Default::default()
        };
        let found = discover(&sources);
        assert_eq!(found.len(), 1);
        let elden = &found[0];
        assert_eq!(elden.game.executable, steam.join("steam.exe"));
        assert_eq!(elden.game.args, ["-applaunch", "1245620"]);
        assert!(elden.cover && elden.store == "steam");

        // The cover is found again from the entry, and written as a PNG clients take.
        let cover = cover_for(&elden.game, &sources).context("cover")?;
        let png = dir.path().join("covers").join("7.png");
        write_cover(&cover, &png)?;
        let bytes = std::fs::read(&png)?;
        assert!(bytes.starts_with(b"\x89PNG") && bytes.len() <= COVER_BYTES);
        // An entry that only names steam.exe with other arguments has none.
        let mut other = elden.game.clone();
        other.args = vec!["-silent".into()];
        assert!(cover_for(&other, &sources).is_none());
        Ok(())
    }

    #[test]
    fn an_epic_manifest_names_its_executable() {
        let item = r#"{"DisplayName":"Alan Wake 2®","InstallLocation":"E:\\Epic\\AlanWake2","LaunchExecutable":"AlanWake2.exe","LaunchCommand":"-dx12  -fullscreen","bIsIncompleteInstall":false}"#;
        let found = epic_game(item).unwrap();
        assert_eq!(found.game.name, "Alan Wake 2");
        assert_eq!(
            found.game.executable,
            PathBuf::from(r"E:\Epic\AlanWake2").join("AlanWake2.exe")
        );
        assert_eq!(found.game.args, ["-dx12", "-fullscreen"]);
        assert!(epic_game(&item.replace("false", "true")).is_none());
        assert!(epic_game(r#"{"DisplayName":"Engine"}"#).is_none());
    }

    /// As Battle.net leaves it: entries of a game and a version that are gone, one that
    /// spells its .exe in another case, and none for a version that is there.
    #[test]
    fn battle_net_games_are_those_whose_exe_exists() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let program = |path: &str| -> Result<PathBuf> {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap())?;
            std::fs::write(&path, b"MZ")?;
            Ok(path)
        };
        let hearthstone = program(r"Hearthstone\Hearthstone.exe")?;
        let retail = program(r"World of Warcraft\_retail_\Wow.exe")?;
        program(r"World of Warcraft\_classic_era_\WowClassic.exe")?;
        program(r"World of Warcraft\_ptr_\WowT.exe")?;
        program(r"World of Warcraft\Data\Wow.exe")?;
        let entry = |name: &str, folder: &str, executable: &str| Installed {
            name: name.into(),
            folder: dir.path().join(folder),
            executable: dir.path().join(executable),
        };
        let sources = Sources {
            battle_net: vec![
                entry(
                    "Overwatch",
                    "Overwatch",
                    r"Overwatch\_retail_\Overwatch.exe",
                ),
                entry(
                    "Cataclysm Classic",
                    "World of Warcraft",
                    r"World of Warcraft\_classic_\WoWClassic.exe",
                ),
                entry(
                    "WoW Classic Era®",
                    "World of Warcraft",
                    r"World of Warcraft\_classic_era_\WoWClassic.exe",
                ),
                entry("Hearthstone", "Hearthstone", r"Hearthstone\Hearthstone.exe"),
            ],
            ..Default::default()
        };
        let found = discover(&sources);
        assert!(found.iter().all(|f| f.store == "battlenet" && !f.cover));
        let games: Vec<_> = found
            .iter()
            .map(|f| (f.game.name.as_str(), f.game.executable.clone()))
            .collect();
        let era = dir
            .path()
            .join(r"World of Warcraft\_classic_era_\WoWClassic.exe");
        assert_eq!(
            games,
            [
                ("Hearthstone", hearthstone),
                ("World of Warcraft", retail),
                ("WoW Classic Era", era),
            ]
        );
        assert_eq!(
            warcraft_name("classic_era"),
            "World of Warcraft Classic Era"
        );
        Ok(())
    }

    /// The files as GOG's installers write them: a game with a task of its own for the
    /// settings, one that starts in a folder below with arguments, and an addition.
    #[test]
    fn gog_games_start_the_program_of_their_primary_task() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let game =
            |folder: &str, id: &str, info: &str, program: &str| -> Result<(String, PathBuf)> {
                let folder = dir.path().join(folder);
                let program = folder.join(program);
                std::fs::create_dir_all(program.parent().unwrap())?;
                std::fs::write(&program, b"MZ")?;
                std::fs::write(folder.join(format!("goggame-{id}.info")), info)?;
                Ok((id.to_owned(), folder))
            };
        let plain = game(
            "The Suffering",
            "1578481504",
            r#"{"gameId": "1578481504", "rootGameId": "1578481504", "version": 1,
                "name": "The Suffering: Ties That Bind", "playTasks": [
                {"category": "launcher", "name": "Settings", "path": "Launcher.exe", "type": "FileTask"},
                {"category": "game", "isPrimary": true, "name": "The Suffering: Ties That Bind",
                 "path": "sufferingTTB.exe", "type": "FileTask"},
                {"category": "document", "link": "http://www.gog.com/support", "type": "URLTask"}]}"#,
            "sufferingTTB.exe",
        )?;
        let deep = game(
            "Deep",
            "1207658924",
            "\u{feff}{\"name\": \"Deep™\", \"playTasks\": [{\"isPrimary\": true, \"type\": \"FileTask\", \
             \"path\": \"bin\\\\x64\\\\deep.exe\", \"workingDir\": \"bin\\\\x64\", \
             \"arguments\": \"-config \\\"my file.ini\\\" -skip\"}]}",
            "bin/x64/deep.exe",
        )?;
        let addition = game(
            "Deep",
            "1207658925",
            r#"{"name": "Deep: More", "rootGameId": "1207658924", "playTasks": []}"#,
            "unins000.exe",
        )?;
        let outside = game(
            "Outside",
            "3",
            r#"{"name": "Outside", "playTasks": [{"isPrimary": true, "type": "FileTask", "path": "..\\Deep\\unins000.exe"}]}"#,
            "game.exe",
        )?;
        let gone = ("4".to_owned(), dir.path().join("Gone"));
        let deep_folder = deep.1.join("bin").join("x64");
        let suffering = plain.1.join("sufferingTTB.exe");
        let sources = Sources {
            gog: vec![plain, deep, addition, outside, gone],
            ..Default::default()
        };
        let found = discover(&sources);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found.iter().all(|f| f.store == "gog" && !f.cover));
        assert_eq!(found[0].game.name, "Deep");
        assert_eq!(found[0].game.executable, deep_folder.join("deep.exe"));
        // Paths are equal whatever their slashes; the panel shows this one as it is.
        let shown = found[0].game.executable.display().to_string();
        assert_eq!(shown, deep_folder.join("deep.exe").display().to_string());
        assert_eq!(found[0].game.args, ["-config", "my file.ini", "-skip"]);
        assert_eq!(found[0].game.working_directory, Some(deep_folder));
        assert_eq!(found[1].game.name, "The Suffering: Ties That Bind");
        assert_eq!(found[1].game.executable, suffering);
        assert_eq!(found[1].game.working_directory, None);
        Ok(())
    }

    #[test]
    fn ubisoft_games_start_through_ubisoft_connect() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let valhalla = dir.path().join("Assassin's Creed Valhalla");
        std::fs::create_dir_all(&valhalla)?;
        let executable = dir.path().join("UbisoftConnect.exe");
        let sources = Sources {
            ubisoft: Some(Ubisoft {
                executable: executable.clone(),
                games: vec![
                    ("13504".into(), valhalla.clone()),
                    // Removed by hand, and a key that is no game.
                    ("635".into(), dir.path().join("Gone")),
                    ("0 --other".into(), valhalla),
                ],
            }),
            ..Default::default()
        };
        let found = discover(&sources);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].store, "ubisoft");
        assert_eq!(found[0].game.name, "Assassin's Creed Valhalla");
        assert_eq!(found[0].game.executable, executable);
        assert_eq!(found[0].game.args, ["uplay://launch/13504/0"]);
        Ok(())
    }

    #[test]
    fn a_command_line_is_split_into_its_program_and_arguments() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let folder = dir.path().join("My Games");
        std::fs::create_dir_all(&folder)?;
        let exe = folder.join("game.exe");
        std::fs::write(&exe, b"MZ")?;
        let line = format!("{} -windowed --name \"two words\"", exe.display());
        assert_eq!(
            split_command(&line),
            Some((
                exe.clone(),
                vec!["-windowed".into(), "--name".into(), "two words".into()]
            ))
        );
        let quoted = format!("\"{}\" \"\" -x", exe.display());
        assert_eq!(
            split_command(&quoted),
            Some((exe.clone(), vec![String::new(), "-x".into()]))
        );
        assert_eq!(split_command("cmd /c start x"), None);
        assert_eq!(
            split_command(&format!("{} -a", folder.join("none.exe").display())),
            None
        );
        Ok(())
    }

    #[test]
    fn the_apps_of_sunshine_become_catalog_entries_with_their_covers() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let steam = dir.path().join("Steam");
        std::fs::create_dir_all(&steam)?;
        std::fs::write(steam.join("steam.exe"), b"MZ")?;
        let sunshine = dir.path().join("Sunshine");
        let (config, assets) = (sunshine.join("config"), sunshine.join("assets"));
        std::fs::create_dir_all(&config)?;
        std::fs::create_dir_all(&assets)?;
        let game = dir
            .path()
            .join("Cyberpunk")
            .join("bin")
            .join("Cyberpunk2077.exe");
        std::fs::create_dir_all(game.parent().unwrap())?;
        std::fs::write(&game, b"MZ")?;
        image::RgbImage::from_pixel(600, 900, image::Rgb([40, 120, 200]))
            .save_with_format(assets.join("steam.png"), image::ImageFormat::Png)?;
        // The first two entries are the list of a fresh Sunshine installation, as it ships.
        let apps = serde_json::json!({
            "env": {},
            "apps": [
                {"name": "Desktop", "image-path": "desktop.png"},
                {"name": "Steam Big Picture", "cmd": "steam://open/bigpicture",
                 "prep-cmd": [{"do": "", "undo": "steam://close/bigpicture"}],
                 "auto-detach": true, "wait-all": true, "image-path": "steam.png"},
                {"name": "Cyberpunk 2077™", "cmd": format!("\"{}\" --launcher-skip", game.display()),
                 "working-dir": game.parent().unwrap(), "elevated": false,
                 "prep-cmd": [
                     {"do": "cmd /c exit 0", "undo": "cmd /c exit 2", "elevated": "false"},
                     {"do": "cmd /c QRes.exe /x:%SUNSHINE_CLIENT_WIDTH%", "undo": ""},
                     {"do": "QRes.exe /x:1920", "undo": "QRes.exe /x:2560"},
                     {"do": "cmd /c exit 9", "undo": "cmd /c exit 9", "elevated": true},
                     {"do": " cmd /c exit 1", "undo": "cmd /c exit 3"}
                 ]},
                {"name": "Script", "cmd": "cmd /c run.bat"},
                {"name": "Gone", "cmd": dir.path().join("gone.exe")},
            ]
        });
        std::fs::write(config.join("apps.json"), serde_json::to_vec_pretty(&apps)?)?;
        let sources = Sources {
            steam: Some(steam.clone()),
            gamestream: vec![("sunshine", sunshine.clone())],
            ..Default::default()
        };
        let found = discover(&sources);
        let names: Vec<_> = found.iter().map(|f| f.game.name.as_str()).collect();
        assert_eq!(names, ["Cyberpunk 2077", "Steam Big Picture"]);
        let cyberpunk = &found[0];
        assert_eq!(cyberpunk.game.executable, game);
        assert_eq!(cyberpunk.game.args, ["--launcher-skip"]);
        assert_eq!(cyberpunk.game.working_directory.as_deref(), game.parent());
        assert!(cyberpunk.store == "sunshine" && !cyberpunk.cover);
        let big_picture = &found[1];
        assert_eq!(big_picture.game.executable, steam.join("steam.exe"));
        assert_eq!(big_picture.game.args, ["steam://open/bigpicture"]);
        assert!(big_picture.cover);
        assert!(big_picture.game.before.is_empty());
        assert_eq!(
            big_picture.game.after,
            [format!(
                "\"{}\" steam://close/bigpicture",
                steam.join("steam.exe").display()
            )]
        );
        // `cmd` of Windows comes along; a program that is not here, a variable and a step
        // that runs as administrator do not. What was done last is taken back first.
        assert_eq!(cyberpunk.game.before, ["cmd /c exit 0", "cmd /c exit 1"]);
        assert_eq!(cyberpunk.game.after, ["cmd /c exit 3", "cmd /c exit 2"]);
        assert_eq!(
            cover_for(&big_picture.game, &sources),
            Some(assets.join("steam.png"))
        );
        assert_eq!(cover_for(&cyberpunk.game, &sources), None);
        // Without Steam a steam:// link has nothing to open it.
        let without_steam = Sources {
            gamestream: sources.gamestream.clone(),
            ..Default::default()
        };
        assert_eq!(discover(&without_steam).len(), 1);

        // A fresh Apollo installation starts Steam with a detached command.
        let apollo = dir.path().join("Apollo");
        std::fs::create_dir_all(apollo.join("config"))?;
        let apps = serde_json::json!({
            "env": {},
            "apps": [
                {"name": "Desktop", "image-path": "desktop.png", "allow-client-commands": false},
                {"name": "Steam Big Picture",
                 "prep-cmd": [{"do": "", "undo": "steam://close/bigpicture", "elevated": false}],
                 "detached": ["steam://open/bigpicture"], "image-path": "steam.png"},
            ]
        });
        std::fs::write(
            apollo.join("config").join("apps.json"),
            serde_json::to_vec_pretty(&apps)?,
        )?;
        let found = discover(&Sources {
            steam: Some(steam.clone()),
            gamestream: vec![("apollo", apollo)],
            ..Default::default()
        });
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].store, "apollo");
        assert_eq!(found[0].game.args, ["steam://open/bigpicture"]);
        // Its assets folder is missing here, and so is the cover.
        assert!(!found[0].cover);
        Ok(())
    }
}
