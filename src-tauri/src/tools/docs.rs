//! Reading documents as text or Markdown, and comparing them.

mod compare_html;
mod markdown;
mod pdf_layout;
mod pdf_ocr;
mod product;
mod read;
#[cfg(test)]
mod tests;
pub use self::compare_html::*;
pub(crate) use self::markdown::{is_date_code, unescape_text};
pub use self::product::*;
pub use self::read::*;
