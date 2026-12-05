//! Dedicated colour representation, parsing, validation, and conversion.
//!
//! Provides a reusable `Color` abstraction supporting RGB and RGBA channels,
//! hexadecimal parsing (`#RGB`, `#RGBA`, `#RRGGBB`, `#RRGGBBAA`), linear
//! interpolation (`mix`), transparency checks, and formatting for DIP parameters.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ColorError {
    #[error("colour must start with `#`")]
    MissingHash,
    #[error("colour must have 3, 4, 6, or 8 hexadecimal digits")]
    InvalidLength,
    #[error("colour contains non-hexadecimal characters")]
    InvalidHex,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const TRANSPARENT: Color = Color {
        r: 0,
        g: 0,
        b: 0,
        a: 0,
    };

    /// Parse `#RGB`, `#RGBA`, `#RRGGBB`, or `#RRGGBBAA`.
    pub fn parse(value: &str) -> Result<Self, ColorError> {
        let value = value.trim();
        let hex = value.strip_prefix('#').ok_or(ColorError::MissingHash)?;
        if !hex.is_ascii() {
            return Err(ColorError::InvalidHex);
        }
        let digit = |c: u8| -> Result<u8, ColorError> {
            match c {
                b'0'..=b'9' => Ok(c - b'0'),
                b'a'..=b'f' => Ok(c - b'a' + 10),
                b'A'..=b'F' => Ok(c - b'A' + 10),
                _ => Err(ColorError::InvalidHex),
            }
        };
        let bytes = hex.as_bytes();
        match bytes.len() {
            3 | 4 => {
                let mut c = [0u8; 4];
                c[3] = 0xff;
                for (i, b) in bytes.iter().enumerate() {
                    let v = digit(*b)?;
                    c[i] = v * 17;
                }
                Ok(Color {
                    r: c[0],
                    g: c[1],
                    b: c[2],
                    a: c[3],
                })
            }
            6 | 8 => {
                let mut c = [0u8; 4];
                c[3] = 0xff;
                for i in 0..bytes.len() / 2 {
                    let hi = digit(bytes[i * 2])?;
                    let lo = digit(bytes[i * 2 + 1])?;
                    c[i] = hi * 16 + lo;
                }
                Ok(Color {
                    r: c[0],
                    g: c[1],
                    b: c[2],
                    a: c[3],
                })
            }
            _ => Err(ColorError::InvalidLength),
        }
    }

    pub fn is_transparent(self) -> bool {
        self.a == 0
    }

    pub fn rgba_f64(self) -> (f64, f64, f64, f64) {
        (
            f64::from(self.r) / 255.0,
            f64::from(self.g) / 255.0,
            f64::from(self.b) / 255.0,
            f64::from(self.a) / 255.0,
        )
    }

    /// Mix two colours by `t` (0 = `self`, 1 = `other`), clamping `t`.
    pub fn mix(self, other: Color, t: f64) -> Color {
        let t = t.clamp(0.0, 1.0);
        let channel = |a: u8, b: u8| -> u8 {
            (f64::from(a) + (f64::from(b) - f64::from(a)) * t)
                .round()
                .clamp(0.0, 255.0) as u8
        };
        Color {
            r: channel(self.r, other.r),
            g: channel(self.g, other.g),
            b: channel(self.b, other.b),
            a: channel(self.a, other.a),
        }
    }

    /// Format as `#RRGGBB`, or `#RRGGBBAA` when not fully opaque.
    pub fn to_hex(self) -> String {
        if self.a == 255 {
            format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
        } else {
            format!("#{:02X}{:02X}{:02X}{:02X}", self.r, self.g, self.b, self.a)
        }
    }
}

impl fmt::Debug for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "#{:02x}{:02x}{:02x}{:02x}",
            self.r, self.g, self.b, self.a
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_mix_interpolates_and_clamps() {
        let black = Color {
            r: 0,
            g: 0,
            b: 0,
            a: 255,
        };
        let white = Color {
            r: 255,
            g: 255,
            b: 255,
            a: 255,
        };
        assert_eq!(black.mix(white, 0.0), black);
        assert_eq!(black.mix(white, 1.0), white);
        assert_eq!(black.mix(white, -2.0), black);
        assert_eq!(black.mix(white, 2.0), white);
        assert_eq!(
            black.mix(white, 0.5),
            Color {
                r: 128,
                g: 128,
                b: 128,
                a: 255
            }
        );
    }

    #[test]
    fn colour_to_hex_formats_opaque_and_translucent() {
        assert_eq!(
            Color {
                r: 1,
                g: 2,
                b: 3,
                a: 255
            }
            .to_hex(),
            "#010203"
        );
        assert_eq!(
            Color {
                r: 0x11,
                g: 0x22,
                b: 0x33,
                a: 0x44
            }
            .to_hex(),
            "#11223344"
        );
    }

    #[test]
    fn parses_all_colour_formats() {
        assert_eq!(
            Color::parse("#abc").unwrap(),
            Color {
                r: 0xaa,
                g: 0xbb,
                b: 0xcc,
                a: 0xff
            }
        );
        assert_eq!(
            Color::parse("#abcd").unwrap(),
            Color {
                r: 0xaa,
                g: 0xbb,
                b: 0xcc,
                a: 0xdd
            }
        );
        assert_eq!(
            Color::parse("#11223344").unwrap(),
            Color {
                r: 0x11,
                g: 0x22,
                b: 0x33,
                a: 0x44
            }
        );
        assert!(Color::parse("112233").is_err());
        assert!(Color::parse("#12345").is_err());
        assert!(Color::parse("#gggggg").is_err());
        assert!(Color::parse("#１２３").is_err());
    }

    #[test]
    fn transparent_and_rgba_conversion() {
        assert!(Color::TRANSPARENT.is_transparent());
        assert!(!Color::parse("#fff").unwrap().is_transparent());
        let (r, g, b, a) = Color::parse("#11223344").unwrap().rgba_f64();
        assert!(r > 0.0 && r < 1.0);
        assert!(g > 0.0 && g < 1.0);
        assert!(b > 0.0 && b < 1.0);
        assert!(a > 0.0 && a < 1.0);
    }

    #[test]
    fn color_error_display() {
        assert_eq!(
            ColorError::MissingHash.to_string(),
            "colour must start with `#`"
        );
        assert_eq!(
            ColorError::InvalidLength.to_string(),
            "colour must have 3, 4, 6, or 8 hexadecimal digits"
        );
        assert_eq!(
            ColorError::InvalidHex.to_string(),
            "colour contains non-hexadecimal characters"
        );
    }
}
