//! The table functions: `read_xml` and `read_html` over files, `parse_xml` and `parse_html` over a text, their
//! `_objects` variants, and `html_extract_tables`.
//!
//! Files are external sources: the host finds and reads them. Planning reads every file once, for the columns; the
//! execution reads them again, one file per worker at a time.

use std::sync::Arc;

use dbdcx::Error;
use dbdcx::arrow_array::builder::{Int64Builder, ListBuilder, StringBuilder};
use dbdcx::arrow_array::{ArrayRef, RecordBatch};
use dbdcx::arrow_buffer::Buffer;
use dbdcx::arrow_schema::{DataType, Field, Schema};
use dbdcx::functions::{Description, Function, HostContext, Metadata, RunContext, TableWork, Unit, Worker};
use dbdcx::runtime::external_sources::ExternalSource;
use dbdcx::runtime::logging::Level;
use serde_json::json;

use crate::dom::Document;
use crate::infer::{self, Column, Columns, Options, Rows, Shape, Source, Type};
use crate::scalar::{list_type, strings};
use crate::{html, log, xml};

/// The rows of a batch.
const BATCH_ROWS: usize = 2048;

/// What a call reads.
enum Input {
    Text(Option<String>),
    Files(Vec<ExternalSource>),
}

/// A document of the input: its name, for errors and the column `filename`, and its text; None if `ignore_errors`
/// skips it.
struct Loaded {
    name: String,
    document: Option<Document>,
    /// The text of an `_objects` call
    text: String,
}

/// The arguments of a call.
struct Call {
    html: bool,
    input: Input,
    options: Options,
    ignore_errors: bool,
    /// The name of the column with the path of the file
    filename: Option<String>,
}

impl Call {
    /// The arguments: `source` (or the text), then for documents `record_element`, `root_element`, `all_varchar`,
    /// `attr_mode`, `attr_prefix`, `force_list`, then `ignore_errors` and for files `filename`.
    fn new(metadata: &Metadata, html: bool, files: bool, documents: bool) -> Result<Self, Error> {
        let input = match files {
            true => Input::Files(metadata.external_sources(0)?),
            false => Input::Text(metadata.optional_string_argument(0)?),
        };
        let mut options = Options::default();
        let mut at = 1;
        if documents {
            options.record_element = metadata.optional_string_argument(1)?.filter(|value| !value.is_empty());
            options.root_element = metadata.optional_string_argument(2)?.filter(|value| !value.is_empty());
            options.all_varchar = metadata.optional_boolean_argument(3)?.unwrap_or(false);
            if let Some(mode) = metadata.optional_string_argument(4)? {
                options.attr_mode = Options::attr_mode(&mode)?;
            }
            if let Some(prefix) = metadata.optional_string_argument(5)? {
                options.attr_prefix = prefix;
            }
            options.force_list = strings(&metadata.constant_argument(6)?, 6)?;
            options.check_force_list()?;
            at = 7;
        }
        let ignore_errors = metadata.optional_boolean_argument(at)?.unwrap_or(false);
        let filename = match files && metadata.optional_boolean_argument(at + 1)?.unwrap_or(false) {
            true => Some("filename".to_owned()),
            false => None,
        };
        Ok(Self {
            html,
            input,
            options,
            ignore_errors,
            filename,
        })
    }

    fn kind(&self) -> &'static str {
        match self.html {
            true => "HTML",
            false => "XML",
        }
    }

    /// Parses a text; None for an invalid one that `ignore_errors` skips.
    fn parse(&self, name: &str, text: &str) -> Result<Option<Document>, Error> {
        crate::memory::check(text.len())?;
        let parsed = match self.html {
            true => html::parse(text),
            false => xml::parse(text),
        };
        match parsed {
            Ok(document) => Ok(Some(document)),
            Err(_) if self.ignore_errors => Ok(None),
            Err(error) => Err(Error::new(format!("Invalid {} in '{name}': {error}", self.kind()))),
        }
    }

    /// The text of a file; None for one that is not UTF-8 if `ignore_errors` skips it.
    async fn read_file(&self, file: &ExternalSource, cx: &HostContext) -> Result<Option<String>, Error> {
        let mut bytes = vec![];
        if let Some(size) = file.size {
            let size = usize::try_from(size).map_err(|_| crate::memory::too_large())?;
            bytes.try_reserve_exact(size).map_err(|_| crate::memory::too_large())?;
        }
        let mut stream = cx.stream_external_source(file).await?;
        while let Some(piece) = stream.next().await? {
            bytes.try_reserve(piece.len()).map_err(|_| crate::memory::too_large())?;
            bytes.extend_from_slice(&piece);
        }
        drop(stream);
        let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").map(<[u8]>::to_vec).unwrap_or(bytes);
        match (self.html, String::from_utf8(bytes)) {
            (_, Ok(text)) => Ok(Some(text)),
            // Browsers read HTML that is not UTF-8 with replacement characters
            (true, Err(error)) => Ok(Some(String::from_utf8_lossy(error.as_bytes()).into_owned())),
            (false, Err(_)) if self.ignore_errors => Ok(None),
            (false, Err(_)) => Err(Error::new(format!(
                "Invalid XML in '{}': the file is not UTF-8",
                file.path
            ))),
        }
    }

    /// Loads a file, or the text of the call: its document, and its text for `_objects`.
    async fn load(&self, index: usize, cx: &HostContext, keep_text: bool) -> Result<Loaded, Error> {
        let (name, text) = match &self.input {
            Input::Text(text) => ("the text".to_owned(), text.clone()),
            Input::Files(files) => {
                let file = files.get(index).ok_or("there is no such file")?;
                (file.path.clone(), self.read_file(file, cx).await?)
            }
        };
        let Some(text) = text else {
            return Ok(Loaded {
                name,
                document: None,
                text: String::new(),
            });
        };
        let document = self.parse(&name, &text)?;
        let text = match keep_text && document.is_some() {
            true => text,
            false => String::new(),
        };
        Ok(Loaded { name, document, text })
    }

    fn documents(&self) -> usize {
        match &self.input {
            Input::Text(_) => 1,
            Input::Files(files) => files.len(),
        }
    }
}

/// The plan of a call that reads documents into columns.
fn columns(metadata: &Metadata) -> Result<Columns, Error> {
    let plan = metadata.plan_data().ok_or("the call was not planned")?;
    serde_json::from_slice(plan).map_err(|e| Error::new(e.to_string()))
}

/// The records of a document; an error if there are none.
fn records(call: &Call, loaded: &Loaded, document: &Document) -> Result<Vec<u32>, Error> {
    let records = infer::records(document, &call.options)?;
    if records.is_empty() {
        let root = document.root_element().and_then(|root| document.element(root));
        let root = root.map_or_else(String::new, |root| root.name.qualified());
        let record = call
            .options
            .record_element
            .as_deref()
            .unwrap_or("the children of the root element");
        return Err(Error::new(format!(
            "No records in '{}': {record} matches no element; the root element is <{root}>",
            loaded.name
        )));
    }
    Ok(records)
}

/// `read_xml(source, ...)`, `read_html(source, ...)`, `parse_xml(text, ...)` and `parse_html(text, ...)`: the records of
/// documents as rows.
pub struct ReadDocuments<const HTML: bool, const FILES: bool>;

impl<const HTML: bool, const FILES: bool> Function for ReadDocuments<HTML, FILES> {
    async fn describe_call(metadata: &Metadata, cx: &HostContext) -> Result<Description, Error> {
        let call = Call::new(metadata, HTML, FILES, true)?;
        let mut loaded = vec![];
        let mut rows = 0;
        for index in 0..call.documents() {
            let file = call.load(index, cx, false).await?;
            let Some(document) = &file.document else {
                continue;
            };
            let records = match records(&call, &file, document) {
                Ok(records) => records,
                Err(_) if call.ignore_errors => continue,
                Err(error) => return Err(error),
            };
            rows += records.len() as u64;
            loaded.push((file, records));
        }
        let documents: Vec<(&Document, Vec<u32>)> = loaded
            .iter()
            .map(|(file, records)| (file.document.as_ref().expect("a document"), records.clone()))
            .collect();
        let columns = match (documents.is_empty(), call.ignore_errors) {
            (false, _) => infer::infer(&documents, &call.options),
            // No rows, in a column of the text of the records, as upstream's `allow_empty`
            (true, true) => Columns {
                columns: vec![Column {
                    name: if HTML { "html" } else { "xml" }.to_owned(),
                    source: Source::Text,
                    shape: Shape::Scalar(Type::Varchar),
                }],
                lists: Default::default(),
            },
            (true, false) => {
                return Err(Error::new(format!(
                    "there is no {} document with records to read",
                    call.kind()
                )));
            }
        };
        log(
            Level::Info,
            "planned",
            json!({"documents": call.documents(), "records": rows, "columns": columns.columns.len()}),
        );
        let schema = columns.schema(call.filename.as_deref());
        Ok(Description {
            plan_data: Some(serde_json::to_vec(&columns).map_err(|e| Error::new(e.to_string()))?),
            progress: Unit::Rows,
            ..Description::from_schema(&schema)?
        })
    }

    async fn run(metadata: &Metadata, scheduler: &mut RunContext) -> Result<(), Error> {
        let call = Call::new(metadata, HTML, FILES, true)?;
        let task = TableWork::new(read_documents::<HTML, FILES>)
            .constant_state(metadata.bytes())
            .produces_output();
        let task = match FILES {
            true => task.consumes_morsel_list((0..call.documents() as u32).map(u32::to_le_bytes)),
            false => task,
        };
        scheduler.yield_work(task).await?;
        Ok(())
    }
}

/// The index of the next document of a worker: a morsel for files, the one text once.
async fn next_document(worker: &mut Worker, files: bool, done: &mut bool) -> Result<Option<usize>, Error> {
    if !files {
        return Ok((!std::mem::replace(done, true)).then_some(0));
    }
    let Some(morsel) = worker.next_morsel().await? else {
        return Ok(None);
    };
    let index: [u8; 4] = morsel.as_slice().try_into().map_err(|_| "an invalid morsel")?;
    Ok(Some(u32::from_le_bytes(index) as usize))
}

async fn read_documents<const HTML: bool, const FILES: bool>(
    state: &Buffer,
    worker: &mut Worker,
) -> Result<Vec<u8>, Error> {
    let metadata = Metadata::parse(state.to_vec())?;
    let call = Call::new(&metadata, HTML, FILES, true)?;
    let columns = columns(&metadata)?;
    let schema = Arc::new(columns.schema(call.filename.as_deref()));
    let mut done = false;
    while let Some(index) = next_document(worker, FILES, &mut done).await? {
        let host = worker.host();
        let file = call.load(index, &host, false).await?;
        let Some(document) = &file.document else {
            continue;
        };
        let records = match records(&call, &file, document) {
            Ok(records) => records,
            Err(_) if call.ignore_errors => continue,
            Err(error) => return Err(error),
        };
        let mut rows = Rows::new(&columns, &call.options, schema.clone());
        for (at, record) in records.iter().enumerate() {
            rows.add(document, *record, &file.name);
            if rows.len() == BATCH_ROWS || at + 1 == records.len() {
                let batch = rows.finish()?;
                worker.emit_rows(&batch).await?;
                worker.progress(batch.num_rows() as u64);
            }
        }
        log(
            Level::Trace,
            "document-read",
            json!({"document": file.name, "rows": records.len()}),
        );
    }
    Ok(Vec::new())
}

/// `read_xml_objects(source, ignore_errors, filename)`, `read_html_objects`, `parse_xml_objects(text, ignore_errors)`
/// and `parse_html_objects`: every well-formed document as one row of its text.
pub struct ReadObjects<const HTML: bool, const FILES: bool>;

impl<const HTML: bool, const FILES: bool> ReadObjects<HTML, FILES> {
    fn schema(call: &Call) -> Schema {
        let name = if HTML { "html" } else { "xml" };
        let mut fields = vec![Field::new(name, DataType::Utf8, true)];
        if let Some(filename) = &call.filename {
            fields.push(Field::new(filename, DataType::Utf8, true));
        }
        Schema::new(fields)
    }
}

impl<const HTML: bool, const FILES: bool> Function for ReadObjects<HTML, FILES> {
    async fn describe_call(metadata: &Metadata, _: &HostContext) -> Result<Description, Error> {
        let call = Call::new(metadata, HTML, FILES, false)?;
        Ok(Description {
            progress: Unit::Rows,
            ..Description::from_schema(&Self::schema(&call))?
        })
    }

    async fn run(metadata: &Metadata, scheduler: &mut RunContext) -> Result<(), Error> {
        let call = Call::new(metadata, HTML, FILES, false)?;
        let task = TableWork::new(read_objects::<HTML, FILES>)
            .constant_state(metadata.bytes())
            .produces_output();
        let task = match FILES {
            true => task.consumes_morsel_list((0..call.documents() as u32).map(u32::to_le_bytes)),
            false => task,
        };
        scheduler.yield_work(task).await?;
        Ok(())
    }
}

async fn read_objects<const HTML: bool, const FILES: bool>(
    state: &Buffer,
    worker: &mut Worker,
) -> Result<Vec<u8>, Error> {
    let metadata = Metadata::parse(state.to_vec())?;
    let call = Call::new(&metadata, HTML, FILES, false)?;
    let schema = Arc::new(ReadObjects::<HTML, FILES>::schema(&call));
    let mut done = false;
    while let Some(index) = next_document(worker, FILES, &mut done).await? {
        let host = worker.host();
        let file = call.load(index, &host, true).await?;
        if file.document.is_none() {
            continue;
        }
        let mut columns: Vec<ArrayRef> = vec![Arc::new(dbdcx::arrow_array::StringArray::from(vec![file.text]))];
        if call.filename.is_some() {
            columns.push(Arc::new(dbdcx::arrow_array::StringArray::from(vec![file.name])));
        }
        let batch = RecordBatch::try_new(schema.clone(), columns).map_err(|e| Error::new(e.to_string()))?;
        worker.emit_rows(&batch).await?;
        worker.progress(1);
    }
    Ok(Vec::new())
}

/// `html_extract_tables(html)`: a row per row of the tables of a document, with its cells.
pub struct HtmlExtractTables;

impl HtmlExtractTables {
    fn schema() -> Schema {
        Schema::new(vec![
            Field::new("table_index", DataType::Int64, true),
            Field::new("row_index", DataType::Int64, true),
            Field::new("columns", list_type(), true),
        ])
    }
}

impl Function for HtmlExtractTables {
    async fn describe_call(metadata: &Metadata, _: &HostContext) -> Result<Description, Error> {
        metadata.optional_string_argument(0)?;
        Ok(Description {
            progress: Unit::Rows,
            ..Description::from_schema(&Self::schema())?
        })
    }

    async fn run(metadata: &Metadata, scheduler: &mut RunContext) -> Result<(), Error> {
        let task = TableWork::new(extract_tables)
            .constant_state(metadata.bytes())
            .produces_output();
        scheduler.yield_work(task).await?;
        Ok(())
    }
}

async fn extract_tables(state: &Buffer, worker: &mut Worker) -> Result<Vec<u8>, Error> {
    let metadata = Metadata::parse(state.to_vec())?;
    let Some(text) = metadata.optional_string_argument(0)? else {
        return Ok(Vec::new());
    };
    crate::memory::check(text.len())?;
    let mut tables = Int64Builder::new();
    let mut rows = Int64Builder::new();
    let mut cells =
        ListBuilder::new(StringBuilder::new()).with_field(Arc::new(Field::new("element", DataType::Utf8, true)));
    for (index, table) in crate::tables::tables(&text).into_iter().enumerate() {
        let headers = (!table.headers.is_empty()).then_some(table.headers);
        let all = headers.into_iter().chain(table.rows).chain(table.footers);
        for (row, row_cells) in all.enumerate() {
            tables.append_value(index as i64);
            rows.append_value(row as i64);
            for cell in row_cells {
                cells.values().append_value(cell);
            }
            cells.append(true);
        }
    }
    let columns: Vec<ArrayRef> = vec![
        Arc::new(tables.finish()),
        Arc::new(rows.finish()),
        Arc::new(cells.finish()),
    ];
    let batch =
        RecordBatch::try_new(Arc::new(HtmlExtractTables::schema()), columns).map_err(|e| Error::new(e.to_string()))?;
    if batch.num_rows() > 0 {
        worker.progress(batch.num_rows() as u64);
        worker.emit_rows(&batch).await?;
    }
    Ok(Vec::new())
}
