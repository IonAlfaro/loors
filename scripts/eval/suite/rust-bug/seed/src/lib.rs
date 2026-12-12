//! Parses durations such as `90s`, `5m`, `1h30m` or `2h5m10s` into seconds.

#[derive(Debug, PartialEq, Eq)]
pub enum ParseError {
    Empty,
    BadNumber,
    UnknownUnit(char),
}

pub fn parse_duration(text: &str) -> Result<u64, ParseError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(ParseError::Empty);
    }
    let mut total = 0;
    let mut number = String::new();
    for ch in text.chars() {
        if ch.is_ascii_digit() {
            number.push(ch);
            continue;
        }
        let value: u64 = number.parse().map_err(|_| ParseError::BadNumber)?;
        total = match ch {
            'h' => value * 3600,
            'm' => value * 60,
            's' => value,
            other => return Err(ParseError::UnknownUnit(other)),
        };
        number.clear();
    }
    if !number.is_empty() {
        return Err(ParseError::BadNumber);
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_units() {
        assert_eq!(parse_duration("90s"), Ok(90));
        assert_eq!(parse_duration("5m"), Ok(300));
    }

    #[test]
    fn combined_units() {
        assert_eq!(parse_duration("1h30m"), Ok(5400));
    }

    #[test]
    fn errors() {
        assert_eq!(parse_duration(""), Err(ParseError::Empty));
        assert_eq!(parse_duration("5x"), Err(ParseError::UnknownUnit('x')));
    }
}
