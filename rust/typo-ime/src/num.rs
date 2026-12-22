//! Python's float arithmetic where the decoder's output depends on it, so results stay those of
//! the Python decoder this crate replaced.

/// `round(x, digits)`: the decimal correctly rounded, half to even, read back as a float.
pub fn round_to(x: f64, digits: usize) -> f64 {
    format!("{x:.digits$}")
        .parse()
        .expect("a formatted float parses")
}

/// `round(x)` for a float: half to even.
pub fn round_int(x: f64) -> i64 {
    x.round_ties_even() as i64
}

/// `sum()` of floats since Python 3.12: Neumaier's compensated summation.
pub fn fsum(values: impl IntoIterator<Item = f64>) -> f64 {
    let mut total = 0.0f64;
    let mut c = 0.0f64;
    for x in values {
        let t = total + x;
        if total.abs() >= x.abs() {
            c += (total - t) + x;
        } else {
            c += (x - t) + total;
        }
        total = t;
    }
    if c != 0.0 && c.is_finite() {
        total += c;
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounds_like_python() {
        assert_eq!(round_to(0.0625, 3), 0.062);
        assert_eq!(round_to(0.1875, 3), 0.188);
        assert_eq!(round_to(1.23456789, 4), 1.2346);
        assert_eq!(round_int(2.5), 2);
        assert_eq!(round_int(3.5), 4);
        assert_eq!(round_int(-0.5), 0);
    }

    #[test]
    fn sums_with_compensation() {
        // sum([0.1] * 10) is 1.0 in Python 3.12 and later, 0.9999999999999999 before.
        assert_eq!(fsum([0.1; 10]), 1.0);
        assert_eq!(fsum([1e100, 1.0, -1e100, 1.0]), 2.0);
        assert_eq!(fsum([]), 0.0);
    }
}
