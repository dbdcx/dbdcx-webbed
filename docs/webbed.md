# webbed

A [dbdcx](https://github.com/dbdcx/dbdc-extension-sdk) extension for XML and HTML, a port of the DuckDB community
extension [webbed](https://github.com/teaguesterling/duckdb_webbed) by Teague Sterling (MIT License). Table functions
read documents from files or texts into rows. Scalar functions check documents, query them with XPath, extract their
text, links, images and tables, and convert XML to JSON and back.

Upstream builds on libxml2 in C++. This port is Rust: [roxmltree](https://github.com/RazrFalcon/roxmltree) parses XML,
[html5ever](https://github.com/servo/html5ever) parses HTML as browsers do, and both become one tree, which an XPath 1.0
engine of the extension queries. The functions keep upstream's names and the order of its arguments, so queries carry
over, with the differences below.

Files are external sources (runtime contract of the SDK): the host finds and reads them, with its own credentials. The
extension sends no requests of its own.

## Types

Upstream's types `XML`, `HTML` and `xmlfragment` are Varchar here. Values that are structs or maps upstream are JSON
with the same fields and keys, e.g. the links of `html_extract_links`: `(unnest(links)).href` becomes
`links->>'$[0].href'` or an unnest of the JSON array. Lists of strings stay `varchar[]`.

## Table functions

| Function | Rows |
| --- | --- |
| `read_xml(source, record_element, root_element, all_varchar, attr_mode, attr_prefix, force_list, ignore_errors, filename)` | The records of XML files |
| `read_html(source, ...)` | The same for HTML files |
| `parse_xml(xml, record_element, root_element, all_varchar, attr_mode, attr_prefix, force_list, ignore_errors)` | The records of an XML text |
| `parse_html(html, ...)` | The same for an HTML text |
| `read_xml_objects(source, ignore_errors, filename)` | A row per well-formed file, its text in the column `xml` |
| `read_html_objects(source, ignore_errors, filename)` | A row per file, its text in the column `html` |
| `parse_xml_objects(xml, ignore_errors)`, `parse_html_objects(html, ignore_errors)` | The text as one row |
| `html_extract_tables(html)` | A row per row of the tables: `table_index`, `row_index`, `columns` (`varchar[]`); headers are row 0 |

The arguments after the first are positional and can be left out or NULL. Upstream names them, e.g.
`read_xml('feed.xml', record_element := 'item', ignore_errors := true)`; here that is
`read_xml(<source>, 'item', NULL, NULL, NULL, NULL, NULL, true)`. Bools are Bool literals, `true`, not `'true'`.

| Argument | |
| --- | --- |
| `source` | An external source: one or more files. How to write it depends on the database, e.g. `s3_location(...)` |
| `record_element` | The elements that are rows: a name, e.g. `item` or `//item`, which matches the outermost elements of that local name at any depth; a path of names, e.g. `rss/channel/item` from the root element or `//channel/item` at any depth; or any other XPath, e.g. `//item[@status="active"]`, from the document |
| `root_element` | Rows are the children of the first element with this name. By default, the children of the root element |
| `all_varchar` | Bool: every scalar column is Varchar |
| `attr_mode` | `columns` (default): a column per attribute of the records, named after it; `prefixed`: the same, with `attr_prefix` before the name; `discard`: no attributes |
| `attr_prefix` | `@` by default. In `columns` mode, an attribute that has the name of a child element gets it too |
| `force_list` | `varchar[]`: elements that are always lists, by name, at any depth, or by path relative to the record, e.g. `sections/columns` |
| `ignore_errors` | Bool: files that are not well-formed, or have no records, are skipped instead of an error |
| `filename` | Bool: a last column `filename` with the path of the file |

Several files are one table, whose columns are those of all of them, by name. Planning reads every file once for the
columns and their types; execution reads them again, a file per worker at a time, so the rows of different files have
no order.

### Columns

As upstream infers them:

- The attributes of a record are Varchar columns, then its child elements are columns, in the order in which they come
  first, by their local name.
- A child element with text only is a scalar column, with the type of all of its values. One that repeats within a
  record, or is in `force_list`, is a list of them.
- A child element with children or attributes is JSON (a struct upstream): an object of its attributes, its text under
  `#text`, and its children by local name. A child that repeats anywhere in the records is an array in every record, so
  the objects of all rows have the same shape. Values in the objects are strings. Repeated, they are a JSON array.
- Records without attributes and children are one column of their own text, named after them.

The types of scalar columns, from the trimmed texts of every record; empty texts are NULL and do not count:

| Values | Type |
| --- | --- |
| `true`, `false`, `yes`, `no`, `on`, `off`, in any case | Bool |
| Integers as DuckDB writes them: no `+`, no leading zeros | Integer, or BigInt beyond 32 bits |
| Decimals in positional notation whose digits a double gives back: `1.0`, `3.14`, not `75000.50` | Double |
| Dates `YYYY-MM-DD` | Date |
| `YYYY-MM-DD HH:MM:SS` or with a `T`, with an optional fraction | Timestamp |
| `HH:MM:SS`, with an optional fraction | Time |
| Anything else, or values of several of these | Varchar |

## Scalar functions

`xml` and `html` arguments are Varchar. A document that is not well-formed has no matches: the XPath functions return
an empty list, not an error. An invalid XPath expression is an error, `Invalid XPath expression '...'`, also for a row
whose document is invalid. NULL arguments give NULL.

| Function | Result |
| --- | --- |
| `xml_valid(xml)`, `xml_well_formed(xml)` | Bool: whether the text is a well-formed document |
| `xml_extract_text(xml, xpath, namespaces)` | `varchar[]`: the text of every selected node, or the one value of an expression like `count(//item)` |
| `xml_extract_all_text(xml)` | Varchar: all text |
| `xml_extract_elements(xml, xpath, namespaces)` | `varchar[]`: the selected nodes as XML |
| `xml_extract_elements_string(xml, xpath, namespaces)` | Varchar: the same, one per line |
| `xml_extract_attributes(xml, xpath, namespaces)` | JSON: an object per attribute of the selected elements, with `element_name`, `element_path`, `attribute_name`, `attribute_value`, `line_number` |
| `xml_extract_text_each(xml, context_xpath, relative_xpath)` | `varchar[]`: per node of the first expression, the first text or the value of the second, from that node; NULL where it selects nothing |
| `xml_extract_comments(xml)`, `xml_extract_cdata(xml)` | JSON: an object per comment or CDATA section, with `content` and `line_number` |
| `xml_wrap_fragment(fragment, root_tag)` | Varchar: `<root_tag>fragment</root_tag>`; a tag that is no XML name is an error |
| `xml_pretty_print(xml)` | Varchar: indented by two spaces, with a declaration |
| `xml_minify(xml)` | Varchar: without whitespace between elements, with a declaration |
| `xml_stats(xml)` | JSON: `element_count`, `attribute_count`, `max_depth`, `size_bytes`, `namespace_count` |
| `xml_namespaces(xml)` | JSON: prefixes and their namespaces; the default namespace has the prefix `""` |
| `xml_common_namespaces()` | JSON: well-known prefixes and their namespaces |
| `xml_lookup_namespace(prefix)` | Varchar: the namespace of a well-known prefix, or NULL |
| `xml_to_json(xml, force_list, attr_prefix, text_key, namespaces, xmlns_key, empty_elements)` | JSON, as upstream: attributes `@name`, text `#text`, children by name, sorted, an array where a name repeats; `{}` for a text that is not XML |
| `json_to_xml(json)` | Varchar: an XML document, keys sorted; text that is not of type `json` needs a cast, `text::json`; arrays are `<name_list>` with an item `<name>` each |
| `to_xml(value, node_name)`, `xml(value)` | Varchar: XML as it is, other text in an element, `xml` by default |
| `html_normalize(html)` | Varchar: the document that a browser builds, without whitespace between elements; upstream names it `parse_html`, like the table function, which Hyper cannot tell apart |
| `html_extract_text(html, xpath)` | `varchar[]`: like `xml_extract_text`; without an expression all text, as one item |
| `html_extract_links(html)` | JSON: an object per `a` with an `href`: `text`, `href`, `title`, `line_number` |
| `html_extract_images(html)` | JSON: an object per `img`: `alt`, `src`, `title`, `width`, `height`, `line_number` |
| `html_extract_table_rows(html)` | JSON: an object per cell: `table_index`, `row_type`, `row_index`, `column_index`, `cell_value`, `line_number`, `num_columns`, `num_rows` |
| `html_extract_tables_json(html)` | JSON: an object per table with `headers`, `table_data`, `table_json` (headers, rows, records, footers, metadata) and `json_structure` |
| `html_escape(text)`, `html_unescape(text)` | Varchar: `&`, `<`, `>`, `"` and CR escaped; character references decoded as in the text of an HTML body |

The options of `xml_to_json` are constants: `force_list` is a `varchar[]` of element names, `namespaces` is `strip`
(default), `expand` (`uri:name`) or `keep` (`prefix:name`), `xmlns_key` names an object of the namespaces that the root
declares, and `empty_elements` is `object` (default), `null` or `string`.

The argument `namespaces` of the XPath functions is `auto`, `strict`, `ignore` or a JSON object of prefixes and their
URIs, e.g. `'{"ns": "http://example.com"}'`. The prefixes that the document declares are known anyway, the first
declaration of a prefix winning. A prefix that neither declares matches nothing by default, is an error with `strict`,
and stands for its well-known namespace (`xml_common_namespaces`) or `urn:mock:<prefix>` with `auto`.

## XPath

XPath 1.0 as libxml2 evaluates it: every axis but `namespace`, the node tests, predicates, the operators, and the
functions of the core library (`count`, `sum`, `string`, `concat`, `contains`, `substring`, `normalize-space`,
`translate`, `local-name`, `name`, `position`, `last`, `not`, `round` and the others). Not supported: variables,
the `namespace` axis, `id()` (which finds nothing, as without a DTD), and the functions of XPath 2 and of extensions
like EXSLT.

As in libxml2, a name without a prefix matches only elements without a namespace, so elements in a default namespace
need `local-name()` or a prefix. HTML elements have no namespace, so `//p` finds paragraphs. Numbers are written as
XPath writes them: `2`, `5.5`, `NaN`, `Infinity`.

## Differences from upstream

Functions that are not ported:

- The duck_block functions (`read_html_blocks`, `html_to_duck_blocks`, `duck_blocks_to_html` and the others): their
  type is a struct of a vocabulary of its own, and dbdcx has no structs.
- `xml_validate_schema`: there is no XSD validator in pure Rust that compiles to WebAssembly.
- `xml_libxml2_version` and `xml_oom_selftest`: there is no libxml2.
- `xml_detect_prefixes`, `xml_mock_namespaces`, `xml_find_undefined_prefixes`, `xml_add_namespace_declarations`:
  helpers for undeclared prefixes, with maps as arguments or results. Documents with undeclared prefixes parse here
  anyway (below), and `namespaces` takes `auto`.
- The replacement scan, `SELECT * FROM 'data.xml'`: that is the database's.

Differences of the ported functions:

- Named parameters are positional, and the readers take only those of the table above. Not ported: `columns`,
  `max_depth`, `sample_files`, `maximum_file_size`, `streaming`, `datetime_format`, `nullstr`, `auto_type_candidates`,
  `union_by_name` (files are always combined by name), `namespaces` and `text_key` of the readers, `empty_elements` of
  the readers, `hive_partitioning`, `compression`, `allow_empty`, `inference_mode`, `auto_detect`,
  `file_row_number`. `filename` is a Bool, not a column name.
- Structs and maps are JSON (Types). The values in the JSON of nested elements are strings, where upstream types the
  fields of structs.
- `html_extract_text(html)` returns a list with the text as its item: upstream has a Varchar for the form without an
  expression and a list for the one with, and a function of dbdcx has one result type. `html_extract_text(html)[1]`
  is upstream's result. An explicit NULL expression is the form without one.
- Types are inferred from all values, without sampling. Dates, timestamps and times are ISO only: no US or European
  dates, no formats, no time zones (upstream's TIMESTAMPTZ is Varchar here).
- XML files are UTF-8, with or without a byte order mark; other encodings are an error, or skipped with
  `ignore_errors`. HTML files that are not UTF-8 are read with replacement characters.
- HTML is parsed as browsers parse it, where libxml2 has a parser of its own. The tree always has `html`, `head` and
  `body`, and rows of tables are in `tbody`: `//table/tr` finds nothing, `//table//tr` does. The tables of the
  `html_extract_*` functions are the same as upstream's.
- XML that uses a prefix it does not declare is well-formed for libxml2, with a namespace error. Here the prefix is
  declared on the root element, with its well-known namespace or `urn:mock:<prefix>`: its elements keep their local
  name and the prefix finds them in XPath.
- `xml_minify` removes whitespace between elements; upstream's writes the document again as it is.
- `to_xml` and `xml` take Varchar only; upstream converts values of every type, e.g. structs to elements.
- An element is below at most 256 others, and JSON for `json_to_xml` at most 256 levels deep, the limits of libxml2
  that upstream keeps.
- Errors have other wording; those that upstream's tests check keep their key phrases, e.g. `Invalid XML in '<file>'`
  and `Invalid XPath expression`.

## Limits

- A document is parsed whole, and its tree takes several times the memory of its text. The module declares 512 MiB, but
  hosts can give less, by default 64 MiB. A check before parsing makes a document that would not fit an error, not a
  crash. Upstream streams large files; this port does not.
- Planning reads every file and execution reads them again.
- Line numbers of HTML are those of the lines where html5ever creates the nodes; for elements that the parser adds,
  e.g. `tbody`, the line of the next tag.

## Log

Events for the log of the host, for those who run it. The host adds the call and the time.

| Topic | Level | JSON |
| --- | --- | --- |
| `planned` | info | `documents`, `records`, `columns`: what planning found |
| `document-read` | trace | `document`, `rows` |
| `too-large` | error | `text_bytes`, `needed_bytes`: users learn only that the document is too large |

## Build and test

`bazel build -c opt //:webbed` builds `bazel-bin/webbed.wasm`. `bazel test //...` runs it on the native and the browser
test host of the SDK, with rustfmt and clippy. `bazel run @dbdcx//bazel:rustfmt` formats the code.

- `unit_test` tests the parsers, the tree, XPath, the conversions and the inference of types.
- `webbed_test` runs the functions on `dbdcx-driver`, with the cases and expected results of upstream's tests, and files
  in memory as external sources.
- `browser_test_chromium`, `browser_test_firefox` and `browser_test_webkit` run the table functions with files as
  external sources, and scalar functions on rows. WebKit needs libraries of the system, see `install-webkit-libraries`
  in the SDK.
- `hyper_test_chromium` runs SQL on the extension in Hyper ([tests/hyper](../tests/hyper)), with the hyperdb-wasm
  of the SDK.

Both test hosts bind the arguments of a call to the parameters of `dbdcx.yaml`, as a database does: a value converts to
the type of its parameter as SQL converts it, and text where a Bool is declared is an error.

### How this repository uses the SDK

The SDK is the Bazel module `dbdcx`, pinned to a commit in `MODULE.bazel` and in `.github/workflows/build.yml` and
`release.yml`. Bazel reads some things only from the root module, so this repository repeats them and has to update them
with the pin:

- the Rust toolchain (`MODULE.bazel`)
- `.bazelversion`, and the flags of `.bazelrc`, e.g. for the isolated crates of the SDK

To change the SDK and the extension together, point Bazel to a local checkout in `.bazelrc.user`, which git ignores:

```
common --override_module=dbdcx=/absolute/path/to/dbdc-extension-sdk
```

Afterwards push the SDK, update the commit in all three files and test without the override.

## License

The extension ports upstream's functions and behavior, and its tests take upstream's cases and expected results.
upstream is under the MIT License, Copyright (c) 2024-2026 Teague Sterling; the files that translate from it say so.
