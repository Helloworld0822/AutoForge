use crate::app::App;
use serde::Serialize;
use std::collections::BTreeMap;
use std::future::Future;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize)]
pub struct CheckResult {
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HealthReport {
    pub status: &'static str,
    pub service: &'static str,
    pub checks: BTreeMap<String, CheckResult>,
    pub message_queue: bool,
    pub worker_concurrency: usize,
    pub github_auto_merge: bool,
}

impl HealthReport {
    pub fn liveness() -> Self {
        Self {
            status: "ok",
            service: "autoforge",
            checks: BTreeMap::new(),
            message_queue: false,
            worker_concurrency: 0,
            github_auto_merge: false,
        }
    }
}

// Leave room for the HTTP response within the Compose healthcheck's five seconds.
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

async fn timed_check(
    probe: impl Future<Output = Result<(), String>>,
    failure_status: &'static str,
) -> CheckResult {
    let start = Instant::now();
    let error = match tokio::time::timeout(PROBE_TIMEOUT, probe).await {
        Ok(result) => result.err(),
        Err(_) => Some(format!(
            "probe timed out after {}s",
            PROBE_TIMEOUT.as_secs()
        )),
    };
    CheckResult {
        status: if error.is_some() {
            failure_status
        } else {
            "ok"
        },
        message: error,
        latency_ms: Some(start.elapsed().as_millis() as u64),
    }
}

fn skipped(message: &str) -> CheckResult {
    CheckResult {
        status: "skipped",
        message: Some(message.into()),
        latency_ms: None,
    }
}

async fn optional_api(
    configured: bool,
    missing: &str,
    probe: impl Future<Output = Result<(), String>>,
) -> CheckResult {
    if configured {
        timed_check(probe, "degraded").await
    } else {
        skipped(missing)
    }
}

/// 외부 의존성 및 스토어 프로브 — readiness 용
pub async fn readiness(app: &App) -> HealthReport {
    let mq_enabled = app.config.message_queue_enabled();
    let (store, rabbitmq, omniroute, stitch, figma) = tokio::join!(
        timed_check(
            async {
                app.store
                    .get(uuid::Uuid::nil())
                    .await
                    .map(|_| ())
                    .map_err(|_| "project store unavailable".into())
            },
            "error"
        ),
        async {
            if let Some(mq) = &app.queue {
                timed_check(
                    async { mq.ping().await.map_err(|e| e.to_string()) },
                    "error",
                )
                .await
            } else if mq_enabled {
                CheckResult {
                    status: "error",
                    message: Some("message queue enabled but not connected".into()),
                    latency_ms: None,
                }
            } else {
                skipped("inline mode")
            }
        },
        optional_api(
            !app.config.omniroute_api_key.is_empty(),
            "OMNIROUTE_API_KEY not configured",
            app.omniroute.health_check()
        ),
        optional_api(
            app.stitch.has_credentials(),
            "STITCH_API_KEY / Stitch Bearer credentials not configured",
            app.stitch.health_check()
        ),
        optional_api(
            !app.config.figma_access_token.is_empty(),
            "FIGMA_ACCESS_TOKEN not configured",
            app.figma.health_check()
        )
    );
    let unhealthy = store.status == "error" || rabbitmq.status == "error";
    let redis = if mq_enabled {
        store.clone()
    } else {
        skipped("inline mode")
    };
    let artifacts = if app.artifacts.is_durable() {
        CheckResult {
            status: "ok",
            message: None,
            latency_ms: None,
        }
    } else {
        skipped("in-memory artifact store (dev only)")
    };
    HealthReport {
        status: if unhealthy { "unhealthy" } else { "ok" },
        service: "autoforge",
        checks: BTreeMap::from([
            ("store".into(), store),
            ("redis".into(), redis),
            ("artifacts_durable".into(), artifacts),
            ("rabbitmq".into(), rabbitmq),
            ("omniroute_api".into(), omniroute),
            ("stitch_api".into(), stitch),
            ("figma_api".into(), figma),
        ]),
        message_queue: app.queue.is_some(),
        worker_concurrency: app.config.worker_concurrency,
        github_auto_merge: app.config.github_auto_merge,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stalled_required_and_optional_probes_report_different_statuses() {
        let (store, api) = tokio::join!(
            timed_check(std::future::pending(), "error"),
            optional_api(true, "missing key", std::future::pending())
        );
        assert_eq!(store.status, "error");
        assert_eq!(api.status, "degraded");
        assert!(store.message.unwrap().contains("timed out"));
    }

    #[tokio::test]
    async fn unconfigured_api_skips_network_probe() {
        let result = optional_api(false, "missing key", async { panic!("probe called") }).await;
        assert_eq!(result.status, "skipped");
        assert!(result.latency_ms.is_none());
    }
}
