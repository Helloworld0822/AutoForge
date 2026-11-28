use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

use crate::services::orchestrator::DagScheduler;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageId {
    Ingest,
    Summarize,
    Architect,
    Design,
    Implement,
    Verify,
    Debug,
    SecurityPatch,
    Deliver,
}

impl StageId {
    pub fn all() -> &'static [StageId] {
        &[
            StageId::Ingest,
            StageId::Summarize,
            StageId::Architect,
            StageId::Design,
            StageId::Implement,
            StageId::Verify,
            StageId::Debug,
            StageId::SecurityPatch,
            StageId::Deliver,
        ]
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            StageId::Ingest => "ingest",
            StageId::Summarize => "summarize",
            StageId::Architect => "architect",
            StageId::Design => "design",
            StageId::Implement => "implement",
            StageId::Verify => "verify",
            StageId::Debug => "debug",
            StageId::SecurityPatch => "security_patch",
            StageId::Deliver => "deliver",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentMode {
    Agent,
    Plan,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelProfile {
    pub model_id: String,
    pub mode: AgentMode,
    #[serde(default)]
    pub params: Vec<ModelParam>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelParam {
    pub id: String,
    pub value: String,
}

impl ModelProfile {
    pub fn summarize() -> Self {
        Self {
            model_id: "claude-sonnet-5".into(),
            mode: AgentMode::Agent,
            params: vec![],
        }
    }

    pub fn architect() -> Self {
        Self {
            model_id: "claude-opus-5-5".into(),
            mode: AgentMode::Plan,
            params: vec![],
        }
    }

    pub fn implement() -> Self {
        Self {
            model_id: "cx/gpt-5.5".into(),
            mode: AgentMode::Agent,
            params: vec![],
        }
    }

    pub fn verify() -> Self {
        Self {
            model_id: "cx/gpt-5.5".into(),
            mode: AgentMode::Agent,
            params: vec![],
        }
    }

    pub fn debug() -> Self {
        Self {
            model_id: "cx/gpt-5.5".into(),
            mode: AgentMode::Agent,
            params: vec![],
        }
    }

    pub fn security_patch() -> Self {
        Self {
            model_id: "cx/gpt-5.5".into(),
            mode: AgentMode::Agent,
            params: vec![],
        }
    }

    pub fn for_stage(stage: StageId) -> Self {
        match stage {
            StageId::Summarize => Self::summarize(),
            StageId::Architect => Self::architect(),
            StageId::Implement => Self::implement(),
            StageId::Verify => Self::verify(),
            StageId::Debug => Self::debug(),
            StageId::SecurityPatch => Self::security_patch(),
            _ => Self::summarize(),
        }
    }
}

/// 프로젝트별 AI 모델 오버라이드 (None이면 기본값 사용)
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PipelineModelConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coding_skills: Option<crate::services::coding_skills::CodingSkills>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summarize: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub architect: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub implement: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub debug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security_patch: Option<String>,
    /// Stitch 디자인 단계 디바이스 타입 (DESKTOP | MOBILE)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub design_device_type: Option<String>,
    /// Design 단계 소스: stitch | figma (기본 stitch)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub design_source: Option<String>,
    /// Figma 디자인/파일 URL (design_source=figma일 때)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub figma_file_url: Option<String>,
}

impl PipelineModelConfig {
    pub fn profile_for(&self, stage: StageId) -> ModelProfile {
        let default = ModelProfile::for_stage(stage);
        let override_id = match stage {
            StageId::Summarize => self.summarize.as_deref(),
            StageId::Architect => self.architect.as_deref(),
            StageId::Implement => self.implement.as_deref(),
            StageId::Verify => self.verify.as_deref(),
            StageId::Debug => self.debug.as_deref(),
            StageId::SecurityPatch => self.security_patch.as_deref(),
            _ => None,
        };
        if let Some(id) = override_id.filter(|s| !s.is_empty()) {
            ModelProfile {
                model_id: id.to_string(),
                mode: default.mode,
                params: vec![],
            }
        } else {
            default
        }
    }

    pub fn resolved_model_id(&self, stage: StageId) -> String {
        self.profile_for(stage).model_id
    }

    pub fn design_device_type(&self) -> &str {
        self.design_device_type
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("DESKTOP")
    }

    pub fn design_source(&self) -> &str {
        self.design_source
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("stitch")
    }

    pub fn uses_figma_design(&self) -> bool {
        self.design_source().eq_ignore_ascii_case("figma")
    }

    pub fn defaults_view() -> Self {
        Self {
            coding_skills: None,
            summarize: Some(ModelProfile::summarize().model_id),
            architect: Some(ModelProfile::architect().model_id),
            implement: Some(ModelProfile::implement().model_id),
            verify: Some(ModelProfile::verify().model_id),
            debug: Some(ModelProfile::debug().model_id),
            security_patch: Some(ModelProfile::security_patch().model_id),
            design_device_type: Some("DESKTOP".into()),
            design_source: Some("stitch".into()),
            figma_file_url: None,
        }
    }

    /// `other`의 Some 필드만 현재 설정에 병합한다.
    pub fn merge_from(&mut self, other: &Self) {
        if other.coding_skills.is_some() {
            self.coding_skills = other.coding_skills.clone();
        }
        if other.summarize.is_some() {
            self.summarize = other.summarize.clone();
        }
        if other.architect.is_some() {
            self.architect = other.architect.clone();
        }
        if other.implement.is_some() {
            self.implement = other.implement.clone();
        }
        if other.verify.is_some() {
            self.verify = other.verify.clone();
        }
        if other.debug.is_some() {
            self.debug = other.debug.clone();
        }
        if other.security_patch.is_some() {
            self.security_patch = other.security_patch.clone();
        }
        if other.design_device_type.is_some() {
            self.design_device_type = other.design_device_type.clone();
        }
        if other.design_source.is_some() {
            self.design_source = other.design_source.clone();
        }
        if other.figma_file_url.is_some() {
            self.figma_file_url = other.figma_file_url.clone();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PipelineState {
    Pending,
    Running,
    /// 아키텍처 설계 질문에 대한 사용자 입력 대기
    AwaitingInput,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProgrammingLanguage {
    Rust,
    TypeScript,
    Python,
    Go,
    Java,
    Kotlin,
    Swift,
    CSharp,
    Ruby,
    Php,
}

impl ProgrammingLanguage {
    pub fn all() -> &'static [ProgrammingLanguage] {
        &[
            ProgrammingLanguage::Rust,
            ProgrammingLanguage::TypeScript,
            ProgrammingLanguage::Python,
            ProgrammingLanguage::Go,
            ProgrammingLanguage::Java,
            ProgrammingLanguage::Kotlin,
            ProgrammingLanguage::Swift,
            ProgrammingLanguage::CSharp,
            ProgrammingLanguage::Ruby,
            ProgrammingLanguage::Php,
        ]
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            ProgrammingLanguage::Rust => "rust",
            ProgrammingLanguage::TypeScript => "typescript",
            ProgrammingLanguage::Python => "python",
            ProgrammingLanguage::Go => "go",
            ProgrammingLanguage::Java => "java",
            ProgrammingLanguage::Kotlin => "kotlin",
            ProgrammingLanguage::Swift => "swift",
            ProgrammingLanguage::CSharp => "csharp",
            ProgrammingLanguage::Ruby => "ruby",
            ProgrammingLanguage::Php => "php",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            ProgrammingLanguage::Rust => "Rust",
            ProgrammingLanguage::TypeScript => "TypeScript",
            ProgrammingLanguage::Python => "Python",
            ProgrammingLanguage::Go => "Go",
            ProgrammingLanguage::Java => "Java",
            ProgrammingLanguage::Kotlin => "Kotlin",
            ProgrammingLanguage::Swift => "Swift",
            ProgrammingLanguage::CSharp => "C#",
            ProgrammingLanguage::Ruby => "Ruby",
            ProgrammingLanguage::Php => "PHP",
        }
    }

    pub fn from_str_loose(s: &str) -> Option<Self> {
        match s
            .trim()
            .to_ascii_lowercase()
            .replace(['-', ' '], "")
            .as_str()
        {
            "rust" => Some(ProgrammingLanguage::Rust),
            "typescript" | "ts" | "javascript" | "js" | "nodejs" | "node" => {
                Some(ProgrammingLanguage::TypeScript)
            }
            "python" | "py" => Some(ProgrammingLanguage::Python),
            "go" | "golang" => Some(ProgrammingLanguage::Go),
            "java" => Some(ProgrammingLanguage::Java),
            "kotlin" | "kt" => Some(ProgrammingLanguage::Kotlin),
            "swift" => Some(ProgrammingLanguage::Swift),
            "csharp" | "c#" | "dotnet" | "cs" => Some(ProgrammingLanguage::CSharp),
            "ruby" | "rb" => Some(ProgrammingLanguage::Ruby),
            "php" => Some(ProgrammingLanguage::Php),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LanguageMode {
    #[default]
    Auto,
    Manual,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchitectureClarification {
    pub id: String,
    pub question: String,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default = "default_true")]
    pub required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answered_at: Option<DateTime<Utc>>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchitectureAnswerInput {
    pub id: String,
    pub answer: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectId(pub Uuid);

impl ProjectId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl Default for ProjectId {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunId(pub Uuid);

impl RunId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl Default for RunId {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageState {
    Queued,
    Running,
    Completed,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactRef {
    /// 짧은 표시 이름 (매칭/식별용, 예: "plan.pdf", "devops_plan.md")
    pub name: String,
    /// 아티팩트 스토어 내 실제 조회 키 (예: "projects/{id}/plan.pdf")
    #[serde(default)]
    pub key: String,
    pub uri: String,
    pub content_type: String,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StageCommand {
    pub project_id: ProjectId,
    pub stage: StageId,
    pub attempt: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StageCompleted {
    pub project_id: ProjectId,
    pub stage: StageId,
    pub output_artifacts: Vec<ArtifactRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyLogEntry {
    pub at: DateTime<Utc>,
    pub event: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage: Option<StageId>,
    pub message: String,
    pub progress_percent: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyLog {
    pub date: String,
    pub day_number: u32,
    pub entries: Vec<DailyLogEntry>,
    pub markdown: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DailyLogSummary {
    pub date: String,
    pub day_number: u32,
    pub entry_count: usize,
    pub progress_percent: u8,
    pub updated_at: DateTime<Utc>,
}

impl From<&DailyLog> for DailyLogSummary {
    fn from(log: &DailyLog) -> Self {
        let progress = log.entries.last().map(|e| e.progress_percent).unwrap_or(0);
        Self {
            date: log.date.clone(),
            day_number: log.day_number,
            entry_count: log.entries.len(),
            progress_percent: progress,
            updated_at: log.updated_at,
        }
    }
}

fn default_created_at() -> DateTime<Utc> {
    Utc::now()
}

/// DevOps 계획서 입력 (파일 또는 직접 작성)
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DevopsPlanInput {
    pub filename: Option<String>,
    pub content_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

impl DevopsPlanInput {
    pub fn has_content(&self) -> bool {
        self.bytes.as_ref().is_some_and(|b| !b.is_empty())
            || self.text.as_ref().is_some_and(|t| !t.trim().is_empty())
    }
}

/// 런타임 프로젝트 엔티티
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    pub name: Option<String>,
    pub repo_url: Option<String>,
    pub state: PipelineState,
    pub stages: HashMap<StageId, StageState>,
    pub scheduler: DagScheduler,
    pub pdf_bytes: Option<Vec<u8>>,
    /// DevOps 계획서 (CI/CD, 인프라, 배포 파이프라인 등)
    #[serde(default)]
    pub devops_plan: Option<DevopsPlanInput>,
    /// 사용자가 지정한 구현 언어 (language_mode=manual일 때)
    #[serde(default)]
    pub programming_language: Option<ProgrammingLanguage>,
    /// 자동 선택 vs 사용자 지정
    #[serde(default)]
    pub language_mode: LanguageMode,
    /// summarize 이후 확정된 구현 언어
    #[serde(default)]
    pub resolved_language: Option<ProgrammingLanguage>,
    /// 아키텍처 설계 단계 질의응답
    #[serde(default)]
    pub architecture_clarifications: Vec<ArchitectureClarification>,
    /// 스테이지별 메타데이터 (pr_url, verify_report 등)
    pub stage_outputs: HashMap<StageId, serde_json::Value>,
    /// 누적 산출물 참조
    pub accumulated_artifacts: Vec<ArtifactRef>,
    /// Slack 진행 메시지 ts (업데이트용)
    #[serde(default)]
    pub slack_message_ts: Option<String>,
    #[serde(default = "default_created_at")]
    pub created_at: DateTime<Utc>,
    /// 일별 경과 로그 (YYYY-MM-DD → DailyLog)
    #[serde(default)]
    pub daily_logs: HashMap<String, DailyLog>,
    /// 스테이지별 AI 모델 설정
    #[serde(default)]
    pub model_config: PipelineModelConfig,
}

impl Project {
    pub fn has_devops_plan(&self) -> bool {
        self.devops_plan.as_ref().is_some_and(|d| d.has_content())
            || self
                .accumulated_artifacts
                .iter()
                .any(|a| a.name.starts_with("devops_plan"))
    }

    /// 전체 파이프라인 진행률 (0–100)
    pub fn progress_percent(&self) -> u8 {
        let total = StageId::all().len() as u32;
        let done = self
            .stages
            .values()
            .filter(|s| matches!(s, StageState::Completed | StageState::Skipped))
            .count() as u32;
        ((done * 100) / total.max(1)) as u8
    }

    pub fn display_name(&self) -> String {
        self.name
            .clone()
            .unwrap_or_else(|| format!("Project {}", &self.id.0.to_string()[..8]))
    }

    /// 실패·취소된 프로젝트 재시작 시 기본 스테이지
    pub fn restart_stage(&self) -> Option<StageId> {
        if let Some(stage) = self.failed_stage() {
            return Some(stage);
        }
        if self.state == PipelineState::Cancelled {
            return self.current_stage().or(Some(StageId::Ingest));
        }
        None
    }

    /// 실패한 스테이지 (스케줄러 또는 stage map 기준)
    pub fn failed_stage(&self) -> Option<StageId> {
        self.scheduler.failed_stage().or_else(|| {
            self.stages
                .iter()
                .find_map(|(stage, state)| (*state == StageState::Failed).then_some(*stage))
        })
    }

    /// 현재 실행 중인 스테이지
    pub fn current_stage(&self) -> Option<StageId> {
        self.stages
            .iter()
            .find_map(|(stage, state)| (*state == StageState::Running).then_some(*stage))
    }

    /// 최근 파이프라인 활동 (시간순, 최신 항목이 마지막)
    pub fn recent_activity(&self, limit: usize) -> Vec<DailyLogEntry> {
        if limit == 0 {
            return Vec::new();
        }
        let mut entries: Vec<_> = self
            .daily_logs
            .values()
            .flat_map(|log| &log.entries)
            .enumerate()
            .collect();
        // The original position preserves timeline order when timestamps are equal.
        let by_time = |(index, entry): &(usize, &DailyLogEntry)| (entry.at, *index);
        let start = entries.len().saturating_sub(limit);
        if start > 0 {
            entries.select_nth_unstable_by_key(start, by_time);
        }
        let recent = &mut entries[start..];
        recent.sort_unstable_by_key(by_time);
        recent.iter().map(|(_, entry)| (*entry).clone()).collect()
    }

    /// 가장 최근 실패 메시지 (daily log 기준)
    pub fn last_error_message(&self) -> Option<String> {
        self.daily_logs
            .values()
            .flat_map(|log| log.entries.iter())
            .filter(|e| e.event.contains("failed"))
            .max_by_key(|e| e.at)
            .map(|e| e.message.clone())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActivityEntryView {
    pub at: DateTime<Utc>,
    pub event: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage: Option<StageId>,
    pub message: String,
    pub progress_percent: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectView {
    pub id: Uuid,
    pub name: Option<String>,
    pub repo_url: Option<String>,
    pub state: PipelineState,
    pub stages: Vec<StageStatusView>,
    pub progress_percent: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_stage: Option<StageId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    pub recent_activity: Vec<ActivityEntryView>,
    pub pr_url: Option<String>,
    pub merge_status: Option<String>,
    pub github_repo: Option<String>,
    pub has_devops_plan: bool,
    pub daily_log_count: usize,
    pub programming_language: Option<String>,
    pub resolved_language: Option<String>,
    pub language_mode: LanguageMode,
    pub awaiting_architecture_input: bool,
    pub architecture_clarifications: Vec<ArchitectureClarification>,
    pub model_config: PipelineModelConfig,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StageStatusView {
    pub stage: StageId,
    pub status: StageState,
}

impl From<&Project> for ProjectView {
    fn from(p: &Project) -> Self {
        let pr_url = p
            .stage_outputs
            .get(&StageId::Implement)
            .and_then(|m| m.get("pr_url"))
            .and_then(|v| v.as_str())
            .map(String::from);

        let merge_status = p
            .stage_outputs
            .get(&StageId::Deliver)
            .and_then(|m| m.get("merge_status"))
            .and_then(|v| v.as_str())
            .map(String::from);

        let github_repo = p
            .stage_outputs
            .get(&StageId::Ingest)
            .and_then(|m| m.get("github_repo"))
            .and_then(|v| v.as_str())
            .map(String::from);

        Self {
            id: p.id.0,
            name: p.name.clone(),
            repo_url: p.repo_url.clone(),
            state: p.state,
            stages: StageId::all()
                .iter()
                .map(|&stage| StageStatusView {
                    stage,
                    status: p.stages.get(&stage).copied().unwrap_or(StageState::Queued),
                })
                .collect(),
            progress_percent: p.progress_percent(),
            current_stage: p.current_stage(),
            last_error: p.last_error_message(),
            recent_activity: p
                .recent_activity(30)
                .into_iter()
                .map(|e| ActivityEntryView {
                    at: e.at,
                    event: e.event,
                    stage: e.stage,
                    message: e.message,
                    progress_percent: e.progress_percent,
                })
                .collect(),
            pr_url,
            merge_status,
            github_repo,
            has_devops_plan: p.has_devops_plan(),
            daily_log_count: p.daily_logs.len(),
            programming_language: p.programming_language.map(|l| l.as_str().to_string()),
            resolved_language: p.resolved_language.map(|l| l.as_str().to_string()),
            language_mode: p.language_mode,
            awaiting_architecture_input: p.state == PipelineState::AwaitingInput,
            architecture_clarifications: p.architecture_clarifications.clone(),
            model_config: p.model_config.clone(),
            created_at: p.created_at,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ProjectDetailView {
    #[serde(flatten)]
    pub view: ProjectView,
    pub stage_outputs: HashMap<String, serde_json::Value>,
}

impl From<Project> for ProjectDetailView {
    fn from(project: Project) -> Self {
        Self {
            view: ProjectView::from(&project),
            stage_outputs: project
                .stage_outputs
                .into_iter()
                .map(|(stage, output)| (stage.as_str().to_owned(), output))
                .collect(),
        }
    }
}

impl From<&Project> for ProjectDetailView {
    fn from(p: &Project) -> Self {
        let stage_outputs = p
            .stage_outputs
            .iter()
            .map(|(k, v)| (k.as_str().to_string(), v.clone()))
            .collect();
        Self {
            view: ProjectView::from(p),
            stage_outputs,
        }
    }
}
