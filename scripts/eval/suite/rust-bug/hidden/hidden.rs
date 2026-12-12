use durations::{parse_duration, ParseError};

#[test]
fn hidden_cases() {
    assert_eq!(parse_duration("2h5m10s"), Ok(7510));
    assert_eq!(parse_duration(" 1m1s "), Ok(61));
    assert_eq!(parse_duration("10"), Err(ParseError::BadNumber));
    assert_eq!(parse_duration("m"), Err(ParseError::BadNumber));
}
