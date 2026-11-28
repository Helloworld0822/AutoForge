use actix_web::middleware::from_fn;
use actix_web::web;

use super::auth::{auth_me, login, logout, require_auth, require_ws_auth};
use super::estimates;
use super::handlers;
use super::ws;

pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.route("/health", web::get().to(handlers::health))
        .route("/ready", web::get().to(handlers::ready))
        .route("/health/ready", web::get().to(handlers::ready))
        .route("/media/{filename}", web::get().to(handlers::serve_media))
        .service(
            web::scope("/v1")
                .route("/auth/login", web::post().to(login))
                .route("/auth/me", web::get().to(auth_me))
                .service(
                    web::resource("/projects/ws")
                        .wrap(from_fn(require_ws_auth))
                        .route(web::get().to(ws::projects_websocket)),
                )
                .service(
                    web::resource("/projects/{id}/ws")
                        .wrap(from_fn(require_ws_auth))
                        .route(web::get().to(ws::project_websocket)),
                )
                .service(
                    web::scope("")
                        .wrap(from_fn(require_auth))
                        .route("/auth/logout", web::post().to(logout))
                        .route("/images", web::post().to(handlers::upload_image))
                        .route("/images", web::get().to(handlers::list_images))
                        .route("/models", web::get().to(handlers::list_models))
                        .route("/estimates", web::get().to(estimates::list))
                        .route("/estimates", web::post().to(estimates::create))
                        .route("/estimates/generate", web::post().to(estimates::generate))
                        .route(
                            "/estimates/generations/{id}",
                            web::get().to(estimates::generation),
                        )
                        .route("/estimates/{id}", web::get().to(estimates::get))
                        .route("/estimates/{id}", web::put().to(estimates::update))
                        .route(
                            "/projects/{id}/skills",
                            web::get().to(handlers::get_coding_skills),
                        )
                        .route(
                            "/projects/{id}/skills",
                            web::put().to(handlers::set_coding_skills),
                        )
                        .route("/projects", web::post().to(handlers::create_project))
                        .route("/projects", web::get().to(handlers::list_projects))
                        .route("/projects/{id}", web::get().to(handlers::get_project))
                        .route(
                            "/projects/{id}/architecture-answers",
                            web::post().to(handlers::submit_architecture_answers),
                        )
                        .route(
                            "/projects/{id}/backend.hcl",
                            web::get().to(handlers::backend_design),
                        )
                        .route(
                            "/projects/{id}/stream",
                            web::get().to(handlers::stream_project),
                        )
                        .route(
                            "/projects/{id}/cancel",
                            web::post().to(handlers::cancel_project),
                        )
                        .route(
                            "/projects/{id}/restart",
                            web::post().to(handlers::restart_project),
                        )
                        .route(
                            "/projects/{id}/daily-logs",
                            web::get().to(handlers::list_daily_logs),
                        )
                        .route(
                            "/projects/{id}/daily-logs/{date}",
                            web::get().to(handlers::get_daily_log),
                        ),
                ),
        );
}
