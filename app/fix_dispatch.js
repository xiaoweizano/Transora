const fs = require("fs");
const p = "src-tauri/src/main.rs";
let s = fs.readFileSync(p, "utf8");

// 1) send_to_browser：恢复为 v1 单调用（浏览器端 wasm 是 v1 协议）
const browserBad = `        let result = match version {
            connectivity::TransferVersion::V2 => {
                connectivity::transfer::run_send_v2(&conn, &task_id2, files, move |p| {
                    let _ = handle_for_progress.emit(
                        "transfer-progress",
                        serde_json::json!({
                            "task_id": p.task_id,
                            "file_index": p.file_index,
                            "file_name": p.file_name,
                            "total_files": p.total_files,
                            "total_bytes": p.total_bytes,
                            "done_bytes": p.done_bytes,
                            "resumed": p.resumed,
                        }),
                    );
                })
                .await
            }
            connectivity::TransferVersion::V1 => {
                connectivity::transfer::run_send(&conn, &task_id2, files, move |p| {
                    let _ = handle_for_progress.emit(
                        "transfer-progress",
                        serde_json::json!({
                            "task_id": p.task_id,
                            "file_index": p.file_index,
                            "file_name": p.file_name,
                            "total_files": p.total_files,
                            "total_bytes": p.total_bytes,
                            "done_bytes": p.done_bytes,
                            "resumed": p.resumed,
                        }),
                    );
                })
                .await
            }
        };

        match result {`;
const browserGood = `        // 浏览器端 wasm 为 v1 协议（协议文档 §10/§11）
        let result = connectivity::transfer::run_send(&conn, &task_id2, files, move |p| {
            let _ = handle_for_progress.emit(
                "transfer-progress",
                serde_json::json!({
                    "task_id": p.task_id,
                    "file_index": p.file_index,
                    "file_name": p.file_name,
                    "total_files": p.total_files,
                    "total_bytes": p.total_bytes,
                    "done_bytes": p.done_bytes,
                    "resumed": p.resumed,
                }),
            );
        })
        .await;

        match result {`;
if (!s.includes(browserBad)) { console.log("browser block not found"); process.exit(1); }
s = s.replace(browserBad, browserGood);

// 2) send_files：按 version 分派 v2/v1
const sendFilesOld = `        let result = connectivity::transfer::run_send_v2(&conn, &task_id2, files, move |p| {
            let _ = handle_for_progress.emit(
                "transfer-progress",
                serde_json::json!({
                    "task_id": p.task_id,
                    "file_index": p.file_index,
                    "file_name": p.file_name,
                    "total_files": p.total_files,
                    "total_bytes": p.total_bytes,
                    "done_bytes": p.done_bytes,
                    "resumed": p.resumed,
                }),
            );
        })
        .await;`;
const sendFilesNew = `        let result = match version {
            connectivity::TransferVersion::V2 => {
                connectivity::transfer::run_send_v2(&conn, &task_id2, files, move |p| {
                    let _ = handle_for_progress.emit(
                        "transfer-progress",
                        serde_json::json!({
                            "task_id": p.task_id,
                            "file_index": p.file_index,
                            "file_name": p.file_name,
                            "total_files": p.total_files,
                            "total_bytes": p.total_bytes,
                            "done_bytes": p.done_bytes,
                            "resumed": p.resumed,
                        }),
                    );
                })
                .await
            }
            connectivity::TransferVersion::V1 => {
                connectivity::transfer::run_send(&conn, &task_id2, files, move |p| {
                    let _ = handle_for_progress.emit(
                        "transfer-progress",
                        serde_json::json!({
                            "task_id": p.task_id,
                            "file_index": p.file_index,
                            "file_name": p.file_name,
                            "total_files": p.total_files,
                            "total_bytes": p.total_bytes,
                            "done_bytes": p.done_bytes,
                            "resumed": p.resumed,
                        }),
                    );
                })
                .await
            }
        };`;
if (!s.includes(sendFilesOld)) { console.log("send_files block not found"); process.exit(1); }
s = s.replace(sendFilesOld, sendFilesNew);

fs.writeFileSync(p, s);
console.log("fixed");