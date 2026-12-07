/// Console role shared by the service and broker. Registry and pipe records keep
/// their original unsigned wire representation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::platform::windows) enum Role {
    Waiting,
    Locked,
    Owner,
    Foreign,
    Unknown(u32),
}

impl Role {
    pub(in crate::platform::windows) fn from_code(code: u32) -> Self {
        match code {
            0 => Self::Waiting,
            1 => Self::Locked,
            2 => Self::Owner,
            3 => Self::Foreign,
            code => Self::Unknown(code),
        }
    }

    pub(in crate::platform::windows) fn code(self) -> u32 {
        match self {
            Self::Waiting => 0,
            Self::Locked => 1,
            Self::Owner => 2,
            Self::Foreign => 3,
            Self::Unknown(code) => code,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Role;

    #[test]
    fn registry_and_pipe_roles_keep_their_numeric_codes() {
        assert_eq!(Role::Waiting.code(), 0);
        assert_eq!(Role::Locked.code(), 1);
        assert_eq!(Role::Owner.code(), 2);
        assert_eq!(Role::Foreign.code(), 3);
        assert_eq!(Role::from_code(u32::MAX), Role::Unknown(u32::MAX));
        for role in [Role::Waiting, Role::Locked, Role::Owner, Role::Foreign] {
            assert_eq!(Role::from_code(role.code()), role);
        }
    }
}
