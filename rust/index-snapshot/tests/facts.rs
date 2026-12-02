use rusqlite::Connection;
use semctx_index_snapshot::{
    decode_index_facts, decode_sql_facts, read_checkpointed_index_health_snapshot,
};
use serde_json::json;
use std::fs;

#[test]
fn decodes_typescript_and_document_rows_without_widening_sql_readback() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join(".semctx");
    fs::create_dir(&workspace).unwrap();
    fs::write(workspace.join("config.json"), "{}").unwrap();
    let database = workspace.join("semctx.db");
    let connection = Connection::open(database).unwrap();
    connection.execute_batch(
        r#"CREATE TABLE nodes (id, kind, name, file_path, bounded_context, exported, tags, evidence, metadata);
         CREATE TABLE edges (id, kind, from_id, to_id, evidence, metadata);
         CREATE TABLE evidence (id, file_path, start_line, end_line, source_kind, excerpt);
         CREATE TABLE claims (id, kind, statement, subject_node_ids, evidence_ids, authority, freshness, confidence, verification_status, valid_from, valid_until, tags);
         CREATE TABLE meta (key, value);
         INSERT INTO nodes VALUES
           ('doc:README.md','document','Guide','README.md',NULL,NULL,'[]',
            '[{"filePath":"README.md","sourceKind":"document","startLine":1}]','{}'),
           ('interface:src/a.ts:Account','interface','Account','src/a.ts',NULL,1,'[]','[]','{}');
         INSERT INTO edges VALUES ('edge:covers','covers','test:src/a.test.ts','interface:src/a.ts:Account',
           '[{"filePath":"src/a.test.ts","sourceKind":"test","endLine":2}]','{}');
         INSERT INTO evidence VALUES ('evidence:a','src/a.test.ts',1,2,'test',NULL);
         INSERT INTO claims VALUES ('claim:a','contract','Account','["interface:src/a.ts:Account"]',
           '["evidence:a"]',0.95,0.9,0.8,'statically_verified',NULL,NULL,'["exported"]');"#
    ).unwrap();
    let snapshot = || read_checkpointed_index_health_snapshot(temp.path()).unwrap();
    assert!(decode_sql_facts(snapshot()).is_err());
    let facts = decode_index_facts(snapshot()).unwrap();
    assert_eq!(
        facts["graph"]["nodes"][0]["evidence"][0],
        json!({"filePath":"README.md","sourceKind":"document","startLine":1})
    );
    assert_eq!(facts["graph"]["nodes"][1]["exported"], true);
    assert_eq!(
        facts["graph"]["edges"][0]["evidence"][0]["sourceKind"],
        "test"
    );
    assert_eq!(facts["evidence"][0]["endLine"], 2);
    assert_eq!(
        facts["claims"][0]["verificationStatus"],
        "statically_verified"
    );

    connection
        .execute_batch("UPDATE claims SET verification_status='runtime_verified';")
        .unwrap();
    assert!(decode_index_facts(snapshot()).is_err());
}
