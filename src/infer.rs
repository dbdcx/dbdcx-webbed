//! The records and columns of `read_xml`, `read_html`, `parse_xml` and `parse_html`, as upstream infers them: the
//! records are elements, their attributes and child elements are the columns.
//!
//! The rules of records, columns, `force_list` and the lexical types follow upstream's xml_schema_inference.cpp and
//! xml_numeric_lexeme.cpp (duckdb_webbed, MIT License, Copyright (c) 2024-2026 Teague Sterling). Nested elements, which
//! are structs upstream, are JSON here.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use dbdcx::Error;
use dbdcx::arrow_array::builder::{
    ArrayBuilder, BooleanBuilder, Date32Builder, Float64Builder, Int32Builder, Int64Builder, ListBuilder,
    StringBuilder, Time64MicrosecondBuilder, TimestampMicrosecondBuilder,
};
use dbdcx::arrow_array::{ArrayRef, RecordBatch};
use dbdcx::arrow_schema::{DataType, Field, Schema, SchemaRef, TimeUnit};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json};

use crate::dom::{Document, Id, NodeRef};
use crate::xpath::{Namespaces, XPath};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AttrMode {
    /// A column per attribute, named after it
    #[default]
    Columns,
    /// The same, with `attr_prefix` before the name
    Prefixed,
    /// No attributes
    Discard,
}

/// The options of a call.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Options {
    pub record_element: Option<String>,
    pub root_element: Option<String>,
    pub all_varchar: bool,
    pub attr_mode: AttrMode,
    pub attr_prefix: String,
    pub force_list: Vec<String>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            record_element: None,
            root_element: None,
            all_varchar: false,
            attr_mode: AttrMode::Columns,
            attr_prefix: "@".to_owned(),
            force_list: vec![],
        }
    }
}

/// The key of the text of an element that also has attributes or children, in its JSON object.
const TEXT_KEY: &str = "#text";

impl Options {
    pub fn attr_mode(value: &str) -> Result<AttrMode, Error> {
        match value {
            "columns" => Ok(AttrMode::Columns),
            "prefixed" => Ok(AttrMode::Prefixed),
            "discard" => Ok(AttrMode::Discard),
            _ => Err(Error::new(format!(
                "attr_mode is '{value}' instead of 'columns', 'prefixed' or 'discard'"
            ))),
        }
    }

    /// Checks the entries of `force_list`: element names, or paths of them relative to the record.
    pub fn check_force_list(&self) -> Result<(), Error> {
        for entry in &self.force_list {
            let path = entry
                .strip_prefix("//")
                .or_else(|| entry.strip_prefix("./"))
                .unwrap_or(entry);
            if entry.starts_with('/') && !entry.starts_with("//") {
                return Err(Error::new(format!(
                    "force_list path '{entry}' is absolute. Paths are relative to the record element, e.g. \
                     'parent/child', or use '//child' to match at any depth"
                )));
            }
            if path.is_empty() || !path.split('/').all(crate::json::is_xml_name) {
                return Err(Error::new(format!(
                    "force_list path '{entry}' is not supported. Use element names separated by '/', optionally \
                     prefixed with '//' to match at any depth"
                )));
            }
        }
        Ok(())
    }

    /// Whether an element at this path relative to the record, e.g. `tags/tag`, is always a list.
    fn forced(&self, path: &str) -> bool {
        let name = path.rsplit('/').next().unwrap_or(path);
        self.force_list.iter().any(|entry| {
            if let Some(rest) = entry.strip_prefix("//") {
                path == rest || path.ends_with(&format!("/{rest}"))
            } else if let Some(rest) = entry.strip_prefix("./") {
                path == rest
            } else if entry.contains('/') {
                path == entry
            } else {
                name == entry
            }
        })
    }
}

/// The SQL type of a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Type {
    Varchar,
    Boolean,
    Integer,
    Bigint,
    Double,
    Date,
    Timestamp,
    Time,
}

impl Type {
    fn data_type(self) -> DataType {
        match self {
            Type::Varchar => DataType::Utf8,
            Type::Boolean => DataType::Boolean,
            Type::Integer => DataType::Int32,
            Type::Bigint => DataType::Int64,
            Type::Double => DataType::Float64,
            Type::Date => DataType::Date32,
            Type::Timestamp => DataType::Timestamp(TimeUnit::Microsecond, None),
            Type::Time => DataType::Time64(TimeUnit::Microsecond),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Source {
    /// An attribute of the record, by its name as written
    Attribute(String),
    /// Child elements of the record, by their local name
    Element(String),
    /// The text of the record itself, for records without attributes and children
    Text,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Shape {
    Scalar(Type),
    List(Type),
    /// An object per element, or an array of them
    Json {
        list: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Column {
    pub name: String,
    pub source: Source,
    pub shape: Shape,
}

impl Column {
    fn field(&self) -> Field {
        match self.shape {
            Shape::Scalar(kind) => Field::new(&self.name, kind.data_type(), true),
            Shape::List(kind) => Field::new(
                &self.name,
                DataType::List(Arc::new(Field::new("element", kind.data_type(), true))),
                true,
            ),
            Shape::Json { .. } => Field::new(&self.name, DataType::Utf8, true).with_metadata(
                std::collections::HashMap::from([("dbdcx:type".to_owned(), "JSON".to_owned())]),
            ),
        }
    }
}

/// The columns of a call, and the paths below the records whose elements are always JSON arrays.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Columns {
    pub columns: Vec<Column>,
    pub lists: BTreeSet<String>,
}

impl Columns {
    pub fn schema(&self, filename: Option<&str>) -> Schema {
        let mut fields: Vec<Field> = self.columns.iter().map(Column::field).collect();
        if let Some(filename) = filename {
            fields.push(Field::new(filename, DataType::Utf8, true));
        }
        Schema::new(fields)
    }
}

/// The local name of an element.
fn local(document: &Document, id: Id) -> &str {
    document.element(id).map_or("", |element| &element.name.local)
}

/// Whether an element has this name: its local name, or its name as written if the name has a prefix.
fn named(document: &Document, id: Id, name: &str) -> bool {
    document.element(id).is_some_and(|element| match name.contains(':') {
        true => element.name.qualified() == name,
        false => *element.name.local == *name,
    })
}

/// The outermost elements below and with `id` that `matches` accepts, in document order.
fn outermost(document: &Document, id: Id, matches: &mut dyn FnMut(Id, &[&str]) -> bool) -> Vec<Id> {
    let mut found = vec![];
    // The elements to visit, with the names of the path to them
    let mut pending: Vec<(Id, usize)> = vec![(id, 0)];
    let mut names: Vec<&str> = vec![];
    while let Some((current, depth)) = pending.pop() {
        names.truncate(depth);
        names.push(local(document, current));
        if matches(current, &names) {
            found.push(current);
            continue;
        }
        let children: Vec<Id> = document.element_children(current).collect();
        pending.extend(children.into_iter().rev().map(|child| (child, depth + 1)));
    }
    found
}

/// The record elements of a document.
pub fn records(document: &Document, options: &Options) -> Result<Vec<Id>, Error> {
    let Some(root) = document.root_element() else {
        return Ok(vec![]);
    };
    if let Some(record) = options.record_element.as_deref().filter(|record| !record.is_empty()) {
        let simple = |tag: &str| !tag.contains(['/', '[', '@']);
        let tag = match record.strip_prefix("//") {
            Some(tag) if simple(tag) => Some(tag),
            _ if simple(record) => Some(record),
            _ => None,
        };
        if let Some(tag) = tag {
            return Ok(outermost(document, root, &mut |id, _| named(document, id, tag)));
        }
        if let Some((descendant, steps)) = record_path(record) {
            return Ok(outermost(document, root, &mut |_, names| match descendant {
                true => names.ends_with(&steps),
                false => names == steps.as_slice(),
            }));
        }
        let xpath = XPath::parse(record).map_err(|e| Error::new(format!("record_element '{record}': {e}")))?;
        let namespaces = Namespaces::default().with_document(document);
        let value = xpath.evaluate(document, &namespaces);
        let nodes = crate::xpath::nodes(value.map_err(|e| Error::new(format!("record_element '{record}': {e}")))?);
        let nodes = nodes.map_err(|e| Error::new(format!("record_element '{record}': {e}")))?;
        return Ok(crate::xpath::elements(document, &nodes));
    }
    if let Some(name) = options.root_element.as_deref().filter(|name| !name.is_empty()) {
        let start = std::iter::once(root).chain(document.descendants(root));
        let found = start.into_iter().find(|id| named(document, *id, name));
        let found = found.ok_or_else(|| Error::new(format!("root_element '{name}' matches no element")))?;
        return Ok(document.element_children(found).collect());
    }
    Ok(document.element_children(root).collect())
}

/// A path of element names, `a/b`, `./a/b`, `/a/b` or `//a/b`: whether it matches at any depth, and its names.
fn record_path(record: &str) -> Option<(bool, Vec<&str>)> {
    let (descendant, rest) = match record {
        _ if record.starts_with("//") => (true, &record[2..]),
        _ if record.starts_with("./") => (false, &record[2..]),
        _ if record.starts_with('/') => (false, &record[1..]),
        _ if record.contains('/') => (false, record),
        _ => return None,
    };
    if descendant && !rest.contains('/') {
        return None;
    }
    let steps: Vec<&str> = rest.split('/').collect();
    let valid = steps
        .iter()
        .all(|step| crate::json::is_xml_name(step) && !step.contains(':'));
    valid.then_some((descendant, steps))
}

/// The trimmed text of an element; None if it has none.
fn text(document: &Document, id: Id) -> Option<String> {
    let text = document.string_value(NodeRef::Node(id));
    let text = text.trim_matches([' ', '\t', '\n', '\r']);
    (!text.is_empty()).then(|| text.to_owned())
}

/// What the instances of a column have in common.
#[derive(Default)]
struct Analysis {
    attribute: bool,
    name: String,
    nested: bool,
    repeats: bool,
    samples: Vec<String>,
}

/// The columns of the records of every document, from all of their values.
pub fn infer(documents: &[(&Document, Vec<Id>)], options: &Options) -> Columns {
    let mut analyses: Vec<Analysis> = vec![];
    let mut index: HashMap<(bool, String), usize> = HashMap::new();
    let mut lists = BTreeSet::new();
    let keep_attributes = options.attr_mode != AttrMode::Discard;
    let mut column = |analyses: &mut Vec<Analysis>, attribute: bool, name: &str| -> usize {
        *index.entry((attribute, name.to_owned())).or_insert_with(|| {
            analyses.push(Analysis {
                attribute,
                name: name.to_owned(),
                ..Analysis::default()
            });
            analyses.len() - 1
        })
    };
    let mut own_texts = vec![];
    for (document, records) in documents {
        for &record in records {
            let element = document.element(record).expect("a record is an element");
            if keep_attributes {
                for attribute in &element.attributes {
                    let name = attribute.name.qualified();
                    let at = column(&mut analyses, true, &name);
                    analyses[at].samples.push(attribute.value.clone());
                }
            }
            let mut counts: HashMap<&str, usize> = HashMap::new();
            for child in document.element_children(record) {
                let name = local(document, child);
                let at = column(&mut analyses, false, name);
                let count = counts.entry(name).or_default();
                *count += 1;
                let analysis = &mut analyses[at];
                analysis.repeats |= *count > 1;
                let element = document.element(child).expect("an element");
                let has_children = document.element_children(child).next().is_some();
                analysis.nested |= has_children || (keep_attributes && !element.attributes.is_empty());
                if let Some(text) = text(document, child) {
                    analysis.samples.push(text);
                }
                nested_lists(document, child, name, &mut lists);
            }
            if let Some(text) = text(document, record) {
                own_texts.push(text);
            }
        }
    }
    if analyses.is_empty() {
        // Records without attributes and children are a column of their own text, named after them
        let name = documents
            .iter()
            .find_map(|(document, records)| records.first().map(|record| local(document, *record).to_owned()));
        let kind = infer_type(&own_texts, options.all_varchar);
        let column = Column {
            name: name.unwrap_or_else(|| "text".to_owned()),
            source: Source::Text,
            shape: Shape::Scalar(kind),
        };
        return Columns {
            columns: vec![column],
            lists,
        };
    }
    let element_names: BTreeSet<String> = analyses
        .iter()
        .filter(|a| !a.attribute)
        .map(|a| a.name.clone())
        .collect();
    let columns = analyses.into_iter().map(|analysis| {
        if analysis.attribute {
            let name = match options.attr_mode {
                AttrMode::Prefixed => format!("{}{}", options.attr_prefix, analysis.name),
                _ if element_names.contains(&analysis.name) => format!("{}{}", options.attr_prefix, analysis.name),
                _ => analysis.name.clone(),
            };
            return Column {
                name,
                source: Source::Attribute(analysis.name),
                shape: Shape::Scalar(Type::Varchar),
            };
        }
        let list = analysis.repeats || options.forced(&analysis.name);
        let shape = match (analysis.nested, list) {
            (true, list) => Shape::Json { list },
            (false, true) => Shape::List(infer_type(&analysis.samples, options.all_varchar)),
            (false, false) => Shape::Scalar(infer_type(&analysis.samples, options.all_varchar)),
        };
        Column {
            name: analysis.name.clone(),
            source: Source::Element(analysis.name),
            shape,
        }
    });
    Columns {
        columns: columns.collect(),
        lists,
    }
}

/// Notes the paths below an element whose elements repeat within their parent, so they are always JSON arrays.
fn nested_lists(document: &Document, id: Id, path: &str, lists: &mut BTreeSet<String>) {
    let mut pending = vec![(id, path.to_owned())];
    while let Some((current, path)) = pending.pop() {
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for child in document.element_children(current) {
            *counts.entry(local(document, child)).or_default() += 1;
        }
        for (name, count) in counts {
            let child_path = format!("{path}/{name}");
            if count > 1 {
                lists.insert(child_path.clone());
            }
        }
        for child in document.element_children(current) {
            if document.element_children(child).next().is_some() {
                pending.push((child, format!("{path}/{}", local(document, child))));
            }
        }
    }
}

/// The lexical class of a value, for the type of a column.
fn classify(value: &str) -> Type {
    if integer_reproduces(value) {
        return match value.parse::<i32>() {
            Ok(_) => Type::Integer,
            Err(_) => Type::Bigint,
        };
    }
    if double_reproduces(value) {
        return Type::Double;
    }
    if matches!(
        value.to_ascii_lowercase().as_str(),
        "true" | "false" | "yes" | "no" | "on" | "off"
    ) {
        return Type::Boolean;
    }
    Type::Varchar
}

/// The narrowest type of all values: dates, timestamps and times if every value is one, else numbers, booleans or
/// text.
pub fn infer_type(samples: &[String], all_varchar: bool) -> Type {
    if all_varchar || samples.is_empty() {
        return Type::Varchar;
    }
    for (kind, parse) in [
        (
            Type::Date,
            (|value: &str| parse_date(value).is_some()) as fn(&str) -> bool,
        ),
        (Type::Timestamp, |value: &str| parse_timestamp(value).is_some()),
        (Type::Time, |value: &str| parse_time(value).is_some()),
    ] {
        if samples.iter().all(|sample| parse(sample)) {
            return kind;
        }
    }
    let mut kind: Option<Type> = None;
    for sample in samples {
        let class = classify(sample);
        kind = Some(match (kind, class) {
            (None, class) => class,
            (Some(kind), class) if kind == class => kind,
            (Some(Type::Integer | Type::Bigint), Type::Integer | Type::Bigint) => Type::Bigint,
            (Some(Type::Integer | Type::Bigint | Type::Double), Type::Integer | Type::Bigint | Type::Double) => {
                Type::Double
            }
            _ => return Type::Varchar,
        });
    }
    let kind = kind.unwrap_or(Type::Varchar);
    // An integer that a double does not keep makes a column of numbers text
    if kind == Type::Double
        && !samples
            .iter()
            .all(|sample| double_reproduces(sample) || sample_fits_double(sample))
    {
        return Type::Varchar;
    }
    kind
}

fn sample_fits_double(sample: &str) -> bool {
    sample
        .parse::<i64>()
        .is_ok_and(|integer| (integer as f64) as i64 == integer && integer.abs() < (1 << 53))
}

/// `0`, or an optional `-` then a nonzero digit then digits.
fn canonical_integer(text: &str) -> bool {
    let digits = text.strip_prefix('-').unwrap_or(text);
    match digits.as_bytes() {
        [] => false,
        [b'0'] => digits.len() == text.len(),
        [first, rest @ ..] => (b'1'..=b'9').contains(first) && rest.iter().all(u8::is_ascii_digit),
    }
}

/// Whether a value is a BIGINT that is written as DuckDB writes it.
fn integer_reproduces(text: &str) -> bool {
    canonical_integer(text) && text.parse::<i64>().is_ok()
}

/// The significant digits of a decimal and the exponent of `0.digits`, for comparisons.
fn reduce(text: &str) -> (bool, String, i64) {
    let negative = text.starts_with('-');
    let text = text.trim_start_matches('-');
    let (mantissa, exponent) = match text.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, exponent.parse::<i64>().unwrap_or(0)),
        None => (text, 0),
    };
    let point = mantissa.find('.').unwrap_or(mantissa.len()) as i64;
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let Some(first) = digits.find(|c| c != '0') else {
        return (negative, String::new(), 0);
    };
    let last = digits.rfind(|c| c != '0').unwrap_or(first);
    (
        negative,
        digits[first..=last].to_owned(),
        point - first as i64 + exponent,
    )
}

/// Whether a value is a DOUBLE in positional notation whose digits the double gives back.
fn double_reproduces(text: &str) -> bool {
    let point = match text.find('.') {
        None => text.len(),
        Some(point) if point + 1 == text.len() => return false,
        Some(point) if text.ends_with('0') && point + 2 != text.len() => return false,
        Some(point) => point,
    };
    let negative_zero = point == 2 && text.starts_with("-0") && point < text.len();
    if !negative_zero && !canonical_integer(&text[..point]) {
        return false;
    }
    if !text[(point + 1).min(text.len())..].bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let Ok(value) = text.parse::<f64>() else {
        return false;
    };
    if !value.is_finite() {
        return false;
    }
    if point == text.len() || (point + 2 == text.len() && text.ends_with('0')) {
        let Ok(integer) = text[..point].parse::<i64>() else {
            return false;
        };
        return (-9223372036854775808.0..9223372036854775808.0).contains(&value) && value as i64 == integer;
    }
    let lexeme = reduce(text);
    if lexeme.1.len() <= 15 && lexeme.2 > -300 && lexeme.2 < 300 {
        return true;
    }
    lexeme == reduce(&format!("{value:e}"))
}

/// Days since 1970-01-01 of an ISO date, `YYYY-MM-DD`.
pub fn parse_date(text: &str) -> Option<i32> {
    let bytes = text.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let number = |range: std::ops::Range<usize>| -> Option<i64> {
        let part = &text[range];
        part.bytes().all(|b| b.is_ascii_digit()).then(|| part.parse().ok())?
    };
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if !(1..=12).contains(&month) || day < 1 || day > days_in_month[month as usize - 1] {
        return None;
    }
    // Days from the civil date, after Howard Hinnant
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    i32::try_from(era * 146097 + day_of_era - 719468).ok()
}

/// Microseconds since midnight of `HH:MM:SS` with an optional fraction.
pub fn parse_time(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() < 8 || bytes[2] != b':' || bytes[5] != b':' {
        return None;
    }
    let number = |part: &str| -> Option<i64> { part.bytes().all(|b| b.is_ascii_digit()).then(|| part.parse().ok())? };
    let (hours, minutes, seconds) = (number(&text[0..2])?, number(&text[3..5])?, number(&text[6..8])?);
    if hours > 23 || minutes > 59 || seconds > 59 {
        return None;
    }
    let mut micros = ((hours * 60 + minutes) * 60 + seconds) * 1_000_000;
    if bytes.len() > 8 {
        let fraction = text[8..].strip_prefix('.')?;
        if fraction.is_empty() || fraction.len() > 9 || !fraction.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let padded = format!("{fraction:0<6}");
        micros += padded[..6].parse::<i64>().ok()?;
    }
    Some(micros)
}

/// Microseconds since 1970 of `YYYY-MM-DD HH:MM:SS` or `YYYY-MM-DDTHH:MM:SS`, with an optional fraction.
pub fn parse_timestamp(text: &str) -> Option<i64> {
    let separator = text.as_bytes().get(10)?;
    if *separator != b' ' && *separator != b'T' {
        return None;
    }
    let days = parse_date(text.get(..10)?)?;
    let time = parse_time(text.get(11..)?)?;
    Some(i64::from(days) * 86_400_000_000 + time)
}

/// The JSON value of an element: its text, or an object of its attributes, text and children.
fn json_value(document: &Document, id: Id, path: &str, options: &Options, lists: &BTreeSet<String>) -> Json {
    let element = document.element(id).expect("an element");
    let keep_attributes = options.attr_mode != AttrMode::Discard;
    let has_children = document.element_children(id).next().is_some();
    if !has_children && (!keep_attributes || element.attributes.is_empty()) {
        return text(document, id).map_or(Json::Null, Json::String);
    }
    let mut object = Map::new();
    if keep_attributes {
        for attribute in &element.attributes {
            let name = match options.attr_mode {
                AttrMode::Prefixed => format!("{}{}", options.attr_prefix, attribute.name.qualified()),
                _ => attribute.name.qualified(),
            };
            object
                .entry(name)
                .or_insert_with(|| Json::String(attribute.value.clone()));
        }
    }
    let direct = document.direct_text(id);
    let direct = direct.trim_matches([' ', '\t', '\n', '\r']);
    if !direct.is_empty() {
        object.insert(TEXT_KEY.to_owned(), Json::String(direct.to_owned()));
    }
    let mut groups: Vec<(&str, Vec<Id>)> = vec![];
    for child in document.element_children(id) {
        let name = local(document, child);
        match groups.iter_mut().find(|(known, _)| *known == name) {
            Some((_, ids)) => ids.push(child),
            None => groups.push((name, vec![child])),
        }
    }
    for (name, ids) in groups {
        let child_path = format!("{path}/{name}");
        let values = ids
            .iter()
            .map(|child| json_value(document, *child, &child_path, options, lists));
        let value = match ids.len() > 1 || lists.contains(&child_path) || options.forced(&child_path) {
            true => Json::Array(values.collect()),
            false => values.into_iter().next().unwrap_or(Json::Null),
        };
        object.insert(name.to_owned(), value);
    }
    Json::Object(object)
}

/// The values of one column, appended row by row.
enum Values {
    Strings(StringBuilder),
    Booleans(BooleanBuilder),
    Integers(Int32Builder),
    Bigints(Int64Builder),
    Doubles(Float64Builder),
    Dates(Date32Builder),
    Timestamps(TimestampMicrosecondBuilder),
    Times(Time64MicrosecondBuilder),
    List(Type, ListBuilder<Box<dyn ArrayBuilder>>),
}

impl Values {
    fn scalar(kind: Type) -> Self {
        match kind {
            Type::Varchar => Values::Strings(StringBuilder::new()),
            Type::Boolean => Values::Booleans(BooleanBuilder::new()),
            Type::Integer => Values::Integers(Int32Builder::new()),
            Type::Bigint => Values::Bigints(Int64Builder::new()),
            Type::Double => Values::Doubles(Float64Builder::new()),
            Type::Date => Values::Dates(Date32Builder::new()),
            Type::Timestamp => Values::Timestamps(TimestampMicrosecondBuilder::new()),
            Type::Time => Values::Times(Time64MicrosecondBuilder::new()),
        }
    }

    fn new(shape: &Shape) -> Self {
        match shape {
            Shape::Scalar(kind) => Values::scalar(*kind),
            Shape::Json { .. } => Values::Strings(StringBuilder::new()),
            Shape::List(kind) => {
                let values = dbdcx::arrow_array::builder::make_builder(&kind.data_type(), 0);
                let field = Arc::new(Field::new("element", kind.data_type(), true));
                Values::List(*kind, ListBuilder::new(values).with_field(field))
            }
        }
    }

    /// Appends a value of the type of the column; NULL if it is none.
    fn append(&mut self, value: Option<&str>) {
        match self {
            Values::Strings(builder) => builder.append_option(value),
            Values::Booleans(builder) => builder.append_option(value.and_then(parse_boolean)),
            Values::Integers(builder) => builder.append_option(value.and_then(|v| v.parse().ok())),
            Values::Bigints(builder) => builder.append_option(value.and_then(|v| v.parse().ok())),
            Values::Doubles(builder) => builder.append_option(value.and_then(|v| v.parse().ok())),
            Values::Dates(builder) => builder.append_option(value.and_then(parse_date)),
            Values::Timestamps(builder) => builder.append_option(value.and_then(parse_timestamp)),
            Values::Times(builder) => builder.append_option(value.and_then(parse_time)),
            Values::List(..) => unreachable!("a list takes items"),
        }
    }

    fn append_list(&mut self, items: Option<Vec<Option<String>>>) {
        let Values::List(kind, builder) = self else {
            unreachable!("only lists take items")
        };
        let Some(items) = items else {
            builder.append_null();
            return;
        };
        let values = builder.values().as_any_mut();
        for item in &items {
            let item = item.as_deref();
            macro_rules! append {
                ($builder:ty, $value:expr) => {
                    values
                        .downcast_mut::<$builder>()
                        .expect("the builder of the type")
                        .append_option($value)
                };
            }
            match kind {
                Type::Varchar => append!(StringBuilder, item),
                Type::Boolean => append!(BooleanBuilder, item.and_then(parse_boolean)),
                Type::Integer => append!(Int32Builder, item.and_then(|v| v.parse().ok())),
                Type::Bigint => append!(Int64Builder, item.and_then(|v| v.parse().ok())),
                Type::Double => append!(Float64Builder, item.and_then(|v| v.parse().ok())),
                Type::Date => append!(Date32Builder, item.and_then(parse_date)),
                Type::Timestamp => append!(TimestampMicrosecondBuilder, item.and_then(parse_timestamp)),
                Type::Time => append!(Time64MicrosecondBuilder, item.and_then(parse_time)),
            }
        }
        builder.append(true);
    }

    fn finish(&mut self) -> ArrayRef {
        match self {
            Values::Strings(builder) => Arc::new(builder.finish()),
            Values::Booleans(builder) => Arc::new(builder.finish()),
            Values::Integers(builder) => Arc::new(builder.finish()),
            Values::Bigints(builder) => Arc::new(builder.finish()),
            Values::Doubles(builder) => Arc::new(builder.finish()),
            Values::Dates(builder) => Arc::new(builder.finish()),
            Values::Timestamps(builder) => Arc::new(builder.finish()),
            Values::Times(builder) => Arc::new(builder.finish()),
            Values::List(_, builder) => Arc::new(builder.finish()),
        }
    }
}

fn parse_boolean(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" | "1" => Some(true),
        "false" | "no" | "off" | "0" => Some(false),
        _ => None,
    }
}

/// The rows of records, a batch at a time.
pub struct Rows<'a> {
    columns: &'a Columns,
    options: &'a Options,
    schema: SchemaRef,
    values: Vec<Values>,
    filename: Option<StringBuilder>,
    rows: usize,
}

impl<'a> Rows<'a> {
    pub fn new(columns: &'a Columns, options: &'a Options, schema: SchemaRef) -> Self {
        let filename = (schema.fields().len() > columns.columns.len()).then(StringBuilder::new);
        Self {
            columns,
            options,
            schema,
            values: columns
                .columns
                .iter()
                .map(|column| Values::new(&column.shape))
                .collect(),
            filename,
            rows: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.rows
    }

    /// Appends the row of a record.
    pub fn add(&mut self, document: &Document, record: Id, filename: &str) {
        let element = document.element(record).expect("a record is an element");
        for (column, values) in self.columns.columns.iter().zip(&mut self.values) {
            match (&column.source, &column.shape) {
                (Source::Attribute(name), _) => {
                    let attribute = element.attributes.iter().find(|a| a.name.qualified() == *name);
                    values.append(attribute.map(|a| a.value.as_str()));
                }
                (Source::Text, _) => values.append(text(document, record).as_deref()),
                (Source::Element(name), shape) => {
                    let children = document
                        .element_children(record)
                        .filter(|child| local(document, *child) == name);
                    let children: Vec<Id> = children.collect();
                    match shape {
                        Shape::Scalar(_) => {
                            let value = children.first().and_then(|child| text(document, *child));
                            values.append(value.as_deref());
                        }
                        Shape::List(_) => {
                            let items = children.iter().map(|child| text(document, *child)).collect();
                            values.append_list((!children.is_empty()).then_some(items));
                        }
                        Shape::Json { list } => {
                            let json = children
                                .iter()
                                .map(|child| json_value(document, *child, name, self.options, &self.columns.lists));
                            let json: Vec<Json> = json.collect();
                            let value = match (list, json.len()) {
                                (_, 0) => None,
                                (true, _) => Some(Json::Array(json).to_string()),
                                (false, _) => json.into_iter().next().map(|json| json.to_string()),
                            };
                            values.append(value.as_deref());
                        }
                    }
                }
            }
        }
        if let Some(builder) = &mut self.filename {
            builder.append_value(filename);
        }
        self.rows += 1;
    }

    /// The rows so far as a batch, and a new batch.
    pub fn finish(&mut self) -> Result<RecordBatch, Error> {
        let mut columns: Vec<ArrayRef> = self.values.iter_mut().map(Values::finish).collect();
        if let Some(builder) = &mut self.filename {
            columns.push(Arc::new(builder.finish()));
        }
        let options = dbdcx::arrow_array::RecordBatchOptions::new().with_row_count(Some(self.rows));
        self.rows = 0;
        RecordBatch::try_new_with_options(self.schema.clone(), columns, &options)
            .map_err(|e| Error::new(format!("invalid batch: {e}")))
    }
}

/// The names and shapes of the columns of a document.
#[cfg(test)]
fn json_of(xml: &str, options: &Options) -> Vec<String> {
    let document = crate::xml::parse(xml).unwrap();
    let records = records(&document, options).unwrap();
    let columns = infer(&[(&document, records.clone())], options);
    let mut out = vec![];
    for column in &columns.columns {
        out.push(format!("{}:{:?}", column.name, column.shape));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOOKS: &str = "<?xml version=\"1.0\"?>\n<books>\n  <book id=\"1\" available=\"true\">\n    <title>Database \
        Systems</title>\n    <author>John Smith</author>\n    <price>49.99</price>\n    <published>2024-01-15</published>\n  \
        </book>\n  <book id=\"2\" available=\"false\">\n    <title>XML Processing</title>\n    <author>Jane Doe</author>\n    \
        <price>39.95</price>\n    <published>2023-12-01</published>\n  </book>\n</books>";

    #[test]
    fn infers_the_columns_of_upstream() {
        let columns = json_of(BOOKS, &Options::default());
        assert_eq!(
            columns,
            [
                "id:Scalar(Varchar)",
                "available:Scalar(Varchar)",
                "title:Scalar(Varchar)",
                "author:Scalar(Varchar)",
                "price:Scalar(Double)",
                "published:Scalar(Date)"
            ]
        );
        let skills = "<employees><employee><id>1</id><skills><skill>Python</skill><skill>SQL</skill></skills></employee></employees>";
        assert_eq!(
            json_of(skills, &Options::default()),
            ["id:Scalar(Integer)", "skills:Json { list: false }"]
        );
        let repeated = "<r><o><item>a</item><item>b</item></o></r>";
        assert_eq!(json_of(repeated, &Options::default()), ["item:List(Varchar)"]);
        let leaves = "<root><item>42</item></root>";
        assert_eq!(json_of(leaves, &Options::default()), ["item:Scalar(Integer)"]);
    }

    #[test]
    fn selects_records() {
        let document = crate::xml::parse("<a><b><c/><c><c/></c></b><d><c/></d></a>").unwrap();
        let select = |record: &str| {
            let options = Options {
                record_element: Some(record.to_owned()),
                ..Options::default()
            };
            records(&document, &options).unwrap().len()
        };
        assert_eq!(select("c"), 3, "the outermost elements of the name");
        assert_eq!(select("//c"), 3);
        assert_eq!(select("b/c"), 0, "a path from the root element");
        assert_eq!(select("a/b/c"), 2);
        assert_eq!(select("//b/c"), 2);
        assert_eq!(select("//c[not(*)]"), 3, "XPath");
    }

    #[test]
    fn types_values_as_upstream() {
        let kind = |samples: &[&str]| infer_type(&samples.iter().map(|s| s.to_string()).collect::<Vec<_>>(), false);
        assert_eq!(kind(&["1", "-2"]), Type::Integer);
        assert_eq!(kind(&["1", "3000000000"]), Type::Bigint);
        assert_eq!(kind(&["1", "2.5"]), Type::Double);
        assert_eq!(kind(&["1.0", "0.00001"]), Type::Double);
        assert_eq!(kind(&["75000.50"]), Type::Varchar, "a double would drop the zero");
        assert_eq!(kind(&["007"]), Type::Varchar);
        assert_eq!(kind(&["true", "No"]), Type::Boolean);
        assert_eq!(kind(&["2024-01-15", "2023-02-28"]), Type::Date);
        assert_eq!(kind(&["2024-02-30"]), Type::Varchar);
        assert_eq!(kind(&["2024-01-15T10:30:00", "2024-01-15 10:30:00.5"]), Type::Timestamp);
        assert_eq!(kind(&["10:30:00"]), Type::Time);
        assert_eq!(kind(&["1", "x"]), Type::Varchar);
        assert_eq!(parse_date("1970-01-02"), Some(1));
        assert_eq!(parse_date("1969-12-31"), Some(-1));
        assert_eq!(parse_timestamp("1970-01-01T00:00:01.25"), Some(1_250_000));
    }
}
