use crate::models::{ColumnInfo, QueryResultDto, StoredConnection, TableSchemaDto};
use crate::security::{check_sql_safety, quote_ident_double};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::time::Instant;

const MAX_ROWS: usize = 500;

fn open_sqlite(conn: &StoredConnection) -> Result<Connection, String> {
    if conn.file_path.trim().is_empty() {
        return Err("SQLite 文件路径不能为空".to_string());
    }
    let flags = if conn.read_only {
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX
    } else {
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
    };
    let db = Connection::open_with_flags(&conn.file_path, flags)
        .map_err(|e| format!("打开 SQLite 失败: {e}"))?;
    let _ = db.busy_timeout(std::time::Duration::from_secs(5));
    if conn.read_only {
        let _ = db.execute_batch("PRAGMA query_only = ON;");
    }
    Ok(db)
}

fn sqlite_val_to_json(v: ValueRef<'_>) -> Value {
    match v {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => Value::from(i),
        ValueRef::Real(f) => Value::from(f),
        ValueRef::Text(bytes) => {
            let s = String::from_utf8_lossy(bytes);
            if s.len() > 2048 {
                Value::String(format!("{}… ({} B)", &s[..s.floor_char_boundary(2048)], s.len()))
            } else {
                Value::String(s.into_owned())
            }
        }
        ValueRef::Blob(b) => Value::String(format!("<BLOB {} bytes>", b.len())),
    }
}

pub fn test_connection(conn: &StoredConnection) -> Result<String, String> {
    let db = open_sqlite(conn)?;
    let ver: String = db
        .query_row("SELECT sqlite_version()", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    Ok(format!("SQLite {ver} 连接成功"))
}

pub fn list_schema(conn: &StoredConnection) -> Result<Vec<TableSchemaDto>, String> {
    let db = open_sqlite(conn)?;
    let mut stmt = db
        .prepare(
            "SELECT name, type, sql FROM sqlite_master \
             WHERE type IN ('table','view') AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut tables = Vec::new();
    for item in rows {
        let (name, kind, ddl) = item.map_err(|e| e.to_string())?;
        let pragma = format!("PRAGMA table_info({})", quote_ident_double(&name));
        let mut columns = Vec::new();
        if let Ok(mut cstmt) = db.prepare(&pragma)
            && let Ok(crows) = cstmt.query_map([], |r| {
                Ok(ColumnInfo {
                    name: r.get::<_, String>(1)?,
                    data_type: r.get::<_, String>(2).unwrap_or_default(),
                    nullable: r.get::<_, i64>(3).unwrap_or(0) == 0,
                    key: if r.get::<_, i64>(5).unwrap_or(0) > 0 {
                        "PK".to_string()
                    } else {
                        String::new()
                    },
                })
            })
        {
            for col in crows.flatten() {
                columns.push(col);
            }
        }
        tables.push(TableSchemaDto {
            schema: "main".to_string(),
            name,
            kind,
            columns,
            ddl,
            vector_columns: Vec::new(),
        });
    }
    Ok(tables)
}

pub fn get_table_ddl(conn: &StoredConnection, table: &str) -> Result<String, String> {
    let db = open_sqlite(conn)?;
    let ddl: Option<String> = db
        .query_row(
            "SELECT sql FROM sqlite_master WHERE name = ?1 AND type IN ('table','view')",
            [table],
            |r| r.get(0),
        )
        .map_err(|e| format!("读取 SQLite DDL 失败: {e}"))?;
    Ok(ddl.unwrap_or_default())
}

pub fn browse_table(
    conn: &StoredConnection,
    table: &str,
    limit: usize,
    offset: usize,
) -> Result<QueryResultDto, String> {
    let lim = limit.clamp(1, MAX_ROWS);
    let sql = format!(
        "SELECT * FROM {} LIMIT {} OFFSET {}",
        quote_ident_double(table),
        lim,
        offset
    );
    execute_sql(conn, &sql, true)
}

pub fn execute_sql(
    conn: &StoredConnection,
    sql: &str,
    confirmed: bool,
) -> Result<QueryResultDto, String> {
    if let Some(reason) = check_sql_safety(sql, conn.read_only, confirmed)? {
        return Ok(QueryResultDto {
            columns: Vec::new(),
            rows: Vec::new(),
            affected_rows: None,
            elapsed_ms: 0,
            truncated: false,
            requires_confirm: true,
            confirm_reason: Some(reason),
        });
    }
    let started = Instant::now();
    let db = open_sqlite(conn)?;
    let mut stmt = db.prepare(sql).map_err(|e| format!("SQL 语法错误: {e}"))?;
    let col_count = stmt.column_count();
    if col_count == 0 {
        let affected = stmt.execute([]).map_err(|e| format!("SQL 执行失败: {e}"))? as u64;
        return Ok(QueryResultDto {
            columns: Vec::new(),
            rows: Vec::new(),
            affected_rows: Some(affected),
            elapsed_ms: started.elapsed().as_millis() as u64,
            truncated: false,
            requires_confirm: false,
            confirm_reason: None,
        });
    }
    let columns: Vec<String> = stmt.column_names().map(ToString::to_string).collect();
    let mut raw_rows = stmt.query([]).map_err(|e| format!("SQL 查询失败: {e}"))?;
    let mut rows = Vec::new();
    let mut truncated = false;
    while let Some(row) = raw_rows.next().map_err(|e| format!("读取行失败: {e}"))? {
        if rows.len() >= MAX_ROWS {
            truncated = true;
            break;
        }
        let mut vals = Vec::with_capacity(col_count);
        for idx in 0..col_count {
            let v = row.get_ref(idx).map_err(|e| e.to_string())?;
            vals.push(sqlite_val_to_json(v));
        }
        rows.push(vals);
    }
    Ok(QueryResultDto {
        columns,
        rows,
        affected_rows: None,
        elapsed_ms: started.elapsed().as_millis() as u64,
        truncated,
        requires_confirm: false,
        confirm_reason: None,
    })
}
