//! Who may touch what an installation owns: the DACLs of its directories, its
//! profile and its panel port.
use super::*;

// SDDL access masks, as .NET FileSystemRights spells them.
pub(super) const FULL: &str = "FA";
pub(super) const MODIFY: &str = "0x1301bf";
// A service can create, enumerate and update files, but it cannot rename the
// profile directory itself. Files and subdirectories need normal Modify access.
pub(super) const MODIFY_WITHOUT_DELETE: &str = "0x1201bf";
pub(super) const READ_EXECUTE: &str = "0x1200a9";
pub(super) const READ: &str = "FR";
/// A protected DACL for a directory. Every grant is inherited by files and subdirectories.
pub(super) fn dacl(owner: Option<&str>, grants: &[(&str, &str)]) -> String {
    sddl(owner, grants, "OICI")
}
/// A protected DACL for a single file.
pub(super) fn file_dacl(grants: &[(&str, &str)]) -> String {
    sddl(None, grants, "")
}
pub(super) fn sddl(owner: Option<&str>, grants: &[(&str, &str)], inherit: &str) -> String {
    let mut sddl = owner.map(|o| format!("O:{o}")).unwrap_or_default();
    sddl.push_str("D:P");
    for (sid, access) in grants {
        sddl.push_str(&format!("(A;{inherit};{access};;;{sid})"));
    }
    sddl
}
pub(super) fn protect_profile(path: &Path, service: &str) -> Result<()> {
    let _profile = profile::pin_directory(path)?;
    let mut acl = dacl(None, &[("SY", FULL), ("BA", FULL)]);
    acl.push_str(&format!(
        "(A;;{MODIFY_WITHOUT_DELETE};;;{service})(A;OICIIO;{MODIFY};;;{service})"
    ));
    win::set_security(path, &acl)
}
pub(super) fn protect_panel_port(path: &Path, owner: &str, service: &str) -> Result<()> {
    ensure!(
        fs::symlink_metadata(path)?.is_file() && !win::is_reparse_point(path),
        "Unexpected owner panel port file"
    );
    win::set_security(
        path,
        &file_dacl(&[
            ("SY", FULL),
            ("BA", FULL),
            (owner, READ_EXECUTE),
            (service, READ),
        ]),
    )
}
