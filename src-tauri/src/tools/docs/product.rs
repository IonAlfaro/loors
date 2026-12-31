//! The price a shop publishes for search engines, which is easier to trust than the text of its
//! page, full of crossed-out prices, instalments and other products.

use regex::Regex;
use serde_json::Value;

/// Variants of a product and related products can be hundreds; the first ones are what the page sells.
const MAX_OFFERS: usize = 8;

/// The products and prices in the structured data of a page, one per line, or nothing.
pub fn extract_product_prices(html: &str) -> String {
    let mut lines = Vec::new();
    let scripts = Regex::new(
        r#"(?is)<script\b[^>]*type\s*=\s*["']?application/ld\+json[^>]*>(.*?)</script\s*>"#,
    )
    .expect("static regex is valid");
    for script in scripts.captures_iter(html) {
        if let Ok(data) = serde_json::from_str::<Value>(script[1].trim()) {
            collect_products(&data, 0, &mut lines);
        }
    }
    if lines.is_empty() {
        lines.extend(meta_price(html));
    }
    lines.dedup();
    lines.truncate(MAX_OFFERS);
    if lines.is_empty() {
        return String::new();
    }
    format!(
        "[Prices the shop publishes in the data of this page]\n{}\n\n",
        lines.join("\n")
    )
}

fn is_a(data: &Value, wanted: &str) -> bool {
    match &data["@type"] {
        Value::String(kind) => kind.ends_with(wanted),
        Value::Array(kinds) => kinds
            .iter()
            .any(|kind| kind.as_str().is_some_and(|kind| kind.ends_with(wanted))),
        _ => false,
    }
}

fn text(value: &Value) -> String {
    let text = match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    };
    let text = super::limits::decode_xml_entities(&text);
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn collect_products(data: &Value, depth: usize, lines: &mut Vec<String>) {
    if depth > 12 || lines.len() >= MAX_OFFERS {
        return;
    }
    match data {
        Value::Array(items) => {
            for item in items {
                collect_products(item, depth + 1, lines);
            }
        }
        Value::Object(fields) => {
            if is_a(data, "Product") {
                let name = text(&data["name"]);
                match &data["offers"] {
                    Value::Array(offers) => {
                        lines.extend(offers.iter().filter_map(|offer| offer_line(&name, offer)))
                    }
                    offer => lines.extend(offer_line(&name, offer)),
                }
            } else {
                for value in fields.values() {
                    collect_products(value, depth + 1, lines);
                }
            }
            if let Some(variants) = fields.get("hasVariant") {
                collect_products(variants, depth + 1, lines);
            }
        }
        _ => {}
    }
}

fn offer_line(name: &str, offer: &Value) -> Option<String> {
    let detail = match &offer["priceSpecification"] {
        Value::Array(details) => details.first().unwrap_or(&Value::Null),
        detail => detail,
    };
    let first = |fields: &[&Value]| fields.iter().map(|v| text(v)).find(|v| !v.is_empty());
    let price = first(&[&offer["price"], &detail["price"], &offer["lowPrice"]])?;
    let currency = first(&[&offer["priceCurrency"], &detail["priceCurrency"]]).unwrap_or_default();
    let from = if offer["price"].is_null() && !offer["lowPrice"].is_null() {
        "from "
    } else {
        ""
    };
    let mut line = format!("- {name}: {from}{price} {currency}");
    let availability = text(&offer["availability"]);
    if let Some(state) = availability.rsplit('/').next().filter(|s| !s.is_empty()) {
        line.push_str(&format!(", {state}"));
    }
    if let Some(seller) = first(&[&offer["seller"]["name"]]) {
        line.push_str(&format!(", sold by {seller}"));
    }
    Some(line)
}

/// `<meta property="product:price:amount" content="249.00">`, which many small shops have instead.
fn meta_price(html: &str) -> Option<String> {
    let content = |property: &str| {
        let tag = Regex::new(&format!(
            r#"(?is)<meta\b[^>]*\b(?:property|name|itemprop)\s*=\s*["']{property}["'][^>]*>"#
        ))
        .expect("the property is plain text");
        let value =
            Regex::new(r#"(?is)\bcontent\s*=\s*["']([^"']*)["']"#).expect("static regex is valid");
        let found = value.captures(tag.find(html)?.as_str())?[1]
            .trim()
            .to_string();
        (!found.is_empty()).then_some(found)
    };
    let price = ["product:price:amount", "og:price:amount", "price"]
        .into_iter()
        .find_map(content)?;
    let currency = [
        "product:price:currency",
        "og:price:currency",
        "priceCurrency",
    ]
    .into_iter()
    .find_map(content)
    .unwrap_or_default();
    Some(format!("- this product: {price} {currency}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(data: &str) -> String {
        format!(r#"<html><script type="application/ld+json">{data}</script><p>Was 399 €</p>"#)
    }

    #[test]
    fn reads_the_price_of_the_product_wherever_the_shop_puts_it() {
        for (data, line) in [
            (
                r#"{"@type":"Product","name":"XM5 &amp; case","offers":{"@type":"Offer","price":"249.00","priceCurrency":"EUR","availability":"https://schema.org/InStock"}}"#,
                "- XM5 & case: 249.00 EUR, InStock",
            ),
            (
                r#"{"@graph":[{"@type":"WebPage"},{"@type":["Product"],"name":"A","offers":[{"priceSpecification":[{"price":12.5,"priceCurrency":"USD"}],"seller":{"name":"Shop"}}]}]}"#,
                "- A: 12.5 USD, sold by Shop",
            ),
            (
                r#"{"@type":"ProductGroup","hasVariant":[{"@type":"Product","name":"Red","offers":{"price":5,"priceCurrency":"EUR"}}]}"#,
                "- Red: 5 EUR",
            ),
            (
                r#"{"@type":"Product","name":"B","offers":{"@type":"AggregateOffer","lowPrice":"80","highPrice":"99","priceCurrency":"EUR"}}"#,
                "- B: from 80 EUR",
            ),
        ] {
            let found = extract_product_prices(&page(data));
            assert!(found.lines().any(|l| l == line), "{data}\n{found}");
        }
    }

    #[test]
    fn uses_the_meta_tags_when_there_is_no_other_data_and_says_nothing_without_a_price() {
        let tags = r#"<meta property="product:price:amount" content="19,90"><meta content="EUR" property="product:price:currency">"#;
        assert!(extract_product_prices(tags).contains("- this product: 19,90 EUR"));
        assert_eq!(extract_product_prices(&page("{broken")), "");
        assert_eq!(
            extract_product_prices(&page(r#"{"@type":"Product","name":"C"}"#)),
            ""
        );
    }
}
