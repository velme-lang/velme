//! Source language versions and their features (R-SYN-15, D-237).

use crate::ast::Program;

/// The version assumed when a file has no header (D-237).
pub const LANGUAGE_VERSION: &str = LanguageVersion::DEFAULT.as_str();

/// A source language version (R-SYN-15).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LanguageVersion {
    /// Headerless or `velme/0.3`.
    V03,
    /// `velme/0.4`.
    V04,
}

/// Source features selected by a header (D-237).
#[derive(Debug, Clone, Copy)]
pub struct Features {
    /// Date types, literals and operations (R-TYP-35–37).
    pub dates: bool,
    /// IR type tags that the shared IR version defines but this language version does not admit.
    pub unavailable_ir_types: &'static [&'static str],
    /// Reservation of the Map and Date names (R-TYP-19).
    pub reserve_map_and_date: bool,
}

impl LanguageVersion {
    /// The version of a headerless file (D-237).
    pub const DEFAULT: Self = Self::V03;

    /// The target for migration from a legacy header (R-SYN-15).
    pub const LATEST: Self = Self::V04;

    /// The supported header spellings for diagnostics (R-SYN-15).
    pub fn supported_headers() -> String {
        format!("`velme/{}` and `velme/{}`", Self::V03.as_str(), Self::V04.as_str())
    }

    /// The help for a Date feature used in an older file (D-237).
    pub fn dates_help() -> String {
        format!("Dates need `language: velme/{}`", Self::V04.as_str())
    }

    /// The source version selected by this file's header (D-237).
    pub fn of(program: &Program) -> Self {
        program
            .header
            .as_ref()
            .and_then(|header| Self::parse(&header.language.name, &header.version.text))
            .unwrap_or(Self::DEFAULT)
    }

    /// A supported header or config version, compared as text (R-SYN-21, D-246).
    pub fn parse(language: &str, version: &str) -> Option<Self> {
        if language != "velme" {
            return None;
        }
        [Self::V03, Self::V04]
            .into_iter()
            .find(|candidate| candidate.as_str() == version)
    }

    /// A version spelling from `project.language` (D-246).
    pub fn parse_setting(setting: &str) -> Option<Self> {
        let (language, version) = setting.split_once('/')?;
        Self::parse(language, version)
    }

    /// Whether a version diagnostic gets migration help (R-SYN-15).
    pub fn is_legacy(language: &str, version: &str) -> bool {
        language == "velme" && matches!(version, "0.1" | "0.2")
    }

    /// Whether a config version diagnostic gets migration help (R-CLI-29).
    pub fn is_legacy_setting(setting: &str) -> bool {
        setting
            .split_once('/')
            .is_some_and(|(language, version)| Self::is_legacy(language, version))
    }

    /// The version number as it appears in the header and the artifact (INV-8).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::V03 => "0.3",
            Self::V04 => "0.4",
        }
    }

    /// The feature table shared by source version gates (D-237).
    pub const fn features(self) -> Features {
        match self {
            Self::V03 => Features {
                dates: false,
                unavailable_ir_types: &["Date"],
                reserve_map_and_date: false,
            },
            Self::V04 => Features {
                dates: true,
                unavailable_ir_types: &[],
                reserve_map_and_date: true,
            },
        }
    }
}
