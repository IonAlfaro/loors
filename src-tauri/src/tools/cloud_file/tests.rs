use super::*;
use crate::tools::graph_files::tests::{a_file, a_folder, fake_graph, with_account};

async fn run(
    fake: &crate::tools::graph_files::tests::Fake,
    workspace: &str,
    operation: &str,
    local: &str,
    name: &str,
) -> Result<String, String> {
    with_account(
        fake,
        run_at(
            &fake.base,
            workspace,
            "graph-test",
            operation,
            "https://contoso.sharepoint.com/:f:/s/facturas",
            local,
            name,
        ),
    )
    .await
}

#[tokio::test]
async fn a_file_comes_into_the_workspace_without_leaving_it() {
    let fake = fake_graph(a_file("factura.pdf", 7), b"PDFDATA".to_vec(), 0).await;
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().to_str().unwrap();
    let out = run(&fake, workspace, "download", "in/factura.pdf", "")
        .await
        .unwrap();
    assert_eq!(out, "in/factura.pdf");
    assert_eq!(
        std::fs::read(dir.path().join("in/factura.pdf")).unwrap(),
        b"PDFDATA"
    );
    for bad in ["../x.pdf", "/etc/x.pdf", ""] {
        assert!(
            run(&fake, workspace, "download", bad, "").await.is_err(),
            "{bad}"
        );
    }
}

#[tokio::test]
async fn a_folder_is_not_a_file_and_a_big_file_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().to_str().unwrap();
    let fake = fake_graph(a_folder("Facturas"), Vec::new(), 0).await;
    let error = run(&fake, workspace, "download", "x.pdf", "")
        .await
        .unwrap_err();
    assert!(error.contains("folder"), "{error}");
    let fake = fake_graph(a_file("big.zip", 80 << 20), Vec::new(), 0).await;
    let error = run(&fake, workspace, "download", "x.zip", "")
        .await
        .unwrap_err();
    assert!(error.contains("larger"), "{error}");
    assert!(!dir.path().join("x.zip").exists());
}

#[tokio::test]
async fn a_file_goes_into_a_folder_under_its_own_or_a_given_name() {
    let fake = fake_graph(a_folder("Facturas"), Vec::new(), 0).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("informe final.pdf"), b"REPORT").unwrap();
    let workspace = dir.path().to_str().unwrap();
    let out = run(&fake, workspace, "upload", "informe final.pdf", "")
        .await
        .unwrap();
    assert_eq!(out, "https://contoso.sharepoint.com/open/it");
    assert_eq!(*fake.file.lock().unwrap(), b"REPORT");
    run(&fake, workspace, "upload", "informe final.pdf", "mayo.pdf")
        .await
        .unwrap();
    let requests = fake.requests.lock().unwrap().join("\n");
    assert!(
        requests.contains("items/f1:/informe%20final.pdf:/createuploadsession"),
        "{requests}"
    );
    assert!(
        requests.contains("items/f1:/mayo.pdf:/createuploadsession"),
        "{requests}"
    );
    for bad in ["../x.pdf", "a/b.pdf", "con:dos.pdf"] {
        let error = run(&fake, workspace, "upload", "informe final.pdf", bad)
            .await
            .unwrap_err();
        assert!(error.contains("cannot be the name"), "{bad}: {error}");
    }
}

#[tokio::test]
async fn a_link_to_a_file_has_its_content_replaced() {
    let fake = fake_graph(a_file("tarifas.xlsx", 3), b"OLD".to_vec(), 0).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("t.xlsx"), b"NEW").unwrap();
    run(&fake, dir.path().to_str().unwrap(), "upload", "t.xlsx", "")
        .await
        .unwrap();
    assert_eq!(*fake.file.lock().unwrap(), b"NEW");
    let requests = fake.requests.lock().unwrap().join("\n");
    assert!(
        requests.contains("items/i1/createuploadsession") && requests.contains("if_match=false")
    );
}

#[tokio::test]
async fn nothing_is_uploaded_from_outside_the_workspace_or_with_a_wrong_operation() {
    let fake = fake_graph(a_folder("Facturas"), Vec::new(), 0).await;
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().to_str().unwrap();
    assert!(run(&fake, workspace, "upload", "../secret.txt", "")
        .await
        .is_err());
    assert!(run(&fake, workspace, "upload", "missing.pdf", "")
        .await
        .is_err());
    let error = run(&fake, workspace, "delete", "x", "").await.unwrap_err();
    assert!(error.contains("Unknown operation"), "{error}");
    assert!(fake
        .requests
        .lock()
        .unwrap()
        .iter()
        .all(|r| !r.contains("upload")));
}
