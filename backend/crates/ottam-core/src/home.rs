//! The Ottam home: `OTTAM_HOME` when it is set and not blank, else
//! `$HOME/.ottam`. Core resolves it once at startup and passes it to the
//! database and the agent runtime; nothing below reads the environment for it.

use std::env;
use std::path::PathBuf;

/// `HOME` is unset, so there is no default home.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HomeUnset;

impl HomeUnset {
    pub const KIND: &'static str = "homeUnset";
    pub const MESSAGE: &'static str = "HOME is not set";
}

pub fn ottam_home() -> Result<PathBuf, HomeUnset> {
    resolve(env::var("OTTAM_HOME").ok(), env::var("HOME").ok())
}

fn resolve(configured: Option<String>, home: Option<String>) -> Result<PathBuf, HomeUnset> {
    if let Some(configured) = configured {
        let trimmed = configured.trim();
        if !trimmed.is_empty() {
            return Ok(PathBuf::from(trimmed));
        }
    }
    let home = home.ok_or(HomeUnset)?;
    Ok(PathBuf::from(home).join(".ottam"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_configured_home_wins_and_is_trimmed() {
        assert_eq!(
            resolve(Some("  /data/ottam \n".into()), Some("/Users/me".into())),
            Ok(PathBuf::from("/data/ottam"))
        );
        assert_eq!(
            resolve(Some("/data/ottam".into()), None),
            Ok(PathBuf::from("/data/ottam"))
        );
    }

    #[test]
    fn a_blank_or_missing_configured_home_falls_back_to_the_user_home() {
        for configured in [None, Some(String::new()), Some("   ".into())] {
            assert_eq!(
                resolve(configured, Some("/Users/me".into())),
                Ok(PathBuf::from("/Users/me/.ottam"))
            );
        }
        assert_eq!(resolve(Some(" ".into()), None), Err(HomeUnset));
    }
}
