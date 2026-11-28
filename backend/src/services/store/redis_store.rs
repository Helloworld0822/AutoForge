use super::ProjectStore;
use crate::domain::{Project, ProjectView};
use crate::error::{AutoForgeError, Result};
use async_trait::async_trait;
use redis::aio::ConnectionManager;
use redis::AsyncCommands;
use uuid::Uuid;

const KEY_PREFIX: &str = "autoforge:project:";
const KEY_INDEX: &str = "autoforge:index:projects";
const BATCH_SIZE: usize = 128;
// Bump the version when ProjectView fields or their derivation change so older
// projections fall back to reading the full record.
const VIEW_FIELD: &[u8] = br#","_autoforge_view_v2":"#;
const VIEW_WINDOW: usize = 8192;

fn encode_project(project: &Project) -> serde_json::Result<Vec<u8>> {
    let mut record = serde_json::to_vec(project)?;
    if record.len() <= VIEW_WINDOW {
        return Ok(record);
    }
    // The newline delimits the final field because compact JSON escapes newlines in strings.
    let mut tail = vec![b'\n'];
    tail.extend_from_slice(VIEW_FIELD);
    serde_json::to_writer(&mut tail, &ProjectView::from(project))?;
    tail.push(b'}');
    if tail.len() <= VIEW_WINDOW {
        record.pop();
        record.extend_from_slice(&tail);
    }
    Ok(record)
}

fn decode_view(record: &[u8]) -> Option<ProjectView> {
    let start = record.iter().rposition(|byte| *byte == b'\n')? + 1;
    let view = record[start..]
        .strip_prefix(VIEW_FIELD)?
        .strip_suffix(b"}")?;
    serde_json::from_slice(view).ok()
}

pub struct RedisProjectStore {
    conn: ConnectionManager,
}

const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

fn store_error(e: redis::RedisError) -> AutoForgeError {
    AutoForgeError::Store(e.to_string())
}

impl RedisProjectStore {
    pub async fn connect(redis_url: &str) -> Result<Self> {
        let client = redis::Client::open(redis_url).map_err(store_error)?;
        let mut conn = tokio::time::timeout(CONNECT_TIMEOUT, client.get_connection_manager())
            .await
            .map_err(|_| AutoForgeError::Store("timed out connecting to Redis".into()))?
            .map_err(store_error)?;
        // Reconcile records written by earlier versions. Concurrent backfills and saves
        // only add members, so an interrupted startup can safely restart at cursor zero.
        let mut cursor: u64 = 0;
        loop {
            let (next, keys): (u64, Vec<String>) = redis::cmd("SCAN")
                .arg(cursor)
                .arg("MATCH")
                .arg("autoforge:project:*")
                .arg("COUNT")
                .arg(BATCH_SIZE)
                .query_async(&mut conn)
                .await
                .map_err(store_error)?;
            if !keys.is_empty() {
                conn.sadd::<_, _, ()>(KEY_INDEX, &keys)
                    .await
                    .map_err(store_error)?;
            }
            cursor = next;
            if cursor == 0 {
                break;
            }
        }
        Ok(Self { conn })
    }

    fn key(id: Uuid) -> String {
        format!("{KEY_PREFIX}{id}")
    }

    fn decode_project(key: &str, data: &[u8]) -> Option<Project> {
        serde_json::from_slice(data)
            .map_err(|e| tracing::warn!(key, error = %e, "skipping corrupt project record"))
            .ok()
    }

    async fn read_batch<T>(
        conn: &mut ConnectionManager,
        keys: &[String],
        project: impl Fn(Project) -> T,
    ) -> Result<Vec<Option<T>>> {
        let records: Vec<Option<Vec<u8>>> = conn.mget(keys).await.map_err(store_error)?;
        Ok(keys
            .iter()
            .zip(records)
            .map(|(key, record)| {
                record
                    .and_then(|data| Self::decode_project(key, &data))
                    .map(&project)
            })
            .collect())
    }
}

#[async_trait]
impl ProjectStore for RedisProjectStore {
    async fn save(&self, project: &Project) -> Result<()> {
        let mut conn = self.conn.clone();
        let json = encode_project(project).map_err(|e| AutoForgeError::Store(e.to_string()))?;
        let key = Self::key(project.id.0);
        redis::pipe()
            .atomic()
            .set(&key, json)
            .ignore()
            .sadd(KEY_INDEX, &key)
            .ignore()
            .query_async(&mut conn)
            .await
            .map_err(store_error)
    }

    async fn get(&self, id: Uuid) -> Result<Option<Project>> {
        let mut conn = self.conn.clone();
        let json: Option<String> = conn.get(Self::key(id)).await.map_err(store_error)?;
        json.map(|s| serde_json::from_str(&s).map_err(|e| AutoForgeError::Store(e.to_string())))
            .transpose()
    }

    async fn list(&self) -> Result<Vec<Project>> {
        let mut conn = self.conn.clone();
        let keys: Vec<String> = conn.smembers(KEY_INDEX).await.map_err(store_error)?;
        let mut items = Vec::with_capacity(keys.len());
        for batch in keys.chunks(BATCH_SIZE) {
            items.extend(
                Self::read_batch(&mut conn, batch, std::convert::identity)
                    .await?
                    .into_iter()
                    .flatten(),
            );
        }
        Ok(items)
    }

    async fn list_views(&self) -> Result<Vec<ProjectView>> {
        let mut conn = self.conn.clone();
        let keys: Vec<String> = conn.smembers(KEY_INDEX).await.map_err(store_error)?;
        let mut items = Vec::with_capacity(keys.len());
        for batch in keys.chunks(BATCH_SIZE) {
            let mut pipe = redis::pipe();
            for key in batch {
                pipe.cmd("GETRANGE")
                    .arg(key)
                    .arg(-(VIEW_WINDOW as isize))
                    .arg(-1);
            }
            // Read individual replies to skip non-string keys just as MGET does.
            let replies = conn
                .send_packed_commands(&pipe, 0, batch.len())
                .await
                .map_err(store_error)?;
            let mut fallback = Vec::new();
            let mut positions = Vec::new();
            let mut views = Vec::with_capacity(batch.len());
            for (key, reply) in batch.iter().zip(replies) {
                let tail = match reply {
                    redis::Value::BulkString(data) => data,
                    redis::Value::ServerError(e) if e.code() == "WRONGTYPE" => continue,
                    other => {
                        redis::from_owned_redis_value(other.extract_error().map_err(store_error)?)
                            .map_err(store_error)?
                    }
                };
                let mut view = decode_view(&tail);
                if view.is_none() {
                    if tail.len() == VIEW_WINDOW {
                        positions.push(views.len());
                        fallback.push(key.clone());
                    } else if !tail.is_empty() {
                        view = Self::decode_project(key, &tail)
                            .as_ref()
                            .map(ProjectView::from);
                    }
                }
                views.push(view);
            }
            if !fallback.is_empty() {
                let records =
                    Self::read_batch(&mut conn, &fallback, |p| ProjectView::from(&p)).await?;
                for (index, record) in positions.into_iter().zip(records) {
                    views[index] = record;
                }
            }
            items.extend(views.into_iter().flatten());
        }
        Ok(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{App, Config};

    #[tokio::test]
    #[ignore = "requires an empty disposable Redis at AUTOFORGE_TEST_REDIS_URL"]
    async fn lists_legacy_and_updated_projects_in_batches() {
        let url = std::env::var("AUTOFORGE_TEST_REDIS_URL").unwrap();
        let mut conn = redis::Client::open(url.as_str())
            .unwrap()
            .get_connection_manager()
            .await
            .unwrap();
        let size: usize = redis::cmd("DBSIZE").query_async(&mut conn).await.unwrap();
        assert_eq!(size, 0, "this test needs an empty disposable Redis");
        let mut config = Config::from_env();
        config.artifacts_dir = std::env::temp_dir()
            .join(Uuid::new_v4().to_string())
            .display()
            .to_string();
        let app = App::new(config).await.unwrap();
        let mut project = app
            .create_project(None, None, None, Default::default(), Default::default())
            .await;
        for _ in 0..BATCH_SIZE {
            project.id.0 = Uuid::new_v4();
            conn.set::<_, _, ()>(
                RedisProjectStore::key(project.id.0),
                serde_json::to_vec(&project).unwrap(),
            )
            .await
            .unwrap();
        }
        let store = RedisProjectStore::connect(&url).await.unwrap();
        project.id.0 = Uuid::new_v4();
        project.pdf_bytes = Some(vec![255; 96 * 1024]);
        project.name = Some("updated".into());
        store.save(&project).await.unwrap();
        let key = RedisProjectStore::key(project.id.0);
        let raw: Vec<u8> = conn.get(&key).await.unwrap();
        assert!(decode_view(&raw[raw.len() - VIEW_WINDOW..]).is_some());
        let old_reader: Project = serde_json::from_slice(&raw).unwrap();
        let original = serde_json::to_value(&project).unwrap();
        assert_eq!(serde_json::to_value(old_reader).unwrap(), original);
        assert_eq!(
            serde_json::to_value(store.get(project.id.0).await.unwrap().unwrap()).unwrap(),
            original
        );

        let compact_id = project.id.0;
        project.id.0 = Uuid::new_v4();
        store.save(&project).await.unwrap();
        project.name = Some("old writer replaced compact record".into());
        conn.set::<_, _, ()>(
            RedisProjectStore::key(project.id.0),
            serde_json::to_vec(&project).unwrap(),
        )
        .await
        .unwrap();
        let mixed_id = project.id.0;

        project.id.0 = Uuid::new_v4();
        project.name = Some("x".repeat(VIEW_WINDOW));
        store.save(&project).await.unwrap();
        let oversized: Vec<u8> = conn
            .get(RedisProjectStore::key(project.id.0))
            .await
            .unwrap();
        assert!(decode_view(&oversized[oversized.len() - VIEW_WINDOW..]).is_none());
        let missing = RedisProjectStore::key(Uuid::new_v4());
        conn.sadd::<_, _, ()>(KEY_INDEX, missing).await.unwrap();

        let listed = store.list().await.unwrap();
        assert_eq!(listed.len(), BATCH_SIZE + 3);
        let listed_compact = listed.iter().find(|p| p.id.0 == compact_id).unwrap();
        assert_eq!(serde_json::to_value(listed_compact).unwrap(), original);
        let expected: Vec<_> = listed.iter().map(ProjectView::from).collect();
        let expected = serde_json::to_value(expected).unwrap();
        let views = store.list_views().await.unwrap();
        let mixed = views.iter().find(|v| v.id == mixed_id).unwrap();
        assert_eq!(
            mixed.name.as_deref(),
            Some("old writer replaced compact record")
        );
        assert_eq!(serde_json::to_value(views).unwrap(), expected);
        let stats: String = redis::cmd("INFO")
            .arg("commandstats")
            .query_async(&mut conn)
            .await
            .unwrap();
        assert!(stats.contains("cmdstat_getrange:calls=132,"), "{stats}");

        let wrong_type = RedisProjectStore::key(Uuid::new_v4());
        conn.sadd::<_, _, ()>(&wrong_type, "wrong type")
            .await
            .unwrap();
        conn.sadd::<_, _, ()>(KEY_INDEX, wrong_type).await.unwrap();
        let expected: Vec<_> = store
            .list()
            .await
            .unwrap()
            .iter()
            .map(ProjectView::from)
            .collect();
        assert_eq!(expected.len(), BATCH_SIZE + 3);
        assert_eq!(
            serde_json::to_value(store.list_views().await.unwrap()).unwrap(),
            serde_json::to_value(expected).unwrap()
        );

        // A v1 writer cleared file inputs before deriving its cached DevOps flag.
        project.name = Some("file upload with a v1 view".into());
        let artifact_key = format!("projects/{}/devops_plan.md", project.id.0);
        project.accumulated_artifacts.push(
            app.artifacts
                .put(&artifact_key, "ops".into(), "text/markdown")
                .await
                .unwrap(),
        );
        let mut stale_view = ProjectView::from(&project);
        assert!(stale_view.has_devops_plan);
        stale_view.has_devops_plan = false;
        let mut v1_record = serde_json::to_vec(&project).unwrap();
        assert_eq!(v1_record.pop(), Some(b'}'));
        v1_record.push(b'\n');
        v1_record.extend_from_slice(br#","_autoforge_view_v1":"#);
        serde_json::to_writer(&mut v1_record, &stale_view).unwrap();
        v1_record.push(b'}');
        conn.set::<_, _, ()>(RedisProjectStore::key(project.id.0), v1_record)
            .await
            .unwrap();
        let views = store.list_views().await.unwrap();
        assert!(
            views
                .iter()
                .find(|v| v.id == project.id.0)
                .unwrap()
                .has_devops_plan
        );

        tokio::fs::remove_dir_all(app.media.base_dir())
            .await
            .unwrap();
    }
}
