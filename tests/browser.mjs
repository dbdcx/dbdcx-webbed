// The functions in a browser: the extension runs on the browser test host of the SDK, each instance in a Web Worker. The
// documents of the readers are files that the test passes as external sources, as in the native tests (tests/webbed.rs).
// The host binds the arguments to the parameters of the manifest, in their types.

export default ({ run, scalar, assert, assertEqual }) => {
    const file = (path, text, sequential = false) => ({ path, content: new TextEncoder().encode(text), sequential });
    const books = `<?xml version="1.0" encoding="UTF-8"?>
<books>
  <book id="1"><title>Database Systems</title><price>49.99</price><published>2024-01-15</published></book>
  <book id="2"><title>XML Processing</title><price>39.95</price><published>2023-12-01</published></book>
</books>`;

    describe('read_xml', () => {
        it('reads the records of a file', async () => {
            const result = await run({ name: 'read_xml', arguments: [[file('books.xml', books)]] });
            assertEqual(result.columns, ['id', 'title', 'price', 'published'], 'the columns are known when planned');
            assertEqual(
                result.rows,
                [
                    ['1', 'Database Systems', '49.99', '2024-01-15'],
                    ['2', 'XML Processing', '39.95', '2023-12-01'],
                ],
                'the rows',
            );
            assertEqual(result.liveExternalSources, 0, 'the extension dropped every reader');
        });

        it('reads several files, also without random access', async () => {
            const files = [file('a.xml', '<r><row><n>1</n></row></r>'), file('b.xml', '<r><row><n>2</n></row></r>', true)];
            const { rows } = await run({ name: 'read_xml', arguments: [files] });
            assertEqual(rows.map(([n]) => n).sort(), ['1', '2'], 'the rows of both');
        });

        it('selects records with XPath', async () => {
            const feed = '<rss><channel><item><title>A</title></item><item><title>B</title></item></channel></rss>';
            const { rows } = await run({ name: 'read_xml', arguments: [[file('feed.xml', feed)], "//item[title='B']"] });
            assertEqual(rows, [['B']], 'the selected record');
        });

        it('reports invalid files', async () => {
            const error = await run({ name: 'read_xml', arguments: [[file('bad.xml', '<r><row>')]] }).then(
                () => 'no error',
                e => e.message,
            );
            assert(error.includes("Invalid XML in 'bad.xml'"), error);
        });
    });

    describe('HTML', () => {
        it('reads documents as objects', async () => {
            const { rows } = await run({ name: 'read_html_objects', arguments: [[file('page.html', '<p>Hello')]] });
            assertEqual(rows, [['<p>Hello']], 'the text of the file');
        });

        it('extracts tables', async () => {
            const html = '<table><tr><th>Name</th></tr><tr><td>Ann</td></tr></table>';
            const { rows } = await run({ name: 'html_extract_tables', arguments: [html] });
            assertEqual(rows.length, 2, 'the header and the row');
        });

        it('parses records', async () => {
            const { rows } = await run({ name: 'parse_html', arguments: ['<ul><li>a</li><li>b</li></ul>', 'li'] });
            assertEqual(rows, [['a'], ['b']], 'the items');
        });
    });

    describe('options', () => {
        const xml = '<r><row><n>1</n></row><row><n>2</n></row></r>';

        it('takes booleans', async () => {
            const typed = await run({ name: 'parse_xml', arguments: [xml] });
            assertEqual(typed.rows, [['1'], ['2']], 'the rows');
            const result = await run({ name: 'parse_xml', arguments: [xml, null, null, true] });
            assertEqual(result.rows, [['1'], ['2']], 'the same rows, as text');
            const objects = await run({ name: 'parse_xml_objects', arguments: ['<r>', true] });
            assertEqual(objects.rows, [], 'ignore_errors skips the invalid text');
        });

        it('rejects a value of another type', async () => {
            const error = await run({ name: 'parse_xml', arguments: [xml, null, null, 'true'] }).then(
                () => 'no error',
                e => e.message,
            );
            assert(error.includes('argument 4 of parse_xml, all_varchar, is Utf8 and not Boolean'), error);
        });
    });

    describe('scalar functions', () => {
        it('check documents', async () => {
            const { results } = await scalar({ name: 'xml_valid', rows: [['<a><b/></a>'], ['<a>'], [null]] });
            assertEqual(results, ['true', 'false', null], 'a result for each row');
        });

        it('query documents with XPath', async () => {
            const doc = '<books><book><title>SQL</title></book><book><title>XML</title></book></books>';
            const { results } = await scalar({
                name: 'xml_extract_text',
                rows: [
                    [doc, '//title'],
                    [doc, 'count(//book)'],
                    [doc, '//isbn'],
                ],
            });
            assertEqual(results, ['[SQL, XML]', '[2]', '[]'], 'the texts, the value of count() and no match');
        });

        it('extract the text of HTML', async () => {
            const { results } = await scalar({ name: 'html_extract_text', rows: [['<p>Hello <b>world</b></p>']] });
            assertEqual(results, ['[Hello world]'], 'all text, as one item');
        });

        it('convert XML to JSON', async () => {
            const { results } = await scalar({ name: 'xml_to_json', rows: [['<person id="1"><name>Ann</name></person>']] });
            assertEqual(results, ['{"person":{"@id":"1","name":{"#text":"Ann"}}}'], 'attributes as @name');
            const prefixed = await scalar({
                name: 'xml_to_json',
                rows: [['<person id="1"><name>Ann</name></person>']],
                constants: [null, '_'],
            });
            assertEqual(prefixed.results, ['{"person":{"_id":"1","name":{"#text":"Ann"}}}'], 'the options are constants');
        });

        it('escape HTML', async () => {
            const { results } = await scalar({ name: 'html_escape', rows: [['<a href="x">&</a>'], [null]] });
            assertEqual(results, ['&lt;a href=&quot;x&quot;&gt;&amp;&lt;/a&gt;', null], 'the escaped text');
        });

        it('reject a value of another type', async () => {
            const error = await scalar({ name: 'xml_valid', rows: [[true]] }).then(
                () => 'no error',
                e => e.message,
            );
            assert(error.includes('is Boolean and not Utf8'), error);
        });
    });
};
