use super::*;
use crate::tools::graph_files::tests::{a_file, fake_graph, with_account, Fake};
use serde_json::json;

async fn workbook() -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    crate::tools::spreadsheet::create_workbook(
        dir.path().to_str().unwrap(),
        "a.xlsx",
        json!([{"name": "Data", "rows": [{"name": "Ana", "total": 5}]}]),
    )
    .await
    .unwrap();
    std::fs::read(dir.path().join("a.xlsx")).unwrap()
}

async fn run(fake: &Fake) -> Result<String, String> {
    let rows = vec![json!({"name": "Luis", "total": 3})
        .as_object()
        .unwrap()
        .clone()];
    with_account(
        fake,
        write_rows(
            &fake.base,
            "graph-test",
            "https://contoso.sharepoint.com/:x:/s/gastos",
            "",
            "",
            rows,
        ),
    )
    .await
}

#[tokio::test]
async fn rows_reach_a_shared_workbook_even_after_someone_else_saved_it() {
    let fake = fake_graph(a_file("gastos.xlsx", 10), workbook().await, 1).await;
    let out = run(&fake).await.unwrap();
    assert!(
        out.contains("1 rows added") && out.contains("gastos.xlsx"),
        "{out}"
    );

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.xlsx");
    std::fs::write(&path, &*fake.file.lock().unwrap()).unwrap();
    let text = crate::tools::docs::read_document_or_text_sync(&path).unwrap();
    assert!(
        text.contains("Ana") && text.matches("Luis").count() == 1,
        "{text}"
    );

    // The short-lived addresses get no token; the guarded upload says which version it read.
    let requests = fake.requests.lock().unwrap().clone();
    for line in &requests {
        if line.starts_with("get /download") || line.starts_with("put /upload") {
            assert!(line.contains("token=false"), "{line}");
        }
        if line.contains("createuploadsession") {
            assert!(line.contains("if_match=true"), "{line}");
        }
    }
}

#[tokio::test]
async fn a_workbook_that_keeps_changing_is_left_alone() {
    let original = workbook().await;
    let fake = fake_graph(
        a_file("gastos.xlsx", 10),
        original.clone(),
        ATTEMPTS as usize,
    )
    .await;
    let error = run(&fake).await.unwrap_err();
    assert!(error.contains("kept changing"), "{error}");
    assert_eq!(*fake.file.lock().unwrap(), original);
}

#[tokio::test]
async fn only_a_workbook_takes_rows() {
    for shared in [
        a_file("notas.docx", 10),
        crate::tools::graph_files::tests::a_folder("Gastos"),
    ] {
        let fake = fake_graph(shared, workbook().await, 0).await;
        let error = run(&fake).await.unwrap_err();
        assert!(error.contains(".xlsx"), "{error}");
    }
}
