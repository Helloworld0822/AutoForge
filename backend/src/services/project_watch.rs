use crate::error::{AutoForgeError, Result};
use futures_util::StreamExt;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use tokio::sync::{broadcast, OnceCell};
use uuid::Uuid;

const PROJECT_CHANNEL_PREFIX: &str = "autoforge:watch:project:";
const ALL_CHANNEL: &str = "autoforge:watch:all";

#[derive(Clone)]
pub enum WatchEvent {
    Project(Uuid),
}

#[derive(Clone)]
enum WatchBackend {
    Redis(Arc<RedisWatch>),
    Memory { tx: broadcast::Sender<WatchEvent> },
}

struct RedisWatch {
    redis_url: String,
    publisher: OnceCell<redis::aio::ConnectionManager>,
}

/// 프로젝트 저장 시 WebSocket 클라이언트에 푸시 알림을 보낸다.
#[derive(Clone)]
pub struct ProjectWatch {
    backend: WatchBackend,
}

impl ProjectWatch {
    pub fn memory() -> Self {
        let (tx, _) = broadcast::channel(256);
        Self {
            backend: WatchBackend::Memory { tx },
        }
    }

    pub fn redis(redis_url: impl Into<String>) -> Self {
        Self {
            backend: WatchBackend::Redis(Arc::new(RedisWatch {
                redis_url: redis_url.into(),
                publisher: OnceCell::new(),
            })),
        }
    }

    pub fn notify(&self, project_id: Uuid) {
        match &self.backend {
            WatchBackend::Memory { tx } => {
                let _ = tx.send(WatchEvent::Project(project_id));
            }
            WatchBackend::Redis(redis) => {
                let redis = Arc::clone(redis);
                tokio::spawn(async move {
                    if let Err(e) = redis.publish(project_id).await {
                        tracing::warn!(%project_id, error = %e, "project watch publish failed");
                    }
                });
            }
        }
    }

    pub async fn subscribe_all(&self) -> Result<WatchSubscription> {
        match &self.backend {
            WatchBackend::Memory { tx } => {
                let rx = tx.subscribe();
                Ok(WatchSubscription::Memory {
                    rx,
                    project_id: Uuid::nil(),
                })
            }
            WatchBackend::Redis(redis) => {
                let client = redis::Client::open(redis.redis_url.as_str())
                    .map_err(|e| AutoForgeError::Queue(e.to_string()))?;
                let mut pubsub = client
                    .get_async_pubsub()
                    .await
                    .map_err(|e| AutoForgeError::Queue(e.to_string()))?;
                pubsub
                    .subscribe(ALL_CHANNEL)
                    .await
                    .map_err(|e| AutoForgeError::Queue(e.to_string()))?;
                Ok(WatchSubscription::Redis {
                    pubsub,
                    project_id: Uuid::nil(),
                })
            }
        }
    }

    pub async fn subscribe(&self, project_id: Uuid) -> Result<WatchSubscription> {
        match &self.backend {
            WatchBackend::Memory { tx } => {
                let rx = tx.subscribe();
                Ok(WatchSubscription::Memory { rx, project_id })
            }
            WatchBackend::Redis(redis) => {
                let client = redis::Client::open(redis.redis_url.as_str())
                    .map_err(|e| AutoForgeError::Queue(e.to_string()))?;
                let mut pubsub = client
                    .get_async_pubsub()
                    .await
                    .map_err(|e| AutoForgeError::Queue(e.to_string()))?;
                pubsub
                    .subscribe(format!("{PROJECT_CHANNEL_PREFIX}{project_id}"))
                    .await
                    .map_err(|e| AutoForgeError::Queue(e.to_string()))?;
                Ok(WatchSubscription::Redis { pubsub, project_id })
            }
        }
    }
}

impl RedisWatch {
    async fn publish(&self, project_id: Uuid) -> redis::RedisResult<()> {
        let mut conn = self
            .publisher
            .get_or_try_init(|| async {
                redis::Client::open(self.redis_url.as_str())?
                    .get_connection_manager()
                    .await
            })
            .await?
            .clone();
        let id = project_id.to_string();
        redis::pipe()
            .publish(format!("{PROJECT_CHANNEL_PREFIX}{id}"), &id)
            .publish(ALL_CHANNEL, &id)
            .query_async(&mut conn)
            .await
    }
}

pub enum WatchSubscription {
    Memory {
        rx: broadcast::Receiver<WatchEvent>,
        project_id: Uuid,
    },
    Redis {
        pubsub: redis::aio::PubSub,
        project_id: Uuid,
    },
}

impl WatchSubscription {
    pub async fn next_for(&mut self, project_id: Uuid) -> Option<()> {
        match self {
            WatchSubscription::Memory { rx, .. } => loop {
                match rx.recv().await {
                    Ok(WatchEvent::Project(id)) if id == project_id => return Some(()),
                    Ok(WatchEvent::Project(_)) => continue,
                    Err(broadcast::error::RecvError::Lagged(_)) => return Some(()),
                    Err(broadcast::error::RecvError::Closed) => return None,
                }
            },
            WatchSubscription::Redis { pubsub, .. } => loop {
                let msg = pubsub.on_message().next().await?;
                let payload: String = msg.get_payload().ok()?;
                if payload == project_id.to_string() {
                    return Some(());
                }
            },
        }
    }

    pub async fn next_any(&mut self) -> Option<Uuid> {
        match self {
            WatchSubscription::Memory { rx, .. } => loop {
                match rx.recv().await {
                    Ok(WatchEvent::Project(id)) => return Some(id),
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return None,
                }
            },
            WatchSubscription::Redis { pubsub, .. } => {
                let msg = pubsub.on_message().next().await?;
                let payload: String = msg.get_payload().ok()?;
                Uuid::parse_str(&payload).ok()
            }
        }
    }
}

pub fn hash_json(value: &serde_json::Value) -> u64 {
    hash_text(&value.to_string())
}

pub(crate) fn hash_text(json: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    json.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::PipelineState;
    use crate::{App, Config};
    use actix_web::body::{BoxBody, MessageBody};
    use actix_web::{dev, test, web};
    use futures_util::{future::poll_fn, stream};
    use std::pin::Pin;
    use std::sync::Arc;
    use std::time::Duration;

    #[actix_web::test]
    async fn lagged_project_subscription_refreshes_when_its_event_was_evicted() {
        let watch = ProjectWatch::memory();
        let id = Uuid::new_v4();
        let mut sub = watch.subscribe(id).await.unwrap();
        watch.notify(id);
        for _ in 0..256 {
            watch.notify(Uuid::nil());
        }
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(1), sub.next_for(id))
                .await
                .unwrap(),
            Some(())
        );
    }

    #[actix_web::test]
    async fn websocket_receives_updates_and_drops_subscription_on_disconnect() {
        let mut config = Config::from_env();
        config.api_key = None;
        config.login_username = None;
        config.login_password = None;
        config.artifacts_dir = std::env::temp_dir()
            .join(Uuid::new_v4().to_string())
            .display()
            .to_string();
        let app = Arc::new(App::new(config).await.unwrap());
        let WatchBackend::Memory { tx } = &app.watch.backend else {
            unreachable!()
        };
        let mut project = app
            .create_project(
                Some("first-name".into()),
                None,
                None,
                Default::default(),
                Default::default(),
            )
            .await;
        let api = test::init_service(
            actix_web::App::new()
                .app_data(web::Data::new(app.clone()))
                .configure(crate::web::configure),
        )
        .await;
        let request = |suffix: &str| {
            let mut req = test::TestRequest::get()
                .uri(&format!("/v1/projects/{}/ws{suffix}", project.id.0))
                .insert_header(("Connection", "upgrade"))
                .insert_header(("Upgrade", "websocket"))
                .insert_header(("Sec-WebSocket-Version", "13"))
                .insert_header(("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ=="))
                .to_request();
            *req.payload() = dev::Payload::from(stream::pending().boxed_local());
            req
        };
        let upgrade = |response: dev::ServiceResponse| {
            assert_eq!(
                response.status(),
                actix_web::http::StatusCode::SWITCHING_PROTOCOLS
            );
            Box::pin(response.into_body())
        };
        let mut once = upgrade(
            test::call_service(&api, request(""))
                .await
                .map_into_boxed_body(),
        );
        let mut follow = upgrade(
            test::call_service(&api, request("?follow=true"))
                .await
                .map_into_boxed_body(),
        );
        assert_eq!(tx.receiver_count(), 2);

        // This save happens after the handshake and before either actor's first poll.
        project.state = PipelineState::Completed;
        app.store.save(&project).await.unwrap();
        for body in [&mut once, &mut follow] {
            let frames = frames_until(body, br#""state":"completed""#).await;
            let pending = br#""state":"pending""#;
            assert!(frames.windows(pending.len()).any(|w| w == pending));
        }
        assert!(tokio::time::timeout(
            Duration::from_secs(1),
            poll_fn(|cx| once.as_mut().poll_next(cx))
        )
        .await
        .unwrap()
        .is_none());
        drop(once);
        assert_eq!(tx.receiver_count(), 1);

        project.state = PipelineState::Running;
        app.store.save(&project).await.unwrap();
        frames_until(&mut follow, br#""state":"running""#).await;
        drop(follow);
        assert_eq!(tx.receiver_count(), 0);
        tokio::fs::remove_dir_all(app.media.base_dir())
            .await
            .unwrap();
    }

    async fn frames_until(body: &mut Pin<Box<BoxBody>>, needle: &[u8]) -> Vec<u8> {
        tokio::time::timeout(Duration::from_secs(1), async {
            let mut frames = Vec::new();
            while !frames.windows(needle.len()).any(|w| w == needle) {
                let bytes = poll_fn(|cx| body.as_mut().poll_next(cx))
                    .await
                    .unwrap()
                    .unwrap();
                frames.extend_from_slice(&bytes);
            }
            frames
        })
        .await
        .unwrap()
    }
}
