use crate::app::App;
use crate::domain::{
    ArchitectureAnswerInput, DailyLogSummary, DevopsPlanInput, LanguageMode, PipelineModelConfig,
    PipelineState, ProgrammingLanguage, StageId,
};
use crate::error::{AutoForgeError, Result};
use crate::services::artifacts::{
    detect_image_extension, guess_image_content_type, ArtifactStore, MEDIA_DIR,
};
use crate::services::daily_log::DailyEvent;
use crate::services::daily_log_notify::record_daily_event;
use crate::services::github::ensure_project_repo;
use crate::services::health::{self, HealthReport};
use crate::services::pipeline::engine::{
    prepare_pipeline_restart, prepare_project_inputs, resume_project_pipeline, run_inline,
    submit_architecture_answers as apply_architecture_answers,
};
use crate::services::pipeline::start_project_mq;
use actix_multipart::Multipart;
use actix_web::http::header;
use actix_web::{web, HttpResponse};
use futures_util::{stream, StreamExt, TryStreamExt};
use serde::Deserialize;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

pub async fn get_coding_skills(
    app: web::Data<Arc<App>>,
    id: web::Path<Uuid>,
) -> Result<HttpResponse> {
    let id = id.into_inner();
    let project = app
        .get_project(id)
        .await
        .ok_or_else(|| AutoForgeError::NotFound(format!("project {id}")))?;
    let skills = crate::services::coding_skills::load_override(app.media.base_dir(), id)
        .await?
        .or(project.model_config.coding_skills)
        .unwrap_or_default();
    Ok(HttpResponse::Ok().json(skills))
}

pub async fn set_coding_skills(
    app: web::Data<Arc<App>>,
    id: web::Path<Uuid>,
    skills: web::Json<crate::services::coding_skills::CodingSkills>,
) -> Result<HttpResponse> {
    let id = id.into_inner();
    app.get_project(id)
        .await
        .ok_or_else(|| AutoForgeError::NotFound(format!("project {id}")))?;
    skills.validate()?;
    crate::services::artifacts::save_json(
        app.media.base_dir(),
        &format!("projects/{id}/coding-skills.json"),
        &skills.into_inner(),
    )
    .await?;
    Ok(HttpResponse::Ok()
        .json(serde_json::json!({"message": "다음 코드 작성 단계부터 적용됩니다."})))
}

/// Liveness — 프로세스 생존 확인 (의존성 프로브 없음)
pub async fn health(app: web::Data<Arc<App>>) -> HttpResponse {
    let mut report = HealthReport::liveness();
    report.message_queue = app.queue.is_some();
    report.worker_concurrency = app.config.worker_concurrency;
    report.github_auto_merge = app.config.github_auto_merge;
    HttpResponse::Ok().json(serde_json::json!({
        "status": report.status,
        "service": report.service,
        "message_queue": report.message_queue,
        "worker_concurrency": report.worker_concurrency,
        "github_auto_merge": report.github_auto_merge,
        "auth_enabled": app.config.auth_enabled(),
        "session_login_enabled": app.config.session_login_enabled(),
    }))
}

/// Readiness — 스토어/큐/AI API 연결 확인
pub async fn ready(app: web::Data<Arc<App>>) -> HttpResponse {
    let report = health::readiness(app.get_ref()).await;
    if report.status == "unhealthy" {
        HttpResponse::ServiceUnavailable().json(report)
    } else {
        HttpResponse::Ok().json(report)
    }
}

pub async fn list_projects(app: web::Data<Arc<App>>) -> Result<HttpResponse> {
    let views = app.store.list_views().await?;
    Ok(HttpResponse::Ok().json(views))
}

pub async fn get_project(app: web::Data<Arc<App>>, path: web::Path<Uuid>) -> Result<HttpResponse> {
    let id = path.into_inner();
    let detail = app
        .store
        .get_detail(id)
        .await?
        .ok_or_else(|| AutoForgeError::NotFound(format!("project {id}")))?;
    Ok(HttpResponse::Ok().json(detail))
}

pub async fn backend_design(
    app: web::Data<Arc<App>>,
    path: web::Path<Uuid>,
) -> Result<HttpResponse> {
    let id = path.into_inner();
    let project = app
        .store
        .get(id)
        .await?
        .ok_or_else(|| AutoForgeError::NotFound(format!("project {id}")))?;
    let key = format!("projects/{id}/architect/backend.hcl");
    if !project.accumulated_artifacts.iter().any(|a| a.key == key) {
        return Err(AutoForgeError::NotFound(
            "backend design unavailable".into(),
        ));
    }
    let bytes = app.artifacts.get(&key).await?;
    Ok(HttpResponse::Ok()
        .insert_header((
            header::CONTENT_DISPOSITION,
            "attachment; filename=backend.hcl",
        ))
        .content_type("text/plain; charset=utf-8")
        .body(bytes))
}

pub async fn create_project(
    app: web::Data<Arc<App>>,
    mut payload: Multipart,
) -> Result<HttpResponse> {
    let mut name: Option<String> = None;
    let mut repo_url: Option<String> = None;
    let mut programming_language: Option<ProgrammingLanguage> = None;
    let mut language_mode = LanguageMode::Auto;
    let mut pdf_bytes: Option<Vec<u8>> = None;
    let mut devops_plan = DevopsPlanInput::default();
    let mut model_config = PipelineModelConfig::default();
    let max_upload = app.config.max_upload_bytes;
    let mut total_bytes: usize = 0;

    while let Some(field) = payload
        .try_next()
        .await
        .map_err(|e| AutoForgeError::BadRequest(e.to_string()))?
    {
        let field_name = field
            .content_disposition()
            .and_then(|d| d.get_name().map(String::from))
            .unwrap_or_default();

        let field_filename = field
            .content_disposition()
            .and_then(|d| d.get_filename().map(String::from));
        let field_content_type = field.content_type().map(|m| m.to_string());

        let mut data = Vec::new();
        let mut field = field;
        while let Some(chunk) = field.next().await {
            let chunk = chunk.map_err(|e| AutoForgeError::BadRequest(e.to_string()))?;
            total_bytes += chunk.len();
            if total_bytes > max_upload {
                return Err(AutoForgeError::BadRequest(format!(
                    "upload too large (limit: {max_upload} bytes)"
                )));
            }
            data.extend_from_slice(&chunk);
        }

        match field_name.as_str() {
            "name" => {
                let value = String::from_utf8_lossy(&data).trim().to_string();
                if value.len() > 200 {
                    return Err(AutoForgeError::BadRequest(
                        "name too long (max 200 chars)".into(),
                    ));
                }
                if !value.is_empty() {
                    name = Some(value);
                }
            }
            "repo_url" => {
                let value = String::from_utf8_lossy(&data).trim().to_string();
                if !value.is_empty() {
                    if !(value.starts_with("https://github.com/")
                        || value.starts_with("git@github.com:"))
                    {
                        return Err(AutoForgeError::BadRequest(
                            "repo_url must be a github.com HTTPS or SSH URL".into(),
                        ));
                    }
                    repo_url = Some(value);
                }
            }
            "devops_plan_text" | "devops_text" => {
                devops_plan.text = Some(String::from_utf8(data).unwrap_or_else(|error| {
                    String::from_utf8_lossy(error.as_bytes()).into_owned()
                }));
            }
            "devops_plan" | "devops" | "devops_file" => {
                devops_plan.bytes = Some(data);
                devops_plan.filename = field_filename;
                devops_plan.content_type = field_content_type;
            }
            "programming_language" | "language" => {
                let value = String::from_utf8_lossy(&data).trim().to_lowercase();
                if !value.is_empty() && value != "auto" {
                    programming_language =
                        Some(ProgrammingLanguage::from_str_loose(&value).ok_or_else(|| {
                            AutoForgeError::BadRequest(format!(
                                "unsupported programming_language: {value}"
                            ))
                        })?);
                }
            }
            "language_mode" => {
                let value = String::from_utf8_lossy(&data).trim().to_lowercase();
                language_mode = match value.as_str() {
                    "auto" | "" => LanguageMode::Auto,
                    "manual" | "specified" => LanguageMode::Manual,
                    other => {
                        return Err(AutoForgeError::BadRequest(format!(
                            "invalid language_mode: {other} (use auto or manual)"
                        )));
                    }
                };
            }
            "plan" | "pdf" | "file" => pdf_bytes = Some(data),
            "model_config" | "models" => {
                let text = String::from_utf8_lossy(&data);
                if !text.trim().is_empty() {
                    model_config = serde_json::from_str(&text).map_err(|e| {
                        AutoForgeError::BadRequest(format!("invalid model_config JSON: {e}"))
                    })?;
                }
            }
            _ => {}
        }
    }

    if let Some(skills) = &model_config.coding_skills {
        skills.validate()?;
    }
    let pdf = pdf_bytes
        .ok_or_else(|| AutoForgeError::BadRequest("PDF file required (field: plan)".into()))?;

    if pdf.is_empty() {
        return Err(AutoForgeError::BadRequest("empty PDF file".into()));
    }

    if !pdf.starts_with(b"%PDF") {
        return Err(AutoForgeError::BadRequest("invalid PDF file".into()));
    }

    if language_mode == LanguageMode::Manual && programming_language.is_none() {
        return Err(AutoForgeError::BadRequest(
            "programming_language is required when language_mode is manual".into(),
        ));
    }

    let mut project = app.new_project(
        name,
        repo_url,
        programming_language,
        language_mode,
        model_config,
    );
    project.pdf_bytes = Some(pdf);
    if devops_plan.has_content() {
        project.devops_plan = Some(devops_plan);
    }
    let project_id = project.id.0;
    if let Err(error) = prepare_project_inputs(&app, &mut project).await {
        let dir = app
            .media
            .base_dir()
            .join("projects")
            .join(project_id.to_string());
        if let Err(cleanup) = tokio::fs::remove_dir_all(dir).await {
            if cleanup.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(%project_id, error = %cleanup, "failed to clean up project inputs");
            }
        }
        return Err(error);
    }

    // GitHub 프라이빗 레포 자동 생성 (repo_url 미지정 시). 실패해도 프로젝트 생성은 계속한다.
    if project.repo_url.is_none() {
        if let Err(e) = ensure_project_repo(&app, &mut project).await {
            tracing::warn!(error = %e, "github auto-repo creation failed; continuing without auto repo");
        }
        if project.repo_url.is_none() {
            project.repo_url = app.config.default_repo_url.clone();
        }
    }

    project.state = PipelineState::Running;
    app.store.save(&project).await?;

    if app.config.message_queue_enabled() && app.queue.is_some() {
        start_project_mq(app.get_ref().clone(), project_id).await?;
    } else {
        let app_clone = app.get_ref().clone();
        tokio::spawn(async move {
            if let Err(e) = run_inline(app_clone, project_id).await {
                tracing::error!(%project_id, error = %e, "pipeline failed");
            }
        });
    }

    let project = app
        .get_project(project_id)
        .await
        .ok_or_else(|| AutoForgeError::Internal("project lost after create".into()))?;

    Ok(HttpResponse::Accepted().json(serde_json::json!({
        "id": project_id,
        "state": project.state,
        "repo_url": project.repo_url,
        "message": if app.queue.is_some() { "pipeline queued" } else { "pipeline started" },
        "mode": if app.queue.is_some() { "message_queue" } else { "inline" },
        "stream_url": format!("/v1/projects/{project_id}/stream"),
        "ws_url": format!("/v1/projects/{project_id}/ws"),
        "progress_percent": project.progress_percent(),
        "github_auto_created": project.stage_outputs.get(&crate::domain::StageId::Ingest)
            .and_then(|m| m.get("auto_created"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        "has_devops_plan": project.has_devops_plan(),
        "programming_language": project.programming_language.map(|l| l.as_str()),
        "language_mode": project.language_mode,
        "model_config": project.model_config,
    })))
}

#[derive(Debug, Deserialize)]
pub struct SubmitArchitectureAnswersRequest {
    pub answers: Vec<ArchitectureAnswerInput>,
}

/// 아키텍처 설계 단계 질문에 대한 답변 제출 및 파이프라인 재개
pub async fn submit_architecture_answers(
    app: web::Data<Arc<App>>,
    path: web::Path<Uuid>,
    body: web::Json<SubmitArchitectureAnswersRequest>,
) -> Result<HttpResponse> {
    let id = path.into_inner();
    let mut project = app
        .get_project(id)
        .await
        .ok_or_else(|| AutoForgeError::NotFound(format!("project {id}")))?;

    apply_architecture_answers(&app, &mut project, body.answers.clone()).await?;
    app.store.save(&project).await?;
    resume_project_pipeline(app.get_ref().clone(), id).await?;

    let project = app.get_project(id).await.ok_or_else(|| {
        AutoForgeError::Internal("project lost after architecture answers".into())
    })?;

    Ok(HttpResponse::Ok().json(serde_json::json!({
        "id": id,
        "state": project.state,
        "message": "architecture answers submitted, pipeline resumed",
        "architecture_clarifications": project.architecture_clarifications,
    })))
}

pub async fn list_models(app: web::Data<Arc<App>>) -> Result<HttpResponse> {
    use crate::clients::omniroute::OmniRouteClient;

    let models = app
        .omniroute
        .list_models()
        .await
        .unwrap_or_else(|_| OmniRouteClient::fallback_models());

    Ok(HttpResponse::Ok().json(serde_json::json!({
        "models": models,
        "defaults": PipelineModelConfig::defaults_view(),
    })))
}

pub async fn stream_project(
    app: web::Data<Arc<App>>,
    path: web::Path<Uuid>,
) -> Result<HttpResponse> {
    let id = path.into_inner();
    let store = app.store.clone();
    let first = store
        .get_detail(id)
        .await?
        .ok_or_else(|| AutoForgeError::NotFound(format!("project {id}")))?;

    let stream = stream::try_unfold(Some((store, Some(first))), move |next| async move {
        let Some((store, first)) = next else {
            return Ok::<_, actix_web::Error>(None);
        };
        let view = match first {
            Some(view) => view,
            None => {
                tokio::time::sleep(Duration::from_secs(2)).await;
                let Some(view) = store.get_detail(id).await? else {
                    return Ok(None);
                };
                view
            }
        };

        let terminal = matches!(
            view.view.state,
            PipelineState::Completed | PipelineState::Failed | PipelineState::Cancelled
        );
        let mut body = b"event: status\ndata: ".to_vec();
        serde_json::to_writer(&mut body, &view)?;
        body.extend_from_slice(b"\n\n");
        Ok(Some((
            web::Bytes::from(body),
            (!terminal).then_some((store, None)),
        )))
    });

    Ok(HttpResponse::Ok()
        .content_type("text/event-stream")
        .insert_header((header::CACHE_CONTROL, "no-cache"))
        .insert_header((header::CONNECTION, "keep-alive"))
        .streaming(stream))
}

pub async fn cancel_project(
    app: web::Data<Arc<App>>,
    path: web::Path<Uuid>,
) -> Result<HttpResponse> {
    let id = path.into_inner();
    let mut project = app
        .get_project(id)
        .await
        .ok_or_else(|| AutoForgeError::NotFound(format!("project {id}")))?;

    project.state = PipelineState::Cancelled;
    app.store.save(&project).await?;

    Ok(HttpResponse::Ok().json(serde_json::json!({
        "id": id,
        "state": "cancelled",
    })))
}

#[derive(Debug, Deserialize)]
pub struct RestartPipelineRequest {
    #[serde(default)]
    pub model_config: Option<PipelineModelConfig>,
    #[serde(default)]
    pub from_stage: Option<StageId>,
}

/// 실패한 파이프라인을 재시작한다. 선택적으로 AI 모델 설정을 갱신한다.
pub async fn restart_project(
    app: web::Data<Arc<App>>,
    path: web::Path<Uuid>,
    body: web::Json<RestartPipelineRequest>,
) -> Result<HttpResponse> {
    let id = path.into_inner();
    let mut project = app
        .get_project(id)
        .await
        .ok_or_else(|| AutoForgeError::NotFound(format!("project {id}")))?;

    let from_stage = body
        .from_stage
        .or_else(|| project.restart_stage())
        .ok_or_else(|| {
            AutoForgeError::BadRequest("no stage to restart from (specify from_stage)".into())
        })?;

    prepare_pipeline_restart(&mut project, from_stage, body.model_config.clone()).await?;
    app.store.save(&project).await?;

    let _ = record_daily_event(
        app.get_ref(),
        &mut project,
        DailyEvent {
            event: "pipeline_restarted",
            stage: Some(from_stage),
            message: format!("파이프라인 재시작 (from {from_stage:?})"),
        },
    )
    .await;
    app.store.save(&project).await?;

    resume_project_pipeline(app.get_ref().clone(), id).await?;

    let project = app
        .get_project(id)
        .await
        .ok_or_else(|| AutoForgeError::Internal("project lost after restart".into()))?;

    Ok(HttpResponse::Ok().json(serde_json::json!({
        "id": id,
        "state": project.state,
        "from_stage": from_stage.as_str(),
        "message": "pipeline restarted",
        "model_config": project.model_config,
        "progress_percent": project.progress_percent(),
    })))
}

pub async fn list_daily_logs(
    app: web::Data<Arc<App>>,
    path: web::Path<Uuid>,
) -> Result<HttpResponse> {
    let id = path.into_inner();
    let project = app
        .get_project(id)
        .await
        .ok_or_else(|| AutoForgeError::NotFound(format!("project {id}")))?;

    let mut logs: Vec<DailyLogSummary> = project
        .daily_logs
        .values()
        .map(DailyLogSummary::from)
        .collect();
    logs.sort_by(|a, b| a.date.cmp(&b.date));

    Ok(HttpResponse::Ok().json(logs))
}

pub async fn get_daily_log(
    app: web::Data<Arc<App>>,
    path: web::Path<(Uuid, String)>,
) -> Result<HttpResponse> {
    let (id, date) = path.into_inner();
    let project = app
        .get_project(id)
        .await
        .ok_or_else(|| AutoForgeError::NotFound(format!("project {id}")))?;

    let log = project
        .daily_logs
        .get(&date)
        .cloned()
        .ok_or_else(|| AutoForgeError::NotFound(format!("daily log {date}")))?;

    Ok(HttpResponse::Ok().json(log))
}

/// 이미지 업로드 (multipart, 필드명: `image` 또는 `file`).
/// 매직 바이트로 이미지 형식을 확인하고 `media/{uuid}.{ext}`로 저장한 뒤
/// 바로 접근 가능한 공개 URL을 반환한다.
pub async fn upload_image(
    app: web::Data<Arc<App>>,
    mut payload: Multipart,
) -> Result<HttpResponse> {
    let max_bytes = app.config.max_image_bytes;

    while let Some(field) = payload
        .try_next()
        .await
        .map_err(|e| AutoForgeError::BadRequest(e.to_string()))?
    {
        let field_name = field
            .content_disposition()
            .and_then(|d| d.get_name().map(String::from))
            .unwrap_or_default();

        if field_name != "image" && field_name != "file" {
            continue;
        }

        let mut data = Vec::new();
        let mut field = field;
        while let Some(chunk) = field.next().await {
            let chunk = chunk.map_err(|e| AutoForgeError::BadRequest(e.to_string()))?;
            if data.len() + chunk.len() > max_bytes {
                return Err(AutoForgeError::BadRequest(format!(
                    "image too large (limit: {max_bytes} bytes)"
                )));
            }
            data.extend_from_slice(&chunk);
        }

        let ext = detect_image_extension(&data).ok_or_else(|| {
            AutoForgeError::BadRequest(
                "unsupported or invalid image (png/jpg/gif/webp/bmp/svg만 지원)".into(),
            )
        })?;

        let filename = format!("{}.{ext}", Uuid::new_v4());
        let key = format!("{MEDIA_DIR}/{filename}");
        let content_type = guess_image_content_type(&filename);
        let artifact = app.media.put(&key, data.into(), content_type).await?;

        return Ok(HttpResponse::Created().json(serde_json::json!({
            "filename": filename,
            "url": artifact.uri,
            "content_type": content_type,
        })));
    }

    Err(AutoForgeError::BadRequest(
        "image file required (field: image)".into(),
    ))
}

/// 업로드된 이미지 목록 (최신순)
pub async fn list_images(app: web::Data<Arc<App>>) -> Result<HttpResponse> {
    let images = app.media.list_media().await?;
    Ok(HttpResponse::Ok().json(images))
}

/// 업로드된 이미지를 직접 서빙한다 (인증 불필요 — 외부 공유/임베드 목적).
pub async fn serve_media(
    path: web::Path<String>,
    app: web::Data<Arc<App>>,
) -> Result<HttpResponse> {
    let filename = path.into_inner();
    if filename.contains('/') || filename.contains("..") {
        return Err(AutoForgeError::BadRequest("invalid filename".into()));
    }
    let key = format!("{MEDIA_DIR}/{filename}");
    let bytes = app
        .artifacts
        .get(&key)
        .await
        .map_err(|_| AutoForgeError::NotFound(format!("image {filename}")))?;
    let content_type = guess_image_content_type(&filename);

    Ok(HttpResponse::Ok()
        .content_type(content_type)
        .insert_header((header::CACHE_CONTROL, "public, max-age=31536000, immutable"))
        .body(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use actix_web::body::MessageBody;
    use futures_util::FutureExt;

    #[actix_web::test]
    async fn create_cleans_up_pdf_if_devops_artifact_write_fails() {
        let mut config = crate::Config::from_env();
        config.artifacts_dir = std::env::temp_dir()
            .join(Uuid::new_v4().to_string())
            .display()
            .to_string();
        let app = web::Data::new(App::new(config).await.unwrap().shared());
        let api = actix_web::test::init_service(
            actix_web::App::new()
                .app_data(app.clone())
                .route("/projects", web::post().to(create_project)),
        )
        .await;
        let filename = format!("devops_plan.{}", "x".repeat(256));
        let payload = format!(
            "--upload\r\nContent-Disposition: form-data; name=\"plan\"\r\n\r\n%PDF-1.4\r\n\
             --upload\r\nContent-Disposition: form-data; name=\"devops\"; filename=\"{filename}\"\r\n\r\nplan\r\n--upload--\r\n"
        );
        let request = actix_web::test::TestRequest::post()
            .uri("/projects")
            .insert_header((header::CONTENT_TYPE, "multipart/form-data; boundary=upload"))
            .set_payload(payload)
            .to_request();
        let response = actix_web::test::call_service(&api, request).await;
        assert_eq!(
            response.status(),
            actix_web::http::StatusCode::INTERNAL_SERVER_ERROR
        );
        let body: serde_json::Value = actix_web::test::read_body_json(response).await;
        assert!(body["error"].as_str().unwrap().contains(&filename));
        assert!(app.store.list().await.unwrap().is_empty());
        let mut dirs = tokio::fs::read_dir(app.media.base_dir().join("projects"))
            .await
            .unwrap();
        assert!(dirs.next_entry().await.unwrap().is_none());
        tokio::fs::remove_dir_all(app.media.base_dir())
            .await
            .unwrap();
    }

    #[actix_web::test]
    async fn stream_emits_initial_status_immediately_and_samples_again_after_waiting() {
        let mut config = crate::Config::from_env();
        config.artifacts_dir = std::env::temp_dir()
            .join(Uuid::new_v4().to_string())
            .display()
            .to_string();
        let app = web::Data::new(App::new(config).await.unwrap().shared());
        let mut project = app
            .create_project(None, None, None, Default::default(), Default::default())
            .await;
        let response = stream_project(app.clone(), web::Path::from(project.id.0))
            .await
            .unwrap();
        let mut body = Box::pin(response.into_body());
        let mut frames = stream::poll_fn(move |cx| body.as_mut().poll_next(cx));
        let status = |frame: web::Bytes| {
            let json = frame
                .strip_prefix(b"event: status\ndata: ")
                .unwrap()
                .strip_suffix(b"\n\n")
                .unwrap();
            serde_json::from_slice::<serde_json::Value>(json).unwrap()["state"].clone()
        };

        project.state = PipelineState::Running;
        app.store.save(&project).await.unwrap();
        let first = frames
            .next()
            .now_or_never()
            .expect("first status must be ready");
        assert_eq!(status(first.unwrap().unwrap()), "pending");

        let mut next = Box::pin(frames.next());
        assert!(next.as_mut().now_or_never().is_none());
        project.state = PipelineState::Cancelled;
        app.store.save(&project).await.unwrap();
        assert_eq!(status(next.await.unwrap().unwrap()), "cancelled");
        assert!(frames.next().now_or_never().unwrap().is_none());
        tokio::fs::remove_dir_all(app.media.base_dir())
            .await
            .unwrap();
    }
}
