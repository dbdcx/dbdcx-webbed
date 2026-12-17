<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="misc/logo/banner-dark-theme.svg">
    <img src="misc/logo/banner-light-theme.svg" alt="dbdcx" width="180">
  </picture>
</p>
<p align="center"><strong>XML and HTML</strong></p>

---

A [dbdcx](https://github.com/dbdcx/dbdc-extension-sdk) extension for XML and HTML, a port of the DuckDB community
extension [webbed](https://github.com/teaguesterling/duckdb_webbed): `read_xml(source)` returns the records of XML
files as rows, `xml_extract_text(xml, xpath)` queries documents with XPath, and more. [More](docs/webbed.md).

```sh
bazel build //:webbed   # bazel-bin/webbed.wasm
bazel test //...
```

`dbdcx.yaml` declares the extension. A tag `v<version>` publishes a signed release, with the workflow of the SDK.
