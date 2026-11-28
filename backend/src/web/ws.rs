use crate::app::App;
use crate::domain::PipelineState;
use crate::services::project_watch::{hash_text, WatchSubscription};
use actix::prelude::*;
use actix_web::{web, Error, HttpRequest, HttpResponse};
use actix_web_actors::ws;
use futures_util::stream;
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);
const CLIENT_TIMEOUT: Duration = Duration::from_secs(60);

pub async fn projects_websocket(
    req: HttpRequest,
    stream: web::Payload,
    app: web::Data<Arc<App>>,
) -> Result<HttpResponse, Error> {
    start_session(req, stream, app.get_ref().clone(), None, false).await
}

#[derive(serde::Deserialize)]
pub(super) struct ProjectWsQuery {
    #[serde(default)]
    follow: bool,
}

pub async fn project_websocket(
    req: HttpRequest,
    stream: web::Payload,
    path: web::Path<Uuid>,
    query: web::Query<ProjectWsQuery>,
    app: web::Data<Arc<App>>,
) -> Result<HttpResponse, Error> {
    start_session(
        req,
        stream,
        app.get_ref().clone(),
        Some(path.into_inner()),
        query.follow,
    )
    .await
}

async fn start_session(
    req: HttpRequest,
    stream: web::Payload,
    app: Arc<App>,
    project_id: Option<Uuid>,
    follow: bool,
) -> Result<HttpResponse, Error> {
    ws::handshake(&req)?;
    // Register before reading, so saves during the initial snapshot remain queued.
    let subscription = match project_id {
        Some(id) => app.watch.subscribe(id).await?,
        None => app.watch.subscribe_all().await?,
    };
    let Some(initial) = read_snapshot(&app, project_id).await? else {
        return Ok(HttpResponse::NotFound().json(json!({ "error": "project not found" })));
    };
    ws::WsResponseBuilder::new(
        ProjectWsSession {
            app,
            project_id,
            follow,
            initial: Some((subscription, initial)),
            heartbeat: Instant::now(),
            last_hash: None,
            refresh: RefreshState::Idle,
        },
        &req,
        stream,
    )
    .protocols(&[super::auth::WS_PROTOCOL])
    .start()
}

struct Snapshot {
    text: String,
    terminal: bool,
}

async fn read_snapshot(app: &App, project_id: Option<Uuid>) -> crate::Result<Option<Snapshot>> {
    let (payload, terminal) = match project_id {
        Some(id) => {
            let Some(detail) = app.store.get_detail(id).await? else {
                return Ok(None);
            };
            let terminal = matches!(
                detail.view.state,
                PipelineState::Completed | PipelineState::Failed | PipelineState::Cancelled
            );
            (json!({ "type": "project", "data": detail }), terminal)
        }
        None => {
            let projects = app.store.list_views().await?;
            (json!({ "type": "projects", "data": projects }), false)
        }
    };
    Ok(Some(Snapshot {
        text: payload.to_string(),
        terminal,
    }))
}

#[derive(PartialEq)]
enum RefreshState {
    Idle,
    Reading,
    ReadAgain,
}

struct ProjectWsSession {
    app: Arc<App>,
    project_id: Option<Uuid>,
    follow: bool,
    initial: Option<(WatchSubscription, Snapshot)>,
    heartbeat: Instant,
    last_hash: Option<u64>,
    refresh: RefreshState,
}

impl ProjectWsSession {
    fn send_snapshot(&mut self, snapshot: Snapshot, ctx: &mut ws::WebsocketContext<Self>) {
        let hash = hash_text(&snapshot.text);
        if self.last_hash != Some(hash) {
            self.last_hash = Some(hash);
            ctx.text(snapshot.text);
        }
        if snapshot.terminal && !self.follow {
            ctx.close(Some(ws::CloseCode::Normal.into()));
            ctx.stop();
        }
    }

    fn refresh(&mut self, ctx: &mut ws::WebsocketContext<Self>) {
        if self.refresh != RefreshState::Idle {
            self.refresh = RefreshState::ReadAgain;
            return;
        }
        self.refresh = RefreshState::Reading;
        let app = self.app.clone();
        let project_id = self.project_id;
        ctx.spawn(
            async move { read_snapshot(&app, project_id).await }
                .into_actor(self)
                .map(|result, act, ctx| {
                    let read_again = act.refresh == RefreshState::ReadAgain;
                    act.refresh = RefreshState::Idle;
                    match result {
                        Ok(Some(snapshot)) => {
                            act.send_snapshot(snapshot, ctx);
                            if read_again && !ctx.state().stopping() {
                                act.refresh(ctx);
                            }
                        }
                        Ok(None) => {
                            ctx.close(Some(ws::CloseCode::Normal.into()));
                            ctx.stop();
                        }
                        Err(error) => {
                            tracing::warn!(%error, "WebSocket snapshot failed");
                            ctx.close(Some(ws::CloseCode::Error.into()));
                            ctx.stop();
                        }
                    }
                }),
        );
    }
}

impl Actor for ProjectWsSession {
    type Context = ws::WebsocketContext<Self>;

    fn started(&mut self, ctx: &mut Self::Context) {
        let (subscription, snapshot) = self.initial.take().expect("actor starts once");
        self.send_snapshot(snapshot, ctx);
        if ctx.state().stopping() {
            return;
        }
        let project_id = self.project_id;
        ctx.add_stream(stream::unfold(subscription, move |mut sub| async move {
            match project_id {
                Some(id) => sub.next_for(id).await?,
                None => {
                    sub.next_any().await?;
                }
            }
            Some((WatchTick, sub))
        }));
        ctx.run_interval(HEARTBEAT_INTERVAL, |act, ctx| {
            if act.heartbeat.elapsed() > CLIENT_TIMEOUT {
                ctx.stop();
                return;
            }
            ctx.ping(b"");
        });
    }
}

struct WatchTick;

impl StreamHandler<WatchTick> for ProjectWsSession {
    fn handle(&mut self, _: WatchTick, ctx: &mut Self::Context) {
        self.refresh(ctx);
    }

    fn finished(&mut self, ctx: &mut Self::Context) {
        ctx.close(Some(ws::CloseCode::Again.into()));
        ctx.stop();
    }
}

impl StreamHandler<Result<ws::Message, ws::ProtocolError>> for ProjectWsSession {
    fn handle(&mut self, msg: Result<ws::Message, ws::ProtocolError>, ctx: &mut Self::Context) {
        match msg {
            Ok(ws::Message::Ping(bytes)) => {
                self.heartbeat = Instant::now();
                ctx.pong(&bytes);
            }
            Ok(ws::Message::Pong(_)) => self.heartbeat = Instant::now(),
            Ok(ws::Message::Text(text)) => {
                self.heartbeat = Instant::now();
                if text.trim() == r#"{"type":"refresh"}"# {
                    self.refresh(ctx);
                }
            }
            Ok(ws::Message::Close(_)) | Err(_) => ctx.stop(),
            _ => {}
        }
    }
}
