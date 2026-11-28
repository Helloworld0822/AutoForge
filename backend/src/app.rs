use crate::clients::github::GitHubClient;
use crate::clients::slack::SlackNotifier;
use crate::config::Config;
use crate::domain::{PipelineState, Project, ProjectId, StageId, StageState};
use crate::services::artifacts::{ArtifactStore, LocalArtifactStore};
use crate::services::orchestrator::DagScheduler;
use crate::services::project_git::ProjectGitSync;
use crate::services::project_watch::ProjectWatch;
use crate::services::queue::MessageQueue;
use crate::services::store::{MemoryStore, NotifyingStore, ProjectStore, RedisProjectStore};
use std::collections::HashMap;
use std::sync::Arc;

/// 애플리케이션 전역 상태
pub struct App {
    pub config: Config,
    pub store: Arc<dyn ProjectStore>,
    pub artifacts: Arc<dyn ArtifactStore>,
    /// 이미지 호스팅 기능 전용 (목록 조회 등 `ArtifactStore` 트레이트에 없는 기능 포함)
    pub media: Arc<LocalArtifactStore>,
    pub omniroute: Arc<crate::clients::omniroute::OmniRouteClient>,
    pub stitch: Arc<crate::clients::stitch::StitchClient>,
    pub figma: Arc<crate::clients::figma::FigmaClient>,
    pub queue: Option<Arc<MessageQueue>>,
    pub slack: Option<Arc<SlackNotifier>>,
    pub github: Option<Arc<GitHubClient>>,
    pub watch: Arc<ProjectWatch>,
    pub project_git: Option<Arc<ProjectGitSync>>,
}

impl App {
    /// 인메모리 모드 (단일 프로세스, MQ 없음)
    pub async fn new(config: Config) -> crate::Result<Self> {
        let watch = Arc::new(ProjectWatch::memory());
        let inner: Arc<dyn ProjectStore> = Arc::new(MemoryStore::new());
        let store: Arc<dyn ProjectStore> = Arc::new(NotifyingStore::new(inner, watch.clone()));
        Self::build(config, store, watch, None, None).await
    }

    /// Redis MQ 모드 (Podman 멀티 컨테이너)
    pub async fn connect(config: Config) -> crate::Result<Self> {
        let watch = Arc::new(ProjectWatch::redis(config.redis_url.clone()));
        let inner: Arc<dyn ProjectStore> =
            Arc::new(RedisProjectStore::connect(&config.redis_url).await?);
        let store: Arc<dyn ProjectStore> = Arc::new(NotifyingStore::new(inner, watch.clone()));
        let queue = Some(MessageQueue::connect(&config).await?);
        let slack = if config.slack_enabled() {
            Some(Arc::new(SlackNotifier::new(&config)?))
        } else {
            None
        };
        Self::build(config, store, watch, queue, slack).await
    }

    async fn build(
        config: Config,
        store: Arc<dyn ProjectStore>,
        watch: Arc<ProjectWatch>,
        queue: Option<Arc<MessageQueue>>,
        slack: Option<Arc<SlackNotifier>>,
    ) -> crate::Result<Self> {
        let omniroute = Arc::new(crate::clients::omniroute::OmniRouteClient::new(
            config.omniroute_base_url.clone(),
            config.omniroute_api_key.clone(),
            config.github_token.clone(),
            &config.artifacts_dir,
        )?);
        let stitch = Arc::new(crate::clients::stitch::StitchClient::new(
            config.stitch_api_key.clone(),
            config.stitch_access_token.clone(),
            config.google_cloud_project.clone(),
        )?);
        let figma = Arc::new(crate::clients::figma::FigmaClient::new(
            config.figma_access_token.clone(),
        )?);
        let media = Arc::new(LocalArtifactStore::new(
            &config.artifacts_dir,
            &config.public_url,
        )?);
        let artifacts: Arc<dyn ArtifactStore> = media.clone();

        let slack = slack.or_else(|| {
            if config.slack_enabled() {
                SlackNotifier::new(&config).ok().map(Arc::new)
            } else {
                None
            }
        });

        let github = if config.github_enabled() {
            GitHubClient::new(
                config.github_token.clone().unwrap_or_default(),
                config.github_org.clone(),
                config.github_auto_merge,
            )
            .ok()
            .map(Arc::new)
        } else {
            None
        };

        let project_git = if config.git_auto_commit {
            Some(Arc::new(ProjectGitSync::new(
                config.artifacts_dir.clone(),
                config.github_token.clone(),
                config.git_daily_push_hour_utc,
            )))
        } else {
            None
        };

        Ok(Self {
            config,
            store,
            artifacts,
            media,
            omniroute,
            stitch,
            figma,
            queue,
            slack,
            github,
            watch,
            project_git,
        })
    }

    pub async fn create_project(
        &self,
        name: Option<String>,
        repo_url: Option<String>,
        programming_language: Option<crate::domain::ProgrammingLanguage>,
        language_mode: crate::domain::LanguageMode,
        model_config: crate::domain::PipelineModelConfig,
    ) -> Project {
        let project = self.new_project(
            name,
            repo_url,
            programming_language,
            language_mode,
            model_config,
        );
        let _ = self.store.save(&project).await;
        project
    }

    pub(crate) fn new_project(
        &self,
        name: Option<String>,
        repo_url: Option<String>,
        programming_language: Option<crate::domain::ProgrammingLanguage>,
        language_mode: crate::domain::LanguageMode,
        model_config: crate::domain::PipelineModelConfig,
    ) -> Project {
        let id = ProjectId::new();
        Project {
            id: id.clone(),
            name,
            repo_url,
            state: PipelineState::Pending,
            stages: StageId::all()
                .iter()
                .map(|&stage| (stage, StageState::Queued))
                .collect(),
            scheduler: DagScheduler::with_quality(id, self.config.max_debug_cycles),
            pdf_bytes: None,
            devops_plan: None,
            programming_language,
            language_mode,
            resolved_language: None,
            architecture_clarifications: Vec::new(),
            stage_outputs: HashMap::new(),
            accumulated_artifacts: Vec::new(),
            slack_message_ts: None,
            created_at: chrono::Utc::now(),
            daily_logs: HashMap::new(),
            model_config,
        }
    }

    pub async fn get_project(&self, id: uuid::Uuid) -> Option<Project> {
        self.store.get(id).await.ok().flatten()
    }

    pub fn shared(self) -> Arc<Self> {
        Arc::new(self)
    }
}
