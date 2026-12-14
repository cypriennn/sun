use crate::{config::BrandingConfig, state::AppState};
use askama::Template;
use axum::{
    extract::State,
    http::{HeaderValue, header},
    response::{IntoResponse, Response},
};
use serde_json::json;

const ICON_PATH: &str = "/icon.svg";

const STYLE_CSS: &str = include_str!("../../static/style.css");

const APP_JS: &str = concat!(
    "(() => {\n",
    include_str!("../../static/js/core.js"),
    "\n",
    include_str!("../../static/js/messages.js"),
    "\n",
    include_str!("../../static/js/sidebar.js"),
    "\n",
    include_str!("../../static/js/runtime.js"),
    "\n",
    include_str!("../../static/js/files.js"),
    "\n",
    include_str!("../../static/js/stream.js"),
    "\n",
    include_str!("../../static/js/actions.js"),
    "\n})();\n",
);

#[derive(Template)]
#[template(path = "icons/app_icon.svg", escape = "html")]
struct AppIconTemplate<'a> {
    panel: &'a str,
    accent: &'a str,
    text_logo: Option<(&'a str, usize)>,
}

fn configured_logo(branding: &BrandingConfig) -> Option<&str> {
    branding
        .logo
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn is_image_url(logo: &str) -> bool {
    logo.starts_with("http://") || logo.starts_with("https://") || logo.starts_with('/')
}

pub fn brand_icon_url(branding: &BrandingConfig) -> &str {
    configured_logo(branding)
        .filter(|logo| is_image_url(logo))
        .unwrap_or(ICON_PATH)
}

fn generated_icon_svg(branding: &BrandingConfig) -> String {
    let text_logo = configured_logo(branding)
        .filter(|logo| !is_image_url(logo))
        .map(|logo| (logo, (64 / logo.chars().count()).clamp(1, 42)));
    AppIconTemplate {
        panel: branding.safe_panel(),
        accent: branding.safe_accent(),
        text_logo,
    }
    .render()
    .unwrap_or_default()
}

fn typed(mime: &'static str, body: impl IntoResponse) -> Response {
    (
        [(header::CONTENT_TYPE, HeaderValue::from_static(mime))],
        body,
    )
        .into_response()
}

pub async fn style_css() -> Response {
    typed("text/css; charset=utf-8", STYLE_CSS)
}

pub async fn app_js() -> Response {
    typed("application/javascript; charset=utf-8", APP_JS)
}

pub async fn icon_svg(State(state): State<AppState>) -> Response {
    typed(
        "image/svg+xml; charset=utf-8",
        generated_icon_svg(&state.config().branding),
    )
}

pub async fn manifest(State(state): State<AppState>) -> Response {
    let cfg = state.config();
    let icon_url = brand_icon_url(&cfg.branding);
    let icon = if icon_url == ICON_PATH {
        json!({ "src": icon_url, "sizes": "any", "type": "image/svg+xml", "purpose": "any maskable" })
    } else {
        json!({ "src": icon_url })
    };
    let doc = json!({
        "name": cfg.branding.name,
        "short_name": cfg.branding.name,
        "start_url": "/",
        "scope": "/",
        "display": "standalone",
        "background_color": cfg.branding.safe_background(),
        "theme_color": cfg.branding.safe_accent(),
        "icons": [icon]
    });
    typed("application/manifest+json; charset=utf-8", doc.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brand_icon_uses_image_urls_and_escapes_text_logos() {
        let mut branding = BrandingConfig::default();
        for url in ["https://example.com/logo.png", "/custom-logo.svg"] {
            branding.logo = Some(format!(" {url} "));
            assert_eq!(brand_icon_url(&branding), url);
        }
        branding.logo = Some("A<&B".to_owned());
        assert_eq!(brand_icon_url(&branding), ICON_PATH);
        let svg = generated_icon_svg(&branding);
        assert!(svg.contains(">A&#60;&#38;B</text>") && !svg.contains("A<&B"));
    }
}
