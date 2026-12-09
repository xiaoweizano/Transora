//! 调试工具：列出指定数据库中的设备表内容。
//! 用法：cargo run -p transora-core --example list-devices -- <db路径>
use rusqlite::Connection;

fn main() {
    let path = std::env::args().nth(1).expect("用法: list-devices <db路径>");
    let conn = Connection::open_with_flags(
        &path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("打开数据库失败");
    let mut stmt = conn
        .prepare("SELECT device_id, display_name, platform, trusted, last_seen_at FROM devices")
        .unwrap();
    let rows = stmt
        .query_map([], |r| {
            Ok(format!(
                "{} | {} | {} | trusted={} | {}",
                &r.get::<_, String>(0)?[..16.min(r.get::<_, String>(0).unwrap().len())],
                r.get::<_, String>(1).unwrap(),
                r.get::<_, Option<String>>(2).unwrap().unwrap_or_default(),
                r.get::<_, i64>(3).unwrap(),
                r.get::<_, Option<String>>(4).unwrap().unwrap_or_default(),
            ))
        })
        .unwrap();
    for row in rows {
        println!("{}", row.unwrap());
    }
}
