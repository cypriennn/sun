pub mod assets;
pub mod routes;
#[cfg(test)]
mod tests;
pub mod views;

use crate::state::AppState;
use axum::{
    Router,
    extract::DefaultBodyLimit,
    http::{HeaderValue, header},
    middleware::{self, Next},
    response::Response,
    routing::{delete, get, patch, post},
};
use routes::{auth, chats, files, folders, mcp_oauth, settings, stream};

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/auth/login", get(auth::login))
        .route("/auth/callback", get(auth::callback))
        .route("/auth/logout", post(auth::logout))
        .route("/auth/signed-out", get(auth::signed_out))
        .route("/auth/mcp/{name}/callback", get(mcp_oauth::callback))
        .route(
            "/auth/mcp/{name}/client.json",
            get(mcp_oauth::client_metadata),
        )
        .route("/", get(routes::index))
        .route("/c/{id}", get(routes::chat_page))
        .route("/healthz", get(routes::healthz))
        .route("/style.css", get(assets::style_css))
        .route("/app.js", get(assets::app_js))
        .route("/icon.svg", get(assets::icon_svg))
        .route("/manifest.webmanifest", get(assets::manifest))
        .route("/api/profile", post(settings::select_profile))
        .route("/api/preferences", post(settings::update_preferences))
        .route("/api/tools", post(settings::update_tool))
        .route(
            "/api/schedules",
            get(settings::list_schedules).post(settings::add_schedule),
        )
        .route("/api/schedules/{id}", delete(settings::delete_schedule))
        .route("/api/mcp", post(settings::update_mcp))
        .route(
            "/api/mcp/{name}/oauth",
            post(mcp_oauth::connect).delete(mcp_oauth::disconnect),
        )
        .route("/api/chats", post(chats::create_chat))
        .route(
            "/api/chats/{id}",
            patch(chats::patch_chat).delete(chats::delete_chat),
        )
        .route(
            "/api/chats/{id}/files",
            get(files::list_files)
                .post(files::upload_files)
                .layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/api/chats/{id}/files/{name}",
            get(files::download_file).delete(files::delete_file),
        )
        .route("/api/chats/{id}/answer", post(chats::answer_question))
        .route("/api/chats/{id}/compact", post(chats::compact_chat))
        .route("/api/chats/{id}/fork", post(chats::fork_chat))
        .route(
            "/api/chats/{id}/messages/{message_id}",
            delete(chats::delete_message),
        )
        .route("/api/folders/search", patch(folders::update_folder_search))
        .route(
            "/api/folders",
            post(folders::create_folder)
                .patch(folders::rename_folder)
                .delete(folders::delete_folder),
        )
        .route("/api/stream", post(stream::stream_chat))
        .layer(middleware::from_fn(private_responses))
        .with_state(state)
}

async fn private_responses(request: axum::extract::Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.entry(header::CONTENT_SECURITY_POLICY).or_insert(HeaderValue::from_static(
        "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: https: http:; connect-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'",
    ));
    response
}
