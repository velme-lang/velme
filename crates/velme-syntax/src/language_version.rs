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
    /// `velme/0.5`.
    V05,
    /// API-shaped data (D-400).
    V06,
}

/// Source features selected by a header (D-237).
#[derive(Debug, Clone, Copy)]
pub struct Features {
    /// Date types, literals and operations (R-TYP-35–37).
    pub dates: bool,
    /// JSON readers and omission mode (R-BLT-42, R-BLT-48).
    pub api_json: bool,
    /// The outbound operation catalog (D-274).
    pub send: bool,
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

    /// Versions accepted in source headers (R-SYN-15).
    pub const SUPPORTED: [Self; 4] = [Self::V03, Self::V04, Self::V05, Self::V06];

    /// The supported header spellings for diagnostics (R-SYN-15).
    pub fn supported_headers() -> String {
        format!(
            "`velme/{}`, `velme/{}`, `velme/{}` and `velme/{}`",
            Self::V03.as_str(),
            Self::V04.as_str(),
            Self::V05.as_str(),
            Self::V06.as_str()
        )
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

    /// A supported source header version, compared as text (R-SYN-21).
    pub fn parse(language: &str, version: &str) -> Option<Self> {
        if language != "velme" {
            return None;
        }
        Self::SUPPORTED
            .into_iter()
            .find(|candidate| candidate.as_str() == version)
    }

    /// A version spelling from `project.language` (D-246).
    pub fn parse_setting(setting: &str) -> Option<Self> {
        let (language, version) = setting.split_once('/')?;
        Self::parse(language, version).filter(|version| matches!(version, Self::V03 | Self::V04))
    }

    /// The versions supported by `project.language` (D-246).
    pub fn supported_settings() -> String {
        format!("`velme/{}` and `velme/{}`", Self::V03.as_str(), Self::V04.as_str())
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
            Self::V05 => "0.5",
            Self::V06 => "0.6",
        }
    }

    /// The feature table shared by source version gates (D-237).
    pub const fn features(self) -> Features {
        match self {
            Self::V03 => Features {
                dates: false,
                api_json: false,
                send: false,
                unavailable_ir_types: &["Date"],
                reserve_map_and_date: false,
            },
            Self::V04 | Self::V05 | Self::V06 => Features {
                dates: true,
                api_json: matches!(self, Self::V06),
                send: matches!(self, Self::V05 | Self::V06),
                unavailable_ir_types: &[],
                reserve_map_and_date: true,
            },
        }
    }
}
