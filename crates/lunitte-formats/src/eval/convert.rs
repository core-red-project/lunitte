//! Wide numbers, dates and text.

use super::{Arc, Endianness, LunitteError, ParseError, TextEncoding, TypeExpr, Value};

pub(super) fn low32(v: u128) -> u32 {
    u32::try_from(v & u128::from(u32::MAX)).unwrap_or(0)
}

pub(super) fn low64(v: u128) -> u64 {
    u64::try_from(v & u128::from(u64::MAX)).unwrap_or(0)
}

pub(super) fn half_to_f64(raw: u128) -> f64 {
    let bits = low32(raw);
    let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exponent = i32::try_from((bits >> 10) & 0x1F).unwrap_or(0);
    let mantissa = f64::from(bits & 0x3FF);
    sign * match exponent {
        0 => mantissa * 2_f64.powi(-24),
        31 if mantissa == 0.0 => f64::INFINITY,
        31 => f64::NAN,
        _ => (1.0 + mantissa / 1024.0) * 2_f64.powi(exponent - 15),
    }
}

/// The binary128 closest to `magnitude`, exact up to 113 significant bits.
#[must_use]
pub fn quad_from_int(negative: bool, magnitude: u128) -> u128 {
    let sign = u128::from(negative) << 127;
    if magnitude == 0 {
        return sign;
    }
    let top = 127 - magnitude.leading_zeros();
    let fraction = if top <= 112 {
        magnitude << (112 - top)
    } else {
        magnitude >> (top - 112)
    } & ((1 << 112) - 1);
    sign | (u128::from(16383 + top) << 112) | fraction
}

#[must_use]
/// The quadruple precision bits of a double.
pub fn quad_from_f64(v: f64) -> u128 {
    let bits = v.to_bits();
    let sign = u128::from(bits >> 63) << 127;
    let exponent = (bits >> 52) & 0x7FF;
    let fraction = u128::from(bits & ((1 << 52) - 1));
    match exponent {
        0 if fraction == 0 => sign,
        // A subnormal `f64` is normal in binary128.
        0 => {
            let top = 127 - fraction.leading_zeros();
            let rest = (fraction << (112 - top)) & ((1 << 112) - 1);
            sign | (u128::from(16383 - 1074 + top) << 112) | rest
        }
        0x7FF => sign | (0x7FFF << 112) | (fraction << 60),
        e => sign | (u128::from(e + 16383 - 1023) << 112) | (fraction << 60),
    }
}

/// Widens an 80-bit extended float to binary128. Exact: same exponent, and the
/// 63 fraction bits fit in 112. The explicit integer bit is implied there.
pub(super) fn quad_from_f80(raw: u128) -> u128 {
    let sign_exponent = raw >> 64;
    let fraction = raw & ((1 << 63) - 1);
    (sign_exponent << 112) | (fraction << 49)
}

/// Nearest `f64`, for display.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn quad_to_f64(raw: u128) -> f64 {
    let exponent = i32::try_from((raw >> 112) & 0x7FFF).unwrap_or(0);
    let sign = if raw >> 127 == 0 { 1.0 } else { -1.0 };
    let fraction = raw & ((1 << 112) - 1);
    if exponent == 0x7FFF {
        return if fraction == 0 {
            sign * f64::INFINITY
        } else {
            f64::NAN
        };
    }
    let significand = fraction as f64 * 2_f64.powi(-112) + f64::from(u8::from(exponent != 0));
    let power = exponent.max(1) - 16383;
    // Two steps, so a huge exponent does not overflow before scaling.
    sign * significand * 2_f64.powi(power / 2) * 2_f64.powi(power - power / 2)
}

pub(super) fn uuid_text(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(36);
    for (i, byte) in bytes.iter().enumerate() {
        if matches!(i, 4 | 6 | 8 | 10) {
            out.push('-');
        }
        for nibble in [byte >> 4, byte & 0xF] {
            out.extend(char::from_digit(u32::from(nibble), 16));
        }
    }
    out
}

/// Seconds since 1970 for a DOS date and time. All zeros means "unset".
pub(super) fn dos_time(raw: u32) -> Result<i128, ParseError> {
    if raw == 0 {
        return Ok(0);
    }
    let (time, date) = (i64::from(raw & 0xFFFF), i64::from(raw >> 16));
    let (second, minute, hour) = ((time & 31) * 2, (time >> 5) & 63, time >> 11);
    let (day, month, year) = (date & 31, (date >> 5) & 15, 1980 + (date >> 9));
    if !(1..=12).contains(&month) || day == 0 || hour > 23 || minute > 59 || second > 59 {
        return Err(ParseError::InvalidValue);
    }
    // Days from 1970-01-01 in the proleptic Gregorian calendar.
    let y = year - i64::from(month <= 2);
    let era = y / 400;
    let year_of_era = y - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    Ok(i128::from(
        days * 86_400 + hour * 3600 + minute * 60 + second,
    ))
}

pub(super) fn decode_text(encoding: TextEncoding, raw: Vec<u8>) -> Result<Value, LunitteError> {
    let bad = || LunitteError::from(ParseError::InvalidValue);
    let text = match encoding {
        TextEncoding::Utf8 => String::from_utf8(raw).map_err(|_| bad())?,
        TextEncoding::Ascii if raw.is_ascii() => String::from_utf8(raw).map_err(|_| bad())?,
        TextEncoding::Ascii => return Err(bad()),
        TextEncoding::Latin1 => raw.iter().map(|b| char::from(*b)).collect(),
        TextEncoding::Utf16(order) => {
            if !raw.len().is_multiple_of(2) {
                return Err(bad());
            }
            let units: Vec<u16> = raw
                .chunks_exact(2)
                .map(|c| match order {
                    Endianness::Little => u16::from_le_bytes([c[0], c[1]]),
                    Endianness::Big => u16::from_be_bytes([c[0], c[1]]),
                })
                .collect();
            String::from_utf16(&units).map_err(|_| bad())?
        }
    };
    Ok(Value::Str(Arc::new(text)))
}

pub(super) fn is_u8(ty: &TypeExpr) -> bool {
    matches!(ty, TypeExpr::Path(p) if p.last().is_some_and(|n| n == "u8"))
}
