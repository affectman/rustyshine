//! Games installed on this computer, found in the libraries of Steam and the Epic Games
//! Launcher, so that the catalog is filled with a click instead of paths typed by hand.
//! A game of Steam starts through Steam (`steam.exe -applaunch <id>`), which keeps its
//! updates, its overlay and its DRM; its cover comes from Steam's own cache.
use super::settings::Game;
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::path::{Path, PathBuf};

/// Where the launchers keep what they installed. Each is None when not installed.
#[derive(Clone, Debug, Default)]
pub(crate) struct Sources {
    /// The Steam folder: `steam.exe`, `steamapps`, `appcache`.
    pub steam: Option<PathBuf>,
    /// The folder of the Epic Games Launcher's `*.item` manifests.
    pub epic: Option<PathBuf>,
}

/// A game found in a library, as the catalog would hold it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct Found {
    #[serde(flatten)]
    pub game: Game,
    /// "steam" or "epic".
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
                    working_directory: None,
                    elevated: false,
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
            elevated: false,
        },
        store: "epic",
        cover: false,
    })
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
    let steam = sources.steam.as_ref()?;
    let is_steam = game
        .executable
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("steam.exe"));
    match (is_steam, game.args.as_slice()) {
        (true, [flag, id]) if flag == "-applaunch" => steam_cover(steam, id),
        _ => None,
    }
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
            epic: None,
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
}
