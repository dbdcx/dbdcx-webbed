// The functions in Hyper: SQL on the hyperdb-wasm of the SDK, which installs the extension like an application does.

export default ({ sql, files, assertEqual }) => {
    describe('webbed in Hyper', () => {
        it('reads XML files', async () => {
            const [a, b] = await files({
                'a.xml': '<r><row><n>1</n><day>2024-01-15</day></row></r>',
                'b.xml': '<r><row><n>2</n><day>2023-12-01</day></row></r>',
            });
            const { rows } = await sql(`SELECT n, day::text FROM read_xml(ARRAY['${a}', '${b}']) ORDER BY n`);
            assertEqual(rows, [['1', '2024-01-15'], ['2', '2023-12-01']], 'the records of both');
        });

        it('queries documents with XPath', async () => {
            const { rows } = await sql(`
                SELECT (xml_extract_text(doc, '//title'))[2], xml_valid(doc)
                FROM (VALUES ('<books><title>SQL</title><title>XML</title></books>')) AS t(doc)`);
            assertEqual(rows, [['XML', 'true']], 'the second title');
        });

        it('converts XML to JSON', async () => {
            const { rows } = await sql(`
                SELECT (xml_to_json(doc) -> 'person' ->> '@id') FROM (VALUES ('<person id="1"/>')) AS t(doc)`);
            assertEqual(rows, [['1']], 'an attribute');
        });
    });
};
