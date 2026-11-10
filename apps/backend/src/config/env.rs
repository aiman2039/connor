//! The `off` value of `CONNOR_*` flags. A flag that is also a setting key is read through
//! [`super::LayeredSettings`].

pub struct EnvFlag;

impl EnvFlag {
    /// `true` for `off`, in any case and with spaces around it.
    pub fn is_off(value: &str) -> bool {
        value.trim().eq_ignore_ascii_case("off")
    }

    /// `true` when the variable (or its setting key) is `off`.
    pub fn off(name: &str) -> bool {
        super::LayeredSettings::var(name).is_some_and(|value| Self::is_off(&value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_ignores_case_and_spaces() {
        for value in ["off", "OFF", " off", "Off\n"] {
            assert!(EnvFlag::is_off(value), "{value:?}");
        }
    }

    #[test]
    fn other_values_are_not_off() {
        for value in ["", "on", "offline", "o ff"] {
            assert!(!EnvFlag::is_off(value), "{value:?}");
        }
    }
}
