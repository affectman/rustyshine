//! The arguments of a host run.
use super::network::Overrides;
use anyhow::{Result, bail, ensure};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(super) struct Arguments {
    /// `--bind` and `--port`: network settings for this run only.
    pub network: Overrides,
    /// `--data-dir`: a profile folder other than the user's default.
    pub data_dir: Option<PathBuf>,
}

impl Arguments {
    pub(super) fn parse(args: &[String]) -> Result<Self> {
        let mut launch = Self::default();
        for pair in args.chunks(2) {
            ensure!(pair.len() == 2, "Ожидалось значение аргумента");
            match pair[0].as_str() {
                "--port" => launch.network.base = Some(pair[1].parse()?),
                "--bind" => launch.network.bind = Some(pair[1].parse()?),
                "--data-dir" => launch.data_dir = Some(PathBuf::from(&pair[1])),
                v => bail!("Неизвестный аргумент {v}"),
            }
        }
        Ok(launch)
    }

    /// The profile folder of this run and whether it is the user's default one.
    /// `--data-dir` naming the default folder is still the default profile.
    pub(super) fn profile(&self, default: &Path) -> (PathBuf, bool) {
        let dir = self
            .data_dir
            .clone()
            .unwrap_or_else(|| default.to_path_buf());
        let is_default = dir == default;
        (dir, is_default)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Arguments> {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        Arguments::parse(&args)
    }

    #[test]
    fn options_come_in_pairs_and_unknown_ones_are_refused() -> Result<()> {
        let launch = parse(&["--port", "48989", "--bind", "::1", "--data-dir", "profile"])?;
        assert_eq!(launch.network.base, Some(48989));
        assert_eq!(launch.network.bind, Some("::1".parse()?));
        assert_eq!(launch.data_dir, Some(PathBuf::from("profile")));

        let plain = parse(&[])?;
        assert!(plain.network.base.is_none() && plain.network.bind.is_none());
        assert!(plain.data_dir.is_none());

        assert!(parse(&["--port"]).is_err());
        assert!(parse(&["--port", "not a port"]).is_err());
        assert!(parse(&["--bind", "host.example"]).is_err());
        assert!(parse(&["--verbose", "1"]).is_err());
        Ok(())
    }

    #[test]
    fn the_default_folder_is_the_default_profile_however_it_is_named() -> Result<()> {
        let default = Path::new("profiles/Rustyshine");
        assert_eq!(parse(&[])?.profile(default), (default.to_path_buf(), true));
        assert_eq!(
            parse(&["--data-dir", "profiles/Rustyshine"])?.profile(default),
            (default.to_path_buf(), true)
        );
        assert_eq!(
            parse(&["--data-dir", "elsewhere"])?.profile(default),
            (PathBuf::from("elsewhere"), false)
        );
        Ok(())
    }
}
