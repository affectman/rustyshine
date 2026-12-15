//! The Windows Firewall and the installed host.
//!
//! Windows asks "allow access?" only of a program that listens in somebody's session.
//! A service gets no question: without a rule every inbound connection to it is
//! dropped without a word, and the first device never reaches a freshly installed
//! host. Setup therefore adds one rule for the installed executable, on an install and
//! on an update, unless the owner already has rules for it, and removes its rule on
//! uninstall. `state` reads what the firewall does with the host right now, for the
//! panel.
use super::setup::Apartment;
use crate::platform::hardware::{Firewall, Inbound};
use anyhow::Result;
use std::path::Path;
use windows::{
    Win32::{
        Foundation::VARIANT_TRUE,
        NetworkManagement::WindowsFirewall::{
            INetFwPolicy2, INetFwRule, INetFwRules, NET_FW_ACTION_ALLOW, NET_FW_ACTION_BLOCK,
            NET_FW_PROFILE_TYPE2, NET_FW_PROFILE2_ALL, NET_FW_PROFILE2_DOMAIN,
            NET_FW_PROFILE2_PRIVATE, NET_FW_PROFILE2_PUBLIC, NET_FW_RULE_DIR_IN, NetFwPolicy2,
            NetFwRule,
        },
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IDispatch},
            Ole::IEnumVARIANT,
            Variant::VARIANT,
        },
    },
    core::{BSTR, Interface},
};

/// The name of the rule Setup owns. Rules a person made carry names of their own and
/// are never touched.
const RULE: &str = "Rustyshine";
/// Rules of one name are removed one at a time; nobody has this many.
const SAME_NAME: usize = 16;
const PROFILES: [NET_FW_PROFILE_TYPE2; 3] = [
    NET_FW_PROFILE2_DOMAIN,
    NET_FW_PROFILE2_PRIVATE,
    NET_FW_PROFILE2_PUBLIC,
];

/// What a rule says, as far as the verdict needs it.
#[derive(Debug, PartialEq, Eq)]
struct Facts {
    application: String,
    allows: bool,
    /// The profiles the rule covers, as a bit mask.
    profiles: i32,
}

/// What Setup did about the rule, for its receipt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::platform::windows) enum Ensured {
    /// The rule was added.
    Added,
    /// The rule of an earlier Setup stands, as the owner left it: narrowed or switched
    /// off, it stays that way.
    Kept,
    /// The owner has rules of their own for the program, and they stay the only ones.
    OwnerRules,
}

impl Ensured {
    pub(in crate::platform::windows) fn as_str(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Kept => "kept",
            Self::OwnerRules => "owner rules",
        }
    }
}

/// Let devices reach `exe`, unless the owner already decided about it: one rule for
/// the program, inbound, on every kind of network. Pairing by PIN and the client
/// certificate decide who gets in; a rule for private networks only would leave the
/// host closed on Windows 11, which calls a new network public until told otherwise.
pub(in crate::platform::windows) fn ensure(exe: &Path) -> Result<Ensured> {
    let _apartment = Apartment::enter()?;
    let rules = rules()?;
    // SAFETY: the name outlives the call.
    let named = unsafe { rules.Item(&BSTR::from(RULE)) }.is_ok();
    let outcome = decide(named, state(exe)?.inbound);
    if outcome == Ensured::Added {
        add(&rules, exe)?;
    }
    Ok(outcome)
}

/// A rule is added only where nothing speaks of the program yet. To keep the host
/// closed, the owner switches the rule off; a deleted one comes back with an update.
fn decide(named: bool, inbound: Inbound) -> Ensured {
    match inbound {
        _ if named => Ensured::Kept,
        Inbound::Allowed | Inbound::Blocked => Ensured::OwnerRules,
        Inbound::Open | Inbound::NoRule => Ensured::Added,
    }
}

fn add(rules: &INetFwRules, exe: &Path) -> Result<()> {
    // SAFETY: the class and the interface belong together, and every setter gets a
    // value that outlives the call; the collection copies the rule it is given.
    unsafe {
        let rule: INetFwRule = CoCreateInstance(&NetFwRule, None, CLSCTX_INPROC_SERVER)?;
        rule.SetName(&BSTR::from(RULE))?;
        rule.SetDescription(&BSTR::from(
            "Lets paired devices reach the Rustyshine host on this computer.",
        ))?;
        rule.SetGrouping(&BSTR::from(RULE))?;
        rule.SetApplicationName(&BSTR::from(exe.to_string_lossy().as_ref()))?;
        rule.SetDirection(NET_FW_RULE_DIR_IN)?;
        rule.SetAction(NET_FW_ACTION_ALLOW)?;
        rule.SetProfiles(NET_FW_PROFILE2_ALL.0)?;
        rule.SetEnabled(VARIANT_TRUE)?;
        rules.Add(&rule)?;
    }
    Ok(())
}

/// Take the rule of Setup away. Without one this does nothing.
pub(in crate::platform::windows) fn remove() -> Result<()> {
    let _apartment = Apartment::enter()?;
    remove_from(&rules()?)
}

/// What the firewall does with connections to `exe` right now.
pub(in crate::platform::windows) fn state(exe: &Path) -> Result<Firewall> {
    let _apartment = Apartment::enter()?;
    // SAFETY: the class and the interface belong together; the getters take plain
    // values and return owned ones.
    let (active, guarded, rules) = unsafe {
        let policy: INetFwPolicy2 = CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER)?;
        let active = policy.CurrentProfileTypes()?;
        let mut guarded = false;
        for profile in PROFILES {
            if active & profile.0 != 0 {
                guarded |= policy.get_FirewallEnabled(profile)?.as_bool();
            }
        }
        (active, guarded, policy.Rules()?)
    };
    Ok(Firewall {
        inbound: judge(
            &inbound_rules(&rules, active)?,
            &exe.to_string_lossy(),
            guarded,
        ),
        public_network: active & NET_FW_PROFILE2_PUBLIC.0 != 0,
    })
}

fn rules() -> Result<INetFwRules> {
    // SAFETY: the class and the interface belong together.
    unsafe {
        let policy: INetFwPolicy2 = CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER)?;
        Ok(policy.Rules()?)
    }
}

fn remove_from(rules: &INetFwRules) -> Result<()> {
    let name = BSTR::from(RULE);
    for _ in 0..SAME_NAME {
        // SAFETY: the name outlives both calls. `Remove` takes one rule of the name
        // away and is silent about a name nobody has, so `Item` says when to stop.
        unsafe {
            if rules.Item(&name).is_err() {
                break;
            }
            rules.Remove(&name)?;
        }
    }
    Ok(())
}

/// The enabled inbound rules that name a program and cover a connected network.
fn inbound_rules(rules: &INetFwRules, active: i32) -> Result<Vec<Facts>> {
    // SAFETY: the enumerator belongs to the collection it came from.
    let variants: IEnumVARIANT = unsafe { rules._NewEnum()? }.cast()?;
    let mut found = Vec::new();
    loop {
        let mut slot = [VARIANT::default()];
        let mut fetched = 0;
        // SAFETY: one slot and one counter, both alive for the call.
        let status = unsafe { variants.Next(&mut slot, &mut fetched) };
        if fetched == 0 {
            status.ok()?;
            return Ok(found);
        }
        let Ok(rule) = IDispatch::try_from(&slot[0]).and_then(|rule| rule.cast::<INetFwRule>())
        else {
            continue;
        };
        // SAFETY: the getters take nothing and return owned values. A rule that
        // cannot be read is not one the verdict may lean on.
        let read = unsafe {
            (|| -> windows::core::Result<Option<Facts>> {
                let profiles = rule.Profiles()?;
                if !rule.Enabled()?.as_bool()
                    || rule.Direction()? != NET_FW_RULE_DIR_IN
                    || profiles & active == 0
                {
                    return Ok(None);
                }
                let action = rule.Action()?;
                if action != NET_FW_ACTION_ALLOW && action != NET_FW_ACTION_BLOCK {
                    return Ok(None);
                }
                let application = rule.ApplicationName()?.to_string();
                Ok((!application.is_empty()).then(|| Facts {
                    application: expand(&application),
                    allows: action == NET_FW_ACTION_ALLOW,
                    profiles,
                }))
            })()
        };
        if let Ok(Some(facts)) = read {
            found.push(facts);
        }
    }
}

/// A rule may spell the path with `%ProgramFiles%`.
fn expand(path: &str) -> String {
    use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;
    let source: Vec<u16> = path.encode_utf16().chain([0]).collect();
    let mut expanded = vec![0u16; 1024];
    // SAFETY: the source ends with a zero and the length is that of the buffer.
    let written = unsafe {
        ExpandEnvironmentStringsW(
            source.as_ptr(),
            expanded.as_mut_ptr(),
            expanded.len() as u32,
        )
    } as usize;
    if written == 0 || written > expanded.len() {
        return path.to_owned();
    }
    String::from_utf16_lossy(&expanded[..written - 1])
}

/// The verdict for `exe` from the rules that cover a connected network. With the
/// firewall off nothing is filtered. Otherwise a block wins, as it does in Windows.
fn judge(rules: &[Facts], exe: &str, guarded: bool) -> Inbound {
    if !guarded {
        return Inbound::Open;
    }
    let mut verdict = Inbound::NoRule;
    for rule in rules {
        if !rule.application.eq_ignore_ascii_case(exe) || rule.profiles == 0 {
            continue;
        }
        if !rule.allows {
            return Inbound::Blocked;
        }
        verdict = Inbound::Allowed;
    }
    verdict
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = r"C:\Program Files\Rustyshine\rustyshine.exe";

    fn rule(application: &str, allows: bool) -> Facts {
        Facts {
            application: application.to_owned(),
            allows,
            profiles: NET_FW_PROFILE2_PRIVATE.0,
        }
    }

    #[test]
    fn a_block_wins_and_a_rule_for_another_program_does_not_count() {
        assert_eq!(judge(&[], EXE, true), Inbound::NoRule);
        assert_eq!(judge(&[], EXE, false), Inbound::Open);
        let other = rule(r"C:\Games\other.exe", true);
        assert_eq!(judge(&[other], EXE, true), Inbound::NoRule);
        // Windows keeps the path as the owner typed it.
        let allowed = rule(&EXE.to_uppercase(), true);
        assert_eq!(judge(&[allowed], EXE, true), Inbound::Allowed);
        // The answer "Cancel" to Windows' own question leaves a block behind.
        let both = [rule(EXE, true), rule(EXE, false)];
        assert_eq!(judge(&both, EXE, true), Inbound::Blocked);
        assert_eq!(judge(&both, EXE, false), Inbound::Open);
    }

    #[test]
    fn setup_adds_its_rule_only_where_the_owner_has_not_decided() {
        // A new installation, with the firewall on or off.
        assert_eq!(decide(false, Inbound::NoRule), Ensured::Added);
        assert_eq!(decide(false, Inbound::Open), Ensured::Added);
        // Rules the owner made for the program, allowing or blocking, stay alone.
        assert_eq!(decide(false, Inbound::Allowed), Ensured::OwnerRules);
        assert_eq!(decide(false, Inbound::Blocked), Ensured::OwnerRules);
        // The rule of an earlier Setup is not put back as it was: the owner may have
        // switched it off, and then nothing allows the program.
        assert_eq!(decide(true, Inbound::NoRule), Ensured::Kept);
        assert_eq!(decide(true, Inbound::Allowed), Ensured::Kept);
    }

    #[test]
    fn a_path_with_a_variable_is_read_as_windows_reads_it() {
        let expanded = expand(r"%SystemRoot%\System32\svchost.exe");
        assert!(!expanded.contains('%'), "{expanded}");
        assert!(expanded.to_lowercase().ends_with(r"\system32\svchost.exe"));
        assert_eq!(expand(r"C:\plain\path.exe"), r"C:\plain\path.exe");
    }

    /// Reads the rules of this computer: nothing is changed, and no rights are needed.
    #[test]
    fn the_rules_of_this_computer_can_be_read() {
        let _apartment = Apartment::enter().unwrap();
        // Windows ships inbound rules for its own services on every kind of network.
        let all = inbound_rules(&rules().unwrap(), NET_FW_PROFILE2_ALL.0).unwrap();
        assert!(!all.is_empty());
        assert!(all.iter().all(|rule| !rule.application.contains('%')));
        // Whatever the verdict for a path, reading it does not fail.
        let state = state(Path::new(EXE)).unwrap();
        println!("{} inbound program rules, {state:?}", all.len());
    }
}
