//! What the scalar functions share: their arguments, which are columns of the batch or constants of the metadata, and an
//! evaluator that computes one row after the other.

use std::collections::HashMap;
use std::sync::Arc;

use dbdcx::Error;
use dbdcx::arrow_array::builder::{BooleanBuilder, ListBuilder, StringBuilder};
use dbdcx::arrow_array::cast::AsArray;
use dbdcx::arrow_array::{Array, ArrayRef, RecordBatch};
use dbdcx::arrow_buffer::Buffer;
use dbdcx::arrow_schema::{DataType, Field, Schema};
use dbdcx::functions::{Description, HostContext, Metadata, Reporter, ScalarFunction, read_batch};
use dbdcx::schemas::functions as fb;

use crate::xpath::{Namespaces, Unknown, XPath};

/// Where the value of an argument is.
enum Source {
    /// A column of the batch
    Column(usize),
    /// A value known when the query is planned
    Constant(ArrayRef),
    /// An argument that is no scalar, e.g. the external source of a table function
    Other,
}

/// The arguments of a call.
pub struct Arguments {
    sources: Vec<Source>,
}

impl Arguments {
    pub fn new(metadata: &Metadata) -> Result<Self, Error> {
        let root = metadata.root();
        let constants = match root.scalar_arguments() {
            Some(stream) => Some(read_batch(stream.bytes())?),
            None => None,
        };
        let mut sources = vec![];
        for argument in root.arguments().unwrap_or_default().iter() {
            let position = sources.len();
            let Some(argument) = argument.data_as_scalar_argument() else {
                sources.push(Source::Other);
                continue;
            };
            let source = match argument.source() == fb::ArgumentSource::Input {
                true => Source::Column(argument.field_index() as usize),
                false => {
                    let column = constants
                        .as_ref()
                        .and_then(|batch| batch.columns().get(argument.field() as usize));
                    let column = column.ok_or_else(|| Error::new(format!("argument {} has no value", position + 1)))?;
                    Source::Constant(column.clone())
                }
            };
            sources.push(source);
        }
        Ok(Self { sources })
    }

    /// The text of the argument at a position in every row: missing arguments are NULL.
    fn texts<'a>(&'a self, batch: &'a RecordBatch, position: usize) -> Result<Texts<'a>, Error> {
        let (array, constant) = match self.sources.get(position) {
            None | Some(Source::Other) => return Ok(Texts::Null),
            Some(Source::Constant(array)) => (array, true),
            Some(Source::Column(index)) => {
                let array = batch
                    .columns()
                    .get(*index)
                    .ok_or_else(|| Error::new(format!("the batch has no column {index}")))?;
                (array, false)
            }
        };
        let strings = match array.data_type() {
            DataType::Null => return Ok(Texts::Null),
            DataType::Utf8 => Strings::Utf8(array.as_string::<i32>()),
            DataType::LargeUtf8 => Strings::Large(array.as_string::<i64>()),
            DataType::Utf8View => Strings::View(array.as_string_view()),
            // Not a text, e.g. a list of options that the function reads as a constant
            _ => return Ok(Texts::Null),
        };
        Ok(Texts::Values { strings, constant })
    }

    /// The constant text of the argument at a position; None if it is NULL or missing, an error if it is not constant.
    pub fn constant(&self, position: usize) -> Result<Option<String>, Error> {
        match self.sources.get(position) {
            None | Some(Source::Other) => Ok(None),
            Some(Source::Column(_)) => Err(Error::new(format!("argument {} must be a constant", position + 1))),
            Some(Source::Constant(_)) => {
                let empty = RecordBatch::new_empty(Arc::new(Schema::empty()));
                Ok(self.texts(&empty, position)?.get(0).map(str::to_owned))
            }
        }
    }

    /// The constant list of strings of the argument at a position; empty if it is NULL or missing.
    pub fn constant_list(&self, position: usize) -> Result<Vec<String>, Error> {
        let array = match self.sources.get(position) {
            None | Some(Source::Other) => return Ok(vec![]),
            Some(Source::Column(_)) => {
                return Err(Error::new(format!("argument {} must be a constant", position + 1)));
            }
            Some(Source::Constant(array)) => array,
        };
        if array.is_null(0) {
            return Ok(vec![]);
        }
        let list = match array.data_type() {
            DataType::List(_) => array.as_list::<i32>(),
            other => {
                return Err(Error::new(format!(
                    "argument {} is {other} instead of a list",
                    position + 1
                )));
            }
        };
        let values = list.value(0);
        let strings = values
            .as_string_opt::<i32>()
            .ok_or_else(|| Error::new(format!("argument {} is no list of strings", position + 1)))?;
        Ok(strings.iter().flatten().map(str::to_owned).collect())
    }

    /// The constant boolean of the argument at a position; None if it is NULL or missing.
    pub fn constant_boolean(&self, position: usize) -> Result<Option<bool>, Error> {
        let array = match self.sources.get(position) {
            None | Some(Source::Other) => return Ok(None),
            Some(Source::Column(_)) => {
                return Err(Error::new(format!("argument {} must be a constant", position + 1)));
            }
            Some(Source::Constant(array)) => array,
        };
        if array.is_null(0) {
            return Ok(None);
        }
        match array.data_type() {
            DataType::Boolean => {
                let booleans = array.as_boolean();
                Ok(booleans.is_valid(0).then(|| booleans.value(0)))
            }
            other => Err(Error::new(format!(
                "argument {} is {other} instead of a boolean",
                position + 1
            ))),
        }
    }
}

enum Strings<'a> {
    Utf8(&'a dbdcx::arrow_array::StringArray),
    Large(&'a dbdcx::arrow_array::LargeStringArray),
    View(&'a dbdcx::arrow_array::StringViewArray),
}

enum Texts<'a> {
    Null,
    Values { strings: Strings<'a>, constant: bool },
}

impl<'a> Texts<'a> {
    fn get(&self, row: usize) -> Option<&'a str> {
        let Texts::Values { strings, constant } = self else {
            return None;
        };
        let row = if *constant { 0 } else { row };
        match strings {
            Strings::Utf8(array) => array.is_valid(row).then(|| array.value(row)),
            Strings::Large(array) => array.is_valid(row).then(|| array.value(row)),
            Strings::View(array) => array.is_valid(row).then(|| array.value(row)),
        }
    }
}

/// The arguments of one row.
pub struct Row<'a> {
    texts: &'a [Texts<'a>],
    row: usize,
}

impl Row<'_> {
    /// The text of the argument at a position; None if it is NULL or missing.
    pub fn text(&self, position: usize) -> Option<&str> {
        self.texts.get(position).and_then(|texts| texts.get(self.row))
    }
}

/// The SQL type of the result.
pub enum Kind {
    Varchar,
    Json,
    Boolean,
    /// `varchar[]`
    List,
}

/// The result of one row.
pub enum Out {
    Null,
    Text(String),
    Boolean(bool),
    List(Vec<Option<String>>),
}

impl From<Option<String>> for Out {
    fn from(text: Option<String>) -> Self {
        text.map_or(Out::Null, Out::Text)
    }
}

/// A scalar function, evaluated row by row.
pub trait Scalar: Sized + 'static {
    const KIND: Kind;

    /// Prepares an evaluator, e.g. with options from constant arguments.
    fn new(arguments: &Arguments) -> Result<Self, Error>;

    fn row(&mut self, row: &Row) -> Result<Out, Error>;
}

/// The field of the result.
fn field(kind: &Kind) -> Field {
    match kind {
        Kind::Varchar => Field::new("result", DataType::Utf8, true),
        Kind::Json => Field::new("result", DataType::Utf8, true).with_metadata(std::collections::HashMap::from([(
            "dbdcx:type".to_owned(),
            "JSON".to_owned(),
        )])),
        Kind::Boolean => Field::new("result", DataType::Boolean, true),
        Kind::List => Field::new("result", list_type(), true),
    }
}

pub fn list_type() -> DataType {
    DataType::List(Arc::new(Field::new("element", DataType::Utf8, true)))
}

/// How many rows go between the checks whether the host wants its thread back.
const ROWS_BETWEEN_YIELDS: usize = 64;

/// The evaluator of a [`Scalar`] for the SDK.
pub struct Evaluator<S> {
    arguments: Arguments,
    function: S,
}

impl<S: Scalar> ScalarFunction for Evaluator<S> {
    async fn describe_call(metadata: &Metadata, _: &HostContext) -> Result<Description, Error> {
        // Checks the constant arguments when the query is planned
        S::new(&Arguments::new(metadata)?)?;
        Description::from_schema(&Schema::new(vec![field(&S::KIND)]))
    }

    async fn prepare_evaluator(metadata: &Metadata, _: &Buffer, _: &HostContext) -> Result<Self, Error> {
        let arguments = Arguments::new(metadata)?;
        let function = S::new(&arguments)?;
        Ok(Self { arguments, function })
    }

    async fn evaluate(&mut self, batch: &RecordBatch, cx: &mut Reporter) -> Result<ArrayRef, Error> {
        let texts = (0..self.arguments.sources.len())
            .map(|position| self.arguments.texts(batch, position))
            .collect::<Result<Vec<_>, _>>()?;
        let rows = batch.num_rows();
        let mut results = Results::new(&S::KIND, rows);
        for row in 0..rows {
            if row % ROWS_BETWEEN_YIELDS == ROWS_BETWEEN_YIELDS - 1 && cx.should_yield() {
                cx.yield_now().await;
            }
            let out = self.function.row(&Row { texts: &texts, row })?;
            results.push(out)?;
        }
        Ok(results.finish())
    }
}

enum Results {
    Strings(StringBuilder),
    Booleans(BooleanBuilder),
    Lists(ListBuilder<StringBuilder>),
}

impl Results {
    fn new(kind: &Kind, rows: usize) -> Self {
        match kind {
            Kind::Varchar | Kind::Json => Results::Strings(StringBuilder::with_capacity(rows, rows * 16)),
            Kind::Boolean => Results::Booleans(BooleanBuilder::with_capacity(rows)),
            Kind::List => Results::Lists(
                ListBuilder::with_capacity(StringBuilder::new(), rows).with_field(Arc::new(Field::new(
                    "element",
                    DataType::Utf8,
                    true,
                ))),
            ),
        }
    }

    fn push(&mut self, out: Out) -> Result<(), Error> {
        match (self, out) {
            (Results::Strings(builder), Out::Null) => builder.append_null(),
            (Results::Strings(builder), Out::Text(text)) => builder.append_value(text),
            (Results::Booleans(builder), Out::Null) => builder.append_null(),
            (Results::Booleans(builder), Out::Boolean(value)) => builder.append_value(value),
            (Results::Lists(builder), Out::Null) => builder.append_null(),
            (Results::Lists(builder), Out::List(items)) => {
                for item in items {
                    builder.values().append_option(item);
                }
                builder.append(true);
            }
            _ => return Err(Error::new("a result of another type")),
        }
        Ok(())
    }

    fn finish(self) -> ArrayRef {
        match self {
            Results::Strings(mut builder) => Arc::new(builder.finish()),
            Results::Booleans(mut builder) => Arc::new(builder.finish()),
            Results::Lists(mut builder) => Arc::new(builder.finish()),
        }
    }
}

/// Compiled XPath expressions by their text, so that a constant expression is compiled once per evaluator.
#[derive(Default)]
pub struct XPaths {
    compiled: HashMap<String, XPath>,
}

impl XPaths {
    pub fn get(&mut self, text: &str) -> Result<&XPath, Error> {
        if !self.compiled.contains_key(text) {
            if self.compiled.len() > 1024 {
                self.compiled.clear();
            }
            let xpath =
                XPath::parse(text).map_err(|e| Error::new(format!("Invalid XPath expression '{text}': {e}")))?;
            self.compiled.insert(text.to_owned(), xpath);
        }
        Ok(&self.compiled[text])
    }
}

/// The namespaces of the optional argument `namespaces`: `auto`, `strict`, `ignore` or a JSON object of prefixes and
/// their URIs. Without it, prefixes that the document does not declare match nothing.
pub fn namespaces(value: Option<&str>) -> Result<Namespaces, Error> {
    let mut namespaces = Namespaces::default();
    match value.map(str::trim) {
        None | Some("") | Some("ignore") => {}
        Some("auto") => namespaces.unknown = Unknown::Auto,
        Some("strict") => namespaces.unknown = Unknown::Strict,
        Some(json) if json.starts_with('{') => {
            let map: serde_json::Map<String, serde_json::Value> = serde_json::from_str(json)
                .map_err(|e| Error::new(format!("namespaces is no JSON object of prefixes and URIs: {e}")))?;
            for (prefix, uri) in map {
                let uri = uri
                    .as_str()
                    .ok_or_else(|| Error::new(format!("the namespace of '{prefix}' is no string")))?;
                namespaces.prefixes.push((prefix, uri.to_owned()));
            }
        }
        Some(other) => {
            return Err(Error::new(format!(
                "namespaces is '{other}' instead of 'auto', 'strict', 'ignore' or a JSON object"
            )));
        }
    }
    Ok(namespaces)
}
