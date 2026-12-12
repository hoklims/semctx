use crate::{extract_document, normalize_path};
use serde_json::{Value, json};
use unicode_normalization::UnicodeNormalization;

pub fn document_facts(
    path: &str,
    content: &str,
    repository_id: &str,
    first_ordinal: usize,
) -> Vec<Value> {
    let doc = extract_document(path, content);
    let doc_id = format!("doc:{}", normalize_path(&doc.rel_path));
    let evidence = json!([{ "filePath": doc.rel_path, "startLine": 1, "sourceKind": "document" }]);
    let mut facts = Vec::new();
    let mut push = |mut fact: Value| {
        fact["evidence"] = evidence.clone();
        fact["ordinal"] = json!(first_ordinal + facts.len());
        facts.push(fact);
    };

    let mut document = json!({
        "factType": "node", "id": doc_id, "kind": "document", "name": doc.title,
        "filePath": doc.rel_path,
        "tags": if doc.deprecated { vec!["deprecated"] } else { vec![] },
        "metadata": { "type": doc.document_type, "deprecated": doc.deprecated },
    });
    if let Some(context) = &doc.bounded_context {
        document["boundedContext"] = json!(context);
    }
    if let Some(status) = &doc.status {
        document["metadata"]["status"] = json!(status);
    }
    push(document);
    push(edge("belongs_to", &doc_id, repository_id));

    for (names, prefix, kind) in [
        (doc.capabilities, "cap", "capability"),
        (doc.invariants, "inv", "invariant"),
    ] {
        for name in names {
            let id = format!("{prefix}:{}", slugify(&name));
            push(json!({
                "factType": "node", "id": id, "kind": kind, "name": name,
                "tags": ["from-doc"], "metadata": {},
            }));
            push(edge("documents", &doc_id, &id));
        }
    }

    if doc.document_type == "adr" || doc.decision.is_some() {
        let path_slug = slugify(&doc.rel_path);
        let id = format!("dec:{}", slugify(&path_slug));
        let statement = doc.decision.as_deref().unwrap_or(&doc.title);
        let mut decision = json!({
            "factType": "node", "id": id, "kind": "decision", "name": doc.title,
            "filePath": doc.rel_path, "tags": [], "metadata": { "statement": statement },
        });
        if let Some(context) = &doc.bounded_context {
            decision["boundedContext"] = json!(context);
        }
        push(decision);
        push(edge("decides", &doc_id, &id));
    }

    if let Some(context) = doc.bounded_context {
        let id = format!("bc:{}", slugify(&context));
        push(json!({
            "factType": "node", "id": id, "kind": "bounded_context", "name": context,
            "tags": [], "metadata": {},
        }));
        push(edge("belongs_to", &doc_id, &id));
    }

    for target in doc.contradicts {
        let target_id = format!("doc:{}", normalize_path(&target));
        let mut contradiction = edge("contradicts", &doc_id, &target_id);
        contradiction["provenance"] = json!("authored");
        push(contradiction);
    }

    facts
}

fn edge(kind: &str, from: &str, to: &str) -> Value {
    json!({ "factType": "edge", "kind": kind, "from": from, "to": to, "metadata": {} })
}

pub(crate) fn slugify(name: &str) -> String {
    let ascii: String = name.to_lowercase().nfkd().filter(char::is_ascii).collect();
    let mut slug = String::new();
    for part in ascii
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
    {
        if !slug.is_empty() {
            slug.push('-');
        }
        slug.push_str(part);
    }
    slug.truncate(60);
    if slug.is_empty() {
        "empty".to_owned()
    } else {
        slug
    }
}
