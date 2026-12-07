//! Fills Word (`.docx`) and Excel (`.xlsx`) templates from JSON.
//!
//! The template is an ordinary document that someone designed in Word or Excel, with
//! `{{name}}` placeholders where values go. Only the text of the document's XML parts is
//! rewritten: styles, headers, formulas, charts, images and every other part are copied
//! byte for byte, so the result looks like the template.
//!
//! Placeholders: `{{name}}`, `{{customer.address.city}}`, `{{lines.0.amount}}`, with optional
//! filters `|upper`, `|lower`, `|number` (two decimals). In Word a table row containing
//! `{{#each lines}}` is repeated once per item of `lines`; inside it `{{item.field}}`,
//! `{{item}}` and `{{index}}` (from 1) refer to the current item. In Excel a cell that is
//! exactly `{{total|number}}` (or whose value is a JSON number) becomes a number, anything
//! else becomes text, and the workbook recalculates when opened.
//!
//! Not supported: images, `{{#if}}`, loops inside nested tables, and row loops in Excel (rows
//! would shift and formulas would no longer point at the right cells).

#[allow(unused_imports)]
use regex::Regex;
#[allow(unused_imports)]
use serde_json::Value;
#[allow(unused_imports)]
use std::collections::BTreeSet;
#[allow(unused_imports)]
use std::io::{Read, Write};
#[allow(unused_imports)]
use std::path::Path;
#[allow(unused_imports)]
use std::sync::OnceLock;

mod fill;
mod patterns;
#[allow(unused_imports)]
pub use self::fill::*;
#[allow(unused_imports)]
pub use self::patterns::*;
