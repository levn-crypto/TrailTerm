use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DbEngine {
    Sqlite,
    Postgres,
    Mysql,
    Redis,
    Qdrant,
    Milvus,
    Chroma,
}

impl DbEngine {
    pub fn is_vector(&self) -> bool {
        matches!(self, DbEngine::Qdrant | DbEngine::Milvus | DbEngine::Chroma)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredConnection {
    pub id: String,
    pub name: String,
    pub engine: DbEngine,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub database: String,
    #[serde(default)]
    pub file_path: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default = "default_true")]
    pub read_only: bool,
    #[serde(default)]
    pub secret_enc: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionSummary {
    pub id: String,
    pub name: String,
    pub engine: DbEngine,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub database: String,
    pub file_path: String,
    pub base_url: String,
    pub read_only: bool,
    pub has_secret: bool,
}

impl From<&StoredConnection> for ConnectionSummary {
    fn from(c: &StoredConnection) -> Self {
        Self {
            id: c.id.clone(),
            name: c.name.clone(),
            engine: c.engine.clone(),
            host: c.host.clone(),
            port: c.port,
            username: c.username.clone(),
            database: c.database.clone(),
            file_path: c.file_path.clone(),
            base_url: c.base_url.clone(),
            read_only: c.read_only,
            has_secret: c.secret_enc.as_deref().is_some_and(|s| !s.is_empty()),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveConnectionReq {
    pub id: Option<String>,
    pub name: String,
    pub engine: DbEngine,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub database: String,
    #[serde(default)]
    pub file_path: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default = "default_true")]
    pub read_only: bool,
    #[serde(default)]
    pub secret: Option<String>,
    #[serde(default)]
    pub clear_secret: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ColumnInfo {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub key: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TableSchemaDto {
    pub schema: String,
    pub name: String,
    pub kind: String,
    pub columns: Vec<ColumnInfo>,
    pub ddl: Option<String>,
    pub vector_columns: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryResultDto {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    pub affected_rows: Option<u64>,
    pub elapsed_ms: u64,
    pub truncated: bool,
    pub requires_confirm: bool,
    pub confirm_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RedisKeyItem {
    pub key: String,
    pub key_type: String,
    pub ttl: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VectorCollectionDto {
    pub name: String,
    pub points_count: Option<u64>,
    pub dimension: Option<u64>,
    pub distance: Option<String>,
    pub status: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VectorPointDto {
    pub id: String,
    pub score: Option<f64>,
    pub vector_dim: Option<usize>,
    pub vector_preview: Option<Vec<f64>>,
    pub payload: Value,
}
