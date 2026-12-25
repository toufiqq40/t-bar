//! Command-line handling.

/// Parsed command-line flags.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StartupArgs {
    /// `--minimized`: start directly in the tray with no window flash.
    pub minimized: bool,
}

impl StartupArgs {
    pub fn parse<I, S>(args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut out = StartupArgs::default();
        for a in args {
            let a = a.as_ref();
            if a.eq_ignore_ascii_case("--minimized") {
                out.minimized = true;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_args() {
        assert!(!StartupArgs::parse(Vec::<String>::new()).minimized);
    }

    #[test]
    fn minimized_flag_any_case() {
        assert!(StartupArgs::parse(["--minimized"]).minimized);
        assert!(StartupArgs::parse(["--MINIMIZED"]).minimized);
    }

    #[test]
    fn unknown_args_ignored() {
        assert!(!StartupArgs::parse(["--foo", "bar"]).minimized);
    }
}
