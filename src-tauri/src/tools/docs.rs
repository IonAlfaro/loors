#[allow(unused_imports)]
use regex::Regex;
#[allow(unused_imports)]
use std::collections::HashMap;
#[allow(unused_imports)]
use std::fs::{self, File};
#[allow(unused_imports)]
use std::io::{Read, Write};
#[allow(unused_imports)]
use std::path::Path;
#[allow(unused_imports)]
use zip::ZipArchive;

mod compare_html;
mod limits;
mod pdf_ocr;
#[cfg(test)]
mod tests;
#[allow(unused_imports)]
pub use self::compare_html::*;
#[allow(unused_imports)]
pub use self::limits::*;
#[allow(unused_imports)]
pub use self::pdf_ocr::*;
