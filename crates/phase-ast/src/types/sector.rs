use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// CR 702.158b: A sector designation a permanent can have. The three
/// designations are alpha sector, beta sector, and gamma sector. Only
/// permanents can have one; `None` on the engine `GameObject.sector` field
/// means unassigned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Sector {
    Alpha,
    Beta,
    Gamma,
}

impl fmt::Display for Sector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Sector::Alpha => write!(f, "Alpha"),
            Sector::Beta => write!(f, "Beta"),
            Sector::Gamma => write!(f, "Gamma"),
        }
    }
}

impl FromStr for Sector {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "alpha" => Ok(Sector::Alpha),
            "beta" => Ok(Sector::Beta),
            "gamma" => Ok(Sector::Gamma),
            _ => Err(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sector_display_names_each_designation() {
        assert_eq!(Sector::Alpha.to_string(), "Alpha");
        assert_eq!(Sector::Beta.to_string(), "Beta");
        assert_eq!(Sector::Gamma.to_string(), "Gamma");
    }

    #[test]
    fn sector_from_str_is_case_insensitive() {
        for (text, expected) in [
            ("alpha", Sector::Alpha),
            ("Alpha", Sector::Alpha),
            ("ALPHA", Sector::Alpha),
            ("beta", Sector::Beta),
            ("Beta", Sector::Beta),
            ("BETA", Sector::Beta),
            ("gamma", Sector::Gamma),
            ("Gamma", Sector::Gamma),
            ("GAMMA", Sector::Gamma),
        ] {
            assert_eq!(Sector::from_str(text), Ok(expected), "{text:?}");
        }
    }

    #[test]
    fn sector_from_str_rejects_non_designations() {
        for text in ["", "alph", "delta", "alpha beta", "Alpha1", " sectors "] {
            assert_eq!(Sector::from_str(text), Err(()), "{text:?}");
        }
    }

    #[test]
    fn sector_display_from_str_round_trip() {
        for sector in [Sector::Alpha, Sector::Beta, Sector::Gamma] {
            assert_eq!(Sector::from_str(&sector.to_string()), Ok(sector));
        }
    }

    #[test]
    fn sector_serde_round_trip() {
        for sector in [Sector::Alpha, Sector::Beta, Sector::Gamma] {
            let json = serde_json::to_value(sector).unwrap();
            assert_eq!(
                serde_json::from_value::<Sector>(json.clone()).unwrap(),
                sector,
                "{json}"
            );
        }
    }
}
