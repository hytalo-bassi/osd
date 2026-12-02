//! Notification content and validation rules shared by the CLI and IPC layer.

use thiserror::Error;

/// Maximum number of Unicode scalar values accepted for the layout acronym.
pub const MAX_ACRONYM_CHARS: usize = 24;
/// Maximum number of Unicode scalar values accepted for the full layout name.
pub const MAX_FULL_NAME_CHARS: usize = 200;

/// Text displayed by a keyboard-layout OSD.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Content {
    pub acronym: String,
    pub full_name: String,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ContentError {
    #[error("acronym must not be empty")]
    EmptyAcronym,
    #[error("full name must not be empty")]
    EmptyFullName,
    #[error("acronym is too long (maximum {MAX_ACRONYM_CHARS} characters)")]
    AcronymTooLong,
    #[error("full name is too long (maximum {MAX_FULL_NAME_CHARS} characters)")]
    FullNameTooLong,
    #[error("{0} contains control characters")]
    ControlCharacter(&'static str),
}

impl Content {
    /// Validate and construct notification content.
    ///
    /// Leading and trailing whitespace is trimmed; internal whitespace is preserved.
    pub fn new(
        acronym: impl Into<String>,
        full_name: impl Into<String>,
    ) -> Result<Self, ContentError> {
        let acronym = acronym.into();
        let full_name = full_name.into();
        let content = Self {
            acronym: acronym.trim().to_owned(),
            full_name: full_name.trim().to_owned(),
        };
        content.validate()?;
        Ok(content)
    }

    /// Re-validate existing content. Useful for data arriving over IPC.
    pub fn validate(&self) -> Result<(), ContentError> {
        if self.acronym.trim().is_empty() {
            return Err(ContentError::EmptyAcronym);
        }
        if self.full_name.trim().is_empty() {
            return Err(ContentError::EmptyFullName);
        }
        if self.acronym.chars().count() > MAX_ACRONYM_CHARS {
            return Err(ContentError::AcronymTooLong);
        }
        if self.full_name.chars().count() > MAX_FULL_NAME_CHARS {
            return Err(ContentError::FullNameTooLong);
        }
        if self.acronym.chars().any(char::is_control) {
            return Err(ContentError::ControlCharacter("acronym"));
        }
        if self.full_name.chars().any(char::is_control) {
            return Err(ContentError::ControlCharacter("full name"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_portuguese_name_with_spaces() {
        let c = Content::new("BR", "Português (Brasil)").unwrap();
        assert_eq!(c.acronym, "BR");
        assert_eq!(c.full_name, "Português (Brasil)");
    }

    #[test]
    fn trims_outer_whitespace() {
        let c = Content::new("  US  ", "  English (US) ").unwrap();
        assert_eq!(c.acronym, "US");
        assert_eq!(c.full_name, "English (US)");
    }

    #[test]
    fn rejects_empty_values() {
        assert_eq!(
            Content::new("", "x").unwrap_err(),
            ContentError::EmptyAcronym
        );
        assert_eq!(
            Content::new("   ", "x").unwrap_err(),
            ContentError::EmptyAcronym
        );
        assert_eq!(
            Content::new("US", "").unwrap_err(),
            ContentError::EmptyFullName
        );
    }

    #[test]
    fn rejects_control_characters() {
        assert!(matches!(
            Content::new("U\nS", "English").unwrap_err(),
            ContentError::ControlCharacter("acronym")
        ));
        assert!(matches!(
            Content::new("US", "English\n(US)").unwrap_err(),
            ContentError::ControlCharacter("full name")
        ));
    }

    #[test]
    fn rejects_overlong_fields() {
        assert_eq!(
            Content::new("A".repeat(MAX_ACRONYM_CHARS + 1), "x").unwrap_err(),
            ContentError::AcronymTooLong
        );
        assert_eq!(
            Content::new("US", "x".repeat(MAX_FULL_NAME_CHARS + 1)).unwrap_err(),
            ContentError::FullNameTooLong
        );
    }

    #[test]
    fn accepts_unicode_acronyms() {
        let c = Content::new("日本語", "Japanese").unwrap();
        assert_eq!(c.acronym, "日本語");
    }
}
