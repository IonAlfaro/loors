use super::*;

fn rows(value: Value) -> Vec<Vec<Value>> {
    serde_json::from_value(value).unwrap()
}

fn items(value: Value) -> Vec<Map<String, Value>> {
    serde_json::from_value(value).unwrap()
}

#[test]
fn rows_without_a_key_go_after_the_last_one() {
    let sheet = rows(json!([[], ["Name", "Total"], ["Ana", 5]]));
    let plan = plan(&sheet, "", &items(json!([{"total": 3, "NAME": "Luis"}]))).unwrap();
    assert_eq!(plan.updated, 0);
    assert_eq!(plan.appended, vec![vec![json!("Luis"), json!(3)]]);
}

#[test]
fn a_known_key_updates_only_the_given_cells() {
    let sheet = rows(json!([["Id", "Total", "Note"], ["7", 5, "x"], [8, 1]]));
    let plan = plan(
        &sheet,
        "id",
        &items(json!([{"id": 8, "total": 9}, {"id": 9, "total": 2}])),
    )
    .unwrap();
    assert_eq!(plan.updated, 1);
    assert_eq!(plan.cells, vec![(3, 0, json!(8)), (3, 1, json!(9))]);
    assert_eq!(plan.appended, vec![vec![json!(9), json!(2), Value::Null]]);
}

#[test]
fn the_same_new_key_twice_is_one_row() {
    let sheet = rows(json!([["Id", "Total"]]));
    let plan = plan(
        &sheet,
        "Id",
        &items(json!([{"id": 1, "total": 1}, {"id": "1", "total": 2}])),
    )
    .unwrap();
    assert_eq!(plan.appended.len(), 1);
    assert_eq!(plan.appended[0][1], json!(2));
}

#[test]
fn problems_are_named() {
    let sheet = rows(json!([["Id", "Total"], [1, {"formula": 10}], [2, 1], [2, 3]]));
    let err = |key: &str, data: Value| plan(&sheet, key, &items(data)).unwrap_err();
    assert!(err("", json!([{"nope": 1}])).contains("no column 'nope'"));
    assert!(err("id", json!([{"total": 1}])).contains("key column"));
    assert!(err("id", json!([{"id": 1, "total": 5}])).contains("holds a formula"));
    assert!(err("id", json!([{"id": 2, "total": 5}])).contains("Several rows"));
    assert!(plan(&rows(json!([[], []])), "", &items(json!([{"a": 1}])))
        .unwrap_err()
        .contains("empty"));
}

#[test]
fn a_formula_is_told_from_text_that_starts_like_one() {
    let typed = read_cell(&json!({"userEnteredValue": {"stringValue": "=hello"}}));
    let sheet = vec![
        rows(json!([["Id", "Note"]])).remove(0),
        vec![json!(1), typed],
    ];
    assert!(plan(&sheet, "Id", &items(json!([{"id": 1, "note": "new"}]))).is_ok());
    let formula = read_cell(
        &json!({"userEnteredValue": {"formulaValue": "=A1"}, "effectiveValue": {"numberValue": 2}}),
    );
    assert_eq!(formula, json!({"formula": 2}));
}

#[test]
fn production_requests_go_to_the_sheets_host() {
    assert_eq!(API, "https://sheets.googleapis.com");
}

#[test]
fn text_that_looks_like_a_formula_is_written_as_text() {
    assert_eq!(written(&json!("=1+1")), json!("=1+1"));
    assert_eq!(written(&json!({"a": 1})), json!("{\"a\":1}"));
}

use crate::connections::tests::authorization::ENV_LOCK;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// A pretend Sheets API with one spreadsheet of two tabs; it keeps what it was asked to write.
async fn fake_sheets() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut data = Vec::new();
            let mut chunk = [0u8; 8192];
            let (head, body) = loop {
                let n = socket.read(&mut chunk).await.unwrap_or(0);
                data.extend_from_slice(&chunk[..n]);
                if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&data[..at]).to_string();
                    let length = head
                        .to_ascii_lowercase()
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:").map(str::to_string))
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if data.len() >= at + 4 + length {
                        break (head, String::from_utf8_lossy(&data[at + 4..]).to_string());
                    }
                }
                if n == 0 {
                    break (String::new(), String::new());
                }
            };
            let line = head.lines().next().unwrap_or_default().to_string();
            log.lock().unwrap().push(format!("{line} {body}"));
            let payload = if line.starts_with("POST /token") {
                json!({"access_token": "t", "expires_in": 3600})
            } else if line.starts_with("GET") && line.contains("ranges=%27Gastos%27") {
                let text = |t: &str| json!({"userEnteredValue": {"stringValue": t}});
                // The table starts in column B.
                json!({"sheets": [{"data": [{"rowData": [
                    {"values": [{}, text("Id"), text("Total")]},
                    {"values": [{}, text("a1"), {"userEnteredValue": {"numberValue": 5}}]}
                ]}]}]})
            } else if line.starts_with("GET /v4/spreadsheets/BOOK123456?") {
                json!({"properties": {"title": "Registro"}, "sheets": [{"properties": {"title": "Gastos"}}, {"properties": {"title": "Otra"}}]})
            } else if line.starts_with("POST /v4/spreadsheets/BOOK123456") {
                json!({})
            } else {
                json!({"error": {"message": "not found"}})
            }
            .to_string();
            let status = if payload.contains("not found") {
                404
            } else {
                200
            };
            let reply = format!(
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                payload.len()
            );
            let _ = socket.write_all(reply.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });
    (base, seen)
}

#[tokio::test]
async fn rows_are_updated_and_added_in_the_named_tab() {
    let (base, seen) = fake_sheets().await;
    let _serial = ENV_LOCK.lock().await;
    let data = tempfile::tempdir().unwrap();
    std::env::set_var("LOORS_DATA_DIR", data.path());
    std::env::set_var("LOORS_TEST_SHEETS_SECRET", "s3cret");
    crate::connections::save_connection(crate::connections::Connection {
        id: "sheets-test".into(),
        preset: "google".into(),
        grant: "client_credentials".into(),
        client_id: "app".into(),
        client_secret: "${LOORS_TEST_SHEETS_SECRET}".into(),
        token_url: format!("{base}/token"),
        allowed_hosts: vec!["127.0.0.1".into()],
        ..Default::default()
    })
    .unwrap();
    let link = "https://docs.google.com/spreadsheets/d/BOOK123456/edit#gid=0";
    let data_rows = items(json!([{"id": "a1", "total": 6}, {"id": "b2", "total": 1}]));
    let out = write_rows(
        &base,
        "sheets-test",
        link,
        "gastos",
        "Id",
        data_rows.clone(),
    )
    .await
    .unwrap();
    assert_eq!(
        out,
        "Google Sheet updated: 1 rows added, 1 updated: Registro / Gastos"
    );
    let missing = write_rows(&base, "sheets-test", link, "Nada", "", data_rows)
        .await
        .unwrap_err();
    std::env::remove_var("LOORS_DATA_DIR");
    assert!(
        missing.contains("no sheet 'Nada'") && missing.contains("Otra"),
        "{missing}"
    );

    let writes: Vec<String> = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|l| l.starts_with("POST /v4"))
        .cloned()
        .collect();
    assert_eq!(writes.len(), 2, "{writes:?}");
    assert!(writes[0].contains("values:batchUpdate") && writes[0].contains("'Gastos'!C2"));
    assert!(writes[0].contains("RAW"));
    let appended: Value = serde_json::from_str(&writes[1][writes[1].find('{').unwrap()..]).unwrap();
    assert_eq!(
        appended["requests"][0]["appendCells"]["rows"][0]["values"],
        json!([{}, {"userEnteredValue": {"stringValue": "b2"}}, {"userEnteredValue": {"numberValue": 1}}])
    );
}

#[test]
fn a_date_finds_its_row_and_stays_a_date() {
    let day = |n: f64| {
        read_cell(&json!({
            "userEnteredValue": {"numberValue": n},
            "effectiveValue": {"numberValue": n},
            "effectiveFormat": {"numberFormat": {"type": "DATE"}}
        }))
    };
    let sheet = vec![
        vec![json!("Day"), json!("Paid"), json!("Total")],
        vec![day(46096.0), day(46097.0), json!(1)],
        vec![json!("2026-03-20"), Value::Null, json!(2)],
    ];
    let plan = plan(
        &sheet,
        "Day",
        &items(json!([
            {"Day": "2026-03-15", "Paid": "2026-03-17", "Total": 5},
            {"Day": "2026-03-20", "Total": 6},
            {"Day": "2026-03-21", "Total": 7}
        ])),
    )
    .unwrap();
    assert_eq!(
        plan.cells,
        vec![
            (2, 0, json!(46096.0)),
            (2, 1, json!(46098.0)),
            (2, 2, json!(5)),
            (3, 0, json!("2026-03-20")),
            (3, 2, json!(6)),
        ]
    );
    assert_eq!(plan.appended.len(), 1);
}
