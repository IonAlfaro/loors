use super::*;
use serde_json::json;

#[test]
fn spanish_ids_are_checked_by_their_control_character() {
    assert!(
        valid_nif("12345678Z")
            && valid_nif("12345678z")
            && !valid_nif("12345678A")
            && !valid_nif("1234567Z")
    );
    assert!(
        valid_nie("X1234567L")
            && valid_nie("Y1234567X")
            && !valid_nie("X1234567A")
            && !valid_nie("A1234567L")
    );
    assert!(
        valid_cif("A58818501")
            && valid_cif("B12345674")
            && valid_cif("Q2826000H")
            && !valid_cif("A58818502")
            && !valid_cif("Z58818501")
    );
}

#[test]
fn ibans_cards_and_dates_follow_their_standards() {
    assert!(
        valid_iban("ES91 2100 0418 4502 0005 1332")
            && valid_iban("GB82WEST12345698765432")
            && valid_iban("DE89370400440532013000")
    );
    assert!(
        !valid_iban("ES91 2100 0418 4502 0005 1333")
            && !valid_iban("ES91")
            && !valid_iban("1234567890123456")
    );
    assert!(
        valid_luhn("4539 1488 0343 6467")
            && valid_luhn("79927398713")
            && !valid_luhn("79927398710")
            && !valid_luhn("abc")
    );
    assert_eq!(parse_date("2024-02-29", "iso"), Some((2024, 2, 29)));
    assert_eq!(parse_date("29/02/2023", "dmy"), None);
    assert_eq!(parse_date("31/04/2025", "dmy"), None);
    assert_eq!(parse_date("03/31/2025", "mdy"), Some((2025, 3, 31)));
    assert_eq!(parse_date("25-03-01", "iso"), None);
}

#[test]
fn numbers_are_read_in_spanish_and_english_notation() {
    for (text, expected) in [
        ("1234.56", 1234.56),
        ("1.234,56", 1234.56),
        ("1,234.56", 1234.56),
        ("1234,56", 1234.56),
        ("12,5", 12.5),
        ("€ 1.000,00", 1000.0),
        ("-3", -3.0),
    ] {
        assert_eq!(parse_number(&json!(text)), Some(expected), "{text}");
    }
    assert_eq!(parse_number(&json!(7.5)), Some(7.5));
    assert_eq!(parse_number(&json!("abc")), None);
    assert_eq!(parse_number(&json!(null)), None);
}

#[test]
fn a_whole_invoice_is_checked_and_every_failure_is_reported() {
    let rules = parse_rules(
        r#"[
            {"field":"supplier.nif","check":"spanish_id"},
            {"field":"iban","check":"iban"},
            {"field":"date","check":"date","format":"dmy","max":"2030-01-01"},
            {"check":"sum","fields":["base","iva"],"equals":"total","tolerance":0.01},
            {"field":"total","check":"range","min":0,"max":50000},
            {"field":"currency","check":"enum","values":["EUR","USD"]},
            {"field":"po","check":"regex","pattern":"^PO-\\d{4}$","optional":true}
        ]"#,
    )
    .unwrap();
    let good = json!({"supplier":{"nif":"B12345674"},"iban":"ES9121000418450200051332","date":"31/03/2025","base":"100,00","iva":"21,00","total":"121,00","currency":"eur"});
    assert!(evaluate(&good, &rules).is_empty());
    let bad = json!({"supplier":{"nif":"B12345675"},"iban":"ES9121000418450200051333","date":"31/02/2025","base":100,"iva":21,"total":130,"currency":"GBP","po":"X"});
    let failures = evaluate(&bad, &rules);
    let checks: Vec<&str> = failures.iter().map(|f| f.check.as_str()).collect();
    assert_eq!(
        checks,
        ["spanish_id", "iban", "date", "sum", "enum", "regex"]
    );
    assert!(
        failures[3].message.contains("121.00") && failures[3].message.contains("130.00"),
        "{}",
        failures[3].message
    );
    assert!(describe(&failures).lines().count() == 6);
}

#[test]
fn missing_values_fail_unless_optional_and_bad_rules_are_refused() {
    let data = json!({"a": "", "b": null});
    let rules = parse_rules(r#"[{"field":"a","check":"iban"},{"field":"missing","check":"nif","optional":true},{"field":"b","check":"required","optional":true},{"field":"c","check":"date","message":"Invoice date needed"}]"#).unwrap();
    let failures = evaluate(&data, &rules);
    assert_eq!(
        failures
            .iter()
            .map(|f| f.field.as_str())
            .collect::<Vec<_>>(),
        ["a", "b", "c"]
    );
    assert_eq!(failures[2].message, "Invoice date needed");
    assert!(parse_rules("").unwrap().is_empty());
    assert!(
        parse_rules("{}").is_err()
            && parse_rules("[{\"check\":\"nope\"}]")
                .unwrap_err()
                .contains("unknown check")
            && parse_rules("[{}]").is_err()
            && parse_rules("[").is_err()
    );
    let nested = json!({"lines":[{"amount":"5"},{"amount":"x"}]});
    let rule = parse_rules(r#"[{"field":"lines.1.amount","check":"number"},{"field":"lines.0.amount","check":"number"}]"#).unwrap();
    assert_eq!(evaluate(&nested, &rule).len(), 1);
}

#[test]
fn us_identifiers_follow_their_published_rules() {
    assert!(valid_ssn("123-45-6789") && valid_ssn("123456789"));
    assert!(
        !valid_ssn("000-12-3456")
            && !valid_ssn("666-12-3456")
            && !valid_ssn("900-12-3456")
            && !valid_ssn("123-00-6789")
            && !valid_ssn("123-45-0000")
            && !valid_ssn("12-345-6789")
    );
    assert!(
        valid_ein("12-3456789")
            && !valid_ein("00-1234567")
            && !valid_ein("07-1234567")
            && !valid_ein("123456-789")
    );
    assert!(
        valid_us_routing("021000021")
            && valid_us_routing("011401533")
            && !valid_us_routing("021000022")
    );
    assert!(
        valid_us_zip("90210")
            && valid_us_zip("90210-1234")
            && !valid_us_zip("9021")
            && !valid_us_zip("90210-12")
    );
    assert!(
        valid_us_phone("(415) 555-2671")
            && valid_us_phone("+1 415-555-2671")
            && !valid_us_phone("(015) 555-2671")
            && !valid_us_phone("555-2671")
    );
    assert!(valid_us_state("ca") && valid_us_state("DC") && !valid_us_state("ZZ"));
}

#[test]
fn a_us_invoice_is_checked_with_us_rules() {
    let rules = parse_rules(r#"[{"field":"ein","check":"ein"},{"field":"routing","check":"us_routing"},{"field":"state","check":"us_state"},{"field":"zip","check":"us_zip"},{"field":"date","check":"date","format":"mdy"}]"#).unwrap();
    assert!(evaluate(&json!({"ein":"12-3456789","routing":"021000021","state":"NY","zip":"10001","date":"11/30/2026"}), &rules).is_empty());
    assert_eq!(evaluate(&json!({"ein":"00-3456789","routing":"021000022","state":"ZZ","zip":"1","date":"30/11/2026"}), &rules).len(), 5);
}

#[test]
fn tax_ids_are_checked_per_country() {
    assert_eq!(valid_tax_id("ES", "12345678Z"), Some(true));
    assert_eq!(valid_tax_id("US", "12-3456789"), Some(true));
    assert_eq!(valid_tax_id("US", "00-3456789"), Some(false));
    assert_eq!(
        valid_tax_id("FR", "732 829 320"),
        Some(true),
        "a SIREN passes Luhn"
    );
    assert_eq!(valid_tax_id("FR", "732 829 321"), Some(false));
    assert_eq!(valid_tax_id("DE", "DE123456789"), Some(true));
    assert_eq!(valid_tax_id("GB", "GB123456789"), Some(true));
    assert_eq!(valid_tax_id("MX", "XAXX010101000"), Some(true));
    assert_eq!(valid_tax_id("BR", "11.222.333/0001-81"), Some(true), "CNPJ");
    assert_eq!(valid_tax_id("BR", "11.222.333/0001-82"), Some(false));
    assert_eq!(valid_tax_id("BR", "529.982.247-25"), Some(true), "CPF");
    assert_eq!(valid_tax_id("BR", "111.111.111-11"), Some(false));
    assert_eq!(valid_tax_id("JP", "x"), None);
}

#[test]
fn a_pack_combines_a_pattern_with_a_checksum() {
    let aba =
        json!({"regex": r"^\d{9}$", "checksum": "weighted", "weights": [1, 7, 3], "modulus": 10});
    assert!(check_pack(&aba, "021000021").is_ok());
    assert!(check_pack(&aba, "021000022").is_err());
    assert!(check_pack(&aba, "12345").is_err());
    let luhn =
        json!({"regex": r"^\d{16}$", "checksum": "luhn", "strip": " -", "message": "bad card"});
    assert!(check_pack(&luhn, "4539 1488 0343 6467").is_ok());
    assert_eq!(
        check_pack(&luhn, "4539 1488 0343 6468").unwrap_err(),
        "bad card"
    );
    assert!(check_pack(&json!({"checksum": "magic"}), "1").is_err());
}

#[test]
fn rules_naming_an_unsupported_country_or_missing_pack_are_refused_up_front() {
    assert!(parse_rules(r#"[{"field":"a","check":"tax_id","country":"JP"}]"#).is_err());
    assert!(parse_rules(r#"[{"field":"a","check":"tax_id"}]"#).is_err());
    assert!(parse_rules(r#"[{"field":"a","check":"tax_id","country":"de"}]"#).is_ok());
    assert!(parse_rules(r#"[{"field":"a","check":"pack","name":"no-such-pack-xyz"}]"#).is_err());
}
