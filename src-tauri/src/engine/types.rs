#[allow(unused_imports)]
use serde::ser::SerializeStruct;
#[allow(unused_imports)]
use serde::{Deserialize, Deserializer, Serialize, Serializer};
#[allow(unused_imports)]
use serde_json::Value;
#[allow(unused_imports)]
use std::collections::HashMap;
#[allow(unused_imports)]
use std::sync::OnceLock;

mod graph;
mod research;
#[allow(unused_imports)]
pub use self::graph::*;
#[allow(unused_imports)]
pub use self::research::*;
