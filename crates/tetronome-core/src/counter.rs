//! Session tick counter display.
//!
//! Below one million: plain integer with separators. Above: three significant
//! figures and a suffix, truncated rather than rounded so the display never
//! claims a milestone that has not been reached.

/// Widest string [`format_count`] produces above one million (`"1.01M"`).
/// Renderers should right-align in a box this wide so the counter never
/// causes layout jitter.
pub const COMPACT_WIDTH: usize = 5;

const SUFFIXES: [char; 4] = ['M', 'B', 'T', 'Q'];

pub fn format_count(n: u64) -> String {
    if n < 1_000_000 {
        return with_separators(n);
    }
    let digits = n.ilog10() + 1;
    let group = ((digits - 1) / 3) as usize; // 2 = millions
    let Some(&suffix) = SUFFIXES.get(group - 2) else {
        // Beyond quadrillions; unreachable in practice. Floor at the top.
        return "999Q".to_string();
    };
    let sig = n / 10u64.pow(digits - 3);
    let int_digits = (digits - 3 * group as u32) as usize;
    let sig = sig.to_string();
    if int_digits == 3 {
        format!("{sig}{suffix}")
    } else {
        format!("{}.{}{suffix}", &sig[..int_digits], &sig[int_digits..])
    }
}

fn with_separators(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_below_a_million() {
        assert_eq!(format_count(0), "0");
        assert_eq!(format_count(999), "999");
        assert_eq!(format_count(1_000), "1,000");
        assert_eq!(format_count(86_400), "86,400");
        assert_eq!(format_count(999_999), "999,999");
    }

    #[test]
    fn compact_above_a_million() {
        assert_eq!(format_count(1_000_000), "1.00M");
        assert_eq!(format_count(1_010_000), "1.01M");
        assert_eq!(format_count(10_100_000), "10.1M");
        assert_eq!(format_count(101_000_000), "101M");
        assert_eq!(format_count(1_010_000_000), "1.01B");
        assert_eq!(format_count(2_500_000_000_000), "2.50T");
        assert_eq!(format_count(999_999_999_999_999_999), "999Q");
        assert_eq!(format_count(u64::MAX), "999Q");
    }

    #[test]
    fn truncates_instead_of_rounding() {
        assert_eq!(format_count(1_999_999), "1.99M");
        assert_eq!(format_count(999_999_999), "999M");
    }

    #[test]
    fn compact_width_is_bounded() {
        for n in [1_000_000, 12_345_678, 123_456_789, 9_876_543_210, u64::MAX] {
            assert!(format_count(n).len() <= COMPACT_WIDTH, "{n}");
        }
    }
}
